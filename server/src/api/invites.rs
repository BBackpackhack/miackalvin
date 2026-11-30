//! Guild invites. (Foundation implements create/get/join; core extends.)

use super::{Json, Path};
use crate::auth::{Auth, MaybeAuth};
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::routing::{get, post};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use sqlx::Row;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::CHANNEL_INVITES, post(create_invite))
        .route(r::GUILD_INVITES, get(list_invites))
        .route(r::INVITE, get(get_invite).post(join).delete(delete_invite))
}

/// GET guild invites (MANAGE_GUILD). Expired / used-up invites are omitted.
async fn list_invites(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Invite>>> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_GUILD)
        .await?;
    let codes: Vec<String> = sqlx::query_scalar(
        "SELECT code FROM invites WHERE guild_id = $1
           AND (expires_at IS NULL OR expires_at > now()) AND (max_uses IS NULL OR uses < max_uses)
         ORDER BY created_at DESC LIMIT 1000",
    )
    .bind(g.0)
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::with_capacity(codes.len());
    for code in codes {
        if let Some(inv) = load_invite(&state, &code).await? {
            out.push(inv);
        }
    }
    Ok(axum::Json(out))
}

/// DELETE an invite: its creator, or MANAGE_GUILD / MANAGE_CHANNELS holders.
async fn delete_invite(
    State(state): State<AppState>,
    auth: Auth,
    Path(code): Path<String>,
) -> ApiResult<axum::http::StatusCode> {
    let row: Option<(uuid::Uuid, Option<uuid::Uuid>, Option<uuid::Uuid>)> =
        sqlx::query_as("SELECT guild_id, channel_id, inviter_id FROM invites WHERE code = $1")
            .bind(&code)
            .fetch_optional(&state.db)
            .await?;
    let (g, channel, inviter) = row.ok_or_else(|| ApiError::not_found("invite"))?;
    let g = GuildId(g);
    let access = state
        .perms
        .guild(auth.user_id, g)
        .await
        .map_err(|_| ApiError::not_found("invite"))?;
    let own = inviter == Some(auth.user_id.0);
    let manage_channel = match channel {
        Some(c) => state
            .perms
            .channel(auth.user_id, ChannelId(c))
            .await
            .is_ok_and(|a| a.has(Permissions::MANAGE_CHANNELS)),
        None => false,
    };
    if !own && !manage_channel {
        access.require(Permissions::MANAGE_GUILD)?;
    }
    sqlx::query("DELETE FROM invites WHERE code = $1")
        .bind(&code)
        .execute(&state.db)
        .await?;
    db::audit(
        &state.db,
        g,
        Some(auth.user_id),
        AuditAction::InviteDelete,
        Some(code.clone()),
        serde_json::json!({}),
        None,
    )
    .await?;
    state
        .dispatch(
            Target::GuildPerm {
                guild: g,
                perm: Permissions::MANAGE_GUILD,
            },
            Event::InviteDelete { guild_id: g, code },
        )
        .await;
    Ok(super::no_content())
}

async fn create_invite(
    State(state): State<AppState>,
    auth: Auth,
    Path(channel): Path<ChannelId>,
    Json(req): Json<CreateInviteRequest>,
) -> ApiResult<axum::Json<Invite>> {
    let access = state
        .perms
        .require_channel(auth.user_id, channel, Permissions::CREATE_INVITE)
        .await?;
    let guild = access
        .guild_id
        .ok_or_else(|| ApiError::bad_request("cannot create invites for private channels"))?;
    state.ratelimit.enforce(
        &format!("invite-create:{}", auth.user_id),
        crate::ratelimit::Quota::new(20, 600),
    )?;
    let max_age = req.max_age_secs.unwrap_or(7 * 86400).min(30 * 86400);
    let max_uses = req
        .max_uses
        .filter(|u| *u > 0)
        .map(|u| u.min(10_000) as i32);
    let code = crate::util::random_code(limits::INVITE_CODE_LEN);
    sqlx::query(
        "INSERT INTO invites (code, guild_id, channel_id, inviter_id, max_uses, expires_at)
         VALUES ($1,$2,$3,$4,$5, CASE WHEN $6::int = 0 THEN NULL ELSE now() + make_interval(secs => $6::int) END)",
    )
    .bind(&code)
    .bind(guild.0)
    .bind(channel.0)
    .bind(auth.user_id.0)
    .bind(max_uses)
    .bind(max_age as i32)
    .execute(&state.db)
    .await?;
    let inv = load_invite(&state, &code)
        .await?
        .ok_or_else(ApiError::internal)?;
    db::audit(
        &state.db,
        guild,
        Some(auth.user_id),
        AuditAction::InviteCreate,
        Some(code.clone()),
        serde_json::json!({ "channel_id": channel, "max_uses": max_uses, "max_age_secs": max_age }),
        None,
    )
    .await?;
    state
        .dispatch(
            Target::GuildPerm {
                guild,
                perm: Permissions::MANAGE_GUILD,
            },
            Event::InviteCreate(inv.clone()),
        )
        .await;
    Ok(axum::Json(inv))
}

pub async fn guild_preview(state: &AppState, g: GuildId) -> ApiResult<GuildPreview> {
    let guild = db::load_guild(&state.db, g)
        .await?
        .ok_or_else(|| ApiError::not_found("guild"))?;
    Ok(GuildPreview {
        id: guild.id,
        name: guild.name,
        icon: guild.icon,
        banner: guild.banner,
        splash: guild.splash,
        description: guild.description,
        member_count: guild.member_count,
        online_count: state.registry.online_count(g) as u32,
    })
}

/// Load an invite by code (or vanity code). Expired / used-up invites are `None`.
pub async fn load_invite(state: &AppState, code: &str) -> ApiResult<Option<Invite>> {
    let row = sqlx::query(
        "SELECT code, guild_id, channel_id, inviter_id, uses, max_uses, expires_at, created_at FROM invites
         WHERE code = $1 AND (expires_at IS NULL OR expires_at > now()) AND (max_uses IS NULL OR uses < max_uses)",
    )
    .bind(code)
    .fetch_optional(&state.db)
    .await?;
    if let Some(row) = row {
        let g = GuildId(row.try_get("guild_id")?);
        let inviter = match row.try_get::<Option<uuid::Uuid>, _>("inviter_id")? {
            Some(u) => db::load_user(&state.db, UserId(u)).await?,
            None => None,
        };
        return Ok(Some(Invite {
            code: row.try_get("code")?,
            guild: guild_preview(state, g).await?,
            channel_id: row
                .try_get::<Option<uuid::Uuid>, _>("channel_id")?
                .map(ChannelId),
            inviter,
            uses: row.try_get::<i32, _>("uses")? as u32,
            max_uses: row.try_get::<Option<i32>, _>("max_uses")?.map(|v| v as u32),
            expires_at: row.try_get("expires_at")?,
            created_at: row.try_get("created_at")?,
        }));
    }
    // vanity
    let g: Option<(uuid::Uuid, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT id, created_at FROM guilds WHERE vanity_code = $1")
            .bind(code.to_lowercase())
            .fetch_optional(&state.db)
            .await?;
    // A discoverable guild can be joined by its id (Discovery page), like a vanity code.
    let g = match g {
        Some(g) => Some(g),
        None => match code.parse::<GuildId>() {
            Ok(id) => {
                sqlx::query_as("SELECT id, created_at FROM guilds WHERE id = $1 AND discoverable")
                    .bind(id.0)
                    .fetch_optional(&state.db)
                    .await?
            }
            Err(_) => None,
        },
    };
    match g {
        Some((g, created_at)) => Ok(Some(Invite {
            code: code.to_lowercase(),
            guild: guild_preview(state, GuildId(g)).await?,
            channel_id: None,
            inviter: None,
            uses: 0,
            max_uses: None,
            expires_at: None,
            created_at,
        })),
        None => Ok(None),
    }
}

async fn get_invite(
    State(state): State<AppState>,
    _auth: MaybeAuth,
    Path(code): Path<String>,
) -> ApiResult<axum::Json<Invite>> {
    Ok(axum::Json(load_invite(&state, &code).await?.ok_or_else(
        || ApiError::new(ErrorCode::InviteInvalid, "invite is invalid or expired"),
    )?))
}

/// Add `user` to `guild` (bans, verification level, onboarding pending) and
/// broadcast. Shared by invite joins and bot additions.
pub async fn add_member(state: &AppState, guild: GuildId, user: UserId) -> ApiResult<Member> {
    let banned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM bans WHERE guild_id = $1 AND user_id = $2)",
    )
    .bind(guild.0)
    .bind(user.0)
    .fetch_one(&state.db)
    .await?;
    if banned {
        return Err(ApiError::new(
            ErrorCode::Banned,
            "you are banned from this guild",
        ));
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM members WHERE user_id = $1")
        .bind(user.0)
        .fetch_one(&state.db)
        .await?;
    if count as usize >= limits::MAX_GUILDS_PER_USER {
        return Err(ApiError::forbidden("you are in too many guilds"));
    }
    let row: (String, serde_json::Value, Option<uuid::Uuid>) = sqlx::query_as(
        "SELECT verification_level, onboarding, system_channel_id FROM guilds WHERE id = $1",
    )
    .bind(guild.0)
    .fetch_one(&state.db)
    .await?;
    let level: VerificationLevel = db::parse_enum(&row.0);
    if level != VerificationLevel::None {
        let (verified, created_at): (bool, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
            "SELECT email_verified OR (flags & $2) <> 0, created_at FROM users WHERE id = $1",
        )
        .bind(user.0)
        .bind(UserFlags::BOT.bits() as i32)
        .fetch_one(&state.db)
        .await?;
        if !verified {
            return Err(ApiError::forbidden("this guild requires a verified email"));
        }
        if matches!(level, VerificationLevel::Medium | VerificationLevel::High)
            && chrono::Utc::now() - created_at < chrono::Duration::minutes(5)
        {
            return Err(ApiError::forbidden(
                "your account must be at least 5 minutes old to join this guild",
            ));
        }
    }
    let onboarding: Onboarding = serde_json::from_value(row.1).unwrap_or_default();
    let pending = onboarding.enabled && !onboarding.rules.is_empty();
    let inserted = sqlx::query(
        "INSERT INTO members (guild_id, user_id, pending) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(guild.0)
    .bind(user.0)
    .bind(pending)
    .execute(&state.db)
    .await?
    .rows_affected()
        == 1;
    state.perms.invalidate_member(guild, user);
    let member = db::load_member(&state.db, guild, user)
        .await?
        .ok_or_else(ApiError::internal)?;
    if inserted {
        state.registry.join_guild(user, guild);
        state
            .dispatch(Target::Guild(guild), Event::MemberAdd(member.clone()))
            .await;
        let full = crate::gateway::ready::guild_full(state, guild, user).await?;
        state
            .dispatch(Target::User(user), Event::GuildCreate(Box::new(full)))
            .await;
        if let Some(sys) = row.2 {
            let _ = crate::api::messages::insert_message(
                state,
                crate::api::messages::NewMessage {
                    channel_id: ChannelId(sys),
                    guild_id: Some(guild),
                    author_id: user,
                    kind: MessageKind::MemberJoin,
                    ..Default::default()
                },
            )
            .await;
        }
    }
    Ok(member)
}

async fn join(
    State(state): State<AppState>,
    auth: Auth,
    Path(code): Path<String>,
) -> ApiResult<axum::Json<GuildFull>> {
    auth.require_human()?;
    state.ratelimit.enforce(
        &format!("join:{}", auth.user_id),
        crate::ratelimit::quotas::INVITE_JOIN,
    )?;
    let invalid = || ApiError::new(ErrorCode::InviteInvalid, "invite is invalid or expired");
    let inv = load_invite(&state, &code).await?.ok_or_else(invalid)?;
    let already = state
        .perms
        .member(inv.guild.id, auth.user_id)
        .await?
        .is_some();
    if !already {
        // Consume a use atomically (vanity codes have no row and unlimited uses).
        let n = sqlx::query("UPDATE invites SET uses = uses + 1 WHERE code = $1 AND (max_uses IS NULL OR uses < max_uses) AND (expires_at IS NULL OR expires_at > now())")
            .bind(&inv.code)
            .execute(&state.db)
            .await?
            .rows_affected();
        let is_vanity = inv.inviter.is_none() && inv.channel_id.is_none();
        if n == 0 && !is_vanity {
            return Err(invalid());
        }
        add_member(&state, inv.guild.id, auth.user_id).await?;
    }
    Ok(axum::Json(
        crate::gateway::ready::guild_full(&state, inv.guild.id, auth.user_id).await?,
    ))
}
