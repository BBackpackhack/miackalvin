//! Helpers shared by the features-workstream integration tests. Permission and
//! channel setup goes straight to the database (and invalidates the
//! permission cache) so these tests don't depend on the roles/channels REST
//! endpoints owned by another workstream.
#![allow(dead_code)]

use crate::common::*;
use image::{DynamicImage, ImageFormat};
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;
use std::io::Cursor;

pub async fn uid(c: &Client) -> UserId {
    c.get::<CurrentUser>(routes::ME, &[])
        .await
        .unwrap()
        .profile
        .user
        .id
}

pub async fn guild(c: &Client, name: &str) -> GuildFull {
    c.post(
        routes::GUILDS,
        &[],
        &CreateGuildRequest {
            name: name.into(),
            icon: None,
            template: None,
        },
    )
    .await
    .unwrap()
}

pub fn text_channel(g: &GuildFull) -> ChannelId {
    g.channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .unwrap()
        .id
}

pub fn voice_channel(g: &GuildFull) -> ChannelId {
    g.channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id
}

/// `joiner` joins `g` through a fresh invite created by `owner`.
pub async fn join(owner: &Client, g: &GuildFull, joiner: &Client) -> GuildFull {
    let inv: Invite = owner
        .post(
            routes::CHANNEL_INVITES,
            &[&text_channel(g)],
            &CreateInviteRequest::default(),
        )
        .await
        .unwrap();
    joiner
        .post_empty(routes::INVITE, &[&inv.code])
        .await
        .unwrap()
}

/// Replace the `@everyone` permissions of a guild.
pub async fn set_everyone(srv: &TestServer, g: GuildId, perms: Permissions) {
    sqlx::query("UPDATE roles SET permissions = $2 WHERE id = $1")
        .bind(g.0)
        .bind(perms.bits() as i64)
        .execute(&srv.state.db)
        .await
        .unwrap();
    srv.state.perms.invalidate_guild(g);
}

/// Create a role with `perms` at `position` and give it to `user`.
pub async fn grant_role(
    srv: &TestServer,
    g: GuildId,
    user: UserId,
    perms: Permissions,
    position: i32,
) -> RoleId {
    let id = RoleId::new();
    sqlx::query(
        "INSERT INTO roles (id, guild_id, name, position, permissions) VALUES ($1,$2,'role',$3,$4)",
    )
    .bind(id.0)
    .bind(g.0)
    .bind(position)
    .bind(perms.bits() as i64)
    .execute(&srv.state.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO member_roles (guild_id, user_id, role_id) VALUES ($1,$2,$3)")
        .bind(g.0)
        .bind(user.0)
        .bind(id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    srv.state.perms.invalidate_guild(g);
    srv.state.perms.invalidate_member(g, user);
    id
}

/// Insert a bare role (not assigned).
pub async fn make_role(srv: &TestServer, g: GuildId, position: i32, managed: bool) -> RoleId {
    let id = RoleId::new();
    sqlx::query("INSERT INTO roles (id, guild_id, name, position, permissions, managed) VALUES ($1,$2,'r',$3,0,$4)")
        .bind(id.0)
        .bind(g.0)
        .bind(position)
        .bind(managed)
        .execute(&srv.state.db)
        .await
        .unwrap();
    srv.state.perms.invalidate_guild(g);
    id
}

/// Create a guild channel directly.
pub async fn make_channel(
    srv: &TestServer,
    g: GuildId,
    kind: ChannelKind,
    name: &str,
    e2ee: bool,
) -> ChannelId {
    let id = ChannelId::new();
    sqlx::query("INSERT INTO channels (id, guild_id, kind, name, e2ee) VALUES ($1,$2,$3,$4,$5)")
        .bind(id.0)
        .bind(g.0)
        .bind(serde_json::to_value(kind).unwrap().as_str().unwrap())
        .bind(name)
        .bind(e2ee)
        .execute(&srv.state.db)
        .await
        .unwrap();
    srv.state.perms.invalidate_guild(g);
    id
}

/// Deny `perms` to `@everyone` in one channel.
pub async fn deny_in_channel(srv: &TestServer, g: GuildId, c: ChannelId, perms: Permissions) {
    sqlx::query("INSERT INTO permission_overwrites (channel_id, target_kind, target_id, allow, deny) VALUES ($1,'role',$2,0,$3)
                 ON CONFLICT (channel_id, target_kind, target_id) DO UPDATE SET deny = $3")
        .bind(c.0)
        .bind(g.0)
        .bind(perms.bits() as i64)
        .execute(&srv.state.db)
        .await
        .unwrap();
    srv.state.perms.invalidate_guild(g);
}

/// Create a 1:1 DM channel row between two users.
pub async fn make_dm(srv: &TestServer, a: UserId, b: UserId, e2ee: bool) -> ChannelId {
    let id = ChannelId::new();
    sqlx::query("INSERT INTO channels (id, kind, e2ee) VALUES ($1,'dm',$2)")
        .bind(id.0)
        .bind(e2ee)
        .execute(&srv.state.db)
        .await
        .unwrap();
    for u in [a, b] {
        sqlx::query("INSERT INTO channel_recipients (channel_id, user_id) VALUES ($1,$2)")
            .bind(id.0)
            .bind(u.0)
            .execute(&srv.state.db)
            .await
            .unwrap();
    }
    id
}

// ─── media fixtures ───────────────────────────────────────────────────────

pub fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        image::Rgba([(x % 251) as u8, (y % 241) as u8, 90, 255])
    });
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .unwrap();
    out
}

pub fn jpeg_with_exif(w: u32, h: u32, secret: &str) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 30]));
    let mut out = Vec::new();
    DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
        .unwrap();
    // APP1 "Exif" segment right after SOI.
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(b"MM\0\x2a\0\0\0\x08\0\0");
    payload.extend_from_slice(secret.as_bytes());
    let len = (payload.len() + 2) as u16;
    let mut seg = vec![0xFF, 0xE1];
    seg.extend_from_slice(&len.to_be_bytes());
    seg.extend_from_slice(&payload);
    out.splice(2..2, seg);
    out
}

pub fn gif(frames: usize, w: u16, h: u16) -> Vec<u8> {
    use image::codecs::gif::{GifEncoder, Repeat};
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        enc.set_repeat(Repeat::Infinite).unwrap();
        for i in 0..frames {
            let buf = image::RgbaImage::from_pixel(
                w as u32,
                h as u32,
                image::Rgba([(i * 60 % 255) as u8, 20, 200, 255]),
            );
            enc.encode_frame(image::Frame::new(buf)).unwrap();
        }
    }
    out
}

/// 8 kHz mono 16-bit PCM WAV of `ms` milliseconds.
pub fn wav(ms: u32) -> Vec<u8> {
    let rate = 8000u32;
    let samples = rate * ms / 1000;
    let mut v = Vec::new();
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(samples * 2).to_le_bytes());
    for i in 0..samples {
        let s = ((i as f32 * 0.07).sin() * 9000.0) as i16;
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

pub async fn upload_png(c: &Client, kind: UploadKind) -> UploadResponse {
    c.upload(kind, "x.png", "image/png", png(64, 64))
        .await
        .unwrap()
}

pub async fn upload_sound(c: &Client) -> UploadResponse {
    c.upload(UploadKind::Sound, "s.wav", "audio/wav", wav(800))
        .await
        .unwrap()
}

/// Raw GET of a path relative to the server root (media etc.).
pub async fn raw_get(srv: &TestServer, path: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{}{}", srv.base, path))
        .send()
        .await
        .unwrap()
}

pub fn status<T: std::fmt::Debug>(r: Res<T>) -> u16 {
    match r {
        Ok(v) => panic!("expected failure, got {v:?}"),
        Err(f) => f.status,
    }
}
