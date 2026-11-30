//! Permission service: cached guild snapshots + per-member role cache, used by
//! every handler and by the gateway to filter event fan-out.
//!
//! **Invalidation is mandatory**: any handler that changes roles, channels,
//! overwrites, ownership, or a member's roles/timeout must call
//! [`PermService::invalidate_guild`] / [`PermService::invalidate_member`].

use crate::error::{ApiError, ApiResult};
use dashmap::DashMap;
use miackalvin_proto::models::ChannelKind;
use miackalvin_proto::permissions::*;
use miackalvin_proto::*;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct ChannelInfo {
    pub id: ChannelId,
    pub kind: ChannelKind,
    pub parent_id: Option<ChannelId>,
    pub overwrites: Vec<PermissionOverwrite>,
    pub e2ee: bool,
    pub nsfw: bool,
    pub slowmode_secs: u32,
    /// Thread owner.
    pub owner_id: Option<UserId>,
    pub archived: bool,
    pub locked: bool,
}

#[derive(Debug)]
pub struct GuildSnapshot {
    pub guild_id: GuildId,
    pub owner_id: UserId,
    pub roles: Vec<RolePerms>,
    pub channels: HashMap<ChannelId, ChannelInfo>,
}

#[derive(Clone, Debug)]
pub struct MemberPerm {
    pub roles: Vec<RoleId>,
    pub timeout_until: Option<chrono::DateTime<chrono::Utc>>,
    pub pending: bool,
}

impl MemberPerm {
    pub fn timed_out(&self) -> bool {
        self.timeout_until.is_some_and(|t| t > chrono::Utc::now())
    }
}

/// Result of a successful channel access check.
#[derive(Clone, Debug)]
pub struct ChannelAccess {
    pub channel_id: ChannelId,
    pub guild_id: Option<GuildId>,
    pub kind: ChannelKind,
    pub parent_id: Option<ChannelId>,
    pub perms: Permissions,
    pub e2ee: bool,
    pub nsfw: bool,
    pub slowmode_secs: u32,
    pub archived: bool,
    pub locked: bool,
    pub owner_id: Option<UserId>,
}

impl ChannelAccess {
    pub fn require(&self, p: Permissions) -> ApiResult<()> {
        if self.perms.contains(p) {
            Ok(())
        } else {
            Err(ApiError::missing(p - self.perms))
        }
    }
    pub fn has(&self, p: Permissions) -> bool {
        self.perms.contains(p)
    }
}

/// Result of a successful guild-level check.
#[derive(Clone, Debug)]
pub struct GuildAccess {
    pub snapshot: Arc<GuildSnapshot>,
    pub member: Arc<MemberPerm>,
    pub user_id: UserId,
    pub perms: Permissions,
}

impl GuildAccess {
    pub fn is_owner(&self) -> bool {
        self.snapshot.owner_id == self.user_id
    }
    pub fn ctx(&self) -> PermissionContext<'_> {
        PermissionContext {
            guild_id: self.snapshot.guild_id,
            owner_id: self.snapshot.owner_id,
            user_id: self.user_id,
            guild_roles: &self.snapshot.roles,
            member_roles: &self.member.roles,
            timed_out: self.member.timed_out(),
        }
    }
    pub fn highest_position(&self) -> i32 {
        self.ctx().highest_position()
    }
    pub fn require(&self, p: Permissions) -> ApiResult<()> {
        if self.perms.contains(p) {
            Ok(())
        } else {
            Err(ApiError::missing(p - self.perms))
        }
    }
}

pub struct PermService {
    db: PgPool,
    guilds: DashMap<GuildId, Arc<GuildSnapshot>>,
    members: DashMap<(GuildId, UserId), Option<Arc<MemberPerm>>>,
    /// channel → owning guild (None = private channel)
    channel_guild: DashMap<ChannelId, Option<GuildId>>,
}

impl PermService {
    pub fn new(db: PgPool) -> Self {
        Self {
            db,
            guilds: DashMap::new(),
            members: DashMap::new(),
            channel_guild: DashMap::new(),
        }
    }

    pub fn invalidate_guild(&self, g: GuildId) {
        self.guilds.remove(&g);
    }
    pub fn invalidate_member(&self, g: GuildId, u: UserId) {
        self.members.remove(&(g, u));
    }
    pub fn invalidate_channel(&self, c: ChannelId) {
        if let Some((_, Some(g))) = self.channel_guild.remove(&c) {
            self.invalidate_guild(g);
        }
    }
    /// Drop everything for a deleted guild.
    pub fn forget_guild(&self, g: GuildId) {
        self.guilds.remove(&g);
        self.members.retain(|(gg, _), _| *gg != g);
        self.channel_guild.retain(|_, v| *v != Some(g));
    }

    pub async fn snapshot(&self, g: GuildId) -> ApiResult<Arc<GuildSnapshot>> {
        if let Some(s) = self.guilds.get(&g) {
            return Ok(s.clone());
        }
        let owner: Option<uuid::Uuid> =
            sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = $1")
                .bind(g.0)
                .fetch_optional(&self.db)
                .await?;
        let owner = owner.ok_or_else(|| ApiError::not_found("guild"))?;
        let roles: Vec<(uuid::Uuid, i32, i64)> =
            sqlx::query_as("SELECT id, position, permissions FROM roles WHERE guild_id = $1")
                .bind(g.0)
                .fetch_all(&self.db)
                .await?;
        let chans: Vec<(uuid::Uuid, String, Option<uuid::Uuid>, bool, bool, i32, Option<uuid::Uuid>, bool, bool)> = sqlx::query_as(
            "SELECT id, kind, parent_id, e2ee, nsfw, slowmode_secs, owner_id, archived, locked FROM channels WHERE guild_id = $1",
        )
        .bind(g.0)
        .fetch_all(&self.db)
        .await?;
        let ows: Vec<(uuid::Uuid, String, uuid::Uuid, i64, i64)> = sqlx::query_as(
            "SELECT o.channel_id, o.target_kind, o.target_id, o.allow, o.deny
             FROM permission_overwrites o JOIN channels c ON c.id = o.channel_id WHERE c.guild_id = $1",
        )
        .bind(g.0)
        .fetch_all(&self.db)
        .await?;
        let mut channels: HashMap<ChannelId, ChannelInfo> = chans
            .into_iter()
            .map(
                |(id, kind, parent, e2ee, nsfw, slow, owner, archived, locked)| {
                    let kind = serde_json::from_value(serde_json::Value::String(kind))
                        .unwrap_or(ChannelKind::Text);
                    (
                        ChannelId(id),
                        ChannelInfo {
                            id: ChannelId(id),
                            kind,
                            parent_id: parent.map(ChannelId),
                            overwrites: vec![],
                            e2ee,
                            nsfw,
                            slowmode_secs: slow.max(0) as u32,
                            owner_id: owner.map(UserId),
                            archived,
                            locked,
                        },
                    )
                },
            )
            .collect();
        for (cid, kind, tid, allow, deny) in ows {
            if let Some(c) = channels.get_mut(&ChannelId(cid)) {
                c.overwrites.push(PermissionOverwrite {
                    target: if kind == "member" {
                        OverwriteTarget::Member(UserId(tid))
                    } else {
                        OverwriteTarget::Role(RoleId(tid))
                    },
                    allow: Permissions::from_bits_truncate(allow as u64),
                    deny: Permissions::from_bits_truncate(deny as u64),
                });
            }
        }
        for id in channels.keys() {
            self.channel_guild.insert(*id, Some(g));
        }
        let snap = Arc::new(GuildSnapshot {
            guild_id: g,
            owner_id: UserId(owner),
            roles: roles
                .into_iter()
                .map(|(id, position, p)| RolePerms {
                    id: RoleId(id),
                    position,
                    permissions: Permissions::from_bits_truncate(p as u64),
                })
                .collect(),
            channels,
        });
        self.guilds.insert(g, snap.clone());
        Ok(snap)
    }

    pub async fn member(&self, g: GuildId, u: UserId) -> ApiResult<Option<Arc<MemberPerm>>> {
        if let Some(m) = self.members.get(&(g, u)) {
            return Ok(m.clone());
        }
        let row: Option<(Option<chrono::DateTime<chrono::Utc>>, bool, Vec<uuid::Uuid>)> = sqlx::query_as(
            "SELECT m.timeout_until, m.pending,
                    COALESCE((SELECT array_agg(role_id) FROM member_roles r WHERE r.guild_id = m.guild_id AND r.user_id = m.user_id), '{}')
             FROM members m WHERE m.guild_id = $1 AND m.user_id = $2",
        )
        .bind(g.0)
        .bind(u.0)
        .fetch_optional(&self.db)
        .await?;
        let m = row.map(|(timeout_until, pending, roles)| {
            Arc::new(MemberPerm {
                roles: roles.into_iter().map(RoleId).collect(),
                timeout_until,
                pending,
            })
        });
        self.members.insert((g, u), m.clone());
        Ok(m)
    }

    /// Guild-level access. `NotFound` if the user is not a member (don't leak existence).
    pub async fn guild(&self, user: UserId, g: GuildId) -> ApiResult<GuildAccess> {
        let snapshot = self.snapshot(g).await?;
        let member = self
            .member(g, user)
            .await?
            .ok_or_else(|| ApiError::not_found("guild"))?;
        let perms = PermissionContext {
            guild_id: g,
            owner_id: snapshot.owner_id,
            user_id: user,
            guild_roles: &snapshot.roles,
            member_roles: &member.roles,
            timed_out: member.timed_out(),
        }
        .base_permissions();
        Ok(GuildAccess {
            snapshot,
            member,
            user_id: user,
            perms,
        })
    }

    pub async fn require_guild(
        &self,
        user: UserId,
        g: GuildId,
        p: Permissions,
    ) -> ApiResult<GuildAccess> {
        let a = self.guild(user, g).await?;
        a.require(p)?;
        Ok(a)
    }

    async fn channel_guild(&self, c: ChannelId) -> ApiResult<Option<GuildId>> {
        if let Some(g) = self.channel_guild.get(&c) {
            return Ok(*g);
        }
        let row: Option<Option<uuid::Uuid>> =
            sqlx::query_scalar("SELECT guild_id FROM channels WHERE id = $1")
                .bind(c.0)
                .fetch_optional(&self.db)
                .await?;
        let g = row
            .ok_or_else(|| ApiError::not_found("channel"))?
            .map(GuildId);
        self.channel_guild.insert(c, g);
        Ok(g)
    }

    /// Compute permissions for a guild channel from cached data, synchronously.
    /// Returns `None` if the channel is unknown in the snapshot.
    pub fn compute(
        snapshot: &GuildSnapshot,
        member: &MemberPerm,
        user: UserId,
        c: ChannelId,
    ) -> Option<Permissions> {
        let info = snapshot.channels.get(&c)?;
        // Threads inherit the parent's overwrites.
        let ow_source = if info.kind.is_thread() {
            info.parent_id
                .and_then(|p| snapshot.channels.get(&p))
                .unwrap_or(info)
        } else {
            info
        };
        // Channels inside a category without their own overwrites are synced by the client; we
        // treat the channel's own overwrites as authoritative.
        let ctx = PermissionContext {
            guild_id: snapshot.guild_id,
            owner_id: snapshot.owner_id,
            user_id: user,
            guild_roles: &snapshot.roles,
            member_roles: &member.roles,
            timed_out: member.timed_out(),
        };
        let mut p = compute_channel_permissions(&ctx, &ow_source.overwrites);
        if member.pending && !p.contains(Permissions::ADMINISTRATOR) {
            // Members who haven't completed rules screening can only read.
            p &= Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
        }
        Some(p)
    }

    /// Channel access for `user`. `NotFound` if they can't see it.
    pub async fn channel(&self, user: UserId, c: ChannelId) -> ApiResult<ChannelAccess> {
        match self.channel_guild(c).await? {
            None => self.private_channel(user, c).await,
            Some(g) => {
                let snapshot = self.snapshot(g).await?;
                let member = self
                    .member(g, user)
                    .await?
                    .ok_or_else(|| ApiError::not_found("channel"))?;
                let info = match snapshot.channels.get(&c) {
                    Some(i) => i.clone(),
                    None => {
                        // created after the snapshot was taken
                        self.invalidate_guild(g);
                        let s2 = self.snapshot(g).await?;
                        s2.channels
                            .get(&c)
                            .cloned()
                            .ok_or_else(|| ApiError::not_found("channel"))?
                    }
                };
                let snapshot = self.snapshot(g).await?;
                let perms = Self::compute(&snapshot, &member, user, c).unwrap_or_default();
                if !perms.contains(Permissions::VIEW_CHANNEL) {
                    return Err(ApiError::not_found("channel"));
                }
                if info.kind == ChannelKind::PrivateThread
                    && !perms.contains(Permissions::MANAGE_THREADS)
                {
                    let joined: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM thread_members WHERE channel_id = $1 AND user_id = $2)",
                    )
                    .bind(c.0)
                    .bind(user.0)
                    .fetch_one(&self.db)
                    .await?;
                    if !joined && info.owner_id != Some(user) {
                        return Err(ApiError::not_found("channel"));
                    }
                }
                Ok(ChannelAccess {
                    channel_id: c,
                    guild_id: Some(g),
                    kind: info.kind,
                    parent_id: info.parent_id,
                    perms,
                    e2ee: info.e2ee,
                    nsfw: info.nsfw,
                    slowmode_secs: info.slowmode_secs,
                    archived: info.archived,
                    locked: info.locked,
                    owner_id: info.owner_id,
                })
            }
        }
    }

    async fn private_channel(&self, user: UserId, c: ChannelId) -> ApiResult<ChannelAccess> {
        let row: Option<(String, bool, Option<uuid::Uuid>)> = sqlx::query_as(
            "SELECT c.kind, c.e2ee, c.owner_id FROM channels c
             JOIN channel_recipients r ON r.channel_id = c.id AND r.user_id = $2
             WHERE c.id = $1",
        )
        .bind(c.0)
        .bind(user.0)
        .fetch_optional(&self.db)
        .await?;
        let (kind, e2ee, owner) = row.ok_or_else(|| ApiError::not_found("channel"))?;
        let kind: ChannelKind =
            serde_json::from_value(serde_json::Value::String(kind)).unwrap_or(ChannelKind::Dm);
        let mut perms = Permissions::DM;
        if kind == ChannelKind::GroupDm && owner == Some(user.0) {
            perms |= Permissions::MANAGE_CHANNELS | Permissions::KICK_MEMBERS;
        }
        // Blocked in a 1:1 DM → read-only.
        if kind == ChannelKind::Dm {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM relationships rel JOIN channel_recipients r ON r.user_id = rel.other_id
                 WHERE r.channel_id = $1 AND rel.user_id <> rel.other_id AND rel.kind = 'blocked'
                   AND (rel.user_id = $2 OR rel.other_id = $2))",
            )
            .bind(c.0)
            .bind(user.0)
            .fetch_one(&self.db)
            .await?;
            if blocked {
                perms = Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
            }
        }
        Ok(ChannelAccess {
            channel_id: c,
            guild_id: None,
            kind,
            parent_id: None,
            perms,
            e2ee,
            nsfw: false,
            slowmode_secs: 0,
            archived: false,
            locked: false,
            owner_id: owner.map(UserId),
        })
    }

    pub async fn require_channel(
        &self,
        user: UserId,
        c: ChannelId,
        p: Permissions,
    ) -> ApiResult<ChannelAccess> {
        let a = self.channel(user, c).await?;
        a.require(p)?;
        Ok(a)
    }
}
