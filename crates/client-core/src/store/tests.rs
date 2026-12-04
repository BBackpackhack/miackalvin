//! Unit tests for event application and derived views.

use super::*;
use miackalvin_proto::gateway::Ready;
use miackalvin_proto::permissions::{OverwriteTarget, PermissionOverwrite};
use miackalvin_proto::rest::CreateMessageRequest;

fn user(name: &str) -> User {
    User {
        id: UserId::new(),
        username: name.into(),
        display_name: None,
        avatar: None,
        flags: UserFlags::empty(),
        avatar_decoration: None,
        name_style: NameStyle::default(),
    }
}

fn current(u: &User) -> CurrentUser {
    CurrentUser {
        profile: UserProfile {
            user: u.clone(),
            banner: None,
            accent_color: None,
            bio: String::new(),
            pronouns: None,
            profile_effect: None,
            theme_colors: None,
            created_at: chrono::Utc::now(),
            mutual_guilds: vec![],
            guild_member: None,
        },
        email: None,
        mfa_totp: false,
        passkeys: 0,
    }
}

fn instance() -> InstanceInfo {
    InstanceInfo {
        name: "Test".into(),
        description: String::new(),
        version: "0".into(),
        protocol_version: 1,
        registration: RegistrationMode::Open,
        max_upload_bytes: 1,
        gif_provider_enabled: false,
        voice_enabled: false,
        icon: None,
        captcha_required: false,
        webauthn_rp_id: String::new(),
        expression_limits: Default::default(),
    }
}

fn channel(guild: Option<GuildId>, name: &str, kind: ChannelKind, position: i32) -> Channel {
    Channel {
        id: ChannelId::new(),
        kind,
        guild_id: guild,
        name: name.into(),
        topic: None,
        position,
        parent_id: None,
        nsfw: false,
        slowmode_secs: 0,
        e2ee: false,
        overwrites: vec![],
        last_message_id: None,
        bitrate: None,
        user_limit: None,
        recipients: vec![],
        owner_id: None,
        icon: None,
        available_tags: vec![],
        thread: None,
        followed: vec![],
    }
}

fn member(u: &User, guild: GuildId, roles: Vec<RoleId>) -> Member {
    Member {
        user: u.clone(),
        guild_id: guild,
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

fn role(guild: GuildId, id: RoleId, name: &str, position: i32, perms: Permissions) -> Role {
    Role {
        id,
        guild_id: guild,
        name: name.into(),
        color: None,
        icon: None,
        unicode_emoji: None,
        position,
        permissions: perms,
        hoist: false,
        mentionable: false,
        managed: false,
        self_assignable: false,
    }
}

struct Fixture {
    store: Store,
    me: User,
    owner: User,
    guild: GuildId,
    general: ChannelId,
    secret: ChannelId,
    voice: ChannelId,
    category: ChannelId,
}

fn fixture() -> Fixture {
    let me = user("me");
    let owner = user("owner");
    let gid = GuildId::new();
    let mut general = channel(Some(gid), "general", ChannelKind::Text, 0);
    let mut category = channel(Some(gid), "Text Channels", ChannelKind::Category, 0);
    let mut secret = channel(Some(gid), "staff", ChannelKind::Text, 1);
    let mut voice = channel(Some(gid), "Lounge", ChannelKind::Voice, 0);
    general.parent_id = Some(category.id);
    secret.parent_id = Some(category.id);
    voice.parent_id = Some(category.id);
    secret.overwrites.push(PermissionOverwrite {
        target: OverwriteTarget::Role(gid.everyone_role()),
        allow: Permissions::empty(),
        deny: Permissions::VIEW_CHANNEL,
    });
    category.position = 0;
    let guild = Guild {
        id: gid,
        name: "Rustaceans".into(),
        owner_id: owner.id,
        icon: None,
        banner: None,
        splash: None,
        description: None,
        vanity_code: None,
        afk_channel_id: None,
        afk_timeout_secs: 300,
        system_channel_id: None,
        rules_channel_id: None,
        discoverable: false,
        theme: None,
        verification_level: VerificationLevel::None,
        explicit_content_filter: false,
        member_count: 2,
        created_at: chrono::Utc::now(),
    };
    let full = GuildFull {
        guild,
        roles: vec![role(
            gid,
            gid.everyone_role(),
            "@everyone",
            0,
            Permissions::DEFAULT_EVERYONE,
        )],
        channels: vec![
            general.clone(),
            category.clone(),
            secret.clone(),
            voice.clone(),
        ],
        emojis: vec![],
        stickers: vec![],
        sounds: vec![],
        me: member(&me, gid, vec![]),
        voice_states: vec![],
        scheduled_events: vec![],
    };
    let ready = Ready {
        session_id: "s1".into(),
        user: current(&me),
        guilds: vec![full],
        private_channels: vec![],
        read_states: vec![],
        relationships: vec![],
        presences: vec![],
        settings: UserSettings::default(),
        instance: instance(),
        device_id: None,
    };
    let mut store = Store::new(100);
    let ch = store.apply(&Event::Ready(Box::new(ready)));
    assert!(ch.contains(Slices::GUILDS | Slices::ME));
    Fixture {
        store,
        me,
        owner,
        guild: gid,
        general: general.id,
        secret: secret.id,
        voice: voice.id,
        category: category.id,
    }
}

fn message(channel: ChannelId, guild: GuildId, author: &User, content: &str) -> Message {
    Message {
        id: MessageId::new(),
        channel_id: channel,
        guild_id: Some(guild),
        author: author.clone(),
        kind: MessageKind::Default,
        content: content.into(),
        encrypted: None,
        flags: MessageFlags::empty(),
        edited_at: None,
        reply_to: None,
        referenced: None,
        mentions: vec![],
        mention_roles: vec![],
        mention_everyone: false,
        attachments: vec![],
        embeds: vec![],
        reactions: vec![],
        stickers: vec![],
        pinned: false,
        thread_id: None,
        poll: None,
        webhook_id: None,
        interaction: None,
        nonce: None,
    }
}

#[test]
fn ready_populates_and_hides_unviewable_channels() {
    let f = fixture();
    let s = &f.store;
    assert!(s.is_ready());
    assert_eq!(s.my_user_id(), Some(f.me.id));
    assert!(s.can_view(f.general));
    assert!(!s.can_view(f.secret), "@everyone denied VIEW_CHANNEL");
    assert!(s.can_send(f.general));
    let tree = s.channel_tree(f.guild);
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].category.as_ref().map(|c| c.id), Some(f.category));
    let names: Vec<&str> = tree[0].channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["general", "Lounge"],
        "text before voice, hidden excluded"
    );
    assert_eq!(s.default_channel(f.guild), Some(f.general));
}

#[test]
fn role_grants_and_overwrites_update_permissions() {
    let mut f = fixture();
    let mod_role = RoleId::new();
    f.store.apply(&Event::RoleCreate(role(
        f.guild,
        mod_role,
        "Staff",
        1,
        Permissions::empty(),
    )));
    // allow the role into the secret channel
    let mut secret = f.store.channel(f.secret).cloned().unwrap();
    secret.overwrites.push(PermissionOverwrite {
        target: OverwriteTarget::Role(mod_role),
        allow: Permissions::VIEW_CHANNEL,
        deny: Permissions::empty(),
    });
    f.store.apply(&Event::ChannelUpdate(secret));
    assert!(!f.store.can_view(f.secret));
    let me = member(&f.me, f.guild, vec![mod_role]);
    let ch = f.store.apply(&Event::MemberUpdate(me));
    assert!(ch.contains(Slices::CHANNELS));
    assert!(f.store.can_view(f.secret));
    // timeout strips send
    let mut me = member(&f.me, f.guild, vec![mod_role]);
    me.timeout_until = Some(chrono::Utc::now() + chrono::Duration::minutes(5));
    f.store.apply(&Event::MemberUpdate(me));
    assert!(!f.store.can_send(f.general));
    // deleting the role removes it from us
    f.store.apply(&Event::RoleDelete {
        guild_id: f.guild,
        role_id: mod_role,
    });
    assert!(!f.store.can_view(f.secret));
}

#[test]
fn owner_has_everything_and_dm_permissions() {
    let mut f = fixture();
    let mut g = f.store.guild(f.guild).unwrap().guild.clone();
    g.owner_id = f.me.id;
    f.store.apply(&Event::GuildUpdate(g));
    assert!(f.store.can_view(f.secret));
    assert!(
        f.store
            .guild_permissions(f.guild)
            .contains(Permissions::MANAGE_GUILD)
    );
    let mut dm = channel(None, "", ChannelKind::Dm, 0);
    dm.recipients = vec![f.owner.clone()];
    let dm_id = dm.id;
    f.store.apply(&Event::ChannelCreate(dm));
    assert_eq!(f.store.channel_permissions(dm_id), Permissions::DM);
    assert_eq!(f.store.channel_name(dm_id), "owner");
    assert_eq!(f.store.dm_with(f.owner.id), Some(dm_id));
}

#[test]
fn unread_and_mentions() {
    let mut f = fixture();
    assert!(!f.store.is_unread(f.general));
    let m = message(f.general, f.guild, &f.owner, "hi @me");
    let mid = m.id;
    f.store.apply(&Event::MessageCreate(Box::new(m)));
    assert!(f.store.is_unread(f.general));
    f.store.apply(&Event::MentionCreate {
        channel_id: f.general,
        message_id: mid,
        guild_id: Some(f.guild),
    });
    assert_eq!(f.store.mention_count(f.general), 1);
    let b = f.store.guild_badge(f.guild);
    assert!(b.unread);
    assert_eq!(b.mentions, 1);
    assert_eq!(f.store.total_badge().mentions, 1);
    // messages in channels we can't see don't count
    let hidden = message(f.secret, f.guild, &f.owner, "secret");
    f.store.apply(&Event::MessageCreate(Box::new(hidden)));
    f.store.mark_read(f.general, mid);
    assert!(!f.store.is_unread(f.general));
    assert_eq!(f.store.guild_badge(f.guild), Badge::default());
    // our own message keeps the channel read
    let mine = message(f.general, f.guild, &f.me, "reply");
    f.store.apply(&Event::MessageCreate(Box::new(mine)));
    assert!(!f.store.is_unread(f.general));
    // server read state replaces ours
    f.store.apply(&Event::ReadStateUpdate(ReadState {
        channel_id: f.general,
        last_read_message_id: Some(mid),
        mention_count: 3,
    }));
    assert_eq!(f.store.mention_count(f.general), 3);
}

#[test]
fn message_lifecycle_and_reactions() {
    let mut f = fixture();
    let m = message(f.general, f.guild, &f.owner, "first");
    let id = m.id;
    let v0 = f.store.channel_version(f.general);
    f.store.apply(&Event::MessageCreate(Box::new(m.clone())));
    assert!(f.store.channel_version(f.general) > v0);
    let emoji = ReactionEmoji::Unicode {
        value: "🦀".into()
    };
    for (u, burst) in [(f.me.id, false), (f.owner.id, false), (f.me.id, true)] {
        f.store.apply(&Event::ReactionAdd {
            channel_id: f.general,
            message_id: id,
            user_id: u,
            emoji: emoji.clone(),
            burst,
        });
    }
    let r = &f
        .store
        .messages(f.general)
        .unwrap()
        .get(id)
        .unwrap()
        .reactions[0];
    assert_eq!(
        (r.count, r.me, r.burst_count, r.me_burst),
        (2, true, 1, true)
    );
    f.store.apply(&Event::ReactionRemove {
        channel_id: f.general,
        message_id: id,
        user_id: f.me.id,
        emoji: emoji.clone(),
        burst: false,
    });
    let r = &f
        .store
        .messages(f.general)
        .unwrap()
        .get(id)
        .unwrap()
        .reactions[0];
    assert_eq!((r.count, r.me), (1, false));
    let mut edited = m.clone();
    edited.content = "edited".into();
    edited.edited_at = Some(chrono::Utc::now());
    f.store.apply(&Event::MessageUpdate(Box::new(edited)));
    assert_eq!(
        f.store
            .messages(f.general)
            .unwrap()
            .get(id)
            .unwrap()
            .content,
        "edited"
    );
    f.store.apply(&Event::MessageDelete {
        channel_id: f.general,
        message_id: id,
    });
    assert!(f.store.messages(f.general).unwrap().get(id).is_none());
}

#[test]
fn optimistic_send_reconciles_by_nonce() {
    let mut f = fixture();
    let (pending, _) = f.store.add_pending(
        f.general,
        "nonce-1".into(),
        CreateMessageRequest {
            content: "hello".into(),
            nonce: Some("nonce-1".into()),
            ..Default::default()
        },
    );
    assert_eq!(pending.author.id, f.me.id);
    let w = f.store.messages(f.general).unwrap();
    assert_eq!(w.pending.len(), 1);
    assert!(w.messages.is_empty());
    f.store.fail_pending(f.general, "nonce-1", "boom".into());
    assert_eq!(
        f.store.messages(f.general).unwrap().pending[0].state,
        PendingState::Failed("boom".into())
    );
    let (req, _) = f.store.retry_pending(f.general, "nonce-1").unwrap();
    assert_eq!(req.content, "hello");
    let mut real = message(f.general, f.guild, &f.me, "hello");
    real.nonce = Some("nonce-1".into());
    f.store.apply(&Event::MessageCreate(Box::new(real.clone())));
    let w = f.store.messages(f.general).unwrap();
    assert!(w.pending.is_empty());
    assert_eq!(w.messages.len(), 1);
    // late HTTP response is idempotent
    f.store.confirm_pending(f.general, "nonce-1", real);
    assert_eq!(f.store.messages(f.general).unwrap().messages.len(), 1);
    // discard
    f.store
        .add_pending(f.general, "n2".into(), Default::default());
    f.store.discard_pending(f.general, "n2");
    assert!(f.store.messages(f.general).unwrap().pending.is_empty());
}

#[test]
fn typing_expires_and_clears_on_message() {
    let mut f = fixture();
    let now = chrono::Utc::now();
    f.store.apply(&Event::TypingStart {
        channel_id: f.general,
        user_id: f.owner.id,
        at: now,
    });
    // our own typing is ignored
    f.store.apply(&Event::TypingStart {
        channel_id: f.general,
        user_id: f.me.id,
        at: now,
    });
    assert_eq!(f.store.typing_users(f.general, now), vec![f.owner.id]);
    assert!(
        f.store
            .typing_users(f.general, now + chrono::Duration::seconds(11))
            .is_empty()
    );
    assert!(
        f.store
            .prune_typing(now + chrono::Duration::seconds(11))
            .contains(Slices::TYPING)
    );
    f.store.apply(&Event::TypingStart {
        channel_id: f.general,
        user_id: f.owner.id,
        at: now,
    });
    f.store.apply(&Event::MessageCreate(Box::new(message(
        f.general, f.guild, &f.owner, "done",
    ))));
    assert!(f.store.typing_users(f.general, now).is_empty());
}

#[test]
fn member_groups_by_hoisted_role_and_presence() {
    let mut f = fixture();
    let admin_role = RoleId::new();
    let mut r = role(f.guild, admin_role, "Admins", 5, Permissions::empty());
    r.hoist = true;
    r.color = Some(ColorStyle {
        primary: Color(0xff8800),
        secondary: Some(Color(0x8800ff)),
    });
    f.store.apply(&Event::RoleCreate(r));
    let carol = user("carol");
    let dave = user("dave");
    f.store.apply(&Event::MembersChunk {
        guild_id: f.guild,
        members: vec![
            member(&f.owner, f.guild, vec![admin_role]),
            member(&carol, f.guild, vec![]),
            member(&dave, f.guild, vec![]),
        ],
        presences: vec![
            Presence {
                user_id: f.owner.id,
                status: Status::Online,
                custom_status: None,
                activities: vec![],
            },
            Presence {
                user_id: carol.id,
                status: Status::Dnd,
                custom_status: None,
                activities: vec![],
            },
            Presence {
                user_id: dave.id,
                status: Status::Invisible,
                custom_status: None,
                activities: vec![],
            },
        ],
    });
    let groups = f.store.member_groups(f.guild);
    let summary: Vec<(String, usize)> = groups
        .iter()
        .map(|g| (g.title.clone(), g.members.len()))
        .collect();
    // `me` (connected, no echoed presence) counts as online; dave is
    // invisible → offline
    assert_eq!(
        summary,
        vec![
            ("Admins".to_string(), 1),
            ("Online".to_string(), 2),
            ("Offline".to_string(), 1)
        ]
    );
    assert_eq!(
        f.store.member_color(f.guild, f.owner.id).map(|c| c.primary),
        Some(Color(0xff8800))
    );
    let v = f.store.members_version(f.guild);
    f.store.apply(&Event::PresenceUpdate(Presence {
        user_id: dave.id,
        status: Status::Online,
        custom_status: None,
        activities: vec![],
    }));
    assert!(f.store.members_version(f.guild) > v);
    f.store.apply(&Event::MemberRemove {
        guild_id: f.guild,
        user_id: carol.id,
    });
    assert!(f.store.member(f.guild, carol.id).is_none());
}

#[test]
fn rail_order_and_folders() {
    let mut f = fixture();
    let mk = |name: &str, store: &mut Store, me: &User| {
        let gid = GuildId::new();
        let g = Guild {
            name: name.into(),
            id: gid,
            ..store.guild(f.guild).unwrap().guild.clone()
        };
        store.apply(&Event::GuildCreate(Box::new(GuildFull {
            guild: g,
            roles: vec![],
            channels: vec![],
            emojis: vec![],
            stickers: vec![],
            sounds: vec![],
            me: member(me, gid, vec![]),
            voice_states: vec![],
            scheduled_events: vec![],
        })));
        gid
    };
    let a = mk("A", &mut f.store, &f.me);
    let b = mk("B", &mut f.store, &f.me);
    let mut settings = UserSettings {
        guild_order: vec![b, f.guild],
        ..Default::default()
    };
    settings.guild_folders.push(GuildFolder {
        name: "Work".into(),
        color: None,
        guilds: vec![f.guild, a],
    });
    f.store
        .apply(&Event::UserSettingsUpdate(Box::new(settings)));
    let items = f.store.rail_items();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0], RailItem::Guild(b));
    match &items[1] {
        RailItem::Folder { name, guilds, .. } => {
            assert_eq!(name, "Work");
            assert_eq!(guilds, &vec![f.guild, a]);
        }
        other => panic!("expected folder, got {other:?}"),
    }
    // leaving a guild removes it everywhere
    f.store.apply(&Event::GuildDelete {
        guild_id: f.guild,
        unavailable: false,
    });
    assert!(f.store.channel(f.general).is_none());
    let items = f.store.rail_items();
    assert_eq!(items.len(), 2);
    assert!(
        matches!(&items[1], RailItem::Folder { guilds, .. } if guilds == &vec![a]),
        "named folders survive with one guild"
    );
    // unnamed single-guild folders render as a plain guild
    let mut s = f.store.settings().clone();
    s.guild_folders[0].name.clear();
    f.store.set_settings(s);
    assert_eq!(f.store.rail_items()[1], RailItem::Guild(a));
}

#[test]
fn voice_states_and_participants() {
    let mut f = fixture();
    let vs = |u: &User, c: Option<ChannelId>| VoiceState {
        user_id: u.id,
        guild_id: Some(f.guild),
        channel_id: c,
        session_id: SessionId::new(),
        self_mute: false,
        self_deaf: false,
        mute: false,
        deaf: false,
        streaming: false,
        video: false,
        suppress: false,
        request_to_speak_at: None,
    };
    f.store
        .apply(&Event::VoiceStateUpdate(vs(&f.owner, Some(f.voice))));
    f.store
        .apply(&Event::VoiceStateUpdate(vs(&f.me, Some(f.voice))));
    assert_eq!(f.store.voice_participants(f.voice).len(), 2);
    assert!(f.store.my_voice_state().is_some());
    f.store.apply(&Event::VoiceStateUpdate(vs(&f.me, None)));
    assert_eq!(f.store.voice_participants(f.voice).len(), 1);
    assert!(f.store.my_voice_state().is_none());
}

#[test]
fn encrypted_messages_use_placeholder() {
    let mut f = fixture();
    let mut m = message(f.general, f.guild, &f.owner, "");
    m.encrypted = Some(EncryptedPayload {
        group_id: vec![1].into(),
        epoch: 0,
        ciphertext: vec![2].into(),
        sender_device: DeviceId::new(),
    });
    assert_eq!(
        f.store.message_text(&m),
        MessageText::Encrypted(E2EE_PLACEHOLDER.into())
    );
    f.store.set_decrypted(
        f.general,
        m.id,
        Decrypted::Ok(E2eeMessageBody {
            content: "secret".into(),
            attachments: vec![],
            reply_to: None,
            mentions: vec![],
            sticker: None,
            edit_of: None,
        }),
    );
    assert!(matches!(f.store.message_text(&m), MessageText::Decrypted(b) if b.content == "secret"));
}

#[test]
fn versions_only_bump_touched_slices() {
    let mut f = fixture();
    let guilds = f.store.version(Slices::GUILDS);
    let presences = f.store.version(Slices::PRESENCES);
    f.store.apply(&Event::PresenceUpdate(Presence {
        user_id: f.owner.id,
        status: Status::Idle,
        custom_status: None,
        activities: vec![],
    }));
    assert_eq!(f.store.version(Slices::GUILDS), guilds);
    assert!(f.store.version(Slices::PRESENCES) > presences);
    assert_eq!(f.store.status(f.owner.id), Status::Idle);
    // every event variant is accepted without panicking
    for ev in [
        Event::Resumed,
        Event::BanAdd {
            guild_id: f.guild,
            user_id: f.owner.id,
        },
        Event::InviteDelete {
            guild_id: f.guild,
            code: "x".into(),
        },
        Event::DeviceListUpdate { user_id: f.me.id },
        Event::ChannelPinsUpdate {
            channel_id: f.general,
            last_pin_at: Some(chrono::Utc::now()),
        },
        Event::ThreadDelete {
            channel_id: ChannelId::new(),
            parent_id: f.general,
        },
    ] {
        f.store.apply(&ev);
    }
    assert!(f.store.last_pin_at(f.general).is_some());
}

#[test]
fn pending_members_are_read_only() {
    let mut f = fixture();
    let mut me = member(&f.me, f.guild, vec![]);
    me.pending = true;
    f.store.apply(&Event::MemberUpdate(me.clone()));
    assert!(f.store.can_view(f.general));
    assert!(f.store.can(f.general, Permissions::READ_MESSAGE_HISTORY));
    assert!(!f.store.can_send(f.general), "pending members can't send");
    assert!(!f.store.can(f.general, Permissions::ADD_REACTIONS));
    me.pending = false;
    f.store.apply(&Event::MemberUpdate(me));
    assert!(f.store.can_send(f.general));
}

// ── local (E2EE) mentions ─────────────────────────────────────────────────

fn encrypted(channel: ChannelId, guild: Option<GuildId>, author: &User) -> Message {
    let mut m = message(channel, GuildId::new(), author, "");
    m.guild_id = guild;
    m.encrypted = Some(EncryptedPayload {
        group_id: vec![1].into(),
        epoch: 0,
        ciphertext: vec![2].into(),
        sender_device: DeviceId::new(),
    });
    m
}

fn body(content: &str, mentions: Vec<UserId>) -> Decrypted {
    Decrypted::Ok(E2eeMessageBody {
        content: content.into(),
        attachments: vec![],
        reply_to: None,
        mentions,
        sticker: None,
        edit_of: None,
    })
}

/// An E2EE text channel in the fixture guild.
fn e2ee_channel(f: &mut Fixture) -> ChannelId {
    let mut c = channel(Some(f.guild), "vault", ChannelKind::Text, 5);
    c.e2ee = true;
    let id = c.id;
    f.store.apply(&Event::ChannelCreate(c));
    id
}

#[test]
fn local_mentions_in_encrypted_guild_channels() {
    let mut f = fixture();
    let vault = e2ee_channel(&mut f);
    let m = encrypted(vault, Some(f.guild), &f.owner);
    let mid = m.id;
    f.store.apply(&Event::MessageCreate(Box::new(m.clone())));
    assert_eq!(f.store.mention_count(vault), 0);
    assert!(!f.store.mentions_me(&m), "not decrypted yet");

    let before = f.store.version(Slices::READ_STATES);
    let (found, ch) = f
        .store
        .store_decrypted(vault, mid, body("hey you", vec![f.me.id]));
    let lm = found.expect("mention detected");
    assert_eq!(lm.channel, vault);
    assert_eq!(lm.message, mid);
    assert_eq!(lm.guild, Some(f.guild));
    assert!(!lm.server_counted, "the server can't see it");
    assert!(ch.contains(Slices::READ_STATES));
    assert!(f.store.version(Slices::READ_STATES) > before);
    assert!(f.store.mentions_me(&m));
    assert_eq!(f.store.local_mention_count(vault), 1);
    assert_eq!(f.store.mention_count(vault), 1);
    assert_eq!(f.store.guild_badge(f.guild).mentions, 1);
    assert_eq!(f.store.total_badge().mentions, 1);

    // Decrypting again (cache restore, history reload) doesn't count twice.
    let (again, _) = f
        .store
        .store_decrypted(vault, mid, body("hey you", vec![f.me.id]));
    assert!(again.is_none());
    assert_eq!(f.store.mention_count(vault), 1);

    // A `<@id>` token in the text counts even without the mentions list
    // (older clients).
    let m2 = encrypted(vault, Some(f.guild), &f.owner);
    f.store.apply(&Event::MessageCreate(Box::new(m2.clone())));
    let text = format!("ping <@{}>", f.me.id);
    assert!(
        f.store
            .store_decrypted(vault, m2.id, body(&text, vec![]))
            .0
            .is_some()
    );
    assert_eq!(f.store.mention_count(vault), 2);

    // Reading the channel clears them (like the server's counter).
    let ch = f.store.mark_read(vault, m2.id);
    assert!(ch.contains(Slices::READ_STATES));
    assert_eq!(f.store.local_mention_count(vault), 0);
    assert_eq!(f.store.mention_count(vault), 0);
    assert_eq!(f.store.guild_badge(f.guild).mentions, 0);
    // Still highlighted once read.
    assert!(f.store.mentions_me(&m));
}

#[test]
fn local_mentions_skip_own_edited_silent_read_and_unrelated() {
    let mut f = fixture();
    let vault = e2ee_channel(&mut f);
    let me_in = |f: &Fixture| body("hi", vec![f.me.id]);

    // our own message
    let mine = encrypted(vault, Some(f.guild), &f.me);
    f.store.apply(&Event::MessageCreate(Box::new(mine.clone())));
    assert!(
        f.store
            .store_decrypted(vault, mine.id, me_in(&f))
            .0
            .is_none()
    );

    // edits never notify (like the server)
    let mut edited = encrypted(vault, Some(f.guild), &f.owner);
    edited.edited_at = Some(chrono::Utc::now());
    f.store
        .apply(&Event::MessageCreate(Box::new(edited.clone())));
    assert!(
        f.store
            .store_decrypted(vault, edited.id, me_in(&f))
            .0
            .is_none()
    );
    assert!(f.store.mentions_me(&edited), "but it is highlighted");

    // @silent
    let mut silent = encrypted(vault, Some(f.guild), &f.owner);
    silent.flags = MessageFlags::SILENT;
    f.store
        .apply(&Event::MessageCreate(Box::new(silent.clone())));
    assert!(
        f.store
            .store_decrypted(vault, silent.id, me_in(&f))
            .0
            .is_none()
    );

    // someone else is mentioned; @everyone in a guild E2EE channel can't be
    // authorised client-side, so it isn't a mention either
    let other = encrypted(vault, Some(f.guild), &f.owner);
    f.store
        .apply(&Event::MessageCreate(Box::new(other.clone())));
    let text = format!("<@{}> @everyone", f.owner.id);
    assert!(
        f.store
            .store_decrypted(vault, other.id, body(&text, vec![f.owner.id]))
            .0
            .is_none()
    );
    assert!(!f.store.mentions_me(&other));

    // already read (history loaded below the read marker)
    let old = encrypted(vault, Some(f.guild), &f.owner);
    f.store.apply(&Event::MessageCreate(Box::new(old.clone())));
    f.store.mark_read(vault, old.id);
    assert!(
        f.store
            .store_decrypted(vault, old.id, me_in(&f))
            .0
            .is_none()
    );

    // decryption failures obviously aren't
    let failed = encrypted(vault, Some(f.guild), &f.owner);
    f.store
        .apply(&Event::MessageCreate(Box::new(failed.clone())));
    assert!(
        f.store
            .store_decrypted(vault, failed.id, Decrypted::Failed("nope".into()))
            .0
            .is_none()
    );
    assert_eq!(f.store.mention_count(vault), 0);
}

#[test]
fn local_mentions_merge_with_server_counts_in_dms() {
    let mut f = fixture();
    let mut dm = channel(None, "", ChannelKind::Dm, 0);
    dm.recipients = vec![f.owner.clone()];
    dm.e2ee = true;
    let dm_id = dm.id;
    f.store.apply(&Event::ChannelCreate(dm));
    let m = encrypted(dm_id, None, &f.owner);
    f.store.apply(&Event::MessageCreate(Box::new(m.clone())));
    // The server counts every DM message as a mention on its own.
    f.store.apply(&Event::MentionCreate {
        channel_id: dm_id,
        message_id: m.id,
        guild_id: None,
    });
    let (found, _) = f
        .store
        .store_decrypted(dm_id, m.id, body("hi", vec![f.me.id]));
    assert!(found.expect("mention").server_counted);
    assert_eq!(f.store.local_mention_count(dm_id), 1);
    assert_eq!(f.store.mention_count(dm_id), 1, "not counted twice");
    assert_eq!(f.store.dm_badge().mentions, 1);
    // Another device read the DM: the server state prunes local mentions.
    f.store.apply(&Event::ReadStateUpdate(ReadState {
        channel_id: dm_id,
        last_read_message_id: Some(m.id),
        mention_count: 0,
    }));
    assert_eq!(f.store.local_mention_count(dm_id), 0);
    assert_eq!(f.store.mention_count(dm_id), 0);
}

#[test]
fn everyone_mentions_in_encrypted_group_dms() {
    let mut f = fixture();
    let mut g = channel(None, "crew", ChannelKind::GroupDm, 0);
    g.recipients = vec![f.owner.clone()];
    g.e2ee = true;
    let gid = g.id;
    f.store.apply(&Event::ChannelCreate(g));
    let m = encrypted(gid, None, &f.owner);
    f.store.apply(&Event::MessageCreate(Box::new(m.clone())));
    assert!(
        f.store
            .store_decrypted(gid, m.id, body("@here standup!", vec![]))
            .0
            .is_some()
    );
    assert!(f.store.mentions_me(&m));
    // Deleting the message drops its mention.
    f.store.apply(&Event::MessageDelete {
        channel_id: gid,
        message_id: m.id,
    });
    assert_eq!(f.store.local_mention_count(gid), 0);
}

#[test]
fn local_mentions_survive_resync_and_reach_listeners() {
    let f = fixture();
    let (guild, me, owner) = (f.guild, f.me.clone(), f.owner.clone());
    let shared = SharedStore::new(f.store);
    let mut c = channel(Some(guild), "vault", ChannelKind::Text, 5);
    c.e2ee = true;
    let vault = c.id;
    shared.apply(&Event::ChannelCreate(c));
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let s2 = seen.clone();
    let _sub = shared.on_local_mention(move |lm| s2.lock().unwrap().push(*lm));
    let m = encrypted(vault, Some(guild), &owner);
    shared.apply(&Event::MessageCreate(Box::new(m.clone())));
    let found = shared.record_decrypted(vault, m.id, body("yo", vec![me.id]));
    assert!(found.is_some());
    assert_eq!(seen.lock().unwrap().as_slice(), &[found.unwrap()]);
    // A reconnect's READY replaces server read states but keeps ours.
    let ready = Ready {
        session_id: "s2".into(),
        user: current(&me),
        guilds: vec![],
        private_channels: vec![],
        read_states: vec![],
        relationships: vec![],
        presences: vec![],
        settings: UserSettings::default(),
        instance: instance(),
        device_id: None,
    };
    shared.apply(&Event::Ready(Box::new(ready)));
    assert_eq!(shared.read(|s| s.local_mention_count(vault)), 1);
}

#[test]
fn own_profile_update_restyles_member_copy() {
    let mut f = fixture();
    let mut me = f.me.clone();
    me.name_style.font = Some("pixel".into());
    let ch = f
        .store
        .apply(&Event::CurrentUserUpdate(Box::new(current(&me))));
    assert!(ch.slices.contains(Slices::MEMBERS));
    let m = f.store.member(f.guild, me.id).unwrap();
    assert_eq!(m.user.name_style.font.as_deref(), Some("pixel"));
    assert_eq!(
        f.store.user(me.id).unwrap().name_style.font.as_deref(),
        Some("pixel")
    );
}
