//! Desktop sign-in through the system browser (PKCE + typed user code).
#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use base64::Engine as _;
use common::*;
use miackalvin_proto::models::CurrentUser;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;
use sha2::Digest as _;

fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()))
}

fn query_param(url: &str, key: &str) -> String {
    let q = url.split_once('?').unwrap().1;
    q.split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
        .unwrap()
        .to_string()
}

async fn start(srv: &TestServer, verifier: &str) -> DesktopLoginStarted {
    srv.client()
        .post(
            routes::AUTH_DESKTOP_START,
            &[],
            &DesktopLoginStart {
                code_challenge: challenge(verifier),
                device_name: "Laptop".into(),
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn browser_approval_then_pkce_exchange() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let verifier = "a-long-random-verifier-held-only-by-the-desktop-app-0123456789";
    let s = start(&srv, verifier).await;
    assert!(s.url.contains("/desktop-login?request="));
    assert_eq!(s.user_code.len(), 9);

    // Browser side: unauthenticated can't see or approve it.
    assert_eq!(
        srv.client()
            .get::<DesktopLoginInfo>(routes::AUTH_DESKTOP_REQUEST, &[&s.request_id])
            .await
            .unwrap_err()
            .status,
        401
    );
    let info: DesktopLoginInfo = alice
        .get(routes::AUTH_DESKTOP_REQUEST, &[&s.request_id])
        .await
        .unwrap();
    assert_eq!(info.device_name, "Laptop");

    // Wrong code is refused (case/dash-insensitive match otherwise).
    let bad = alice
        .post::<DesktopLoginApproved, _>(
            routes::AUTH_DESKTOP_APPROVE,
            &[&s.request_id],
            &DesktopLoginApprove {
                user_code: "ZZZZ-ZZZZ".into(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(bad.body.code, ErrorCode::ValidationFailed);
    let ok: DesktopLoginApproved = alice
        .post(
            routes::AUTH_DESKTOP_APPROVE,
            &[&s.request_id],
            &DesktopLoginApprove {
                user_code: s.user_code.to_lowercase().replace('-', ""),
            },
        )
        .await
        .unwrap();
    assert!(ok.redirect.starts_with("miackalvin://auth?"));
    let code = query_param(&ok.redirect, "code");
    // Can't be approved twice.
    assert!(
        alice
            .post::<DesktopLoginApproved, _>(
                routes::AUTH_DESKTOP_APPROVE,
                &[&s.request_id],
                &DesktopLoginApprove {
                    user_code: s.user_code.clone()
                }
            )
            .await
            .is_err()
    );

    // Desktop side: exchange with the verifier → a working session for alice.
    let auth: AuthResponse = srv
        .client()
        .post(
            routes::AUTH_DESKTOP_EXCHANGE,
            &[],
            &DesktopLoginExchange {
                request_id: s.request_id.clone(),
                code: code.clone(),
                code_verifier: verifier.into(),
            },
        )
        .await
        .unwrap();
    let mut desk = srv.client();
    desk.token = Some(auth.token);
    let me: CurrentUser = desk.get(routes::ME, &[]).await.unwrap();
    assert_eq!(me.profile.user.username, "alice");
    // One-time.
    assert!(
        srv.client()
            .post::<AuthResponse, _>(
                routes::AUTH_DESKTOP_EXCHANGE,
                &[],
                &DesktopLoginExchange {
                    request_id: s.request_id,
                    code,
                    code_verifier: verifier.into()
                }
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn intercepted_code_without_verifier_is_useless() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let s = start(&srv, "the-real-verifier-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx").await;
    let ok: DesktopLoginApproved = alice
        .post(
            routes::AUTH_DESKTOP_APPROVE,
            &[&s.request_id],
            &DesktopLoginApprove {
                user_code: s.user_code.clone(),
            },
        )
        .await
        .unwrap();
    let code = query_param(&ok.redirect, "code");
    let stolen = srv
        .client()
        .post::<AuthResponse, _>(
            routes::AUTH_DESKTOP_EXCHANGE,
            &[],
            &DesktopLoginExchange {
                request_id: s.request_id.clone(),
                code: code.clone(),
                code_verifier: "attacker-guess".into(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(stolen.body.code, ErrorCode::InvalidCredentials);
    // The failed attempt burned the request: even the right verifier can't redeem it now.
    assert!(
        srv.client()
            .post::<AuthResponse, _>(
                routes::AUTH_DESKTOP_EXCHANGE,
                &[],
                &DesktopLoginExchange {
                    request_id: s.request_id,
                    code,
                    code_verifier: "the-real-verifier-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".into()
                }
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn unapproved_or_guessed_requests_fail() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let verifier = "verifier-yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy";
    let s = start(&srv, verifier).await;
    // Exchange before approval fails.
    assert!(
        srv.client()
            .post::<AuthResponse, _>(
                routes::AUTH_DESKTOP_EXCHANGE,
                &[],
                &DesktopLoginExchange {
                    request_id: s.request_id.clone(),
                    code: "x".into(),
                    code_verifier: verifier.into()
                }
            )
            .await
            .is_err()
    );
    // Five wrong user codes burn the request.
    for _ in 0..5 {
        let _ = alice
            .post::<DesktopLoginApproved, _>(
                routes::AUTH_DESKTOP_APPROVE,
                &[&s.request_id],
                &DesktopLoginApprove {
                    user_code: "AAAA-AAAA".into(),
                },
            )
            .await;
    }
    let e = alice
        .post::<DesktopLoginApproved, _>(
            routes::AUTH_DESKTOP_APPROVE,
            &[&s.request_id],
            &DesktopLoginApprove {
                user_code: s.user_code,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 404);
    // Malformed challenge rejected.
    assert!(
        srv.client()
            .post::<DesktopLoginStarted, _>(
                routes::AUTH_DESKTOP_START,
                &[],
                &DesktopLoginStart {
                    code_challenge: "short".into(),
                    device_name: String::new()
                }
            )
            .await
            .is_err()
    );
}
