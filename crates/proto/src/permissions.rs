//! Permission bitflags and the canonical resolution algorithm.
//!
//! The algorithm (shared verbatim by server and client):
//! 1. Guild owner ⇒ all permissions.
//! 2. Base = `@everyone` role ∪ every role the member has.
//! 3. `ADMINISTRATOR` in base ⇒ all permissions.
//! 4. Apply channel overwrites in order: `@everyone` overwrite, then the union
//!    of all of the member's role overwrites (deny first, then allow), then the
//!    member-specific overwrite (deny, then allow).
//! 5. Implicit rules: no `VIEW_CHANNEL` ⇒ nothing; no `SEND_MESSAGES` ⇒ strip
//!    send-dependent bits; no `CONNECT` ⇒ strip voice-dependent bits.
//! 6. Timed-out members keep only `VIEW_CHANNEL | READ_MESSAGE_HISTORY`.

use crate::ids::{GuildId, RoleId, UserId};
use serde::{Deserialize, Serialize};

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
    pub struct Permissions: u64 {
        // ── general ──────────────────────────────────────────────
        const CREATE_INVITE              = 1 << 0;
        const KICK_MEMBERS               = 1 << 1;
        const BAN_MEMBERS                = 1 << 2;
        const ADMINISTRATOR              = 1 << 3;
        const MANAGE_CHANNELS            = 1 << 4;
        const MANAGE_GUILD               = 1 << 5;
        const ADD_REACTIONS              = 1 << 6;
        const VIEW_AUDIT_LOG             = 1 << 7;
        const PRIORITY_SPEAKER           = 1 << 8;
        const STREAM                     = 1 << 9;
        const VIEW_CHANNEL               = 1 << 10;
        const SEND_MESSAGES              = 1 << 11;
        const SEND_TTS_MESSAGES          = 1 << 12;
        const MANAGE_MESSAGES            = 1 << 13;
        const EMBED_LINKS                = 1 << 14;
        const ATTACH_FILES               = 1 << 15;
        const READ_MESSAGE_HISTORY       = 1 << 16;
        const MENTION_EVERYONE           = 1 << 17;
        const USE_EXTERNAL_EMOJIS        = 1 << 18;
        const VIEW_GUILD_INSIGHTS        = 1 << 19;
        // ── voice ────────────────────────────────────────────────
        const CONNECT                    = 1 << 20;
        const SPEAK                      = 1 << 21;
        const MUTE_MEMBERS               = 1 << 22;
        const DEAFEN_MEMBERS             = 1 << 23;
        const MOVE_MEMBERS               = 1 << 24;
        const USE_VAD                    = 1 << 25;
        // ── members ──────────────────────────────────────────────
        const CHANGE_NICKNAME            = 1 << 26;
        const MANAGE_NICKNAMES           = 1 << 27;
        const MANAGE_ROLES               = 1 << 28;
        const MANAGE_WEBHOOKS            = 1 << 29;
        /// Emoji, stickers, sounds and guild GIFs.
        const MANAGE_EXPRESSIONS         = 1 << 30;
        const USE_APPLICATION_COMMANDS   = 1 << 31;
        const REQUEST_TO_SPEAK           = 1 << 32;
        const MANAGE_EVENTS              = 1 << 33;
        const MANAGE_THREADS             = 1 << 34;
        const CREATE_PUBLIC_THREADS      = 1 << 35;
        const CREATE_PRIVATE_THREADS     = 1 << 36;
        const USE_EXTERNAL_STICKERS      = 1 << 37;
        const SEND_MESSAGES_IN_THREADS   = 1 << 38;
        const USE_EMBEDDED_ACTIVITIES    = 1 << 39;
        const MODERATE_MEMBERS           = 1 << 40;
        const USE_SOUNDBOARD             = 1 << 42;
        const CREATE_EXPRESSIONS         = 1 << 43;
        const CREATE_EVENTS              = 1 << 44;
        const USE_EXTERNAL_SOUNDS        = 1 << 45;
        const SEND_VOICE_MESSAGES        = 1 << 46;
        const SEND_POLLS                 = 1 << 49;
        const USE_EXTERNAL_APPS          = 1 << 50;
        /// Pin/unpin without full MANAGE_MESSAGES.
        const PIN_MESSAGES               = 1 << 51;
        const SEND_GIFS                  = 1 << 52;
    }
}

impl Permissions {
    /// Defaults granted to `@everyone` in a freshly created guild.
    pub const DEFAULT_EVERYONE: Self = Self::from_bits_truncate(
        Self::CREATE_INVITE.bits()
            | Self::ADD_REACTIONS.bits()
            | Self::STREAM.bits()
            | Self::VIEW_CHANNEL.bits()
            | Self::SEND_MESSAGES.bits()
            | Self::EMBED_LINKS.bits()
            | Self::ATTACH_FILES.bits()
            | Self::READ_MESSAGE_HISTORY.bits()
            | Self::USE_EXTERNAL_EMOJIS.bits()
            | Self::CONNECT.bits()
            | Self::SPEAK.bits()
            | Self::USE_VAD.bits()
            | Self::CHANGE_NICKNAME.bits()
            | Self::USE_APPLICATION_COMMANDS.bits()
            | Self::REQUEST_TO_SPEAK.bits()
            | Self::CREATE_PUBLIC_THREADS.bits()
            | Self::CREATE_PRIVATE_THREADS.bits()
            | Self::USE_EXTERNAL_STICKERS.bits()
            | Self::SEND_MESSAGES_IN_THREADS.bits()
            | Self::USE_SOUNDBOARD.bits()
            | Self::USE_EXTERNAL_SOUNDS.bits()
            | Self::CREATE_EXPRESSIONS.bits()
            | Self::CREATE_EVENTS.bits()
            | Self::SEND_VOICE_MESSAGES.bits()
            | Self::SEND_POLLS.bits()
            | Self::USE_EXTERNAL_APPS.bits()
            | Self::SEND_GIFS.bits(),
    );

    /// Bits that only make sense if the member can send messages.
    pub const SEND_DEPENDENT: Self = Self::from_bits_truncate(
        Self::SEND_TTS_MESSAGES.bits()
            | Self::EMBED_LINKS.bits()
            | Self::ATTACH_FILES.bits()
            | Self::MENTION_EVERYONE.bits()
            | Self::SEND_VOICE_MESSAGES.bits()
            | Self::SEND_POLLS.bits()
            | Self::SEND_GIFS.bits(),
    );

    /// Bits that only make sense if the member can connect to voice.
    pub const VOICE_DEPENDENT: Self = Self::from_bits_truncate(
        Self::SPEAK.bits()
            | Self::STREAM.bits()
            | Self::USE_VAD.bits()
            | Self::PRIORITY_SPEAKER.bits()
            | Self::MUTE_MEMBERS.bits()
            | Self::DEAFEN_MEMBERS.bits()
            | Self::MOVE_MEMBERS.bits()
            | Self::USE_SOUNDBOARD.bits()
            | Self::USE_EXTERNAL_SOUNDS.bits()
            | Self::REQUEST_TO_SPEAK.bits(),
    );

    /// What a timed-out member retains.
    pub const TIMEOUT_ALLOWED: Self =
        Self::from_bits_truncate(Self::VIEW_CHANNEL.bits() | Self::READ_MESSAGE_HISTORY.bits());

    /// Permissions that are guild-wide and never affected by channel overwrites.
    pub const GUILD_ONLY: Self = Self::from_bits_truncate(
        Self::KICK_MEMBERS.bits()
            | Self::BAN_MEMBERS.bits()
            | Self::ADMINISTRATOR.bits()
            | Self::MANAGE_GUILD.bits()
            | Self::VIEW_AUDIT_LOG.bits()
            | Self::VIEW_GUILD_INSIGHTS.bits()
            | Self::CHANGE_NICKNAME.bits()
            | Self::MANAGE_NICKNAMES.bits()
            | Self::MODERATE_MEMBERS.bits(),
    );

    /// Permissions granted to every participant of a DM / group DM.
    pub const DM: Self = Self::from_bits_truncate(
        Self::VIEW_CHANNEL.bits()
            | Self::SEND_MESSAGES.bits()
            | Self::EMBED_LINKS.bits()
            | Self::ATTACH_FILES.bits()
            | Self::READ_MESSAGE_HISTORY.bits()
            | Self::ADD_REACTIONS.bits()
            | Self::USE_EXTERNAL_EMOJIS.bits()
            | Self::USE_EXTERNAL_STICKERS.bits()
            | Self::CONNECT.bits()
            | Self::SPEAK.bits()
            | Self::STREAM.bits()
            | Self::USE_VAD.bits()
            | Self::USE_SOUNDBOARD.bits()
            | Self::USE_EXTERNAL_SOUNDS.bits()
            | Self::SEND_VOICE_MESSAGES.bits()
            | Self::SEND_POLLS.bits()
            | Self::SEND_GIFS.bits()
            | Self::PIN_MESSAGES.bits(),
    );
}

// Serialise as a decimal string so JS-side tooling never loses precision.
impl Serialize for Permissions {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.bits().to_string())
    }
}

impl<'de> Deserialize<'de> for Permissions {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            S(String),
            N(u64),
        }
        let bits = match Repr::deserialize(d)? {
            Repr::S(s) => s.parse::<u64>().map_err(serde::de::Error::custom)?,
            Repr::N(n) => n,
        };
        Ok(Permissions::from_bits_truncate(bits))
    }
}

/// Target of a channel permission overwrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum OverwriteTarget {
    Role(RoleId),
    Member(UserId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionOverwrite {
    pub target: OverwriteTarget,
    pub allow: Permissions,
    pub deny: Permissions,
}

/// Minimal role information needed for permission computation.
#[derive(Clone, Copy, Debug)]
pub struct RolePerms {
    pub id: RoleId,
    pub position: i32,
    pub permissions: Permissions,
}

/// Everything needed to compute a member's permissions in a guild.
#[derive(Clone, Debug)]
pub struct PermissionContext<'a> {
    pub guild_id: GuildId,
    pub owner_id: UserId,
    pub user_id: UserId,
    /// All roles of the guild, including `@everyone`.
    pub guild_roles: &'a [RolePerms],
    /// Roles the member holds (need not include `@everyone`).
    pub member_roles: &'a [RoleId],
    /// True if the member is currently timed out.
    pub timed_out: bool,
}

impl PermissionContext<'_> {
    fn role(&self, id: RoleId) -> Option<&RolePerms> {
        self.guild_roles.iter().find(|r| r.id == id)
    }

    /// Guild-level (channel-independent) permissions.
    pub fn base_permissions(&self) -> Permissions {
        if self.user_id == self.owner_id {
            return Permissions::all();
        }
        let mut perms = self
            .role(self.guild_id.everyone_role())
            .map(|r| r.permissions)
            .unwrap_or_default();
        for rid in self.member_roles {
            if let Some(r) = self.role(*rid) {
                perms |= r.permissions;
            }
        }
        if perms.contains(Permissions::ADMINISTRATOR) {
            return Permissions::all();
        }
        if self.timed_out {
            perms &= Permissions::TIMEOUT_ALLOWED;
        }
        perms
    }

    /// Position of the member's highest role (`@everyone` is 0). Owner is `i32::MAX`.
    pub fn highest_position(&self) -> i32 {
        if self.user_id == self.owner_id {
            return i32::MAX;
        }
        self.member_roles
            .iter()
            .filter_map(|r| self.role(*r))
            .map(|r| r.position)
            .max()
            .unwrap_or(0)
    }
}

/// Compute effective permissions in a channel given its overwrites.
pub fn compute_channel_permissions(
    ctx: &PermissionContext<'_>,
    overwrites: &[PermissionOverwrite],
) -> Permissions {
    let base = ctx.base_permissions();
    if base.contains(Permissions::ADMINISTRATOR) {
        return Permissions::all();
    }
    let mut perms = base;

    // 1. @everyone overwrite
    let everyone = OverwriteTarget::Role(ctx.guild_id.everyone_role());
    if let Some(ow) = overwrites.iter().find(|o| o.target == everyone) {
        perms &= !(ow.deny - Permissions::GUILD_ONLY);
        perms |= ow.allow - Permissions::GUILD_ONLY;
    }

    // 2. role overwrites (union of all denies, then union of all allows)
    let mut allow = Permissions::empty();
    let mut deny = Permissions::empty();
    for ow in overwrites {
        if let OverwriteTarget::Role(rid) = ow.target
            && rid != ctx.guild_id.everyone_role()
            && ctx.member_roles.contains(&rid)
        {
            allow |= ow.allow;
            deny |= ow.deny;
        }
    }
    perms &= !(deny - Permissions::GUILD_ONLY);
    perms |= allow - Permissions::GUILD_ONLY;

    // 3. member overwrite
    if let Some(ow) = overwrites
        .iter()
        .find(|o| o.target == OverwriteTarget::Member(ctx.user_id))
    {
        perms &= !(ow.deny - Permissions::GUILD_ONLY);
        perms |= ow.allow - Permissions::GUILD_ONLY;
    }

    apply_implicit(perms, ctx.timed_out)
}

fn apply_implicit(mut perms: Permissions, timed_out: bool) -> Permissions {
    if timed_out {
        perms &= Permissions::TIMEOUT_ALLOWED;
    }
    if !perms.contains(Permissions::VIEW_CHANNEL) {
        return Permissions::empty();
    }
    if !perms.contains(Permissions::SEND_MESSAGES) {
        perms -= Permissions::SEND_DEPENDENT;
    }
    if !perms.contains(Permissions::CONNECT) {
        perms -= Permissions::VOICE_DEPENDENT;
    }
    perms
}

/// Can `actor` perform a moderation action (kick/ban/timeout/role edit) on `target`?
/// Requires a strictly higher top role, and nobody can act on the owner.
pub fn can_act_on(actor: &PermissionContext<'_>, target: &PermissionContext<'_>) -> bool {
    if target.user_id == target.owner_id {
        return false;
    }
    if actor.user_id == actor.owner_id {
        return true;
    }
    actor.highest_position() > target.highest_position()
}

/// Can `actor` assign / edit a role at `role_position` with `role_perms`?
/// The role must be below the actor's highest role and the actor must hold every
/// permission it would grant (unless the actor is owner/admin).
pub fn can_manage_role(
    actor: &PermissionContext<'_>,
    role_position: i32,
    role_perms: Permissions,
) -> bool {
    let base = actor.base_permissions();
    if actor.user_id == actor.owner_id {
        return true;
    }
    if !base.contains(Permissions::MANAGE_ROLES) {
        return false;
    }
    if role_position >= actor.highest_position() {
        return false;
    }
    base.contains(Permissions::ADMINISTRATOR) || base.contains(role_perms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn ids() -> (GuildId, UserId, UserId) {
        (GuildId::new(), UserId::new(), UserId::new())
    }

    #[test]
    fn owner_has_everything() {
        let (g, owner, _) = ids();
        let roles = [RolePerms {
            id: g.everyone_role(),
            position: 0,
            permissions: Permissions::empty(),
        }];
        let ctx = PermissionContext {
            guild_id: g,
            owner_id: owner,
            user_id: owner,
            guild_roles: &roles,
            member_roles: &[],
            timed_out: false,
        };
        let deny_all = [PermissionOverwrite {
            target: OverwriteTarget::Member(owner),
            allow: Permissions::empty(),
            deny: Permissions::all(),
        }];
        assert_eq!(
            compute_channel_permissions(&ctx, &deny_all),
            Permissions::all()
        );
    }

    #[test]
    fn everyone_defaults_and_overwrites() {
        let (g, owner, user) = ids();
        let mod_role = RoleId::new();
        let roles = [
            RolePerms {
                id: g.everyone_role(),
                position: 0,
                permissions: Permissions::DEFAULT_EVERYONE,
            },
            RolePerms {
                id: mod_role,
                position: 1,
                permissions: Permissions::MANAGE_MESSAGES,
            },
        ];
        let member_roles = [mod_role];
        let ctx = PermissionContext {
            guild_id: g,
            owner_id: owner,
            user_id: user,
            guild_roles: &roles,
            member_roles: &member_roles,
            timed_out: false,
        };
        let base = ctx.base_permissions();
        assert!(base.contains(Permissions::SEND_MESSAGES | Permissions::MANAGE_MESSAGES));
        assert!(!base.contains(Permissions::MENTION_EVERYONE));

        // Private channel: deny @everyone view, allow mod role.
        let ows = [
            PermissionOverwrite {
                target: OverwriteTarget::Role(g.everyone_role()),
                allow: Permissions::empty(),
                deny: Permissions::VIEW_CHANNEL,
            },
            PermissionOverwrite {
                target: OverwriteTarget::Role(mod_role),
                allow: Permissions::VIEW_CHANNEL,
                deny: Permissions::empty(),
            },
        ];
        assert!(compute_channel_permissions(&ctx, &ows).contains(Permissions::VIEW_CHANNEL));

        let ctx2 = PermissionContext {
            member_roles: &[],
            ..ctx.clone()
        };
        assert_eq!(
            compute_channel_permissions(&ctx2, &ows),
            Permissions::empty()
        );

        // Member-level deny beats role allow.
        let mut ows3 = ows.to_vec();
        ows3.push(PermissionOverwrite {
            target: OverwriteTarget::Member(user),
            allow: Permissions::empty(),
            deny: Permissions::SEND_MESSAGES,
        });
        let p = compute_channel_permissions(&ctx, &ows3);
        assert!(p.contains(Permissions::VIEW_CHANNEL));
        assert!(!p.contains(Permissions::SEND_MESSAGES));
        assert!(
            !p.contains(Permissions::ATTACH_FILES),
            "send-dependent bits stripped"
        );
    }

    #[test]
    fn timeout_strips_to_read_only() {
        let (g, owner, user) = ids();
        let roles = [RolePerms {
            id: g.everyone_role(),
            position: 0,
            permissions: Permissions::DEFAULT_EVERYONE,
        }];
        let ctx = PermissionContext {
            guild_id: g,
            owner_id: owner,
            user_id: user,
            guild_roles: &roles,
            member_roles: &[],
            timed_out: true,
        };
        assert_eq!(
            compute_channel_permissions(&ctx, &[]),
            Permissions::TIMEOUT_ALLOWED
        );
    }

    #[test]
    fn hierarchy() {
        let (g, owner, a) = ids();
        let b = UserId::new();
        let hi = RoleId::new();
        let lo = RoleId::new();
        let roles = [
            RolePerms {
                id: g.everyone_role(),
                position: 0,
                permissions: Permissions::DEFAULT_EVERYONE,
            },
            RolePerms {
                id: lo,
                position: 1,
                permissions: Permissions::empty(),
            },
            RolePerms {
                id: hi,
                position: 2,
                permissions: Permissions::MANAGE_ROLES | Permissions::KICK_MEMBERS,
            },
        ];
        let ra = [hi];
        let rb = [lo];
        let ca = PermissionContext {
            guild_id: g,
            owner_id: owner,
            user_id: a,
            guild_roles: &roles,
            member_roles: &ra,
            timed_out: false,
        };
        let cb = PermissionContext {
            guild_id: g,
            owner_id: owner,
            user_id: b,
            guild_roles: &roles,
            member_roles: &rb,
            timed_out: false,
        };
        let co = PermissionContext {
            guild_id: g,
            owner_id: owner,
            user_id: owner,
            guild_roles: &roles,
            member_roles: &[],
            timed_out: false,
        };
        assert!(can_act_on(&ca, &cb));
        assert!(!can_act_on(&cb, &ca));
        assert!(!can_act_on(&ca, &co));
        assert!(can_act_on(&co, &ca));
        assert!(can_manage_role(&ca, 1, Permissions::KICK_MEMBERS));
        assert!(
            !can_manage_role(&ca, 1, Permissions::BAN_MEMBERS),
            "cannot grant what you lack"
        );
        assert!(
            !can_manage_role(&ca, 2, Permissions::empty()),
            "cannot manage own top role"
        );
    }

    #[test]
    fn serde_as_string() {
        let p = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(s, format!("\"{}\"", p.bits()));
        let back: Permissions = serde_json::from_str(&s).unwrap();
        assert_eq!(back, p);
        let num: Permissions = serde_json::from_str(&p.bits().to_string()).unwrap();
        assert_eq!(num, p);
    }

    fn arb_perms() -> impl Strategy<Value = Permissions> {
        any::<u64>().prop_map(Permissions::from_bits_truncate)
    }

    proptest! {
        /// Admin always wins; never-viewable means no perms; results never exceed `all()`.
        #[test]
        fn prop_invariants(everyone in arb_perms(), role in arb_perms(), allow in arb_perms(), deny in arb_perms(), timed_out in any::<bool>()) {
            let g = GuildId::new();
            let owner = UserId::new();
            let user = UserId::new();
            let r = RoleId::new();
            let roles = [
                RolePerms { id: g.everyone_role(), position: 0, permissions: everyone },
                RolePerms { id: r, position: 1, permissions: role },
            ];
            let mr = [r];
            let ctx = PermissionContext { guild_id: g, owner_id: owner, user_id: user, guild_roles: &roles, member_roles: &mr, timed_out };
            let ows = [PermissionOverwrite { target: OverwriteTarget::Member(user), allow, deny }];
            let p = compute_channel_permissions(&ctx, &ows);
            if (everyone | role).contains(Permissions::ADMINISTRATOR) {
                prop_assert_eq!(p, Permissions::all());
            } else {
                prop_assert!(p.is_empty() || p.contains(Permissions::VIEW_CHANNEL));
                if timed_out { prop_assert!(Permissions::TIMEOUT_ALLOWED.contains(p)); }
                if !p.contains(Permissions::SEND_MESSAGES) { prop_assert!(!p.intersects(Permissions::SEND_DEPENDENT)); }
                // Overwrites never add guild-only permissions.
                prop_assert_eq!(p & Permissions::GUILD_ONLY & !(everyone | role), Permissions::empty());
            }
        }

        /// A member-level deny of a bit always removes it (for non-admins).
        #[test]
        fn prop_member_deny_wins(everyone in arb_perms(), bit in 0u32..53) {
            let flag = Permissions::from_bits_truncate(1u64 << bit);
            prop_assume!(!flag.is_empty() && !Permissions::GUILD_ONLY.contains(flag));
            prop_assume!(!everyone.contains(Permissions::ADMINISTRATOR));
            let g = GuildId::new();
            let user = UserId::new();
            let roles = [RolePerms { id: g.everyone_role(), position: 0, permissions: everyone }];
            let ctx = PermissionContext { guild_id: g, owner_id: UserId::new(), user_id: user, guild_roles: &roles, member_roles: &[], timed_out: false };
            let ows = [PermissionOverwrite { target: OverwriteTarget::Member(user), allow: Permissions::empty(), deny: flag }];
            prop_assert!(!compute_channel_permissions(&ctx, &ows).contains(flag));
        }
    }
}
