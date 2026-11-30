//! Database access helpers: pool setup, migrations and row → model mapping for
//! the core entities. Domain modules add their own queries next to their
//! handlers; anything reused across modules belongs here.
//!
//! Convention: user columns are selected with [`user_cols`] using a prefix so
//! the same mapper works in joins (`u_id`, `u_username`, …).

use miackalvin_proto::models::*;
use miackalvin_proto::permissions::{OverwriteTarget, PermissionOverwrite};
use miackalvin_proto::*;
use sqlx::postgres::{PgPool, PgPoolOptions, PgRow};
use sqlx::{Executor, Postgres, Row};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub async fn connect(url: &str, max: u32) -> anyhow::Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(max)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(url)
        .await?;
    MIGRATOR.run(&pool).await?;
    Ok(pool)
}

// ─── users ────────────────────────────────────────────────────────────────

/// `SELECT` list for a user joined as `alias`, columns prefixed with `prefix`.
pub fn user_cols(alias: &str, prefix: &str) -> String {
    [
        "id",
        "username",
        "display_name",
        "avatar_key",
        "avatar_animated",
        "flags",
        "avatar_decoration_id",
        "name_style",
    ]
    .iter()
    .map(|c| format!("{alias}.{c} AS {prefix}{c}"))
    .collect::<Vec<_>>()
    .join(", ")
}

pub fn asset(key: Option<String>, animated: bool) -> Option<Asset> {
    key.map(|key| Asset { key, animated })
}

pub fn user_from_row(row: &PgRow, p: &str) -> sqlx::Result<User> {
    let g = |c: &str| format!("{p}{c}");
    let name_style: Option<serde_json::Value> = row.try_get(g("name_style").as_str())?;
    Ok(User {
        id: UserId(row.try_get(g("id").as_str())?),
        username: row.try_get(g("username").as_str())?,
        display_name: row.try_get(g("display_name").as_str())?,
        avatar: asset(
            row.try_get(g("avatar_key").as_str())?,
            row.try_get(g("avatar_animated").as_str())?,
        ),
        flags: UserFlags::from_bits_truncate(row.try_get::<i32, _>(g("flags").as_str())? as u32),
        avatar_decoration: row
            .try_get::<Option<uuid::Uuid>, _>(g("avatar_decoration_id").as_str())?
            .map(DecorationId),
        name_style: name_style
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
    })
}

pub async fn load_user<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    id: UserId,
) -> sqlx::Result<Option<User>> {
    let q = format!(
        "SELECT {} FROM users u WHERE u.id = $1",
        user_cols("u", "u_")
    );
    let row = sqlx::query(&q).bind(id.0).fetch_optional(db).await?;
    row.map(|r| user_from_row(&r, "u_")).transpose()
}

pub async fn load_users<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    ids: &[UserId],
) -> sqlx::Result<Vec<User>> {
    let q = format!(
        "SELECT {} FROM users u WHERE u.id = ANY($1)",
        user_cols("u", "u_")
    );
    let ids: Vec<uuid::Uuid> = ids.iter().map(|i| i.0).collect();
    let rows = sqlx::query(&q).bind(ids).fetch_all(db).await?;
    rows.iter().map(|r| user_from_row(r, "u_")).collect()
}

/// Full profile of `id`, optionally in a guild context, as seen by `viewer`.
pub async fn load_profile(
    db: &PgPool,
    id: UserId,
    viewer: Option<UserId>,
    guild: Option<GuildId>,
) -> sqlx::Result<Option<UserProfile>> {
    let q = format!(
        "SELECT {}, u.banner_key, u.banner_animated, u.accent_color, u.theme_colors, u.bio, u.pronouns,
                u.profile_effect_id, u.created_at
         FROM users u WHERE u.id = $1",
        user_cols("u", "u_")
    );
    let Some(row) = sqlx::query(&q).bind(id.0).fetch_optional(db).await? else {
        return Ok(None);
    };
    let user = user_from_row(&row, "u_")?;
    let mutual_guilds: Vec<uuid::Uuid> = match viewer {
        Some(v) if v != id => {
            sqlx::query_scalar(
                "SELECT a.guild_id FROM members a JOIN members b ON a.guild_id = b.guild_id
                 WHERE a.user_id = $1 AND b.user_id = $2",
            )
            .bind(id.0)
            .bind(v.0)
            .fetch_all(db)
            .await?
        }
        _ => vec![],
    };
    let guild_member = match guild {
        Some(g) => load_member(db, g, id).await?,
        None => None,
    };
    let json = |c: &str| -> sqlx::Result<Option<ColorStyle>> {
        Ok(row
            .try_get::<Option<serde_json::Value>, _>(c)?
            .and_then(|v| serde_json::from_value(v).ok()))
    };
    Ok(Some(UserProfile {
        user,
        banner: asset(row.try_get("banner_key")?, row.try_get("banner_animated")?),
        accent_color: json("accent_color")?,
        theme_colors: json("theme_colors")?,
        bio: row.try_get("bio")?,
        pronouns: row.try_get("pronouns")?,
        profile_effect: row
            .try_get::<Option<uuid::Uuid>, _>("profile_effect_id")?
            .map(EffectId),
        created_at: row.try_get("created_at")?,
        mutual_guilds: mutual_guilds.into_iter().map(GuildId).collect(),
        guild_member,
    }))
}

pub async fn load_current_user(db: &PgPool, id: UserId) -> sqlx::Result<Option<CurrentUser>> {
    let Some(profile) = load_profile(db, id, None, None).await? else {
        return Ok(None);
    };
    let row: (Option<String>, Option<bool>, i64) = sqlx::query_as(
        "SELECT u.email, c.totp_enabled,
                (SELECT count(*) FROM webauthn_credentials w WHERE w.user_id = u.id)
         FROM users u LEFT JOIN user_credentials c ON c.user_id = u.id WHERE u.id = $1",
    )
    .bind(id.0)
    .fetch_one(db)
    .await?;
    Ok(Some(CurrentUser {
        profile,
        email: row.0,
        mfa_totp: row.1.unwrap_or(false),
        passkeys: row.2 as u32,
    }))
}

// ─── guilds / roles / members ─────────────────────────────────────────────

const GUILD_COLS: &str = "g.id, g.name, g.owner_id, g.icon_key, g.icon_animated, g.banner_key, g.banner_animated,
    g.splash_key, g.description, g.vanity_code, g.afk_channel_id, g.afk_timeout_secs, g.system_channel_id,
    g.rules_channel_id, g.discoverable, g.theme, g.verification_level, g.explicit_content_filter, g.created_at,
    (SELECT count(*) FROM members m WHERE m.guild_id = g.id) AS member_count";

fn enum_from_str<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
}

/// Serialise a unit-like enum to its serde string (`snake_case` name).
pub fn enum_str<T: serde::Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

pub fn parse_enum<T: serde::de::DeserializeOwned + Default>(s: &str) -> T {
    enum_from_str(s).unwrap_or_default()
}

pub fn parse_enum_or<T: serde::de::DeserializeOwned>(s: &str, default: T) -> T {
    enum_from_str(s).unwrap_or(default)
}

fn guild_from_row(r: &PgRow) -> sqlx::Result<Guild> {
    Ok(Guild {
        id: GuildId(r.try_get("id")?),
        name: r.try_get("name")?,
        owner_id: UserId(r.try_get("owner_id")?),
        icon: asset(r.try_get("icon_key")?, r.try_get("icon_animated")?),
        banner: asset(r.try_get("banner_key")?, r.try_get("banner_animated")?),
        splash: asset(r.try_get("splash_key")?, false),
        description: r.try_get("description")?,
        vanity_code: r.try_get("vanity_code")?,
        afk_channel_id: r
            .try_get::<Option<uuid::Uuid>, _>("afk_channel_id")?
            .map(ChannelId),
        afk_timeout_secs: r.try_get::<i32, _>("afk_timeout_secs")? as u32,
        system_channel_id: r
            .try_get::<Option<uuid::Uuid>, _>("system_channel_id")?
            .map(ChannelId),
        rules_channel_id: r
            .try_get::<Option<uuid::Uuid>, _>("rules_channel_id")?
            .map(ChannelId),
        discoverable: r.try_get("discoverable")?,
        theme: r
            .try_get::<Option<serde_json::Value>, _>("theme")?
            .and_then(|v| serde_json::from_value(v).ok()),
        verification_level: parse_enum(r.try_get::<String, _>("verification_level")?.as_str()),
        explicit_content_filter: r.try_get("explicit_content_filter")?,
        member_count: r.try_get::<i64, _>("member_count")? as u32,
        created_at: r.try_get("created_at")?,
    })
}

pub async fn load_guild<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    id: GuildId,
) -> sqlx::Result<Option<Guild>> {
    let q = format!("SELECT {GUILD_COLS} FROM guilds g WHERE g.id = $1");
    sqlx::query(&q)
        .bind(id.0)
        .fetch_optional(db)
        .await?
        .map(|r| guild_from_row(&r))
        .transpose()
}

pub async fn load_guilds_of_user(db: &PgPool, user: UserId) -> sqlx::Result<Vec<Guild>> {
    let q = format!(
        "SELECT {GUILD_COLS} FROM guilds g JOIN members me ON me.guild_id = g.id AND me.user_id = $1 ORDER BY me.joined_at"
    );
    let rows = sqlx::query(&q).bind(user.0).fetch_all(db).await?;
    rows.iter().map(guild_from_row).collect()
}

fn role_from_row(r: &PgRow) -> sqlx::Result<Role> {
    Ok(Role {
        id: RoleId(r.try_get("id")?),
        guild_id: GuildId(r.try_get("guild_id")?),
        name: r.try_get("name")?,
        color: r
            .try_get::<Option<serde_json::Value>, _>("color")?
            .and_then(|v| serde_json::from_value(v).ok()),
        icon: asset(r.try_get("icon_key")?, false),
        unicode_emoji: r.try_get("unicode_emoji")?,
        position: r.try_get("position")?,
        permissions: Permissions::from_bits_truncate(r.try_get::<i64, _>("permissions")? as u64),
        hoist: r.try_get("hoist")?,
        mentionable: r.try_get("mentionable")?,
        managed: r.try_get("managed")?,
        self_assignable: r.try_get("self_assignable")?,
    })
}

pub async fn load_roles<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    guild: GuildId,
) -> sqlx::Result<Vec<Role>> {
    let rows = sqlx::query("SELECT * FROM roles WHERE guild_id = $1 ORDER BY position, id")
        .bind(guild.0)
        .fetch_all(db)
        .await?;
    rows.iter().map(role_from_row).collect()
}

pub async fn load_role<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    guild: GuildId,
    role: RoleId,
) -> sqlx::Result<Option<Role>> {
    sqlx::query("SELECT * FROM roles WHERE guild_id = $1 AND id = $2")
        .bind(guild.0)
        .bind(role.0)
        .fetch_optional(db)
        .await?
        .map(|r| role_from_row(&r))
        .transpose()
}

pub fn member_select() -> String {
    format!(
        "SELECT m.guild_id, m.nickname, m.avatar_key, m.avatar_animated, m.banner_key, m.bio, m.joined_at,
                m.timeout_until, m.pending, {},
                COALESCE((SELECT array_agg(mr.role_id) FROM member_roles mr
                          WHERE mr.guild_id = m.guild_id AND mr.user_id = m.user_id), '{{}}') AS roles
         FROM members m JOIN users u ON u.id = m.user_id",
        user_cols("u", "u_")
    )
}

pub fn member_from_row(r: &PgRow) -> sqlx::Result<Member> {
    let roles: Vec<uuid::Uuid> = r.try_get("roles")?;
    Ok(Member {
        user: user_from_row(r, "u_")?,
        guild_id: GuildId(r.try_get("guild_id")?),
        nickname: r.try_get("nickname")?,
        avatar: asset(r.try_get("avatar_key")?, r.try_get("avatar_animated")?),
        banner: asset(r.try_get("banner_key")?, false),
        bio: r.try_get("bio")?,
        roles: roles.into_iter().map(RoleId).collect(),
        joined_at: r.try_get("joined_at")?,
        timeout_until: r.try_get("timeout_until")?,
        pending: r.try_get("pending")?,
    })
}

pub async fn load_member<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    guild: GuildId,
    user: UserId,
) -> sqlx::Result<Option<Member>> {
    let q = format!(
        "{} WHERE m.guild_id = $1 AND m.user_id = $2",
        member_select()
    );
    sqlx::query(&q)
        .bind(guild.0)
        .bind(user.0)
        .fetch_optional(db)
        .await?
        .map(|r| member_from_row(&r))
        .transpose()
}

pub async fn load_members_by_ids(
    db: &PgPool,
    guild: GuildId,
    users: &[UserId],
) -> sqlx::Result<Vec<Member>> {
    let q = format!(
        "{} WHERE m.guild_id = $1 AND m.user_id = ANY($2)",
        member_select()
    );
    let ids: Vec<uuid::Uuid> = users.iter().map(|u| u.0).collect();
    let rows = sqlx::query(&q)
        .bind(guild.0)
        .bind(ids)
        .fetch_all(db)
        .await?;
    rows.iter().map(member_from_row).collect()
}

pub async fn guild_member_ids(db: &PgPool, guild: GuildId) -> sqlx::Result<Vec<UserId>> {
    let ids: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT user_id FROM members WHERE guild_id = $1")
            .bind(guild.0)
            .fetch_all(db)
            .await?;
    Ok(ids.into_iter().map(UserId).collect())
}

// ─── channels ─────────────────────────────────────────────────────────────

pub fn channel_from_row(r: &PgRow) -> sqlx::Result<Channel> {
    let kind: ChannelKind =
        enum_from_str(r.try_get::<String, _>("kind")?.as_str()).unwrap_or(ChannelKind::Text);
    let tags: serde_json::Value = r.try_get("available_tags")?;
    let thread = if kind.is_thread() {
        let applied: Vec<uuid::Uuid> = r.try_get("applied_tags")?;
        Some(ThreadMeta {
            owner_id: UserId(
                r.try_get::<Option<uuid::Uuid>, _>("owner_id")?
                    .unwrap_or_default(),
            ),
            starter_message_id: r
                .try_get::<Option<uuid::Uuid>, _>("starter_message_id")?
                .map(MessageId),
            archived: r.try_get("archived")?,
            locked: r.try_get("locked")?,
            message_count: r.try_get::<i32, _>("message_count")? as u32,
            member_count: r
                .try_get::<Option<i64>, _>("thread_member_count")
                .ok()
                .flatten()
                .unwrap_or(0) as u32,
            applied_tags: applied.into_iter().map(ForumTagId).collect(),
            created_at: r.try_get("created_at")?,
            archived_at: r.try_get("archived_at")?,
        })
    } else {
        None
    };
    Ok(Channel {
        id: ChannelId(r.try_get("id")?),
        kind,
        guild_id: r.try_get::<Option<uuid::Uuid>, _>("guild_id")?.map(GuildId),
        name: r.try_get("name")?,
        topic: r.try_get("topic")?,
        position: r.try_get("position")?,
        parent_id: r
            .try_get::<Option<uuid::Uuid>, _>("parent_id")?
            .map(ChannelId),
        nsfw: r.try_get("nsfw")?,
        slowmode_secs: r.try_get::<i32, _>("slowmode_secs")? as u32,
        e2ee: r.try_get("e2ee")?,
        overwrites: vec![],
        last_message_id: r
            .try_get::<Option<uuid::Uuid>, _>("last_message_id")?
            .map(MessageId),
        bitrate: r.try_get::<Option<i32>, _>("bitrate")?.map(|b| b as u32),
        user_limit: r.try_get::<Option<i32>, _>("user_limit")?.map(|b| b as u32),
        recipients: vec![],
        owner_id: if kind == ChannelKind::GroupDm {
            r.try_get::<Option<uuid::Uuid>, _>("owner_id")?.map(UserId)
        } else {
            None
        },
        icon: asset(r.try_get("icon_key")?, false),
        available_tags: serde_json::from_value(tags).unwrap_or_default(),
        thread,
        followed: vec![],
    })
}

const CHANNEL_SELECT: &str = "SELECT c.*, (SELECT count(*) FROM thread_members tm WHERE tm.channel_id = c.id) AS thread_member_count FROM channels c";

async fn fill_channels(db: &PgPool, chans: &mut [Channel]) -> sqlx::Result<()> {
    if chans.is_empty() {
        return Ok(());
    }
    let ids: Vec<uuid::Uuid> = chans.iter().map(|c| c.id.0).collect();
    let ows: Vec<(uuid::Uuid, String, uuid::Uuid, i64, i64)> = sqlx::query_as(
        "SELECT channel_id, target_kind, target_id, allow, deny FROM permission_overwrites WHERE channel_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    for (cid, kind, tid, allow, deny) in ows {
        if let Some(c) = chans.iter_mut().find(|c| c.id.0 == cid) {
            let target = if kind == "member" {
                OverwriteTarget::Member(UserId(tid))
            } else {
                OverwriteTarget::Role(RoleId(tid))
            };
            c.overwrites.push(PermissionOverwrite {
                target,
                allow: Permissions::from_bits_truncate(allow as u64),
                deny: Permissions::from_bits_truncate(deny as u64),
            });
        }
    }
    let private: Vec<uuid::Uuid> = chans
        .iter()
        .filter(|c| c.kind.is_private())
        .map(|c| c.id.0)
        .collect();
    if !private.is_empty() {
        let q = format!(
            "SELECT cr.channel_id AS cid, {} FROM channel_recipients cr JOIN users u ON u.id = cr.user_id WHERE cr.channel_id = ANY($1)",
            user_cols("u", "u_")
        );
        for r in sqlx::query(&q).bind(&private).fetch_all(db).await? {
            let cid: uuid::Uuid = r.try_get("cid")?;
            let u = user_from_row(&r, "u_")?;
            if let Some(c) = chans.iter_mut().find(|c| c.id.0 == cid) {
                c.recipients.push(u);
            }
        }
    }
    let follows: Vec<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
        "SELECT target_channel_id, source_channel_id FROM channel_follows WHERE target_channel_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
    for (t, s) in follows {
        if let Some(c) = chans.iter_mut().find(|c| c.id.0 == t) {
            c.followed.push(ChannelId(s));
        }
    }
    Ok(())
}

pub async fn load_channel(db: &PgPool, id: ChannelId) -> sqlx::Result<Option<Channel>> {
    let q = format!("{CHANNEL_SELECT} WHERE c.id = $1");
    let Some(r) = sqlx::query(&q).bind(id.0).fetch_optional(db).await? else {
        return Ok(None);
    };
    let mut v = vec![channel_from_row(&r)?];
    fill_channels(db, &mut v).await?;
    Ok(v.pop())
}

/// All non-thread channels of a guild (threads are fetched separately).
pub async fn load_guild_channels(db: &PgPool, guild: GuildId) -> sqlx::Result<Vec<Channel>> {
    let q = format!(
        "{CHANNEL_SELECT} WHERE c.guild_id = $1 AND c.kind NOT IN ('public_thread', 'private_thread') ORDER BY c.position, c.id"
    );
    let rows = sqlx::query(&q).bind(guild.0).fetch_all(db).await?;
    let mut v = rows
        .iter()
        .map(channel_from_row)
        .collect::<sqlx::Result<Vec<_>>>()?;
    fill_channels(db, &mut v).await?;
    Ok(v)
}

pub async fn load_threads(
    db: &PgPool,
    parent: ChannelId,
    archived: bool,
) -> sqlx::Result<Vec<Channel>> {
    let q = format!(
        "{CHANNEL_SELECT} WHERE c.parent_id = $1 AND c.kind IN ('public_thread','private_thread') AND c.archived = $2 ORDER BY c.last_message_id DESC NULLS LAST"
    );
    let rows = sqlx::query(&q)
        .bind(parent.0)
        .bind(archived)
        .fetch_all(db)
        .await?;
    let mut v = rows
        .iter()
        .map(channel_from_row)
        .collect::<sqlx::Result<Vec<_>>>()?;
    fill_channels(db, &mut v).await?;
    Ok(v)
}

/// DMs / group DMs the user participates in (not closed).
pub async fn load_private_channels(db: &PgPool, user: UserId) -> sqlx::Result<Vec<Channel>> {
    let q = format!(
        "{CHANNEL_SELECT} JOIN channel_recipients me ON me.channel_id = c.id AND me.user_id = $1 AND NOT me.closed
         ORDER BY c.last_message_id DESC NULLS LAST"
    );
    let rows = sqlx::query(&q).bind(user.0).fetch_all(db).await?;
    let mut v = rows
        .iter()
        .map(channel_from_row)
        .collect::<sqlx::Result<Vec<_>>>()?;
    fill_channels(db, &mut v).await?;
    Ok(v)
}

pub async fn channel_recipient_ids(db: &PgPool, channel: ChannelId) -> sqlx::Result<Vec<UserId>> {
    let ids: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT user_id FROM channel_recipients WHERE channel_id = $1")
            .bind(channel.0)
            .fetch_all(db)
            .await?;
    Ok(ids.into_iter().map(UserId).collect())
}

// ─── audit log ────────────────────────────────────────────────────────────

pub async fn audit<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    guild: GuildId,
    actor: Option<UserId>,
    action: AuditAction,
    target: Option<String>,
    changes: serde_json::Value,
    reason: Option<String>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO audit_log (id, guild_id, actor_id, action, target_id, changes, reason) VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(AuditLogId::new().0)
    .bind(guild.0)
    .bind(actor.map(|a| a.0))
    .bind(enum_str(&action))
    .bind(target)
    .bind(changes)
    .bind(reason.map(|r| r.chars().take(512).collect::<String>()))
    .execute(db)
    .await?;
    Ok(())
}

// ─── community-core helpers ───────────────────────────────────────────────

/// Kind of `channel` if it belongs to `guild` (threads included).
pub async fn channel_kind_in_guild<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    guild: GuildId,
    channel: ChannelId,
) -> sqlx::Result<Option<ChannelKind>> {
    let kind: Option<String> =
        sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1 AND guild_id = $2")
            .bind(channel.0)
            .bind(guild.0)
            .fetch_optional(db)
            .await?;
    Ok(kind.and_then(|k| enum_from_str(&k)))
}

/// Escape `%`, `_` and `\` for use in a `LIKE … ESCAPE '\'` pattern.
pub fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `user`'s relationship row towards `other`, if any.
pub async fn relationship_kind<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    user: UserId,
    other: UserId,
) -> sqlx::Result<Option<RelationshipKind>> {
    let kind: Option<String> =
        sqlx::query_scalar("SELECT kind FROM relationships WHERE user_id = $1 AND other_id = $2")
            .bind(user.0)
            .bind(other.0)
            .fetch_optional(db)
            .await?;
    Ok(kind.and_then(|k| enum_from_str(&k)))
}

/// Either user has blocked the other.
pub async fn blocked_either<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    a: UserId,
    b: UserId,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM relationships WHERE kind = 'blocked'
           AND ((user_id = $1 AND other_id = $2) OR (user_id = $2 AND other_id = $1)))",
    )
    .bind(a.0)
    .bind(b.0)
    .fetch_one(db)
    .await
}

/// The two users share at least one guild.
pub async fn share_guild<'e, E: Executor<'e, Database = Postgres>>(
    db: E,
    a: UserId,
    b: UserId,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM members x JOIN members y ON x.guild_id = y.guild_id
           WHERE x.user_id = $1 AND y.user_id = $2)",
    )
    .bind(a.0)
    .bind(b.0)
    .fetch_one(db)
    .await
}

/// Audit `changes` from a PATCH body: `{ field: { old, new } }` for every field
/// present in the (serialised) request, with `old` looked up in the current model.
pub fn audit_changes<A: serde::Serialize, B: serde::Serialize>(
    current: &A,
    req: &B,
) -> serde_json::Value {
    let old = serde_json::to_value(current).unwrap_or_default();
    let mut out = serde_json::Map::new();
    if let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(req) {
        for (k, new) in fields {
            let prev = old.get(&k).cloned().unwrap_or(serde_json::Value::Null);
            if prev != new {
                out.insert(k, serde_json::json!({ "old": prev, "new": new }));
            }
        }
    }
    serde_json::Value::Object(out)
}

/// Load a channel, failing with `not_found` if it vanished.
pub async fn require_channel_row(db: &PgPool, id: ChannelId) -> crate::ApiResult<Channel> {
    load_channel(db, id)
        .await?
        .ok_or_else(|| crate::ApiError::not_found("channel"))
}
