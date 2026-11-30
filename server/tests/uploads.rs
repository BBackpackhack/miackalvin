//! Uploads + media serving: sniffing, per-kind allow-lists, processing,
//! security headers, ranges, quotas and the unclaimed sweeper.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

fn header(r: &reqwest::Response, name: &str) -> Option<String> {
    r.headers()
        .get(name)
        .map(|v| v.to_str().unwrap().to_string())
}

#[tokio::test]
async fn avatar_png_is_processed_and_served_safely() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let up = alice
        .upload(UploadKind::Avatar, "me.png", "image/png", png(900, 600))
        .await
        .unwrap();
    assert!(up.key.starts_with("avatar/") && up.key.ends_with(".png"));
    assert_eq!(up.content_type, "image/png");
    assert_eq!((up.width, up.height), (Some(512), Some(341)));
    assert!(!up.animated);

    let r = raw_get(&srv, &format!("/media/{}", up.key)).await;
    assert_eq!(r.status(), 200);
    assert_eq!(header(&r, "content-type").as_deref(), Some("image/png"));
    assert_eq!(
        header(&r, "x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        header(&r, "content-security-policy").as_deref(),
        Some("sandbox; default-src 'none'")
    );
    assert!(header(&r, "cache-control").unwrap().contains("immutable"));
    assert!(
        header(&r, "content-disposition").is_none(),
        "images render inline"
    );
    let body = r.bytes().await.unwrap();
    let img = image::load_from_memory(&body).unwrap();
    assert_eq!((img.width(), img.height()), (512, 341));
}

#[tokio::test]
async fn disguised_active_content_is_rejected_for_image_kinds() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let payloads: [&[u8]; 4] = [
        b"<html><body><script>alert(document.cookie)</script></body></html>",
        br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"></svg>"#,
        b"#!/bin/sh\nrm -rf /\n",
        b"\x89PNG but not really a png at all",
    ];
    for (i, p) in payloads.iter().enumerate() {
        for kind in [UploadKind::Avatar, UploadKind::Emoji, UploadKind::Sticker] {
            let err = alice
                .upload(kind, "cute.png", "image/png", p.to_vec())
                .await
                .unwrap_err();
            assert!(
                err.status == 415 || err.status == 400,
                "payload {i} kind {kind:?}: {err:?}"
            );
        }
    }
}

#[tokio::test]
async fn html_attachment_is_served_as_inert_download() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let html = b"<html><script>alert(1)</script></html>".to_vec();
    let up = alice
        .upload(
            UploadKind::Attachment,
            "page.html",
            "text/html",
            html.clone(),
        )
        .await
        .unwrap();
    assert!(up.content_type.starts_with("text/plain"));
    assert!(up.key.ends_with(".txt"));
    let r = raw_get(&srv, &format!("/media/{}", up.key)).await;
    assert_eq!(r.status(), 200);
    assert!(
        header(&r, "content-type")
            .unwrap()
            .starts_with("text/plain")
    );
    let cd = header(&r, "content-disposition").unwrap();
    assert!(cd.starts_with("attachment"), "{cd}");
    assert!(cd.contains("page.html"));
    assert_eq!(
        header(&r, "content-security-policy").as_deref(),
        Some("sandbox; default-src 'none'")
    );
    assert_eq!(r.bytes().await.unwrap().to_vec(), html);

    // A real PDF keeps its type but is still a download.
    let pdf = b"%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF".to_vec();
    let up = alice
        .upload(UploadKind::Attachment, "doc.pdf", "image/png", pdf)
        .await
        .unwrap();
    assert_eq!(up.content_type, "application/pdf");
    let r = raw_get(&srv, &format!("/media/{}", up.key)).await;
    assert!(
        header(&r, "content-disposition")
            .unwrap()
            .starts_with("attachment")
    );
}

#[tokio::test]
async fn exif_is_stripped_and_thumbnails_generated() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let jpg = jpeg_with_exif(1000, 500, "GPS-SECRET-51.5N");
    assert!(jpg.windows(10).any(|w| w == b"GPS-SECRET"));
    let up = alice
        .upload(
            UploadKind::Attachment,
            "photo.jpg",
            "application/octet-stream",
            jpg,
        )
        .await
        .unwrap();
    assert_eq!(up.content_type, "image/jpeg");
    assert_eq!((up.width, up.height), (Some(1000), Some(500)));
    let body = raw_get(&srv, &format!("/media/{}", up.key))
        .await
        .bytes()
        .await
        .unwrap();
    assert!(
        !body.windows(10).any(|w| w == b"GPS-SECRET"),
        "EXIF survived"
    );
    let thumb = up.thumbnail_key.expect("thumbnail for large images");
    let r = raw_get(&srv, &format!("/media/{thumb}")).await;
    assert_eq!(header(&r, "content-type").as_deref(), Some("image/webp"));
    let t = image::load_from_memory(&r.bytes().await.unwrap()).unwrap();
    assert_eq!((t.width(), t.height()), (400, 200));
}

#[tokio::test]
async fn animated_gif_is_kept_verbatim() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let data = gif(4, 40, 30);
    let up = alice
        .upload(UploadKind::Avatar, "a.gif", "image/gif", data.clone())
        .await
        .unwrap();
    assert!(up.animated);
    assert_eq!(up.content_type, "image/gif");
    let body = raw_get(&srv, &format!("/media/{}", up.key))
        .await
        .bytes()
        .await
        .unwrap();
    assert_eq!(body.to_vec(), data);
    // GIF library uploads always get a static preview.
    let g = alice
        .upload(UploadKind::Gif, "a.gif", "image/gif", data)
        .await
        .unwrap();
    assert!(g.thumbnail_key.is_some());
}

#[tokio::test]
async fn per_kind_size_caps_and_missing_file() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let big = vec![0u8; limits::EMOJI_MAX_BYTES + 10];
    let err = alice
        .upload(UploadKind::Emoji, "e.png", "image/png", big)
        .await
        .unwrap_err();
    assert_eq!(err.status, 413);
    // Instance limit applies to attachments.
    sqlx::query("UPDATE instance_settings SET max_upload_bytes = 1000")
        .execute(&srv.state.db)
        .await
        .unwrap();
    let err = alice
        .upload(
            UploadKind::Attachment,
            "a.bin",
            "application/octet-stream",
            vec![1u8; 5000],
        )
        .await
        .unwrap_err();
    assert_eq!(err.status, 413);

    // Multipart without a `file` field.
    let form = reqwest::multipart::Form::new().text("other", "x");
    let r = reqwest::Client::new()
        .post(alice.url(routes::UPLOADS, &[]))
        .query(&[("kind", "attachment")])
        .bearer_auth(alice.token.clone().unwrap())
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
}

#[tokio::test]
async fn uploads_require_auth() {
    let srv = TestServer::start().await;
    let anon = srv.client();
    let err = anon
        .upload(UploadKind::Attachment, "a.png", "image/png", png(4, 4))
        .await
        .unwrap_err();
    assert_eq!(err.status, 401);
}

#[tokio::test]
async fn sounds_are_probed_and_length_capped() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let ok = alice
        .upload(UploadKind::Sound, "boop.wav", "audio/wav", wav(1200))
        .await
        .unwrap();
    assert_eq!(ok.content_type, "audio/wav");
    let d = ok.duration_secs.unwrap();
    assert!((d - 1.2).abs() < 0.05, "{d}");
    let too_long = alice
        .upload(UploadKind::Sound, "long.wav", "audio/wav", wav(6000))
        .await
        .unwrap_err();
    assert_eq!(too_long.status, 400);
    let not_audio = alice
        .upload(UploadKind::Sound, "x.mp3", "audio/mpeg", png(8, 8))
        .await
        .unwrap_err();
    assert_eq!(not_audio.status, 415);
    // Voice messages accept longer audio.
    let vm = alice
        .upload(UploadKind::VoiceMessage, "v.wav", "audio/wav", wav(7000))
        .await
        .unwrap();
    assert!(vm.duration_secs.unwrap() > 6.5);

    // Range requests for audio.
    let r = reqwest::Client::new()
        .get(format!("{}/media/{}", srv.base, ok.key))
        .header("range", "bytes=0-99")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(
        header(&r, "content-range").unwrap(),
        format!("bytes 0-99/{}", ok.size)
    );
    assert_eq!(r.bytes().await.unwrap().len(), 100);
    let r = reqwest::Client::new()
        .get(format!("{}/media/{}", srv.base, ok.key))
        .header("range", format!("bytes={}-", ok.size + 5))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 416);
}

#[tokio::test]
async fn encrypted_attachments_are_opaque() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    // Even a valid PNG is stored untouched as ciphertext.
    let data = png(20, 20);
    let up = alice
        .upload(
            UploadKind::EncryptedAttachment,
            "x.png",
            "image/png",
            data.clone(),
        )
        .await
        .unwrap();
    assert_eq!(up.content_type, "application/octet-stream");
    assert!(up.width.is_none() && up.thumbnail_key.is_none());
    let r = raw_get(&srv, &format!("/media/{}", up.key)).await;
    assert_eq!(
        header(&r, "content-type").as_deref(),
        Some("application/octet-stream")
    );
    assert!(
        header(&r, "content-disposition")
            .unwrap()
            .starts_with("attachment")
    );
    assert_eq!(r.bytes().await.unwrap().to_vec(), data);
}

#[tokio::test]
async fn media_keys_are_validated() {
    let srv = TestServer::start().await;
    for p in [
        "/media/../../etc/passwd",
        "/media/avatar/..%2F..%2Fsecret",
        "/media/avatar/nope.png",
        "/media/a%20b",
    ] {
        let r = raw_get(&srv, p).await;
        assert_eq!(r.status(), 404, "{p}");
    }
}

#[tokio::test]
async fn quota_is_enforced() {
    let srv = TestServer::start_with(|c| c.storage.user_quota_bytes = 20_000).await;
    let alice = srv.user("alice").await;
    alice
        .upload(
            UploadKind::Attachment,
            "a.bin",
            "application/octet-stream",
            vec![7u8; 15_000],
        )
        .await
        .unwrap();
    let err = alice
        .upload(
            UploadKind::Attachment,
            "b.bin",
            "application/octet-stream",
            vec![7u8; 15_000],
        )
        .await
        .unwrap_err();
    assert_eq!(err.status, 413);
    // Another user has their own quota.
    let bob = srv.user("bob").await;
    bob.upload(
        UploadKind::Attachment,
        "c.bin",
        "application/octet-stream",
        vec![7u8; 15_000],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn unclaimed_uploads_are_swept() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let old = alice
        .upload(
            UploadKind::Attachment,
            "big.png",
            "image/png",
            png(600, 600),
        )
        .await
        .unwrap();
    let fresh = upload_png(&alice, UploadKind::Attachment).await;
    let claimed = upload_png(&alice, UploadKind::Avatar).await;
    sqlx::query("UPDATE uploads SET created_at = now() - interval '2 days' WHERE id = ANY($1)")
        .bind(vec![old.upload_id.0, claimed.upload_id.0])
        .execute(&srv.state.db)
        .await
        .unwrap();
    sqlx::query("UPDATE uploads SET claimed = TRUE WHERE id = $1")
        .bind(claimed.upload_id.0)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let n = miackalvin_server::api::uploads::sweep_unclaimed(&srv.state, 24 * 3600)
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(
        raw_get(&srv, &format!("/media/{}", old.key)).await.status(),
        404
    );
    let thumb = old.thumbnail_key.unwrap();
    assert_eq!(
        raw_get(&srv, &format!("/media/{thumb}")).await.status(),
        404
    );
    assert_eq!(
        raw_get(&srv, &format!("/media/{}", fresh.key))
            .await
            .status(),
        200
    );
    assert_eq!(
        raw_get(&srv, &format!("/media/{}", claimed.key))
            .await
            .status(),
        200
    );
}
