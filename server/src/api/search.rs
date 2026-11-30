//! Guild message search over plaintext channels the user can read, using
//! Postgres full-text search (the `simple` configuration over content with URL
//! punctuation blanked, GIN-indexed by migration 0003). E2EE channels are
//! never searched server-side.

use super::{Path, Query};
use crate::auth::Auth;
use crate::error::{ApiError, ApiResult};
use crate::perms::PermService;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::get;
use miackalvin_proto::ids_time::min_id_at;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::SearchQuery;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::{Postgres, QueryBuilder};

const MAX_LIMIT: u32 = 25;
const MAX_OFFSET: u32 = 5000;
const COUNT_CAP: i64 = 10_000;

pub fn router() -> Router<AppState> {
    Router::new().route(r::GUILD_SEARCH, get(search))
}

/// Background worker hook (called once at startup). Postgres maintains the
/// index, so there is nothing to do.
pub fn spawn(_state: AppState) {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Has {
    Link,
    Image,
    Video,
    File,
    Embed,
    Poll,
    Sticker,
}

fn parse_has(s: &str) -> Option<Has> {
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "link" => Has::Link,
        "image" => Has::Image,
        "video" => Has::Video,
        "file" => Has::File,
        "embed" => Has::Embed,
        "poll" => Has::Poll,
        "sticker" => Has::Sticker,
        _ => return None,
    })
}

/// Channels of `g` where `user` may search: viewable, readable, not E2EE.
async fn searchable_channels(
    state: &AppState,
    user: UserId,
    g: GuildId,
) -> ApiResult<Vec<ChannelId>> {
    let access = state.perms.guild(user, g).await?;
    let snap = access.snapshot.clone();
    let need = Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
    let mut out = vec![];
    let mut private_threads = vec![];
    for (id, info) in &snap.channels {
        if info.e2ee || info.kind == ChannelKind::Category {
            continue;
        }
        let p = PermService::compute(&snap, &access.member, user, *id).unwrap_or_default();
        if !p.contains(need) {
            continue;
        }
        if info.kind == ChannelKind::PrivateThread
            && !p.contains(Permissions::MANAGE_THREADS)
            && info.owner_id != Some(user)
        {
            private_threads.push(id.0);
            continue;
        }
        out.push(*id);
    }
    if !private_threads.is_empty() {
        let joined: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT channel_id FROM thread_members WHERE user_id = $1 AND channel_id = ANY($2)",
        )
        .bind(user.0)
        .bind(&private_threads)
        .fetch_all(&state.db)
        .await?;
        out.extend(joined.into_iter().map(ChannelId));
    }
    Ok(out)
}

struct Filters {
    channels: Vec<uuid::Uuid>,
    text: Option<String>,
    author: Option<UserId>,
    mentions: Option<UserId>,
    before: Option<uuid::Uuid>,
    after: Option<uuid::Uuid>,
    pinned: Option<bool>,
    has: Option<Has>,
}

/// Append the shared WHERE clause. Every user value goes through a bind.
fn push_where(qb: &mut QueryBuilder<'_, Postgres>, f: &Filters) {
    qb.push(
        " FROM messages m WHERE NOT m.deleted AND m.ephemeral_user_id IS NULL AND m.enc_ciphertext IS NULL AND m.channel_id = ANY(",
    );
    qb.push_bind(f.channels.clone());
    qb.push(")");
    if let Some(t) = &f.text {
        // Must match the expression of the `messages_content_fts` index.
        qb.push(
            " AND to_tsvector('simple', translate(m.content, '/:.?=&#', '       ')) @@ websearch_to_tsquery('simple', translate(",
        );
        qb.push_bind(t.clone());
        qb.push(", '/:.?=&#', '       '))");
    }
    if let Some(a) = f.author {
        qb.push(" AND m.webhook_id IS NULL AND m.author_id = ");
        qb.push_bind(a.0);
    }
    if let Some(u) = f.mentions {
        qb.push(" AND ");
        qb.push_bind(u.0);
        qb.push(" = ANY(m.mentions)");
    }
    if let Some(b) = f.before {
        qb.push(" AND m.id < ");
        qb.push_bind(b);
    }
    if let Some(a) = f.after {
        qb.push(" AND m.id >= ");
        qb.push_bind(a);
    }
    match f.pinned {
        Some(true) => {
            qb.push(" AND m.pinned_at IS NOT NULL");
        }
        Some(false) => {
            qb.push(" AND m.pinned_at IS NULL");
        }
        None => {}
    }
    if let Some(h) = f.has {
        qb.push(match h {
            Has::Link => " AND m.content ~* 'https?://'",
            Has::Image => {
                " AND EXISTS(SELECT 1 FROM attachments a WHERE a.message_id = m.id AND a.content_type LIKE 'image/%')"
            }
            Has::Video => {
                " AND EXISTS(SELECT 1 FROM attachments a WHERE a.message_id = m.id AND a.content_type LIKE 'video/%')"
            }
            Has::File => " AND EXISTS(SELECT 1 FROM attachments a WHERE a.message_id = m.id)",
            Has::Embed => " AND jsonb_array_length(m.embeds) > 0",
            Has::Poll => " AND m.poll IS NOT NULL",
            Has::Sticker => " AND cardinality(m.sticker_ids) > 0",
        });
    }
}

async fn search(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Query(q): Query<SearchQuery>,
) -> ApiResult<axum::Json<SearchResults>> {
    let channels = searchable_channels(&state, auth.user_id, g).await?;
    state
        .ratelimit
        .enforce(&format!("search:{}", auth.user_id), quotas::SEARCH)?;
    let text =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    if text.as_ref().is_some_and(|t| t.chars().count() > 200) {
        return Err(ApiError::field("q", "search text is too long"));
    }
    let has = match q.has.as_deref() {
        Some(h) => Some(parse_has(h).ok_or_else(|| {
            ApiError::field("has", "link, image, video, file, embed, poll or sticker")
        })?),
        None => None,
    };
    if text.is_none()
        && has.is_none()
        && q.author_id.is_none()
        && q.mentions.is_none()
        && q.pinned.is_none()
        && q.before.is_none()
        && q.after.is_none()
        && q.channel_id.is_none()
    {
        return Err(ApiError::field("q", "give some search text or a filter"));
    }
    let channels: Vec<uuid::Uuid> = match q.channel_id {
        Some(c) if channels.contains(&c) => vec![c.0],
        Some(_) => return Err(ApiError::not_found("channel")),
        None => channels.into_iter().map(|c| c.0).collect(),
    };
    let limit = q.limit.unwrap_or(MAX_LIMIT).clamp(1, MAX_LIMIT) as i64;
    let offset = q.offset.unwrap_or(0).min(MAX_OFFSET) as i64;
    if channels.is_empty() {
        return Ok(axum::Json(SearchResults {
            total: 0,
            messages: vec![],
        }));
    }
    let filters = Filters {
        channels,
        text,
        author: q.author_id,
        mentions: q.mentions,
        before: q.before.map(min_id_at),
        after: q
            .after
            .map(|t| min_id_at(t + chrono::Duration::milliseconds(1))),
        pinned: q.pinned,
        has,
    };
    let mut count_q = QueryBuilder::<Postgres>::new("SELECT count(*) FROM (SELECT 1");
    push_where(&mut count_q, &filters);
    count_q.push(" LIMIT ");
    count_q.push_bind(COUNT_CAP);
    count_q.push(") s");
    let total: i64 = count_q.build_query_scalar().fetch_one(&state.db).await?;

    let mut page_q = QueryBuilder::<Postgres>::new("SELECT m.id");
    push_where(&mut page_q, &filters);
    page_q.push(" ORDER BY m.id DESC LIMIT ");
    page_q.push_bind(limit);
    page_q.push(" OFFSET ");
    page_q.push_bind(offset);
    let ids: Vec<uuid::Uuid> = page_q.build_query_scalar().fetch_all(&state.db).await?;
    let ids: Vec<MessageId> = ids.into_iter().map(MessageId).collect();
    let messages = crate::api::messages::load_messages_by_ids(&state, auth.user_id, &ids).await?;
    Ok(axum::Json(SearchResults {
        total: total.max(0) as u32,
        messages,
    }))
}
