//! Permission editor model (admin workstream): the human-readable permission
//! catalogue grouped by category, tri-state overwrite ↔ allow/deny bits, and
//! client-side hierarchy gating that mirrors the server's rules (so toggles
//! the actor can't change render disabled with an explanation instead of
//! failing on save).

use miackalvin_proto::models::{Member, Role};
use miackalvin_proto::permissions::{
    OverwriteTarget, PermissionContext, PermissionOverwrite, Permissions, RolePerms, can_act_on,
    can_manage_role,
};
use miackalvin_proto::{GuildId, UserId};

/// One permission bit with its label and explanation.
#[derive(Clone, Copy, Debug)]
pub struct PermInfo {
    pub flag: Permissions,
    pub name: &'static str,
    pub desc: &'static str,
}

/// A titled group of permissions.
#[derive(Clone, Copy, Debug)]
pub struct PermCategory {
    pub id: &'static str,
    pub title: &'static str,
    pub perms: &'static [PermInfo],
}

const fn p(flag: Permissions, name: &'static str, desc: &'static str) -> PermInfo {
    PermInfo { flag, name, desc }
}

pub const CATEGORIES: &[PermCategory] = &[
    PermCategory {
        id: "general",
        title: "General server",
        perms: &[
            p(
                Permissions::VIEW_CHANNEL,
                "View channels",
                "See channels and read their name and topic. Without it a channel is invisible.",
            ),
            p(
                Permissions::MANAGE_CHANNELS,
                "Manage channels",
                "Create, edit, reorder and delete channels and categories.",
            ),
            p(
                Permissions::MANAGE_ROLES,
                "Manage roles",
                "Create and edit roles below their highest role, assign them, and edit channel permission overwrites.",
            ),
            p(
                Permissions::CREATE_EXPRESSIONS,
                "Create expressions",
                "Upload custom emoji, stickers and soundboard sounds, and manage the ones they created.",
            ),
            p(
                Permissions::MANAGE_EXPRESSIONS,
                "Manage expressions",
                "Edit or delete anyone's custom emoji, stickers, sounds and server GIFs.",
            ),
            p(
                Permissions::VIEW_AUDIT_LOG,
                "View audit log",
                "Read the record of moderation and configuration changes.",
            ),
            p(
                Permissions::VIEW_GUILD_INSIGHTS,
                "View server insights",
                "See server statistics such as member growth and activity.",
            ),
            p(
                Permissions::MANAGE_WEBHOOKS,
                "Manage webhooks",
                "Create, edit and delete webhooks that post into channels.",
            ),
            p(
                Permissions::MANAGE_GUILD,
                "Manage server",
                "Change the server name, icon, invite splash, AutoMod, onboarding and add bots.",
            ),
        ],
    },
    PermCategory {
        id: "membership",
        title: "Membership",
        perms: &[
            p(
                Permissions::CREATE_INVITE,
                "Create invite",
                "Invite new people to the server.",
            ),
            p(
                Permissions::CHANGE_NICKNAME,
                "Change nickname",
                "Change their own nickname in this server.",
            ),
            p(
                Permissions::MANAGE_NICKNAMES,
                "Manage nicknames",
                "Change or reset other members' nicknames.",
            ),
            p(
                Permissions::KICK_MEMBERS,
                "Kick members",
                "Remove members with lower roles; they can rejoin with an invite.",
            ),
            p(
                Permissions::BAN_MEMBERS,
                "Ban members",
                "Permanently remove members with lower roles and optionally delete their recent messages.",
            ),
            p(
                Permissions::MODERATE_MEMBERS,
                "Time out members",
                "Temporarily stop members with lower roles from chatting, reacting or speaking.",
            ),
        ],
    },
    PermCategory {
        id: "text",
        title: "Text channels",
        perms: &[
            p(
                Permissions::SEND_MESSAGES,
                "Send messages",
                "Post messages in text channels and create forum posts.",
            ),
            p(
                Permissions::SEND_MESSAGES_IN_THREADS,
                "Send messages in threads",
                "Reply inside threads and forum posts.",
            ),
            p(
                Permissions::CREATE_PUBLIC_THREADS,
                "Create public threads",
                "Start threads everyone in the channel can see.",
            ),
            p(
                Permissions::CREATE_PRIVATE_THREADS,
                "Create private threads",
                "Start invite-only threads.",
            ),
            p(
                Permissions::EMBED_LINKS,
                "Embed links",
                "Links they post show a preview.",
            ),
            p(
                Permissions::ATTACH_FILES,
                "Attach files",
                "Upload images and files.",
            ),
            p(
                Permissions::ADD_REACTIONS,
                "Add reactions",
                "Add new reactions to messages (anyone can join existing ones).",
            ),
            p(
                Permissions::USE_EXTERNAL_EMOJIS,
                "Use external emoji",
                "Use custom emoji from other servers.",
            ),
            p(
                Permissions::USE_EXTERNAL_STICKERS,
                "Use external stickers",
                "Use stickers from other servers.",
            ),
            p(
                Permissions::SEND_GIFS,
                "Send GIFs",
                "Send GIFs from the GIF picker.",
            ),
            p(
                Permissions::MENTION_EVERYONE,
                "Mention @everyone and all roles",
                "Ping everyone, @here and roles that aren't mentionable.",
            ),
            p(
                Permissions::MANAGE_MESSAGES,
                "Manage messages",
                "Delete other people's messages, remove reactions and pin messages.",
            ),
            p(
                Permissions::PIN_MESSAGES,
                "Pin messages",
                "Pin and unpin messages without full message management.",
            ),
            p(
                Permissions::MANAGE_THREADS,
                "Manage threads",
                "Rename, lock, archive and delete threads and forum posts.",
            ),
            p(
                Permissions::READ_MESSAGE_HISTORY,
                "Read message history",
                "Read messages sent before they opened the channel.",
            ),
            p(
                Permissions::SEND_TTS_MESSAGES,
                "Send text-to-speech messages",
                "Send messages that are read aloud.",
            ),
            p(
                Permissions::SEND_VOICE_MESSAGES,
                "Send voice messages",
                "Record and send voice messages.",
            ),
            p(Permissions::SEND_POLLS, "Create polls", "Post polls."),
        ],
    },
    PermCategory {
        id: "voice",
        title: "Voice channels",
        perms: &[
            p(
                Permissions::CONNECT,
                "Connect",
                "Join voice channels and hear others.",
            ),
            p(Permissions::SPEAK, "Speak", "Talk in voice channels."),
            p(
                Permissions::STREAM,
                "Video and screen share",
                "Turn on their camera or share their screen.",
            ),
            p(
                Permissions::USE_VAD,
                "Use voice activity",
                "Talk without push-to-talk.",
            ),
            p(
                Permissions::PRIORITY_SPEAKER,
                "Priority speaker",
                "Others are quieter while they speak.",
            ),
            p(
                Permissions::USE_SOUNDBOARD,
                "Use soundboard",
                "Play soundboard sounds in voice channels.",
            ),
            p(
                Permissions::USE_EXTERNAL_SOUNDS,
                "Use external sounds",
                "Play sounds from other servers and the instance defaults.",
            ),
            p(
                Permissions::MUTE_MEMBERS,
                "Mute members",
                "Server-mute others in voice.",
            ),
            p(
                Permissions::DEAFEN_MEMBERS,
                "Deafen members",
                "Server-deafen others in voice.",
            ),
            p(
                Permissions::MOVE_MEMBERS,
                "Move members",
                "Move or disconnect members between voice channels.",
            ),
            p(
                Permissions::REQUEST_TO_SPEAK,
                "Request to speak",
                "Raise a hand in stage channels.",
            ),
        ],
    },
    PermCategory {
        id: "apps",
        title: "Apps & events",
        perms: &[
            p(
                Permissions::USE_APPLICATION_COMMANDS,
                "Use application commands",
                "Use slash commands from bots.",
            ),
            p(
                Permissions::USE_EXTERNAL_APPS,
                "Use external apps",
                "Use apps that aren't installed in this server.",
            ),
            p(
                Permissions::USE_EMBEDDED_ACTIVITIES,
                "Use activities",
                "Start embedded activities in voice.",
            ),
            p(
                Permissions::CREATE_EVENTS,
                "Create events",
                "Schedule events and manage the ones they created.",
            ),
            p(
                Permissions::MANAGE_EVENTS,
                "Manage events",
                "Edit or cancel anyone's scheduled events.",
            ),
        ],
    },
    PermCategory {
        id: "advanced",
        title: "Advanced",
        perms: &[p(
            Permissions::ADMINISTRATOR,
            "Administrator",
            "Every permission, bypassing all channel overwrites. Grant with care.",
        )],
    },
];

/// Iterate every catalogued permission.
pub fn all_perms() -> impl Iterator<Item = &'static PermInfo> {
    CATEGORIES.iter().flat_map(|c| c.perms.iter())
}

pub fn info(flag: Permissions) -> Option<&'static PermInfo> {
    all_perms().find(|i| i.flag == flag)
}

/// Can this permission appear in a channel overwrite?
pub fn applies_to_channels(flag: Permissions) -> bool {
    !Permissions::GUILD_ONLY.intersects(flag)
}

/// Case-insensitive search over names and descriptions. An empty query
/// matches everything.
pub fn matches(info: &PermInfo, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || info.name.to_lowercase().contains(&q) || info.desc.to_lowercase().contains(&q)
}

/// Categories filtered by `query`, optionally only channel-applicable bits.
pub fn filtered(
    query: &str,
    channel_only: bool,
) -> Vec<(&'static PermCategory, Vec<&'static PermInfo>)> {
    CATEGORIES
        .iter()
        .map(|c| {
            let perms: Vec<&PermInfo> = c
                .perms
                .iter()
                .filter(|i| !channel_only || applies_to_channels(i.flag))
                .filter(|i| matches(i, query))
                .collect();
            (c, perms)
        })
        .filter(|(_, perms)| !perms.is_empty())
        .collect()
}

/// Human names of every bit in `perms` (catalogue order).
pub fn names(perms: Permissions) -> Vec<&'static str> {
    all_perms()
        .filter(|i| perms.contains(i.flag))
        .map(|i| i.name)
        .collect()
}

// ── tri-state overwrites ─────────────────────────────────────────────────

/// State of one permission in a channel overwrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tri {
    Deny,
    Neutral,
    Allow,
}

/// Read a bit from an overwrite. If (invalidly) both are set, allow wins —
/// the same rule the server applies when storing.
pub fn tri_of(allow: Permissions, deny: Permissions, flag: Permissions) -> Tri {
    if allow.contains(flag) {
        Tri::Allow
    } else if deny.contains(flag) {
        Tri::Deny
    } else {
        Tri::Neutral
    }
}

/// Write a bit into an overwrite, keeping allow and deny disjoint.
pub fn with_tri(
    allow: Permissions,
    deny: Permissions,
    flag: Permissions,
    state: Tri,
) -> (Permissions, Permissions) {
    let (mut a, mut d) = (allow - flag, deny - flag);
    match state {
        Tri::Allow => a |= flag,
        Tri::Deny => d |= flag,
        Tri::Neutral => {}
    }
    (a, d)
}

/// Normalise an overwrite the way the server stores it.
pub fn normalise_overwrite(allow: Permissions, deny: Permissions) -> (Permissions, Permissions) {
    let a = allow - Permissions::GUILD_ONLY;
    let d = (deny - Permissions::GUILD_ONLY) - a;
    (a, d)
}

/// Overwrites as the server would store them: normalised, empty ones
/// dropped, sorted by target (for order-insensitive comparison).
pub fn canonical_overwrites(ows: &[PermissionOverwrite]) -> Vec<PermissionOverwrite> {
    let mut v: Vec<PermissionOverwrite> = ows
        .iter()
        .map(|o| {
            let (allow, deny) = normalise_overwrite(o.allow, o.deny);
            PermissionOverwrite {
                target: o.target,
                allow,
                deny,
            }
        })
        .filter(|o| !(o.allow.is_empty() && o.deny.is_empty()))
        .collect();
    v.sort_by_key(|o| match o.target {
        OverwriteTarget::Role(r) => (0, r.0),
        OverwriteTarget::Member(u) => (1, u.0),
    });
    v.dedup_by_key(|o| o.target);
    v
}

/// Whether a channel's overwrites match its category's ("synced").
pub fn overwrites_synced(
    channel: &[PermissionOverwrite],
    category: &[PermissionOverwrite],
) -> bool {
    canonical_overwrites(channel) == canonical_overwrites(category)
}

/// Requests needed to turn `saved` into `working`: overwrites to PUT and
/// targets to DELETE.
pub fn overwrite_diff(
    saved: &[PermissionOverwrite],
    working: &[PermissionOverwrite],
) -> (Vec<PermissionOverwrite>, Vec<OverwriteTarget>) {
    let (s, w) = (canonical_overwrites(saved), canonical_overwrites(working));
    let put = w.iter().filter(|o| !s.contains(o)).copied().collect();
    let delete = s
        .iter()
        .filter(|o| !w.iter().any(|x| x.target == o.target))
        .map(|o| o.target)
        .collect();
    (put, delete)
}

// ── hierarchy gating ─────────────────────────────────────────────────────

/// Owned inputs for building a [`PermissionContext`] for some member.
#[derive(Clone, Debug)]
pub struct Actor {
    pub guild_id: GuildId,
    pub owner_id: UserId,
    pub user_id: UserId,
    pub roles: Vec<RolePerms>,
    pub member_roles: Vec<miackalvin_proto::RoleId>,
    pub timed_out: bool,
}

impl Actor {
    pub fn new(
        guild_id: GuildId,
        owner_id: UserId,
        guild_roles: &[Role],
        member: &Member,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        Self {
            guild_id,
            owner_id,
            user_id: member.user.id,
            roles: role_perms(guild_roles),
            member_roles: member.roles.clone(),
            timed_out: member.is_timed_out(now),
        }
    }

    pub fn ctx(&self) -> PermissionContext<'_> {
        PermissionContext {
            guild_id: self.guild_id,
            owner_id: self.owner_id,
            user_id: self.user_id,
            guild_roles: &self.roles,
            member_roles: &self.member_roles,
            timed_out: self.timed_out,
        }
    }

    pub fn is_owner(&self) -> bool {
        self.user_id == self.owner_id
    }

    pub fn base(&self) -> Permissions {
        self.ctx().base_permissions()
    }

    pub fn is_admin(&self) -> bool {
        self.is_owner() || self.base().contains(Permissions::ADMINISTRATOR)
    }

    pub fn has(&self, p: Permissions) -> bool {
        self.base().contains(p)
    }

    pub fn highest(&self) -> i32 {
        self.ctx().highest_position()
    }
}

pub fn role_perms(roles: &[Role]) -> Vec<RolePerms> {
    roles
        .iter()
        .map(|r| RolePerms {
            id: r.id,
            position: r.position,
            permissions: r.permissions,
        })
        .collect()
}

/// Why a role can't be edited at all by `actor` (`None` = editable).
pub fn role_lock(actor: &Actor, role: &Role) -> Option<&'static str> {
    if actor.is_owner() {
        return None;
    }
    if !actor.has(Permissions::MANAGE_ROLES) {
        return Some("You need the Manage roles permission.");
    }
    if role.position >= actor.highest() {
        return Some("This role is at or above your highest role.");
    }
    None
}

/// Why `actor` can't flip `flag` on `role` (`None` = allowed).
pub fn role_perm_lock(actor: &Actor, role: &Role, flag: Permissions) -> Option<&'static str> {
    if let Some(r) = role_lock(actor, role) {
        return Some(r);
    }
    if !actor.is_admin() && !actor.base().contains(flag) {
        return Some("You can't grant or remove a permission you don't have yourself.");
    }
    None
}

/// Can `actor` assign / remove `role` on members?
pub fn assign_lock(actor: &Actor, role: &Role) -> Option<&'static str> {
    if role.managed {
        return Some("Managed by an integration; it can't be assigned manually.");
    }
    if role.id.is_everyone_of(actor.guild_id) {
        return Some("Everyone has @everyone.");
    }
    if can_manage_role(&actor.ctx(), role.position, role.permissions) {
        None
    } else if !actor.has(Permissions::MANAGE_ROLES) {
        Some("You need the Manage roles permission.")
    } else if role.position >= actor.highest() {
        Some("This role is at or above your highest role.")
    } else {
        Some("This role has permissions you don't have.")
    }
}

/// Why `actor` can't moderate `target` with `needed` (`None` = allowed).
pub fn member_action_lock(
    actor: &Actor,
    target: &Actor,
    needed: Permissions,
) -> Option<&'static str> {
    if actor.user_id == target.user_id {
        return Some("You can't do that to yourself.");
    }
    if target.is_owner() {
        return Some("Nobody can moderate the server owner.");
    }
    if !needed.is_empty() && !actor.has(needed) {
        return Some("You don't have permission to do that.");
    }
    if !can_act_on(&actor.ctx(), &target.ctx()) {
        return Some("Their highest role is at or above yours.");
    }
    None
}

/// Why `actor` can't set `flag` in a channel overwrite, given the actor's
/// effective permissions in that channel (`None` = allowed).
pub fn overwrite_lock(
    actor: &Actor,
    channel_perms: Permissions,
    flag: Permissions,
) -> Option<&'static str> {
    if actor.is_admin() {
        return None;
    }
    if !channel_perms.contains(Permissions::MANAGE_ROLES) {
        return Some("You need Manage roles in this channel.");
    }
    if !channel_perms.contains(flag) {
        return Some("You can only allow or deny permissions you have in this channel.");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use miackalvin_proto::RoleId;
    use miackalvin_proto::models::User;

    #[test]
    fn catalogue_covers_every_bit_once() {
        let mut seen = Permissions::empty();
        for i in all_perms() {
            assert_eq!(i.flag.bits().count_ones(), 1, "{}", i.name);
            assert!(!seen.intersects(i.flag), "duplicate {}", i.name);
            seen |= i.flag;
            assert!(!i.desc.is_empty());
        }
        assert_eq!(
            seen,
            Permissions::all(),
            "missing: {:?}",
            Permissions::all() - seen
        );
    }

    #[test]
    fn search_and_channel_filter() {
        let r = filtered("ban", false);
        assert!(
            r.iter()
                .any(|(_, ps)| ps.iter().any(|p| p.flag == Permissions::BAN_MEMBERS))
        );
        let ch = filtered("", true);
        assert!(
            ch.iter()
                .all(|(_, ps)| ps.iter().all(|p| applies_to_channels(p.flag)))
        );
        assert!(
            !ch.iter().any(|(c, _)| c.id == "advanced"),
            "admin is guild-only"
        );
        assert!(filtered("zzzz-nothing", false).is_empty());
        assert_eq!(
            names(Permissions::KICK_MEMBERS | Permissions::SPEAK),
            vec!["Kick members", "Speak"]
        );
    }

    #[test]
    fn tri_state_round_trip() {
        let f = Permissions::SEND_MESSAGES;
        let (a, d) = (Permissions::empty(), Permissions::empty());
        assert_eq!(tri_of(a, d, f), Tri::Neutral);
        let (a, d) = with_tri(a, d, f, Tri::Allow);
        assert_eq!((a, d), (f, Permissions::empty()));
        assert_eq!(tri_of(a, d, f), Tri::Allow);
        let (a, d) = with_tri(a, d, f, Tri::Deny);
        assert_eq!((a, d), (Permissions::empty(), f));
        assert_eq!(tri_of(a, d, f), Tri::Deny);
        let (a2, d2) = with_tri(a | Permissions::SPEAK, d, f, Tri::Neutral);
        assert_eq!((a2, d2), (Permissions::SPEAK, Permissions::empty()));
        // Conflicting input: allow wins, like the server.
        assert_eq!(tri_of(f, f, f), Tri::Allow);
        let (na, nd) = normalise_overwrite(f | Permissions::KICK_MEMBERS, f | Permissions::SPEAK);
        assert_eq!(na, f);
        assert_eq!(nd, Permissions::SPEAK);
    }

    #[test]
    fn overwrite_sync_and_diff() {
        let g = GuildId::new();
        let r = RoleId::new();
        let u = UserId::new();
        let ev = OverwriteTarget::Role(g.everyone_role());
        let ow = |t, a, d| PermissionOverwrite {
            target: t,
            allow: a,
            deny: d,
        };
        let cat = vec![
            ow(ev, Permissions::empty(), Permissions::VIEW_CHANNEL),
            ow(
                OverwriteTarget::Role(r),
                Permissions::VIEW_CHANNEL,
                Permissions::empty(),
            ),
        ];
        let mut ch = cat.clone();
        ch.reverse();
        ch.push(ow(
            OverwriteTarget::Member(u),
            Permissions::empty(),
            Permissions::empty(),
        ));
        assert!(
            overwrites_synced(&ch, &cat),
            "order and empty overwrites don't matter"
        );
        ch.push(ow(
            OverwriteTarget::Member(u),
            Permissions::SPEAK,
            Permissions::empty(),
        ));
        assert!(!overwrites_synced(&ch, &cat));

        let working = vec![
            ow(
                ev,
                Permissions::empty(),
                Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            ),
            ow(
                OverwriteTarget::Member(u),
                Permissions::SPEAK,
                Permissions::empty(),
            ),
            ow(
                OverwriteTarget::Role(r),
                Permissions::empty(),
                Permissions::empty(),
            ),
        ];
        let (put, del) = overwrite_diff(&cat, &working);
        assert_eq!(put.len(), 2, "changed @everyone + new member overwrite");
        assert_eq!(
            del,
            vec![OverwriteTarget::Role(r)],
            "emptied role overwrite is deleted"
        );
        let (put, del) = overwrite_diff(&cat, &cat);
        assert!(put.is_empty() && del.is_empty());
    }

    fn role(g: GuildId, id: RoleId, pos: i32, perms: Permissions) -> Role {
        Role {
            id,
            guild_id: g,
            name: format!("r{pos}"),
            color: None,
            icon: None,
            unicode_emoji: None,
            position: pos,
            permissions: perms,
            hoist: false,
            mentionable: false,
            managed: false,
            self_assignable: false,
        }
    }

    fn member(g: GuildId, u: UserId, roles: Vec<RoleId>) -> Member {
        Member {
            user: User {
                id: u,
                username: "x".into(),
                display_name: None,
                avatar: None,
                flags: Default::default(),
                avatar_decoration: None,
                name_style: Default::default(),
            },
            guild_id: g,
            nickname: None,
            avatar: None,
            banner: None,
            bio: None,
            roles,
            joined_at: chrono::Utc::now(),
            timeout_until: None,
            pending: false,
        }
    }

    #[test]
    fn hierarchy_gating() {
        let g = GuildId::new();
        let owner = UserId::new();
        let (modr, low, top) = (RoleId::new(), RoleId::new(), RoleId::new());
        let roles = vec![
            role(g, g.everyone_role(), 0, Permissions::DEFAULT_EVERYONE),
            role(g, low, 1, Permissions::empty()),
            role(
                g,
                modr,
                2,
                Permissions::MANAGE_ROLES | Permissions::KICK_MEMBERS,
            ),
            role(g, top, 3, Permissions::BAN_MEMBERS),
        ];
        let now = chrono::Utc::now();
        let m = Actor::new(g, owner, &roles, &member(g, UserId::new(), vec![modr]), now);
        let o = Actor::new(g, owner, &roles, &member(g, owner, vec![]), now);
        let pleb = Actor::new(g, owner, &roles, &member(g, UserId::new(), vec![low]), now);

        assert!(role_lock(&m, &roles[1]).is_none());
        assert!(role_lock(&m, &roles[2]).is_some(), "own top role");
        assert!(role_lock(&m, &roles[3]).is_some(), "above");
        assert!(role_lock(&o, &roles[3]).is_none(), "owner edits anything");
        assert!(role_lock(&pleb, &roles[1]).is_some(), "no MANAGE_ROLES");

        assert!(role_perm_lock(&m, &roles[1], Permissions::KICK_MEMBERS).is_none());
        assert!(role_perm_lock(&m, &roles[1], Permissions::BAN_MEMBERS).is_some());
        assert!(
            role_perm_lock(&m, &roles[0], Permissions::SEND_MESSAGES).is_none(),
            "@everyone below"
        );

        assert!(assign_lock(&m, &roles[1]).is_none());
        assert!(assign_lock(&m, &roles[3]).is_some());
        assert!(
            assign_lock(&o, &roles[0]).is_some(),
            "@everyone is implicit"
        );
        let mut managed = roles[1].clone();
        managed.managed = true;
        assert!(assign_lock(&o, &managed).is_some());

        assert!(member_action_lock(&m, &pleb, Permissions::KICK_MEMBERS).is_none());
        assert!(member_action_lock(&pleb, &m, Permissions::empty()).is_some());
        assert!(
            member_action_lock(&m, &o, Permissions::KICK_MEMBERS).is_some(),
            "owner"
        );
        assert!(
            member_action_lock(&m, &pleb, Permissions::BAN_MEMBERS).is_some(),
            "lacks ban"
        );
        assert!(
            member_action_lock(&m, &m, Permissions::empty()).is_some(),
            "self"
        );

        let chan = Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNEL;
        assert!(overwrite_lock(&m, chan, Permissions::VIEW_CHANNEL).is_none());
        assert!(overwrite_lock(&m, chan, Permissions::SPEAK).is_some());
        assert!(overwrite_lock(&m, Permissions::VIEW_CHANNEL, Permissions::VIEW_CHANNEL).is_some());
        assert!(overwrite_lock(&o, Permissions::empty(), Permissions::SPEAK).is_none());
    }
}
