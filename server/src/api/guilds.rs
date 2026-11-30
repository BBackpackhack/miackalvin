//! Guild lifecycle and guild-level channel management.

use super::{Json, Path, no_content};
use crate::api::channels::{channel_name, max_user_limit, sync_visibility, users_visibility};
use crate::auth::Auth;
use crate::bus::Target;
use crate::db;
use crate::error::{ApiError, ApiResult, Validator};
use crate::perms::PermService;
use crate::ratelimit::quotas;
use crate::state::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::*;
use miackalvin_proto::permissions::{OverwriteTarget, PermissionOverwrite};
use miackalvin_proto::rest::*;
use miackalvin_proto::routes as r;
use miackalvin_proto::*;
use std::collections::HashMap;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(r::GUILDS, post(create_guild))
        .route(
            r::GUILD,
            get(get_guild).patch(update_guild).delete(delete_guild),
        )
        .route(
            r::GUILD_CHANNELS,
            get(list_channels)
                .post(create_channel)
                .patch(reorder_channels),
        )
        .route(r::GUILD_PREVIEW, get(preview))
        .route(r::ME_GUILD, delete(leave_guild))
}

struct TemplateChannel {
    name: &'static str,
    kind: ChannelKind,
    category: Option<usize>,
}

fn template(name: Option<&str>) -> (Vec<&'static str>, Vec<TemplateChannel>) {
    use ChannelKind::*;
    let t = |name, kind, category| TemplateChannel {
        name,
        kind,
        category,
    };
    match name.unwrap_or("default") {
        "blank" => (vec![], vec![t("general", Text, None)]),
        "gaming" => (
            vec!["Information", "Text Channels", "Voice Channels"],
            vec![
                t("welcome", Text, Some(0)),
                t("announcements", Announcement, Some(0)),
                t("general", Text, Some(1)),
                t("clips-and-highlights", Text, Some(1)),
                t("looking-for-group", Forum, Some(1)),
                t("Lobby", Voice, Some(2)),
                t("Gaming", Voice, Some(2)),
            ],
        ),
        "study" => (
            vec!["Information", "Study", "Voice"],
            vec![
                t("welcome", Text, Some(0)),
                t("general", Text, Some(1)),
                t("homework-help", Forum, Some(1)),
                t("resources", Text, Some(1)),
                t("Study Room", Voice, Some(2)),
                t("Lecture Hall", Stage, Some(2)),
            ],
        ),
        "friends" => (
            vec!["Text Channels", "Voice Channels"],
            vec![
                t("general", Text, Some(0)),
                t("memes", Text, Some(0)),
                t("Hangout", Voice, Some(1)),
            ],
        ),
        _ => (
            vec!["Text Channels", "Voice Channels"],
            vec![t("general", Text, Some(0)), t("General", Voice, Some(1))],
        ),
    }
}

async fn create_guild(
    State(state): State<AppState>,
    auth: Auth,
    Json(req): Json<CreateGuildRequest>,
) -> ApiResult<axum::Json<GuildFull>> {
    auth.require_human()?;
    state.ratelimit.enforce(
        &format!("guild-create:{}", auth.user_id),
        crate::ratelimit::Quota::new(10, 3600),
    )?;
    Validator::new()
        .check(
            "name",
            validate::display_text(&req.name, limits::GUILD_NAME_MIN, limits::GUILD_NAME_MAX),
        )
        .finish()?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM members WHERE user_id = $1")
        .bind(auth.user_id.0)
        .fetch_one(&state.db)
        .await?;
    if count as usize >= limits::MAX_GUILDS_PER_USER {
        return Err(ApiError::forbidden("you are in too many guilds"));
    }
    let icon = match &req.icon {
        Some(reference) => Some(
            crate::media::resolve_image_ref(
                &state,
                auth.user_id,
                reference,
                &[UploadKind::GuildIcon],
            )
            .await?,
        ),
        None => None,
    };
    let gid = GuildId::new();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO guilds (id, name, owner_id, icon_key, icon_animated) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(gid.0)
    .bind(req.name.trim())
    .bind(auth.user_id.0)
    .bind(icon.as_ref().map(|i| i.0.clone()))
    .bind(icon.as_ref().is_some_and(|i| i.1))
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO roles (id, guild_id, name, position, permissions) VALUES ($1,$1,'@everyone',0,$2)")
        .bind(gid.0)
        .bind(Permissions::DEFAULT_EVERYONE.bits() as i64)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO members (guild_id, user_id) VALUES ($1,$2)")
        .bind(gid.0)
        .bind(auth.user_id.0)
        .execute(&mut *tx)
        .await?;
    let (cats, chans) = template(req.template.as_deref());
    let mut cat_ids = vec![];
    for (i, name) in cats.iter().enumerate() {
        let id = ChannelId::new();
        sqlx::query("INSERT INTO channels (id, guild_id, kind, name, position) VALUES ($1,$2,'category',$3,$4)")
            .bind(id.0)
            .bind(gid.0)
            .bind(name)
            .bind(i as i32)
            .execute(&mut *tx)
            .await?;
        cat_ids.push(id);
    }
    let mut system_channel = None;
    for (i, c) in chans.iter().enumerate() {
        let id = ChannelId::new();
        let name = if c.kind.is_voice() || c.kind == ChannelKind::Stage {
            c.name.to_string()
        } else {
            validate::normalize_channel_name(c.name)
        };
        sqlx::query("INSERT INTO channels (id, guild_id, kind, name, position, parent_id, bitrate) VALUES ($1,$2,$3,$4,$5,$6,$7)")
            .bind(id.0)
            .bind(gid.0)
            .bind(db::enum_str(&c.kind))
            .bind(name)
            .bind(i as i32)
            .bind(c.category.map(|ci| cat_ids[ci].0))
            .bind(c.kind.is_voice().then_some(state.config.voice.default_bitrate as i32))
            .execute(&mut *tx)
            .await?;
        if system_channel.is_none()
            && c.kind == ChannelKind::Text
            && (c.name == "general" || c.name == "welcome")
        {
            system_channel = Some(id);
        }
    }
    sqlx::query("UPDATE guilds SET system_channel_id = $2 WHERE id = $1")
        .bind(gid.0)
        .bind(system_channel.map(|c| c.0))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.registry.join_guild(auth.user_id, gid);
    let full = crate::gateway::ready::guild_full(&state, gid, auth.user_id).await?;
    state
        .dispatch(
            Target::User(auth.user_id),
            Event::GuildCreate(Box::new(full.clone())),
        )
        .await;
    Ok(axum::Json(full))
}

async fn get_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Guild>> {
    state.perms.guild(auth.user_id, g).await?;
    Ok(axum::Json(
        db::load_guild(&state.db, g)
            .await?
            .ok_or_else(|| ApiError::not_found("guild"))?,
    ))
}

const AFK_TIMEOUT_MIN: u32 = 60;
const AFK_TIMEOUT_MAX: u32 = 3600;

/// Resolve an image field of a PATCH body: keep / clear / `(key, animated)`.
async fn image_patch(
    state: &AppState,
    user: UserId,
    p: &Patch<String>,
    kind: UploadKind,
) -> ApiResult<Option<Option<(String, bool)>>> {
    Ok(match p {
        Patch::Keep => None,
        Patch::Clear => Some(None),
        Patch::Set(r) => Some(Some(
            crate::media::resolve_image_ref(state, user, r, &[kind]).await?,
        )),
    })
}

async fn update_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<UpdateGuildRequest>,
) -> ApiResult<axum::Json<Guild>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    access.require(Permissions::MANAGE_GUILD)?;
    if req.owner_id.is_some() && !access.is_owner() {
        return Err(ApiError::forbidden("only the owner can transfer ownership"));
    }
    state.ratelimit.enforce(
        &format!("guild-update:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let old = db::load_guild(&state.db, g)
        .await?
        .ok_or_else(|| ApiError::not_found("guild"))?;

    let mut v = Validator::new();
    if let Some(n) = &req.name {
        v.check(
            "name",
            validate::display_text(n, limits::GUILD_NAME_MIN, limits::GUILD_NAME_MAX),
        );
    }
    if let Patch::Set(d) = &req.description {
        v.check(
            "description",
            validate::content_text(d, limits::GUILD_DESCRIPTION_MAX),
        );
    }
    if let Patch::Set(code) = &req.vanity_code {
        v.check("vanity_code", validate::vanity_code(code));
    }
    if req
        .afk_timeout_secs
        .is_some_and(|t| !(AFK_TIMEOUT_MIN..=AFK_TIMEOUT_MAX).contains(&t))
    {
        v.fail("afk_timeout_secs", "must be 60-3600 seconds");
    }
    if let Patch::Set(t) = &req.theme
        && let Err(e) = t.validate()
    {
        v.fail("theme", e.join("; "));
    }
    type ChannelCheck<'a> = (&'a str, &'a Patch<ChannelId>, fn(ChannelKind) -> bool);
    let chan_checks: [ChannelCheck<'_>; 3] = [
        ("afk_channel_id", &req.afk_channel_id, |k| {
            k == ChannelKind::Voice
        }),
        ("system_channel_id", &req.system_channel_id, |k| {
            k == ChannelKind::Text
        }),
        ("rules_channel_id", &req.rules_channel_id, |k| {
            matches!(k, ChannelKind::Text | ChannelKind::Announcement)
        }),
    ];
    for (field, p, ok) in chan_checks {
        if let Patch::Set(c) = p
            && !db::channel_kind_in_guild(&state.db, g, *c)
                .await?
                .is_some_and(ok)
        {
            v.fail(field, "must be a suitable channel in this guild");
        }
    }
    if let Some(new_owner) = req.owner_id
        && new_owner != old.owner_id
    {
        match state.perms.member(g, new_owner).await? {
            None => {
                v.fail("owner_id", "the new owner must be a member");
            }
            Some(_) => {
                let bot = db::load_user(&state.db, new_owner)
                    .await?
                    .is_some_and(|u| u.is_bot());
                if bot {
                    v.fail("owner_id", "bots can't own guilds");
                }
            }
        }
    }
    v.finish()?;
    if let Patch::Set(code) = &req.vanity_code {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM guilds WHERE vanity_code = $1 AND id <> $2)
                 OR EXISTS(SELECT 1 FROM invites WHERE code = $1)",
        )
        .bind(code)
        .bind(g.0)
        .fetch_one(&state.db)
        .await?;
        if taken {
            return Err(ApiError::conflict("that vanity code is taken"));
        }
    }

    // Images (claims the uploads).
    let icon = image_patch(&state, auth.user_id, &req.icon, UploadKind::GuildIcon).await?;
    let banner = image_patch(&state, auth.user_id, &req.banner, UploadKind::GuildBanner).await?;
    let splash = image_patch(&state, auth.user_id, &req.splash, UploadKind::GuildSplash).await?;

    let transfer = req.owner_id.filter(|o| *o != old.owner_id);
    let before = match transfer {
        Some(new_owner) => users_visibility(&state, g, &[old.owner_id, new_owner], None).await,
        None => Default::default(),
    };

    let gid = g.0;
    let mut tx = state.db.begin().await?;
    macro_rules! set {
        ($col:literal, $val:expr) => {
            sqlx::query(concat!("UPDATE guilds SET ", $col, " = $2 WHERE id = $1"))
                .bind(gid)
                .bind($val)
                .execute(&mut *tx)
                .await?
        };
    }
    if let Some(n) = &req.name {
        set!("name", n.trim());
    }
    if let Some(i) = icon {
        let animated = i.as_ref().is_some_and(|i| i.1);
        set!("icon_key", i.map(|i| i.0));
        set!("icon_animated", animated);
    }
    if let Some(b) = banner {
        let animated = b.as_ref().is_some_and(|b| b.1);
        set!("banner_key", b.map(|b| b.0));
        set!("banner_animated", animated);
    }
    if let Some(s) = splash {
        set!("splash_key", s.map(|s| s.0));
    }
    if let Some(d) = req.description.as_option() {
        set!("description", d.map(|d| d.trim().to_string()));
    }
    if let Some(c) = req.vanity_code.as_option() {
        set!("vanity_code", c.cloned());
    }
    if let Some(c) = req.afk_channel_id.as_option() {
        set!("afk_channel_id", c.map(|c| c.0));
    }
    if let Some(t) = req.afk_timeout_secs {
        set!("afk_timeout_secs", t as i32);
    }
    if let Some(c) = req.system_channel_id.as_option() {
        set!("system_channel_id", c.map(|c| c.0));
    }
    if let Some(c) = req.rules_channel_id.as_option() {
        set!("rules_channel_id", c.map(|c| c.0));
    }
    if let Some(d) = req.discoverable {
        set!("discoverable", d);
    }
    if let Some(t) = req.theme.as_option() {
        set!(
            "theme",
            t.map(|t| serde_json::to_value(t).unwrap_or_default())
        );
    }
    if let Some(l) = req.verification_level {
        set!("verification_level", db::enum_str(&l));
    }
    if let Some(o) = transfer {
        set!("owner_id", o.0);
    }
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::GuildUpdate,
        Some(g.to_string()),
        db::audit_changes(&old, &req),
        None,
    )
    .await?;
    tx.commit().await?;
    if transfer.is_some() {
        state.perms.invalidate_guild(g);
    }
    let guild = db::load_guild(&state.db, g)
        .await?
        .ok_or_else(|| ApiError::not_found("guild"))?;
    state
        .dispatch(Target::Guild(g), Event::GuildUpdate(guild.clone()))
        .await;
    if transfer.is_some() {
        sync_visibility(&state, g, before, None, None).await;
    }
    Ok(axum::Json(guild))
}

async fn delete_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<StatusCode> {
    let access = state.perms.guild(auth.user_id, g).await?;
    if !access.is_owner() {
        return Err(ApiError::forbidden("only the owner can delete the guild"));
    }
    let members = db::guild_member_ids(&state.db, g).await?;
    for vs in state.voice.guild_voice_states(g) {
        if let Err(e) = state
            .voice
            .moderate(&state, g, vs.user_id, None, None, Some(None), None)
            .await
        {
            tracing::warn!(?e, "voice disconnect failed");
        }
    }
    sqlx::query("DELETE FROM guilds WHERE id = $1")
        .bind(g.0)
        .execute(&state.db)
        .await?;
    state.perms.forget_guild(g);
    state.registry.forget_guild(g);
    state
        .dispatch(
            Target::Users(members),
            Event::GuildDelete {
                guild_id: g,
                unavailable: false,
            },
        )
        .await;
    Ok(no_content())
}

async fn list_channels(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<Vec<Channel>>> {
    let access = state.perms.guild(auth.user_id, g).await?;
    let snap = access.snapshot.clone();
    let channels = db::load_guild_channels(&state.db, g)
        .await?
        .into_iter()
        .filter(|c| {
            PermService::compute(&snap, &access.member, auth.user_id, c.id)
                .is_some_and(|p| p.contains(Permissions::VIEW_CHANNEL))
        })
        .collect();
    Ok(axum::Json(channels))
}

/// Validate overwrites supplied at channel creation; returns them deduplicated.
async fn creation_overwrites(
    state: &AppState,
    access: &crate::perms::GuildAccess,
    g: GuildId,
    ows: &[PermissionOverwrite],
) -> ApiResult<Vec<PermissionOverwrite>> {
    if ows.is_empty() {
        return Ok(vec![]);
    }
    access.require(Permissions::MANAGE_ROLES)?;
    if ows.len() > 100 {
        return Err(ApiError::field("overwrites", "too many overwrites"));
    }
    let privileged = access.is_owner() || access.perms.contains(Permissions::ADMINISTRATOR);
    let mut out: HashMap<OverwriteTarget, PermissionOverwrite> = HashMap::new();
    for ow in ows {
        match ow.target {
            OverwriteTarget::Role(r) => {
                if db::load_role(&state.db, g, r).await?.is_none() {
                    return Err(ApiError::field("overwrites", "unknown role"));
                }
            }
            OverwriteTarget::Member(u) => {
                if state.perms.member(g, u).await?.is_none() {
                    return Err(ApiError::field("overwrites", "unknown member"));
                }
            }
        }
        let allow = ow.allow - Permissions::GUILD_ONLY;
        let deny = (ow.deny - Permissions::GUILD_ONLY) - allow;
        if !privileged && !access.perms.contains(allow | deny) {
            return Err(ApiError::missing((allow | deny) - access.perms));
        }
        out.insert(
            ow.target,
            PermissionOverwrite {
                target: ow.target,
                allow,
                deny,
            },
        );
    }
    Ok(out.into_values().collect())
}

async fn create_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(req): Json<CreateChannelRequest>,
) -> ApiResult<axum::Json<Channel>> {
    let access = state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_CHANNELS)
        .await?;
    state.ratelimit.enforce(
        &format!("channel-create:{}", auth.user_id),
        quotas::GENERAL_WRITE,
    )?;
    let kind = req.kind;
    let mut v = Validator::new();
    if kind.is_private() || kind.is_thread() {
        v.fail("kind", "use the DM or thread endpoints for this kind");
    }
    let name = match channel_name(kind, &req.name) {
        Ok(n) => n,
        Err(e) => {
            v.fail("name", e);
            String::new()
        }
    };
    if let Some(t) = &req.topic {
        if kind == ChannelKind::Category {
            v.fail("topic", "categories have no topic");
        }
        v.check(
            "topic",
            validate::content_text(t, limits::CHANNEL_TOPIC_MAX),
        );
    }
    if req.slowmode_secs > limits::SLOWMODE_MAX_SECS {
        v.fail("slowmode_secs", "at most 21600 seconds");
    }
    if let Some(b) = req.bitrate {
        if !kind.is_voice() {
            v.fail("bitrate", "only voice channels have a bitrate");
        } else if !(8_000..=384_000).contains(&b) {
            v.fail("bitrate", "must be 8000-384000");
        }
    }
    if let Some(l) = req.user_limit {
        if !kind.is_voice() {
            v.fail("user_limit", "only voice channels have a user limit");
        } else if l > max_user_limit(kind) {
            v.fail("user_limit", "too large");
        }
    }
    if req.e2ee && !matches!(kind, ChannelKind::Text | ChannelKind::Voice) {
        v.fail(
            "e2ee",
            "only text and voice channels can be end-to-end encrypted",
        );
    }
    let tags = if req.available_tags.is_empty() {
        vec![]
    } else if kind != ChannelKind::Forum {
        v.fail("available_tags", "only forum channels have tags");
        vec![]
    } else {
        match crate::api::channels::build_tags(&req.available_tags, &[]) {
            Ok(t) => t,
            Err(e) => {
                v.fail("available_tags", e);
                vec![]
            }
        }
    };
    if let Some(p) = req.parent_id {
        if kind == ChannelKind::Category {
            v.fail("parent_id", "categories cannot be nested");
        } else if db::channel_kind_in_guild(&state.db, g, p).await? != Some(ChannelKind::Category) {
            v.fail("parent_id", "must be a category in this guild");
        }
    }
    v.finish()?;
    let overwrites = creation_overwrites(&state, &access, g, &req.overwrites).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM channels WHERE guild_id = $1 AND kind NOT IN ('public_thread','private_thread')",
    )
    .bind(g.0)
    .fetch_one(&state.db)
    .await?;
    if count as usize >= limits::MAX_CHANNELS_PER_GUILD {
        return Err(ApiError::forbidden("this guild has too many channels"));
    }
    let position = match req.position {
        Some(p) => p,
        None => {
            sqlx::query_scalar::<_, i32>(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM channels WHERE guild_id = $1
               AND kind NOT IN ('public_thread','private_thread')",
            )
            .bind(g.0)
            .fetch_one(&state.db)
            .await?
        }
    };
    let bitrate = if kind.is_voice() {
        Some(req.bitrate.unwrap_or(state.config.voice.default_bitrate) as i32)
    } else {
        None
    };
    let id = ChannelId::new();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO channels (id, guild_id, kind, name, topic, position, parent_id, nsfw, slowmode_secs, e2ee,
                               bitrate, user_limit, available_tags)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(id.0)
    .bind(g.0)
    .bind(db::enum_str(&kind))
    .bind(&name)
    .bind(req.topic.as_deref())
    .bind(position)
    .bind(req.parent_id.map(|p| p.0))
    .bind(req.nsfw)
    .bind(req.slowmode_secs as i32)
    .bind(req.e2ee)
    .bind(bitrate)
    .bind(req.user_limit.map(|l| l as i32))
    .bind(serde_json::to_value(&tags).unwrap_or_default())
    .execute(&mut *tx)
    .await?;
    for ow in &overwrites {
        let (tk, tid) = match ow.target {
            OverwriteTarget::Role(r) => ("role", r.0),
            OverwriteTarget::Member(u) => ("member", u.0),
        };
        sqlx::query(
            "INSERT INTO permission_overwrites (channel_id, target_kind, target_id, allow, deny) VALUES ($1,$2,$3,$4,$5)",
        )
        .bind(id.0)
        .bind(tk)
        .bind(tid)
        .bind(ow.allow.bits() as i64)
        .bind(ow.deny.bits() as i64)
        .execute(&mut *tx)
        .await?;
    }
    db::audit(
        &mut *tx,
        g,
        Some(auth.user_id),
        AuditAction::ChannelCreate,
        Some(id.to_string()),
        serde_json::json!({ "name": { "old": null, "new": name }, "kind": { "old": null, "new": kind } }),
        None,
    )
    .await?;
    tx.commit().await?;
    state.perms.invalidate_guild(g);
    let ch = db::require_channel_row(&state.db, id).await?;
    state
        .dispatch(
            Target::GuildChannel {
                guild: g,
                channel: id,
                perm: Permissions::VIEW_CHANNEL,
            },
            Event::ChannelCreate(ch.clone()),
        )
        .await;
    Ok(axum::Json(ch))
}

async fn reorder_channels(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
    Json(updates): Json<Vec<PositionUpdate<ChannelId>>>,
) -> ApiResult<StatusCode> {
    state
        .perms
        .require_guild(auth.user_id, g, Permissions::MANAGE_CHANNELS)
        .await?;
    if updates.len() > limits::MAX_CHANNELS_PER_GUILD {
        return Err(ApiError::bad_request("too many updates"));
    }
    let mut kinds = HashMap::new();
    for u in &updates {
        let kind = db::channel_kind_in_guild(&state.db, g, u.id)
            .await?
            .filter(|k| !k.is_thread())
            .ok_or_else(|| ApiError::not_found("channel"))?;
        if let Patch::Set(p) = &u.parent_id {
            if kind == ChannelKind::Category {
                return Err(ApiError::field("parent_id", "categories cannot be nested"));
            }
            if db::channel_kind_in_guild(&state.db, g, *p).await? != Some(ChannelKind::Category) {
                return Err(ApiError::field(
                    "parent_id",
                    "must be a category in this guild",
                ));
            }
        }
        kinds.insert(u.id, kind);
    }
    let mut tx = state.db.begin().await?;
    for u in &updates {
        sqlx::query("UPDATE channels SET position = $2 WHERE id = $1")
            .bind(u.id.0)
            .bind(u.position)
            .execute(&mut *tx)
            .await?;
        if let Some(p) = u.parent_id.as_option() {
            sqlx::query("UPDATE channels SET parent_id = $2 WHERE id = $1")
                .bind(u.id.0)
                .bind(p.map(|p| p.0))
                .execute(&mut *tx)
                .await?;
        }
    }
    if !updates.is_empty() {
        db::audit(
            &mut *tx,
            g,
            Some(auth.user_id),
            AuditAction::ChannelUpdate,
            None,
            serde_json::json!({ "positions": updates }),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    state.perms.invalidate_guild(g);
    for u in &updates {
        if let Some(ch) = db::load_channel(&state.db, u.id).await? {
            state
                .dispatch(
                    Target::GuildChannel {
                        guild: g,
                        channel: ch.id,
                        perm: Permissions::VIEW_CHANNEL,
                    },
                    Event::ChannelUpdate(ch),
                )
                .await;
        }
    }
    Ok(no_content())
}

async fn preview(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<axum::Json<GuildPreview>> {
    let member = state.perms.member(g, auth.user_id).await?.is_some();
    if !member {
        let discoverable: Option<bool> =
            sqlx::query_scalar("SELECT discoverable FROM guilds WHERE id = $1")
                .bind(g.0)
                .fetch_optional(&state.db)
                .await?;
        if discoverable != Some(true) {
            return Err(ApiError::not_found("guild"));
        }
    }
    Ok(axum::Json(
        crate::api::invites::guild_preview(&state, g).await?,
    ))
}

async fn leave_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(g): Path<GuildId>,
) -> ApiResult<StatusCode> {
    let access = state.perms.guild(auth.user_id, g).await?;
    if access.is_owner() {
        return Err(ApiError::forbidden(
            "the owner can't leave; transfer ownership or delete the guild",
        ));
    }
    crate::api::members::remove_member(&state, g, auth.user_id).await?;
    Ok(no_content())
}
