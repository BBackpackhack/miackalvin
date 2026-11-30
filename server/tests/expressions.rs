//! Emoji, stickers, sounds and soundboard playback.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::gateway::{ClientMessage, Event, UpdateVoiceState};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

async fn create_emoji(c: &Client, g: GuildId, name: &str) -> Res<Emoji> {
    let up = upload_png(c, UploadKind::Emoji).await;
    c.post(
        routes::GUILD_EMOJIS,
        &[&g],
        &CreateEmojiRequest {
            name: name.into(),
            upload_id: up.upload_id,
            roles: vec![],
        },
    )
    .await
}

#[tokio::test]
async fn emoji_crud_permissions_and_events() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Emoji Land").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;
    let mut agw = alice.gateway().await;

    let e = create_emoji(&alice, gid, "party_parrot").await.unwrap();
    assert!(e.key.starts_with("emoji/"));
    assert_eq!(e.creator_id, Some(uid(&alice).await));
    let n = agw
        .expect(|ev| match ev {
            Event::EmojisUpdate { guild_id, emojis } if *guild_id == gid => Some(emojis.len()),
            _ => None,
        })
        .await;
    assert_eq!(n, 1);

    // listing: members only
    assert_eq!(
        bob.get::<Vec<Emoji>>(routes::GUILD_EMOJIS, &[&gid])
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        status(carol.get::<Vec<Emoji>>(routes::GUILD_EMOJIS, &[&gid]).await),
        404
    );
    assert_eq!(status(create_emoji(&carol, gid, "nope").await), 404);

    // validation, duplicates, upload reuse / kind
    assert_eq!(status(create_emoji(&alice, gid, "bad name!").await), 400);
    assert_eq!(status(create_emoji(&alice, gid, "PARTY_PARROT").await), 409);
    let avatar = upload_png(&alice, UploadKind::Avatar).await;
    let wrong_kind = alice
        .post::<Emoji, _>(
            routes::GUILD_EMOJIS,
            &[&gid],
            &CreateEmojiRequest {
                name: "wrongkind".into(),
                upload_id: avatar.upload_id,
                roles: vec![],
            },
        )
        .await;
    assert_eq!(status(wrong_kind), 400);
    let unknown_role = alice
        .post::<Emoji, _>(
            routes::GUILD_EMOJIS,
            &[&gid],
            &CreateEmojiRequest {
                name: "roley".into(),
                upload_id: upload_png(&alice, UploadKind::Emoji).await.upload_id,
                roles: vec![RoleId::new()],
            },
        )
        .await;
    assert_eq!(status(unknown_role), 400);

    // bob (CREATE_EXPRESSIONS via @everyone) can create and edit his own, not alice's
    let mine = create_emoji(&bob, gid, "bobs_emoji").await.unwrap();
    let rename = UpdateEmojiRequest {
        name: Some("renamed".into()),
        roles: None,
    };
    assert_eq!(
        status(
            bob.patch::<Emoji, _>(routes::GUILD_EMOJI, &[&gid, &e.id], &rename)
                .await
        ),
        403
    );
    let renamed: Emoji = bob
        .patch(routes::GUILD_EMOJI, &[&gid, &mine.id], &rename)
        .await
        .unwrap();
    assert_eq!(renamed.name, "renamed");
    assert_eq!(
        status(bob.delete(routes::GUILD_EMOJI, &[&gid, &e.id]).await),
        403
    );

    // without CREATE_EXPRESSIONS bob can do nothing
    set_everyone(
        &srv,
        gid,
        Permissions::DEFAULT_EVERYONE - Permissions::CREATE_EXPRESSIONS,
    )
    .await;
    assert_eq!(status(create_emoji(&bob, gid, "blocked").await), 403);
    assert_eq!(
        status(bob.delete(routes::GUILD_EMOJI, &[&gid, &mine.id]).await),
        403
    );

    // owner manages everything
    alice
        .delete(routes::GUILD_EMOJI, &[&gid, &mine.id])
        .await
        .unwrap();
    assert_eq!(
        status(alice.delete(routes::GUILD_EMOJI, &[&gid, &mine.id]).await),
        404
    );

    // new members get emojis in GUILD_CREATE
    let dave = srv.user("dave").await;
    let full = join(&alice, &g, &dave).await;
    assert_eq!(full.emojis.len(), 1);
    assert_eq!(full.emojis[0].id, e.id);

    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE guild_id = $1 AND action IN ('emoji_create','emoji_update','emoji_delete')",
    )
    .bind(gid.0)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(audits, 4);
}

#[tokio::test]
async fn stickers() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Sticker Shop").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;

    let up = upload_png(&alice, UploadKind::Sticker).await;
    let s: Sticker = alice
        .post(
            routes::GUILD_STICKERS,
            &[&gid],
            &CreateStickerRequest {
                name: "Wave".into(),
                description: "hello there".into(),
                tags: "👋".into(),
                upload_id: up.upload_id,
            },
        )
        .await
        .unwrap();
    assert_eq!(s.format, StickerFormat::Png);
    let up = alice
        .upload(UploadKind::Sticker, "a.gif", "image/gif", gif(3, 32, 32))
        .await
        .unwrap();
    let anim: Sticker = alice
        .post(
            routes::GUILD_STICKERS,
            &[&gid],
            &CreateStickerRequest {
                name: "Dance".into(),
                description: String::new(),
                tags: String::new(),
                upload_id: up.upload_id,
            },
        )
        .await
        .unwrap();
    assert_eq!(anim.format, StickerFormat::Gif);

    assert_eq!(
        bob.get::<Vec<Sticker>>(routes::GUILD_STICKERS, &[&gid])
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        bob.get::<Sticker>(routes::STICKER, &[&s.id])
            .await
            .unwrap()
            .id,
        s.id
    );
    assert_eq!(
        status(carol.get::<Sticker>(routes::STICKER, &[&s.id]).await),
        404
    );
    assert_eq!(
        status(
            carol
                .get::<Vec<Sticker>>(routes::GUILD_STICKERS, &[&gid])
                .await
        ),
        404
    );
    // bob didn't create it
    assert_eq!(
        status(bob.delete(routes::GUILD_STICKER, &[&gid, &s.id]).await),
        403
    );
    alice
        .delete(routes::GUILD_STICKER, &[&gid, &s.id])
        .await
        .unwrap();
    assert_eq!(
        status(alice.get::<Sticker>(routes::STICKER, &[&s.id]).await),
        404
    );

    // JPEG stickers are rejected
    let jpg = alice
        .upload(
            UploadKind::Sticker,
            "a.jpg",
            "image/jpeg",
            jpeg_with_exif(20, 20, "x"),
        )
        .await
        .unwrap();
    let err = alice
        .post::<Sticker, _>(
            routes::GUILD_STICKERS,
            &[&gid],
            &CreateStickerRequest {
                name: "Jpeg".into(),
                description: String::new(),
                tags: String::new(),
                upload_id: jpg.upload_id,
            },
        )
        .await;
    assert_eq!(status(err), 415);
}

async fn create_sound(c: &Client, g: GuildId, name: &str) -> Res<Sound> {
    let up = upload_sound(c).await;
    c.post(
        routes::GUILD_SOUNDS,
        &[&g],
        &CreateSoundRequest {
            name: name.into(),
            upload_id: up.upload_id,
            emoji: Some(ReactionEmoji::Unicode {
                value: "🔔".into()
            }),
            volume: 0.8,
        },
    )
    .await
}

async fn join_voice(gw: &mut Gateway, g: GuildId, c: ChannelId, user: UserId) {
    gw.send(&ClientMessage::UpdateVoiceState(UpdateVoiceState {
        guild_id: Some(g),
        channel_id: Some(c),
        self_mute: false,
        self_deaf: false,
        self_video: false,
        self_stream: false,
    }))
    .await;
    gw.expect(|e| match e {
        Event::VoiceStateUpdate(v) if v.user_id == user && v.channel_id == Some(c) => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn sounds_crud() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let g = guild(&alice, "Sound Lab").await;
    let gid = g.guild.id;
    join(&alice, &g, &bob).await;

    let s = create_sound(&alice, gid, "Bell").await.unwrap();
    assert!(
        s.duration_ms > 700 && s.duration_ms < 900,
        "{}",
        s.duration_ms
    );
    assert_eq!(s.guild_id, Some(gid));
    assert_eq!(
        bob.get::<Vec<Sound>>(routes::GUILD_SOUNDS, &[&gid])
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        status(carol.get::<Vec<Sound>>(routes::GUILD_SOUNDS, &[&gid]).await),
        404
    );
    assert!(
        bob.get::<Vec<Sound>>(routes::DEFAULT_SOUNDS, &[])
            .await
            .unwrap()
            .is_empty()
    );

    let upd = UpdateSoundRequest {
        name: Some("Big Bell".into()),
        emoji: Patch::Clear,
        volume: Some(0.5),
    };
    assert_eq!(
        status(
            bob.patch::<Sound, _>(routes::GUILD_SOUND, &[&gid, &s.id], &upd)
                .await
        ),
        403
    );
    let s2: Sound = alice
        .patch(routes::GUILD_SOUND, &[&gid, &s.id], &upd)
        .await
        .unwrap();
    assert_eq!(
        (s2.name.as_str(), s2.volume, s2.emoji),
        ("Big Bell", 0.5, None)
    );
    let bad = UpdateSoundRequest {
        volume: Some(3.0),
        ..Default::default()
    };
    assert_eq!(
        status(
            alice
                .patch::<Sound, _>(routes::GUILD_SOUND, &[&gid, &s.id], &bad)
                .await
        ),
        400
    );
    // GUILD_CREATE includes sounds
    let dave = srv.user("dave").await;
    assert_eq!(join(&alice, &g, &dave).await.sounds.len(), 1);
    alice
        .delete(routes::GUILD_SOUND, &[&gid, &s.id])
        .await
        .unwrap();
    assert!(
        alice
            .get::<Vec<Sound>>(routes::GUILD_SOUNDS, &[&gid])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn soundboard_playback() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let carol = srv.user("carol").await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);
    let g = guild(&alice, "Voice Hangout").await;
    let gid = g.guild.id;
    let vc = voice_channel(&g);
    join(&alice, &g, &bob).await;
    let sound = create_sound(&alice, gid, "Airhorn").await.unwrap();
    let play = PlaySoundRequest {
        sound_id: sound.id,
        source_guild_id: None,
    };

    // not in voice
    assert_eq!(
        status(
            bob.post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &play)
                .await
        ),
        403
    );
    // non-member
    assert_eq!(
        status(
            carol
                .post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &play)
                .await
        ),
        404
    );

    let mut agw = alice.gateway().await;
    let mut bgw = bob.gateway().await;
    join_voice(&mut agw, gid, vc, alice_id).await;
    join_voice(&mut bgw, gid, vc, bob_id).await;

    bob.post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &play)
        .await
        .unwrap();
    let got = agw
        .expect(|e| match e {
            Event::SoundboardPlay {
                user_id, sound_id, ..
            } if *user_id == bob_id => Some(*sound_id),
            _ => None,
        })
        .await;
    assert_eq!(got, sound.id);

    // text channel isn't a voice channel
    let text = text_channel(&g);
    assert_eq!(
        status(
            bob.post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&text], &play)
                .await
        ),
        400
    );

    // external sounds: alice owns another guild's sound; bob isn't a member there
    let g2 = guild(&alice, "Other Place").await;
    let ext = create_sound(&alice, g2.guild.id, "Ext").await.unwrap();
    let ext_play = PlaySoundRequest {
        sound_id: ext.id,
        source_guild_id: Some(g2.guild.id),
    };
    assert_eq!(
        status(
            bob.post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &ext_play)
                .await
        ),
        404
    );
    alice
        .post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &ext_play)
        .await
        .unwrap();
    // without USE_EXTERNAL_SOUNDS (alice is owner, so test with bob in g2)
    join(&alice, &g2, &bob).await;
    set_everyone(
        &srv,
        gid,
        Permissions::DEFAULT_EVERYONE - Permissions::USE_EXTERNAL_SOUNDS,
    )
    .await;
    assert_eq!(
        status(
            bob.post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &ext_play)
                .await
        ),
        403
    );
    // without USE_SOUNDBOARD
    set_everyone(
        &srv,
        gid,
        Permissions::DEFAULT_EVERYONE - Permissions::USE_SOUNDBOARD,
    )
    .await;
    assert_eq!(
        status(
            bob.post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &play)
                .await
        ),
        403
    );
    // self-deafened users can't play
    set_everyone(&srv, gid, Permissions::DEFAULT_EVERYONE).await;
    bgw.send(&ClientMessage::UpdateVoiceState(UpdateVoiceState {
        guild_id: Some(gid),
        channel_id: Some(vc),
        self_mute: false,
        self_deaf: true,
        self_video: false,
        self_stream: false,
    }))
    .await;
    bgw.expect(|e| match e {
        Event::VoiceStateUpdate(v) if v.user_id == bob_id && v.self_deaf => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(
        status(
            bob.post::<(), _>(routes::CHANNEL_SOUNDBOARD, &[&vc], &play)
                .await
        ),
        403
    );
}
