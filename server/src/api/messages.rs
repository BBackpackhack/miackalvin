//! Messages: persistence ([`insert_message`]), rendering ([`load_messages`])
//! and the REST handlers. `insert_message` is the single entry point for
//! creating messages (users, webhooks, bots, system messages, crossposts).

use super::{Json, Path, Query, no_content};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::perms::ChannelAccess;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;
use std::collections::HashMap;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::CHANNEL_MESSAGES, get(list_messages).post(create_message))
        .route(
            r::CHANNEL_MESSAGE,
            get(get_message).patch(edit_message).delete(delete_message),
        )
        .route(r::CHANNEL_BULK_DELETE, post(bulk_delete))
        .route(r::CHANNEL_PINS, get(list_pins))
        .route(r::CHANNEL_PIN, put(pin_message).delete(unpin_message))
}

/// Everything needed to persist a message. Validation/permission checks are the
/// caller's job; this only writes + dispatches.
#[derive(Clone, Debug, Default)]
pub struct NewMessage {
    pub channel_id: ChannelId,
    pub guild_id: Option<GuildId>,
    pub author_id: UserId,
    pub kind: MessageKind,
    pub content: String,
    pub encrypted: Option<EncryptedPayload>,
    pub flags: MessageFlags,
    pub embeds: Vec<Embed>,
    pub reply_to: Option<MessageId>,
    pub mentions: Vec<UserId>,
    pub mention_roles: Vec<RoleId>,
    pub mention_everyone: bool,
    /// Claimed uploads to attach, with per-attachment options.
    pub attachments: Vec<(crate::media::UploadRow, AttachmentRef)>,
    pub sticker_ids: Vec<StickerId>,
    pub poll: Option<NewPoll>,
    /// (channel, message) this was forwarded from, plus a snapshot.
    pub forwarded_from: Option<serde_json::Value>,
    /// (webhook id, display name, avatar key)
    pub webhook: Option<(WebhookId, String, Option<String>)>,
    pub interaction: Option<MessageInteraction>,
    /// Visible only to this user (ephemeral command replies).
    pub ephemeral_user: Option<UserId>,
    pub nonce: Option<String>,
}

/// Persist a message, bump channel state, update mention counters and dispatch
/// MESSAGE_CREATE (+ MENTION_CREATE). Returns the rendered message.
pub async fn insert_message(state: &AppState, m: NewMessage) -> ApiResult<Message> {
    let id = MessageId::new();
    let mut tx = state.db.begin().await?;
    let poll_json = m.poll.as_ref().map(|p| {
        let expires = chrono::Utc::now() + chrono::Duration::hours(p.duration_hours.clamp(1, limits::POLL_DURATION_MAX_HOURS) as i64);
        serde_json::json!({
            "question": p.question,
            "answers": p.answers.iter().enumerate().map(|(i, a)| serde_json::json!({ "id": i as u8 + 1, "text": a.text, "emoji": a.emoji })).collect::<Vec<_>>(),
            "allow_multiselect": p.allow_multiselect,
            "expires_at": expires,
            "finalized": false,
        })
    });
    let (wh_id, wh_name, wh_avatar) = match &m.webhook {
        Some((i, n, a)) => (Some(i.0), Some(n.clone()), a.clone()),
        None => (None, None, None),
    };
    sqlx::query(
        "INSERT INTO messages (id, channel_id, guild_id, author_id, kind, content, enc_group_id, enc_epoch, enc_ciphertext, enc_sender_device,
            flags, reply_to, forwarded_from, mentions, mention_roles, mention_everyone, embeds, sticker_ids, webhook_id, webhook_name,
            webhook_avatar, interaction, poll, ephemeral_user_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24)",
    )
    .bind(id.0)
    .bind(m.channel_id.0)
    .bind(m.guild_id.map(|g| g.0))
    .bind(m.author_id.0)
    .bind(db::enum_str(&m.kind))
    .bind(&m.content)
    .bind(m.encrypted.as_ref().map(|e| e.group_id.0.clone()))
    .bind(m.encrypted.as_ref().map(|e| e.epoch as i64))
    .bind(m.encrypted.as_ref().map(|e| e.ciphertext.0.clone()))
    .bind(m.encrypted.as_ref().map(|e| e.sender_device.0))
    .bind(m.flags.bits() as i32)
    .bind(m.reply_to.map(|r| r.0))
    .bind(&m.forwarded_from)
    .bind(m.mentions.iter().map(|u| u.0).collect::<Vec<_>>())
    .bind(m.mention_roles.iter().map(|u| u.0).collect::<Vec<_>>())
    .bind(m.mention_everyone)
    .bind(serde_json::to_value(&m.embeds).unwrap_or_default())
    .bind(m.sticker_ids.iter().map(|s| s.0).collect::<Vec<_>>())
    .bind(wh_id)
    .bind(wh_name)
    .bind(wh_avatar)
    .bind(m.interaction.as_ref().map(|i| serde_json::to_value(i).unwrap_or_default()))
    .bind(poll_json)
    .bind(m.ephemeral_user.map(|u| u.0))
    .execute(&mut *tx)
    .await?;
    for (pos, (up, opts)) in m.attachments.iter().enumerate() {
        let filename = opts.filename.clone().unwrap_or_else(|| up.filename.clone());
        let filename: String = filename
            .chars()
            .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
            .take(255)
            .collect();
        sqlx::query(
            "INSERT INTO attachments (id, message_id, upload_id, position, filename, content_type, size, key, width, height, thumbnail_key, duration_secs, waveform, spoiler, description)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
        )
        .bind(AttachmentId::new().0)
        .bind(id.0)
        .bind(up.id)
        .bind(pos as i32)
        .bind(filename)
        .bind(&up.content_type)
        .bind(up.size)
        .bind(&up.key)
        .bind(up.width)
        .bind(up.height)
        .bind(&up.thumbnail_key)
        .bind(up.duration_secs)
        .bind(opts.waveform.as_ref().map(|w| w.0.iter().take(256).copied().collect::<Vec<u8>>()))
        .bind(opts.spoiler || filename_is_spoiler(&up.filename))
        .bind(opts.description.as_ref().map(|d| d.chars().take(1024).collect::<String>()))
        .execute(&mut *tx)
        .await?;
    }
    if m.ephemeral_user.is_none() {
        sqlx::query("UPDATE channels SET last_message_id = $2, message_count = message_count + 1 WHERE id = $1")
            .bind(m.channel_id.0)
            .bind(id.0)
            .execute(&mut *tx)
            .await?;
        // Author has read their own message.
        sqlx::query(
            "INSERT INTO read_states (user_id, channel_id, last_read_message_id, mention_count) VALUES ($1,$2,$3,0)
             ON CONFLICT (user_id, channel_id) DO UPDATE SET last_read_message_id = $3, mention_count = 0",
        )
        .bind(m.author_id.0)
        .bind(m.channel_id.0)
        .bind(id.0)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let mut msg = load_messages_by_ids(state, m.ephemeral_user.unwrap_or(m.author_id), &[id])
        .await?
        .pop()
        .ok_or_else(ApiError::internal)?;
    msg.nonce = m.nonce.clone();

    if let Some(u) = m.ephemeral_user {
        state
            .dispatch(Target::User(u), Event::MessageCreate(Box::new(msg.clone())))
            .await;
        return Ok(msg);
    }
    if m.guild_id.is_none() {
        // A new message re-opens a DM that recipients had closed.
        let reopened: Vec<uuid::Uuid> = sqlx::query_scalar(
            "UPDATE channel_recipients SET closed = FALSE WHERE channel_id = $1 AND closed RETURNING user_id",
        )
        .bind(m.channel_id.0)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        if !reopened.is_empty()
            && let Ok(Some(ch)) = db::load_channel(&state.db, m.channel_id).await
        {
            state
                .dispatch(
                    Target::Users(reopened.into_iter().map(UserId).collect()),
                    Event::ChannelCreate(ch),
                )
                .await;
        }
    }
    let target = channel_target(state, m.channel_id, m.guild_id).await;
    state
        .dispatch(target.clone(), Event::MessageCreate(Box::new(msg.clone())))
        .await;
    notify_mentions(state, &m, id).await;
    Ok(msg)
}

fn filename_is_spoiler(name: &str) -> bool {
    name.starts_with("SPOILER_")
}

/// Audience for events in a channel: VIEW_CHANNEL holders for guild channels
/// (members + moderators for private threads), recipients for private ones.
pub async fn channel_target(
    state: &AppState,
    channel: ChannelId,
    guild: Option<GuildId>,
) -> Target {
    match guild {
        Some(g) => {
            let private_thread = match state.perms.snapshot(g).await {
                Ok(s) => s
                    .channels
                    .get(&channel)
                    .is_some_and(|c| c.kind == ChannelKind::PrivateThread),
                Err(_) => false,
            };
            if private_thread {
                Target::Users(crate::api::threads::private_thread_audience(state, g, channel).await)
            } else {
                Target::GuildChannel {
                    guild: g,
                    channel,
                    perm: Permissions::VIEW_CHANNEL,
                }
            }
        }
        None => Target::Users(
            db::channel_recipient_ids(&state.db, channel)
                .await
                .unwrap_or_default(),
        ),
    }
}

/// Bump mention counters and send MENTION_CREATE to mentioned users who can see the channel.
async fn notify_mentions(state: &AppState, m: &NewMessage, id: MessageId) {
    let mut users: Vec<UserId> = m.mentions.clone();
    if let Some(g) = m.guild_id {
        if m.mention_everyone {
            users.extend(db::guild_member_ids(&state.db, g).await.unwrap_or_default());
        } else if !m.mention_roles.is_empty() {
            let ids: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT DISTINCT user_id FROM member_roles WHERE guild_id = $1 AND role_id = ANY($2)")
                .bind(g.0)
                .bind(m.mention_roles.iter().map(|r| r.0).collect::<Vec<_>>())
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
            users.extend(ids.into_iter().map(UserId));
        }
    } else {
        // In DMs every other recipient gets an unread mention badge.
        users.extend(
            db::channel_recipient_ids(&state.db, m.channel_id)
                .await
                .unwrap_or_default(),
        );
    }
    users.sort();
    users.dedup();
    users.retain(|u| *u != m.author_id);
    if m.flags.contains(MessageFlags::SILENT) || users.is_empty() {
        return;
    }
    let mut visible = Vec::with_capacity(users.len());
    for u in users {
        if state.perms.channel(u, m.channel_id).await.is_ok() {
            visible.push(u);
        }
    }
    let _ = sqlx::query(
        "INSERT INTO read_states (user_id, channel_id, mention_count) SELECT unnest($1::uuid[]), $2, 1
         ON CONFLICT (user_id, channel_id) DO UPDATE SET mention_count = read_states.mention_count + 1",
    )
    .bind(visible.iter().map(|u| u.0).collect::<Vec<_>>())
    .bind(m.channel_id.0)
    .execute(&state.db)
    .await;
    state
        .dispatch(
            Target::Users(visible),
            Event::MentionCreate {
                channel_id: m.channel_id,
                message_id: id,
                guild_id: m.guild_id,
            },
        )
        .await;
}

const MESSAGE_COLS: &str = "m.id, m.channel_id, m.guild_id, m.kind, m.content, m.enc_group_id, m.enc_epoch, m.enc_ciphertext,
    m.enc_sender_device, m.flags, m.edited_at, m.reply_to, m.forwarded_from, m.mentions, m.mention_roles, m.mention_everyone,
    m.embeds, m.sticker_ids, m.pinned_at, m.thread_id, m.webhook_id, m.webhook_name, m.webhook_avatar, m.interaction, m.poll";

/// Render messages by id for `viewer` (reactions `me`, poll `me_voted`).
/// Order: same as `ids`. Deleted / invisible-ephemeral messages are skipped.
pub async fn load_messages_by_ids(
    state: &AppState,
    viewer: UserId,
    ids: &[MessageId],
) -> ApiResult<Vec<Message>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let q = format!(
        "SELECT {MESSAGE_COLS}, {} FROM messages m JOIN users u ON u.id = m.author_id
         WHERE m.id = ANY($1) AND NOT m.deleted AND (m.ephemeral_user_id IS NULL OR m.ephemeral_user_id = $2)",
        db::user_cols("u", "u_")
    );
    let rows = sqlx::query(&q)
        .bind(ids.iter().map(|i| i.0).collect::<Vec<_>>())
        .bind(viewer.0)
        .fetch_all(&state.db)
        .await?;
    let mut by_id: HashMap<uuid::Uuid, Message> = HashMap::new();
    for row in &rows {
        let m = message_from_row(row)?;
        by_id.insert(m.id.0, m);
    }
    let found: Vec<uuid::Uuid> = by_id.keys().copied().collect();
    hydrate(state, viewer, &mut by_id, &found).await?;
    // referenced (reply) messages, one level deep
    let refs: Vec<MessageId> = by_id
        .values()
        .filter_map(|m| m.reply_to)
        .filter(|r| !by_id.contains_key(&r.0))
        .collect();
    let mut ref_map: HashMap<uuid::Uuid, Message> = HashMap::new();
    if !refs.is_empty() {
        let q = format!(
            "SELECT {MESSAGE_COLS}, {} FROM messages m JOIN users u ON u.id = m.author_id WHERE m.id = ANY($1) AND NOT m.deleted",
            db::user_cols("u", "u_")
        );
        for row in sqlx::query(&q)
            .bind(refs.iter().map(|i| i.0).collect::<Vec<_>>())
            .fetch_all(&state.db)
            .await?
        {
            let m = message_from_row(&row)?;
            ref_map.insert(m.id.0, m);
        }
        let ref_ids: Vec<uuid::Uuid> = ref_map.keys().copied().collect();
        hydrate(state, viewer, &mut ref_map, &ref_ids).await?;
    }
    let snapshot: HashMap<uuid::Uuid, Message> = by_id.clone();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(mut m) = by_id.remove(&id.0) {
            if let Some(r) = m.reply_to {
                m.referenced = ref_map
                    .get(&r.0)
                    .or_else(|| snapshot.get(&r.0))
                    .cloned()
                    .map(|mut x| {
                        x.referenced = None;
                        Box::new(x)
                    });
            }
            out.push(m);
        }
    }
    Ok(out)
}

fn message_from_row(row: &sqlx::postgres::PgRow) -> sqlx::Result<Message> {
    let mut author = db::user_from_row(row, "u_")?;
    let webhook_id: Option<uuid::Uuid> = row.try_get("webhook_id")?;
    if let Some(wid) = webhook_id {
        // Webhook messages render with the webhook's name/avatar as a bot author.
        author = User {
            id: UserId(wid),
            username: row
                .try_get::<Option<String>, _>("webhook_name")?
                .unwrap_or_else(|| "webhook".into()),
            display_name: None,
            avatar: db::asset(row.try_get("webhook_avatar")?, false),
            flags: UserFlags::BOT,
            avatar_decoration: None,
            name_style: Default::default(),
        };
    }
    let enc_ct: Option<Vec<u8>> = row.try_get("enc_ciphertext")?;
    let encrypted = match enc_ct {
        Some(ct) => Some(EncryptedPayload {
            group_id: crate::db_bytes(
                row.try_get::<Option<Vec<u8>>, _>("enc_group_id")?
                    .unwrap_or_default(),
            ),
            epoch: row.try_get::<Option<i64>, _>("enc_epoch")?.unwrap_or(0) as u64,
            ciphertext: crate::db_bytes(ct),
            sender_device: DeviceId(
                row.try_get::<Option<uuid::Uuid>, _>("enc_sender_device")?
                    .unwrap_or_default(),
            ),
        }),
        None => None,
    };
    let mentions: Vec<uuid::Uuid> = row.try_get("mentions")?;
    let mention_roles: Vec<uuid::Uuid> = row.try_get("mention_roles")?;
    let poll: Option<serde_json::Value> = row.try_get("poll")?;
    let kind: String = row.try_get("kind")?;
    Ok(Message {
        id: MessageId(row.try_get("id")?),
        channel_id: ChannelId(row.try_get("channel_id")?),
        guild_id: row
            .try_get::<Option<uuid::Uuid>, _>("guild_id")?
            .map(GuildId),
        author,
        kind: db::parse_enum(&kind),
        content: row.try_get("content")?,
        encrypted,
        flags: MessageFlags::from_bits_truncate(row.try_get::<i32, _>("flags")? as u32),
        edited_at: row.try_get("edited_at")?,
        reply_to: row
            .try_get::<Option<uuid::Uuid>, _>("reply_to")?
            .map(MessageId),
        referenced: None,
        mentions: mentions.into_iter().map(UserId).collect(),
        mention_roles: mention_roles.into_iter().map(RoleId).collect(),
        mention_everyone: row.try_get("mention_everyone")?,
        attachments: vec![],
        embeds: serde_json::from_value(row.try_get("embeds")?).unwrap_or_default(),
        reactions: vec![],
        stickers: {
            // filled by hydrate (ids parked in a temporary field via sticker_ids)
            let ids: Vec<uuid::Uuid> = row.try_get("sticker_ids")?;
            ids.into_iter()
                .map(|i| Sticker {
                    id: StickerId(i),
                    guild_id: GuildId::NIL,
                    name: String::new(),
                    description: String::new(),
                    tags: String::new(),
                    format: StickerFormat::Png,
                    key: String::new(),
                })
                .collect()
        },
        pinned: row
            .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("pinned_at")?
            .is_some(),
        thread_id: row
            .try_get::<Option<uuid::Uuid>, _>("thread_id")?
            .map(ChannelId),
        poll: poll.and_then(|p| poll_from_json(&p)),
        webhook_id: webhook_id.map(WebhookId),
        interaction: row
            .try_get::<Option<serde_json::Value>, _>("interaction")?
            .and_then(|v| serde_json::from_value(v).ok()),
        nonce: None,
    })
}

pub(crate) fn poll_from_json(v: &serde_json::Value) -> Option<Poll> {
    Some(Poll {
        question: v.get("question")?.as_str()?.to_string(),
        answers: v
            .get("answers")?
            .as_array()?
            .iter()
            .filter_map(|a| {
                Some(PollAnswer {
                    id: a.get("id")?.as_u64()? as u8,
                    text: a.get("text")?.as_str()?.to_string(),
                    emoji: a
                        .get("emoji")
                        .and_then(|e| serde_json::from_value(e.clone()).ok()),
                    votes: 0,
                    me_voted: false,
                })
            })
            .collect(),
        allow_multiselect: v.get("allow_multiselect")?.as_bool()?,
        expires_at: v
            .get("expires_at")
            .and_then(|e| serde_json::from_value(e.clone()).ok()),
        finalized: v
            .get("finalized")
            .and_then(|f| f.as_bool())
            .unwrap_or(false),
        total_votes: 0,
    })
}

/// Fill attachments, reactions, stickers and poll tallies.
async fn hydrate(
    state: &AppState,
    viewer: UserId,
    msgs: &mut HashMap<uuid::Uuid, Message>,
    ids: &[uuid::Uuid],
) -> ApiResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    // attachments
    let rows = sqlx::query(
        "SELECT id, message_id, filename, content_type, size, key, width, height, thumbnail_key, duration_secs, waveform, spoiler, description
         FROM attachments WHERE message_id = ANY($1) ORDER BY position",
    )
    .bind(ids)
    .fetch_all(&state.db)
    .await?;
    for r in rows {
        let mid: uuid::Uuid = r.try_get("message_id")?;
        if let Some(m) = msgs.get_mut(&mid) {
            m.attachments.push(Attachment {
                id: AttachmentId(r.try_get("id")?),
                filename: r.try_get("filename")?,
                content_type: r.try_get("content_type")?,
                size: r.try_get::<i64, _>("size")? as u64,
                key: r.try_get("key")?,
                width: r.try_get::<Option<i32>, _>("width")?.map(|v| v as u32),
                height: r.try_get::<Option<i32>, _>("height")?.map(|v| v as u32),
                thumbnail_key: r.try_get("thumbnail_key")?,
                duration_secs: r.try_get("duration_secs")?,
                waveform: r
                    .try_get::<Option<Vec<u8>>, _>("waveform")?
                    .map(crate::db_bytes),
                spoiler: r.try_get("spoiler")?,
                description: r.try_get("description")?,
            });
        }
    }
    // reactions (aggregated): message, key, emoji id, name, animated, burst, count, me
    type ReactionAgg = (
        uuid::Uuid,
        String,
        Option<uuid::Uuid>,
        String,
        bool,
        bool,
        i64,
        bool,
    );
    let rows: Vec<ReactionAgg> = sqlx::query_as(
        "SELECT message_id, emoji_key, emoji_id, emoji_name, bool_or(emoji_animated), burst, count(*), bool_or(user_id = $2)
         FROM reactions WHERE message_id = ANY($1)
         GROUP BY message_id, emoji_key, emoji_id, emoji_name, burst ORDER BY min(created_at)",
    )
    .bind(ids)
    .bind(viewer.0)
    .fetch_all(&state.db)
    .await?;
    for (mid, _key, eid, name, animated, burst, count, me) in rows {
        let Some(m) = msgs.get_mut(&mid) else {
            continue;
        };
        let emoji = match eid {
            Some(id) => ReactionEmoji::Custom {
                id: EmojiId(id),
                name,
                animated,
            },
            None => ReactionEmoji::Unicode { value: name },
        };
        let entry = match m.reactions.iter_mut().position(|r| r.emoji == emoji) {
            Some(i) => &mut m.reactions[i],
            None => {
                m.reactions.push(ReactionSummary {
                    emoji,
                    count: 0,
                    me: false,
                    burst_count: 0,
                    me_burst: false,
                });
                m.reactions.last_mut().ok_or_else(ApiError::internal)?
            }
        };
        if burst {
            entry.burst_count += count as u32;
            entry.me_burst |= me;
        } else {
            entry.count += count as u32;
            entry.me |= me;
        }
    }
    // stickers
    let sticker_ids: Vec<uuid::Uuid> = msgs
        .values()
        .flat_map(|m| m.stickers.iter().map(|s| s.id.0))
        .collect();
    if !sticker_ids.is_empty() {
        let rows = sqlx::query("SELECT id, guild_id, name, description, tags, format, key FROM stickers WHERE id = ANY($1)")
            .bind(&sticker_ids)
            .fetch_all(&state.db)
            .await?;
        let mut found: HashMap<uuid::Uuid, Sticker> = HashMap::new();
        for r in rows {
            let id: uuid::Uuid = r.try_get("id")?;
            found.insert(
                id,
                Sticker {
                    id: StickerId(id),
                    guild_id: GuildId(r.try_get("guild_id")?),
                    name: r.try_get("name")?,
                    description: r.try_get("description")?,
                    tags: r.try_get("tags")?,
                    format: db::parse_enum_or(
                        &r.try_get::<String, _>("format")?,
                        StickerFormat::Png,
                    ),
                    key: r.try_get("key")?,
                },
            );
        }
        for m in msgs.values_mut() {
            m.stickers = m
                .stickers
                .iter()
                .filter_map(|s| found.get(&s.id.0).cloned())
                .collect();
        }
    }
    // polls
    let poll_ids: Vec<uuid::Uuid> = msgs
        .values()
        .filter(|m| m.poll.is_some())
        .map(|m| m.id.0)
        .collect();
    if !poll_ids.is_empty() {
        let rows: Vec<(uuid::Uuid, i16, i64, bool)> = sqlx::query_as(
            "SELECT message_id, answer_id, count(*), bool_or(user_id = $2) FROM poll_votes WHERE message_id = ANY($1) GROUP BY message_id, answer_id",
        )
        .bind(&poll_ids)
        .bind(viewer.0)
        .fetch_all(&state.db)
        .await?;
        let voters: Vec<(uuid::Uuid, i64)> = sqlx::query_as(
            "SELECT message_id, count(DISTINCT user_id) FROM poll_votes WHERE message_id = ANY($1) GROUP BY message_id",
        )
        .bind(&poll_ids)
        .fetch_all(&state.db)
        .await?;
        for (mid, aid, n, me) in rows {
            if let Some(p) = msgs.get_mut(&mid).and_then(|m| m.poll.as_mut())
                && let Some(a) = p.answers.iter_mut().find(|a| a.id as i16 == aid)
            {
                a.votes = n as u32;
                a.me_voted = me;
            }
        }
        for (mid, n) in voters {
            if let Some(p) = msgs.get_mut(&mid).and_then(|m| m.poll.as_mut()) {
                p.total_votes = n as u32;
            }
        }
    }
    Ok(())
}

/// Load one message (must be in `channel`, visible to `viewer`).
pub async fn load_message(
    state: &AppState,
    viewer: UserId,
    channel: ChannelId,
    id: MessageId,
) -> ApiResult<Message> {
    load_messages_by_ids(state, viewer, &[id])
        .await?
        .pop()
        .filter(|m| m.channel_id == channel)
        .ok_or_else(|| ApiError::not_found("message"))
}

/// Page through a channel's history. Returns newest-first.
pub async fn query_messages(
    state: &AppState,
    viewer: UserId,
    channel: ChannelId,
    q: &MessagesQuery,
) -> ApiResult<Vec<Message>> {
    let limit = q
        .limit
        .unwrap_or(limits::MESSAGE_PAGE_DEFAULT)
        .clamp(1, limits::MESSAGE_PAGE_MAX) as i64;
    let base = "SELECT id FROM messages WHERE channel_id = $1 AND NOT deleted AND (ephemeral_user_id IS NULL OR ephemeral_user_id = $2)";
    let ids: Vec<uuid::Uuid> = if let Some(around) = q.around {
        let half = (limit / 2).max(1);
        let mut before: Vec<uuid::Uuid> =
            sqlx::query_scalar(&format!("{base} AND id <= $3 ORDER BY id DESC LIMIT $4"))
                .bind(channel.0)
                .bind(viewer.0)
                .bind(around.0)
                .bind(half + 1)
                .fetch_all(&state.db)
                .await?;
        let mut after: Vec<uuid::Uuid> =
            sqlx::query_scalar(&format!("{base} AND id > $3 ORDER BY id ASC LIMIT $4"))
                .bind(channel.0)
                .bind(viewer.0)
                .bind(around.0)
                .bind(half)
                .fetch_all(&state.db)
                .await?;
        after.reverse();
        after.append(&mut before);
        after
    } else if let Some(after) = q.after {
        let mut v: Vec<uuid::Uuid> =
            sqlx::query_scalar(&format!("{base} AND id > $3 ORDER BY id ASC LIMIT $4"))
                .bind(channel.0)
                .bind(viewer.0)
                .bind(after.0)
                .bind(limit)
                .fetch_all(&state.db)
                .await?;
        v.reverse();
        v
    } else {
        let before = q.before.map(|b| b.0).unwrap_or(uuid::Uuid::max());
        sqlx::query_scalar(&format!("{base} AND id < $3 ORDER BY id DESC LIMIT $4"))
            .bind(channel.0)
            .bind(viewer.0)
            .bind(before)
            .bind(limit)
            .fetch_all(&state.db)
            .await?
    };
    let ids: Vec<MessageId> = ids.into_iter().map(MessageId).collect();
    load_messages_by_ids(state, viewer, &ids).await
}

async fn list_messages(
    State(state): State<AppState>,
    auth: Auth,
    Path(channel): Path<ChannelId>,
    Query(q): Query<MessagesQuery>,
) -> ApiResult<axum::Json<Vec<Message>>> {
    let access = state.perms.channel(auth.user_id, channel).await?;
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    Ok(axum::Json(
        query_messages(&state, auth.user_id, channel, &q).await?,
    ))
}

/// Extract `<@uuid>`, `<@&uuid>` and `@everyone`/`@here` from content (via
/// the markdown AST).
pub fn parse_mentions(content: &str) -> (Vec<UserId>, Vec<RoleId>, bool) {
    // Parsed as markdown so mentions inside code or escaped ones don't ping.
    let doc = miackalvin_markdown::parse(content, &miackalvin_markdown::Options::default());
    let (users, roles, _channels, everyone) = doc.mentions();
    (users, roles, everyone)
}

/// Full validation + permission pipeline for user-sent messages; used by the
/// REST handler (and forum post creation).
pub async fn send_user_message(
    state: &AppState,
    auth: &Auth,
    access: &ChannelAccess,
    req: CreateMessageRequest,
) -> ApiResult<Message> {
    let user = auth.user_id;
    state
        .ratelimit
        .enforce(&format!("msg:{user}"), quotas::MESSAGE)?;
    let send_perm = if access.kind.is_thread() {
        Permissions::SEND_MESSAGES_IN_THREADS
    } else {
        Permissions::SEND_MESSAGES
    };
    access.require(send_perm)?;
    if access.locked && !access.has(Permissions::MANAGE_THREADS) {
        return Err(ApiError::forbidden("this thread is locked"));
    }
    if !access.kind.is_text() {
        return Err(ApiError::bad_request(
            "cannot send messages in this channel type",
        ));
    }
    // slow mode
    if access.slowmode_secs > 0
        && !access.has(Permissions::MANAGE_MESSAGES)
        && !access.has(Permissions::MANAGE_CHANNELS)
    {
        let last_id: Option<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM messages WHERE channel_id = $1 AND author_id = $2 ORDER BY id DESC LIMIT 1")
            .bind(access.channel_id.0)
            .bind(user.0)
            .fetch_optional(&state.db)
            .await?;
        let last = last_id.map(miackalvin_proto::ids_time::timestamp_of);
        if let Some(last) = last {
            let wait = access.slowmode_secs as i64 - (chrono::Utc::now() - last).num_seconds();
            if wait > 0 {
                return Err(ApiError::new(ErrorCode::SlowMode, "slow mode is enabled")
                    .with_retry_after(wait as f64));
            }
        }
    }
    let mut v = Validator::new();
    v.check(
        "content",
        validate::content_text(&req.content, limits::MESSAGE_CONTENT_MAX),
    );
    if req.attachments.len() > limits::MAX_ATTACHMENTS_PER_MESSAGE {
        v.fail("attachments", "too many attachments");
    }
    if !req.embeds.is_empty() && !auth.is_bot() {
        v.fail("embeds", "only bots and webhooks may send rich embeds");
    }
    if req.embeds.len() > limits::MAX_EMBEDS_PER_MESSAGE {
        v.fail("embeds", "too many embeds");
    }
    if access.e2ee {
        if req.encrypted.is_none()
            || !req.content.is_empty()
            || req.poll.is_some()
            || !req.sticker_ids.is_empty()
            || req.forward.is_some()
        {
            v.fail(
                "encrypted",
                "this channel is end-to-end encrypted: send an encrypted payload only",
            );
        }
        if let Some(e) = &req.encrypted {
            if e.ciphertext.len() > limits::E2EE_CIPHERTEXT_MAX {
                v.fail("encrypted", "ciphertext too large");
            }
            if Some(e.sender_device) != auth.device_id {
                v.fail(
                    "encrypted",
                    "sender_device must be this session's registered device",
                );
            }
        }
    } else if req.encrypted.is_some() {
        v.fail("encrypted", "this channel is not end-to-end encrypted");
    }
    let has_body = !req.content.trim().is_empty()
        || req.encrypted.is_some()
        || !req.attachments.is_empty()
        || !req.sticker_ids.is_empty()
        || req.poll.is_some()
        || req.forward.is_some()
        || !req.embeds.is_empty();
    if !has_body {
        v.fail("content", "message is empty");
    }
    if let Some(p) = &req.poll {
        if !access.has(Permissions::SEND_POLLS) {
            v.fail("poll", "missing SEND_POLLS");
        }
        v.check(
            "poll.question",
            validate::display_text(&p.question, 1, limits::POLL_QUESTION_MAX),
        );
        if p.answers.is_empty() || p.answers.len() > limits::POLL_ANSWERS_MAX {
            v.fail("poll.answers", "1-10 answers required");
        }
        for a in &p.answers {
            if validate::display_text(&a.text, 1, limits::POLL_ANSWER_MAX).is_err() {
                v.fail("poll.answers", "answers must be 1-55 characters");
            }
        }
        if p.duration_hours == 0 || p.duration_hours > limits::POLL_DURATION_MAX_HOURS {
            v.fail("poll.duration_hours", "1-768 hours");
        }
    }
    v.finish()?;

    // mentions
    let (mut mentions, mention_roles, mention_everyone) = if access.e2ee {
        (vec![], vec![], false)
    } else {
        resolve_mentions(state, access, &req.content).await?
    };

    // reply
    let mut kind = MessageKind::Default;
    if let Some(reply) = req.reply_to {
        let target = load_message(state, user, access.channel_id, reply)
            .await
            .map_err(|_| ApiError::field("reply_to", "unknown message"))?;
        kind = MessageKind::Reply;
        if req.mention_reply.unwrap_or(true)
            && target.author.id != user
            && target.webhook_id.is_none()
            && !mentions.contains(&target.author.id)
        {
            mentions.push(target.author.id);
        }
    }

    // forward
    let forwarded_from = match &req.forward {
        Some(f) => {
            let src_access = state
                .perms
                .channel(user, f.channel_id)
                .await
                .map_err(|_| ApiError::field("forward", "unknown message"))?;
            src_access.require(Permissions::READ_MESSAGE_HISTORY)?;
            if src_access.e2ee {
                return Err(ApiError::field(
                    "forward",
                    "encrypted messages cannot be forwarded by the server",
                ));
            }
            let src = load_message(state, user, f.channel_id, f.message_id).await?;
            Some(serde_json::json!({
                "channel_id": f.channel_id, "message_id": f.message_id,
                "content": src.content, "author": src.author, "attachments": src.attachments, "embeds": src.embeds,
            }))
        }
        None => None,
    };

    // attachments
    let mut attachments = vec![];
    if !req.attachments.is_empty() {
        access.require(Permissions::ATTACH_FILES)?;
        let kinds: &[UploadKind] = if access.e2ee {
            &[UploadKind::EncryptedAttachment]
        } else {
            &[UploadKind::Attachment, UploadKind::VoiceMessage]
        };
        let mut tx = state.db.begin().await?;
        for a in &req.attachments {
            let row = crate::media::claim_upload(&mut *tx, user, a.upload_id, kinds).await?;
            if row.kind == "voice_message" {
                access.require(Permissions::SEND_VOICE_MESSAGES)?;
            }
            attachments.push((row, a.clone()));
        }
        tx.commit().await?;
    }
    let mut flags = req.flags
        & (MessageFlags::SUPPRESS_EMBEDS | MessageFlags::SUPPRESS_NOTIFY | MessageFlags::SILENT);
    if attachments.iter().any(|(r, _)| r.kind == "voice_message") {
        flags |= MessageFlags::VOICE_MESSAGE;
    }
    if forwarded_from.is_some() {
        flags |= MessageFlags::FORWARDED;
    }

    // stickers
    if !req.sticker_ids.is_empty() {
        if req.sticker_ids.len() > 3 {
            return Err(ApiError::field("sticker_ids", "at most 3 stickers"));
        }
        let rows: Vec<(uuid::Uuid, uuid::Uuid)> =
            sqlx::query_as("SELECT id, guild_id FROM stickers WHERE id = ANY($1)")
                .bind(req.sticker_ids.iter().map(|s| s.0).collect::<Vec<_>>())
                .fetch_all(&state.db)
                .await?;
        if rows.len() != req.sticker_ids.len() {
            return Err(ApiError::field("sticker_ids", "unknown sticker"));
        }
        for (_, g) in &rows {
            let external = access.guild_id.map(|ag| ag.0) != Some(*g);
            if external {
                if !access.has(Permissions::USE_EXTERNAL_STICKERS) {
                    return Err(ApiError::missing(Permissions::USE_EXTERNAL_STICKERS));
                }
                if state.perms.member(GuildId(*g), user).await?.is_none() {
                    return Err(ApiError::field(
                        "sticker_ids",
                        "you must be a member of the sticker's server",
                    ));
                }
            }
        }
    }

    if !access.e2ee {
        crate::api::automod::check_message(state, access, user, &req.content).await?;
    }
    if access.kind == ChannelKind::PrivateThread && !mentions.is_empty() {
        // Mentioning someone in a private thread adds them to it.
        crate::api::threads::add_mentioned_members(state, access, &mentions).await?;
    }

    insert_message(
        state,
        NewMessage {
            channel_id: access.channel_id,
            guild_id: access.guild_id,
            author_id: user,
            kind,
            content: req.content,
            encrypted: req.encrypted,
            flags,
            embeds: req.embeds,
            reply_to: req.reply_to,
            mentions,
            mention_roles,
            mention_everyone,
            attachments,
            sticker_ids: req.sticker_ids,
            poll: req.poll,
            forwarded_from,
            webhook: None,
            interaction: None,
            ephemeral_user: None,
            nonce: req.nonce.map(|n| n.chars().take(64).collect()),
        },
    )
    .await
}

async fn create_message(
    State(state): State<AppState>,
    auth: Auth,
    Path(channel): Path<ChannelId>,
    Json(req): Json<CreateMessageRequest>,
) -> ApiResult<axum::Json<Message>> {
    let access = state.perms.channel(auth.user_id, channel).await?;
    if access.archived {
        // Sending in an archived thread unarchives it (if allowed).
        if access.locked {
            return Err(ApiError::forbidden("this thread is locked"));
        }
        sqlx::query("UPDATE channels SET archived = FALSE, archived_at = NULL WHERE id = $1")
            .bind(channel.0)
            .execute(&state.db)
            .await?;
        state.perms.invalidate_channel(channel);
    }
    Ok(axum::Json(
        send_user_message(&state, &auth, &access, req).await?,
    ))
}

/// Parse mentions from plaintext content and apply permission rules:
/// `@everyone` needs MENTION_EVERYONE, non-mentionable roles need
/// MENTION_EVERYONE, role mentions only exist in guilds.
pub async fn resolve_mentions(
    state: &AppState,
    access: &ChannelAccess,
    content: &str,
) -> ApiResult<(Vec<UserId>, Vec<RoleId>, bool)> {
    let (mut mentions, mut mention_roles, everyone_req) = parse_mentions(content);
    mentions.truncate(limits::MAX_MENTIONS_PER_MESSAGE);
    mention_roles.truncate(limits::MAX_MENTIONS_PER_MESSAGE);
    let mention_everyone = everyone_req && access.has(Permissions::MENTION_EVERYONE);
    if let Some(g) = access.guild_id {
        if !mention_roles.is_empty() {
            let allowed: Vec<uuid::Uuid> = sqlx::query_scalar(
                "SELECT id FROM roles WHERE guild_id = $1 AND id = ANY($2) AND (mentionable OR $3)",
            )
            .bind(g.0)
            .bind(mention_roles.iter().map(|r| r.0).collect::<Vec<_>>())
            .bind(access.has(Permissions::MENTION_EVERYONE))
            .fetch_all(&state.db)
            .await?;
            mention_roles.retain(|r| allowed.contains(&r.0));
        }
    } else {
        mention_roles.clear();
    }
    Ok((mentions, mention_roles, mention_everyone))
}

/// Raw (unrendered) facts about a message used for authorization decisions.
#[derive(Clone, Debug)]
pub struct MessageMeta {
    pub id: MessageId,
    /// The real author row (for webhook messages: the webhook's creator).
    pub author_id: UserId,
    pub webhook_id: Option<WebhookId>,
    pub kind: MessageKind,
    pub flags: MessageFlags,
    pub pinned: bool,
    pub thread_id: Option<ChannelId>,
    pub reply_to: Option<MessageId>,
    pub mentions: Vec<UserId>,
    pub has_extras: bool,
    pub has_poll: bool,
}

/// Look up a live message in `channel` visible to `viewer` (ephemeral messages
/// of other users are invisible). `not_found` otherwise.
pub async fn message_meta(
    state: &AppState,
    viewer: UserId,
    channel: ChannelId,
    id: MessageId,
) -> ApiResult<MessageMeta> {
    let row = sqlx::query(
        "SELECT m.author_id, m.webhook_id, m.kind, m.flags, m.pinned_at IS NOT NULL AS pinned, m.thread_id,
                m.reply_to, m.mentions, m.poll IS NOT NULL AS has_poll,
                (cardinality(m.sticker_ids) > 0 OR jsonb_array_length(m.embeds) > 0 OR m.poll IS NOT NULL
                 OR m.forwarded_from IS NOT NULL
                 OR EXISTS(SELECT 1 FROM attachments a WHERE a.message_id = m.id)) AS has_extras
         FROM messages m
         WHERE m.id = $1 AND m.channel_id = $2 AND NOT m.deleted
           AND (m.ephemeral_user_id IS NULL OR m.ephemeral_user_id = $3)",
    )
    .bind(id.0)
    .bind(channel.0)
    .bind(viewer.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("message"))?;
    let mentions: Vec<uuid::Uuid> = row.try_get("mentions")?;
    Ok(MessageMeta {
        id,
        author_id: UserId(row.try_get("author_id")?),
        webhook_id: row
            .try_get::<Option<uuid::Uuid>, _>("webhook_id")?
            .map(WebhookId),
        kind: db::parse_enum(&row.try_get::<String, _>("kind")?),
        flags: MessageFlags::from_bits_truncate(row.try_get::<i32, _>("flags")? as u32),
        pinned: row.try_get("pinned")?,
        thread_id: row
            .try_get::<Option<uuid::Uuid>, _>("thread_id")?
            .map(ChannelId),
        reply_to: row
            .try_get::<Option<uuid::Uuid>, _>("reply_to")?
            .map(MessageId),
        mentions: mentions.into_iter().map(UserId).collect(),
        has_extras: row.try_get("has_extras")?,
        has_poll: row.try_get("has_poll")?,
    })
}

impl MessageMeta {
    /// Authored by this user directly (not through one of their webhooks).
    pub fn authored_by(&self, user: UserId) -> bool {
        self.author_id == user && self.webhook_id.is_none()
    }
}

async fn get_message(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<axum::Json<Message>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    Ok(axum::Json(load_message(&state, auth.user_id, c, m).await?))
}

async fn edit_message(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
    Json(req): Json<EditMessageRequest>,
) -> ApiResult<axum::Json<Message>> {
    let user = auth.user_id;
    let access = state.perms.channel(user, c).await?;
    let meta = message_meta(&state, user, c, m).await?;
    let is_author = meta.authored_by(user);
    let edits_body = req.content.is_some() || req.encrypted.is_some();
    if edits_body && !is_author {
        return Err(ApiError::forbidden("you can only edit your own messages"));
    }
    if req.flags.is_some() && !is_author {
        access.require(Permissions::MANAGE_MESSAGES)?;
    }
    if !edits_body && req.flags.is_none() {
        return Ok(axum::Json(load_message(&state, user, c, m).await?));
    }
    if edits_body && !matches!(meta.kind, MessageKind::Default | MessageKind::Reply) {
        return Err(ApiError::bad_request("system messages cannot be edited"));
    }
    if access.locked && !access.has(Permissions::MANAGE_THREADS) {
        return Err(ApiError::forbidden("this thread is locked"));
    }
    state
        .ratelimit
        .enforce(&format!("msg-edit:{user}"), quotas::MESSAGE)?;

    let mut v = Validator::new();
    if access.e2ee {
        if req.content.as_deref().is_some_and(|c| !c.is_empty()) {
            v.fail(
                "content",
                "this channel is end-to-end encrypted: send an encrypted payload only",
            );
        }
        if let Some(e) = &req.encrypted {
            if e.ciphertext.len() > limits::E2EE_CIPHERTEXT_MAX {
                v.fail("encrypted", "ciphertext too large");
            }
            if Some(e.sender_device) != auth.device_id {
                v.fail(
                    "encrypted",
                    "sender_device must be this session's registered device",
                );
            }
        } else if req.content.is_some() {
            v.fail("encrypted", "an encrypted payload is required");
        }
    } else {
        if req.encrypted.is_some() {
            v.fail("encrypted", "this channel is not end-to-end encrypted");
        }
        if let Some(c) = &req.content {
            v.check(
                "content",
                validate::content_text(c, limits::MESSAGE_CONTENT_MAX),
            );
            if c.trim().is_empty() && !meta.has_extras {
                v.fail("content", "message is empty");
            }
        }
    }
    v.finish()?;

    let mut tx = state.db.begin().await?;
    if let Some(content) = req.content.as_ref().filter(|_| !access.e2ee) {
        crate::api::automod::check_message(&state, &access, user, content).await?;
        let (mut mentions, roles, everyone) = resolve_mentions(&state, &access, content).await?;
        // Keep the reply ping if the original message had it.
        if let Some(reply) = meta.reply_to {
            let reply_author: Option<uuid::Uuid> =
                sqlx::query_scalar("SELECT author_id FROM messages WHERE id = $1")
                    .bind(reply.0)
                    .fetch_optional(&state.db)
                    .await?;
            if let Some(a) = reply_author.map(UserId)
                && meta.mentions.contains(&a)
                && !mentions.contains(&a)
            {
                mentions.push(a);
            }
        }
        sqlx::query(
            "UPDATE messages SET content = $2, mentions = $3, mention_roles = $4, mention_everyone = $5, edited_at = now()
             WHERE id = $1",
        )
        .bind(m.0)
        .bind(content)
        .bind(mentions.iter().map(|u| u.0).collect::<Vec<_>>())
        .bind(roles.iter().map(|r| r.0).collect::<Vec<_>>())
        .bind(everyone)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(e) = req.encrypted.as_ref().filter(|_| access.e2ee) {
        sqlx::query(
            "UPDATE messages SET enc_group_id = $2, enc_epoch = $3, enc_ciphertext = $4, enc_sender_device = $5, edited_at = now()
             WHERE id = $1",
        )
        .bind(m.0)
        .bind(e.group_id.0.clone())
        .bind(e.epoch as i64)
        .bind(e.ciphertext.0.clone())
        .bind(e.sender_device.0)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(f) = req.flags {
        let toggle = MessageFlags::SUPPRESS_EMBEDS;
        let flags = (meta.flags - toggle) | (f & toggle);
        sqlx::query("UPDATE messages SET flags = $2 WHERE id = $1")
            .bind(m.0)
            .bind(flags.bits() as i32)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let msg = load_message(&state, user, c, m).await?;
    let target = channel_target(&state, c, access.guild_id).await;
    state
        .dispatch(target, Event::MessageUpdate(Box::new(msg.clone())))
        .await;
    Ok(axum::Json(msg))
}

async fn delete_message(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<StatusCode> {
    let user = auth.user_id;
    let access = state.perms.channel(user, c).await?;
    let meta = message_meta(&state, user, c, m).await?;
    let is_author = meta.authored_by(user);
    if !is_author {
        if access.guild_id.is_none() {
            return Err(ApiError::forbidden(
                "you can only delete your own messages here",
            ));
        }
        access.require(Permissions::MANAGE_MESSAGES)?;
    }
    let mut tx = state.db.begin().await?;
    let n = sqlx::query(
        "UPDATE messages SET deleted = TRUE, pinned_at = NULL WHERE id = $1 AND NOT deleted",
    )
    .bind(m.0)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found("message"));
    }
    if let (Some(g), false) = (access.guild_id, is_author) {
        db::audit(
            &mut *tx,
            g,
            Some(user),
            AuditAction::MessageDelete,
            Some(meta.author_id.to_string()),
            serde_json::json!({ "channel_id": c, "message_id": m }),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    let target = channel_target(&state, c, access.guild_id).await;
    state
        .dispatch(
            target.clone(),
            Event::MessageDelete {
                channel_id: c,
                message_id: m,
            },
        )
        .await;
    if meta.pinned {
        let last = last_pin_at(&state, c).await?;
        state
            .dispatch(
                target,
                Event::ChannelPinsUpdate {
                    channel_id: c,
                    last_pin_at: last,
                },
            )
            .await;
    }
    Ok(no_content())
}

async fn bulk_delete(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
    Json(req): Json<BulkDeleteRequest>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    let guild = access
        .guild_id
        .ok_or_else(|| ApiError::bad_request("bulk delete is only available in guilds"))?;
    access.require(Permissions::MANAGE_MESSAGES)?;
    let mut ids = req.message_ids.clone();
    ids.sort();
    ids.dedup();
    let mut v = Validator::new();
    if !(2..=100).contains(&ids.len()) {
        v.fail("message_ids", "between 2 and 100 messages");
    }
    let cutoff = crate::util::now() - chrono::Duration::days(14);
    if ids
        .iter()
        .any(|id| miackalvin_proto::ids_time::timestamp_of(id.0) < cutoff)
    {
        v.fail(
            "message_ids",
            "messages older than 14 days cannot be bulk deleted",
        );
    }
    v.finish()?;
    let mut tx = state.db.begin().await?;
    let deleted: Vec<uuid::Uuid> = sqlx::query_scalar(
        "UPDATE messages SET deleted = TRUE, pinned_at = NULL
         WHERE channel_id = $1 AND id = ANY($2) AND NOT deleted RETURNING id",
    )
    .bind(c.0)
    .bind(ids.iter().map(|i| i.0).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        guild,
        Some(auth.user_id),
        AuditAction::MessageBulkDelete,
        Some(c.to_string()),
        serde_json::json!({ "count": deleted.len() }),
        None,
    )
    .await?;
    tx.commit().await?;
    if !deleted.is_empty() {
        let target = channel_target(&state, c, Some(guild)).await;
        state
            .dispatch(
                target,
                Event::MessageDeleteBulk {
                    channel_id: c,
                    message_ids: deleted.into_iter().map(MessageId).collect(),
                },
            )
            .await;
    }
    Ok(no_content())
}

async fn last_pin_at(state: &AppState, c: ChannelId) -> ApiResult<Option<Timestamp>> {
    Ok(sqlx::query_scalar(
        "SELECT max(pinned_at) FROM messages WHERE channel_id = $1 AND NOT deleted",
    )
    .bind(c.0)
    .fetch_one(&state.db)
    .await?)
}

async fn list_pins(
    State(state): State<AppState>,
    auth: Auth,
    Path(c): Path<ChannelId>,
) -> ApiResult<axum::Json<Vec<Message>>> {
    let access = state.perms.channel(auth.user_id, c).await?;
    access.require(Permissions::READ_MESSAGE_HISTORY)?;
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM messages WHERE channel_id = $1 AND pinned_at IS NOT NULL AND NOT deleted
         ORDER BY pinned_at DESC LIMIT $2",
    )
    .bind(c.0)
    .bind(limits::MAX_PINS_PER_CHANNEL as i64)
    .fetch_all(&state.db)
    .await?;
    let ids: Vec<MessageId> = ids.into_iter().map(MessageId).collect();
    Ok(axum::Json(
        load_messages_by_ids(&state, auth.user_id, &ids).await?,
    ))
}

fn require_pin(access: &ChannelAccess) -> ApiResult<()> {
    if access.has(Permissions::PIN_MESSAGES) || access.has(Permissions::MANAGE_MESSAGES) {
        Ok(())
    } else {
        Err(ApiError::missing(Permissions::PIN_MESSAGES))
    }
}

async fn pin_message(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    require_pin(&access)?;
    let meta = message_meta(&state, auth.user_id, c, m).await?;
    if meta.pinned {
        return Ok(no_content());
    }
    state
        .ratelimit
        .enforce(&format!("pin:{}", auth.user_id), quotas::GENERAL_WRITE)?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM messages WHERE channel_id = $1 AND pinned_at IS NOT NULL AND NOT deleted",
    )
    .bind(c.0)
    .fetch_one(&state.db)
    .await?;
    if count as usize >= limits::MAX_PINS_PER_CHANNEL {
        return Err(ApiError::field(
            "message_id",
            "this channel has reached the maximum number of pins",
        ));
    }
    let mut tx = state.db.begin().await?;
    let pinned_at: Option<Timestamp> = sqlx::query_scalar(
        "UPDATE messages SET pinned_at = now() WHERE id = $1 AND pinned_at IS NULL AND NOT deleted RETURNING pinned_at",
    )
    .bind(m.0)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(g) = access.guild_id {
        db::audit(
            &mut *tx,
            g,
            Some(auth.user_id),
            AuditAction::MessagePin,
            Some(meta.author_id.to_string()),
            serde_json::json!({ "channel_id": c, "message_id": m }),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    let Some(pinned_at) = pinned_at else {
        return Ok(no_content());
    };
    let target = channel_target(&state, c, access.guild_id).await;
    state
        .dispatch(
            target.clone(),
            Event::ChannelPinsUpdate {
                channel_id: c,
                last_pin_at: Some(pinned_at),
            },
        )
        .await;
    if let Ok(msg) = load_message(&state, auth.user_id, c, m).await {
        state
            .dispatch(target, Event::MessageUpdate(Box::new(msg)))
            .await;
    }
    insert_message(
        &state,
        NewMessage {
            channel_id: c,
            guild_id: access.guild_id,
            author_id: auth.user_id,
            kind: MessageKind::ChannelPinned,
            reply_to: Some(m),
            flags: MessageFlags::SILENT,
            ..Default::default()
        },
    )
    .await?;
    Ok(no_content())
}

async fn unpin_message(
    State(state): State<AppState>,
    auth: Auth,
    Path((c, m)): Path<(ChannelId, MessageId)>,
) -> ApiResult<StatusCode> {
    let access = state.perms.channel(auth.user_id, c).await?;
    require_pin(&access)?;
    let meta = message_meta(&state, auth.user_id, c, m).await?;
    let mut tx = state.db.begin().await?;
    let n =
        sqlx::query("UPDATE messages SET pinned_at = NULL WHERE id = $1 AND pinned_at IS NOT NULL")
            .bind(m.0)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if n == 0 {
        return Ok(no_content());
    }
    if let Some(g) = access.guild_id {
        db::audit(
            &mut *tx,
            g,
            Some(auth.user_id),
            AuditAction::MessageUnpin,
            Some(meta.author_id.to_string()),
            serde_json::json!({ "channel_id": c, "message_id": m }),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    let target = channel_target(&state, c, access.guild_id).await;
    let last = last_pin_at(&state, c).await?;
    state
        .dispatch(
            target.clone(),
            Event::ChannelPinsUpdate {
                channel_id: c,
                last_pin_at: last,
            },
        )
        .await;
    if let Ok(msg) = load_message(&state, auth.user_id, c, m).await {
        state
            .dispatch(target, Event::MessageUpdate(Box::new(msg)))
            .await;
    }
    Ok(no_content())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_from_markdown() {
        let u = UserId::new();
        let r = RoleId::new();
        let (users, roles, everyone) =
            parse_mentions(&format!("hi <@{u}> **<@&{r}>** <@{u}> and @here"));
        assert_eq!(users, vec![u]);
        assert_eq!(roles, vec![r]);
        assert!(everyone);
        // Code spans, code blocks and escapes never ping.
        let (users, roles, everyone) =
            parse_mentions(&format!("`<@{u}>` \\@everyone\n```\n<@&{r}> @here\n```"));
        assert!(users.is_empty() && roles.is_empty() && !everyone);
        assert!(!parse_mentions("mail me@here.com").2);
    }
}
