//! Passkeys. Without a real authenticator we test ceremony creation, RP
//! configuration, single-use ceremonies and every rejection path.
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

async fn localhost_server() -> TestServer {
    // webauthn needs a domain RP id; the listener still binds 127.0.0.1.
    TestServer::start_with(|c| {
        c.server.public_url = c.server.public_url.replace("127.0.0.1", "localhost");
    })
    .await
}

fn finish(ceremony: &str, credential: serde_json::Value) -> WebauthnFinishRequest {
    WebauthnFinishRequest {
        ceremony_id: ceremony.into(),
        credential,
        name: Some("Laptop key".into()),
        ticket: None,
        device_name: "browser".into(),
    }
}

fn fake_registration() -> serde_json::Value {
    serde_json::json!({
        "id": "AAAA", "rawId": "AAAA", "type": "public-key",
        "response": { "attestationObject": "o2NmbXRkbm9uZQ", "clientDataJSON": "e30" },
        "extensions": {}
    })
}

fn fake_assertion() -> serde_json::Value {
    serde_json::json!({
        "id": "AAAA", "rawId": "AAAA", "type": "public-key",
        "response": { "authenticatorData": "AAAA", "clientDataJSON": "e30", "signature": "AAAA", "userHandle": null },
        "extensions": {}
    })
}

#[tokio::test]
async fn registration_ceremonies() {
    let srv = localhost_server().await;
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    assert_eq!(
        status(
            srv.client()
                .post_empty::<WebauthnStartResponse>(routes::AUTH_WEBAUTHN_REGISTER_START, &[])
                .await
        ),
        401
    );
    let start: WebauthnStartResponse = alice
        .post_empty(routes::AUTH_WEBAUTHN_REGISTER_START, &[])
        .await
        .unwrap();
    let pk = &start.options["publicKey"];
    assert_eq!(pk["rp"]["id"], "localhost");
    assert_eq!(pk["user"]["name"], "alice");
    assert!(pk["challenge"].as_str().is_some_and(|c| c.len() >= 16));

    // another user can't complete alice's ceremony (and it is consumed)
    assert_eq!(
        status(
            bob.post::<(), _>(
                routes::AUTH_WEBAUTHN_REGISTER_FINISH,
                &[],
                &finish(&start.ceremony_id, fake_registration())
            )
            .await
        ),
        400
    );
    let start: WebauthnStartResponse = alice
        .post_empty(routes::AUTH_WEBAUTHN_REGISTER_START, &[])
        .await
        .unwrap();
    // garbage credential → rejected
    assert_eq!(
        status(
            alice
                .post::<(), _>(
                    routes::AUTH_WEBAUTHN_REGISTER_FINISH,
                    &[],
                    &finish(&start.ceremony_id, serde_json::json!({"nope": 1}))
                )
                .await
        ),
        400
    );
    // ceremonies are single-use
    assert_eq!(
        status(
            alice
                .post::<(), _>(
                    routes::AUTH_WEBAUTHN_REGISTER_FINISH,
                    &[],
                    &finish(&start.ceremony_id, fake_registration())
                )
                .await
        ),
        400
    );
    let start: WebauthnStartResponse = alice
        .post_empty(routes::AUTH_WEBAUTHN_REGISTER_START, &[])
        .await
        .unwrap();
    assert_eq!(
        status(
            alice
                .post::<(), _>(
                    routes::AUTH_WEBAUTHN_REGISTER_FINISH,
                    &[],
                    &finish(&start.ceremony_id, fake_registration())
                )
                .await
        ),
        400,
        "structurally valid but unverifiable attestation"
    );
    assert_eq!(
        status(
            alice
                .post::<(), _>(
                    routes::AUTH_WEBAUTHN_REGISTER_FINISH,
                    &[],
                    &finish("made-up", fake_registration())
                )
                .await
        ),
        400
    );
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM webauthn_credentials")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn discoverable_login_ceremonies() {
    let srv = localhost_server().await;
    let anon = srv.client();
    let start: WebauthnStartResponse = anon
        .post(
            routes::AUTH_WEBAUTHN_LOGIN_START,
            &[],
            &WebauthnLoginStartRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(start.options["mediation"], "conditional");
    assert_eq!(start.options["publicKey"]["rpId"], "localhost");
    // an empty body is also accepted
    let empty: WebauthnStartResponse = anon
        .post_empty(routes::AUTH_WEBAUTHN_LOGIN_START, &[])
        .await
        .unwrap();
    assert_ne!(empty.ceremony_id, start.ceremony_id);

    let err = anon
        .post::<AuthResponse, _>(
            routes::AUTH_WEBAUTHN_LOGIN_FINISH,
            &[],
            &finish(&start.ceremony_id, fake_assertion()),
        )
        .await
        .unwrap_err();
    assert_eq!(err.status, 401);
    assert_eq!(err.body.code, ErrorCode::InvalidCredentials);
    // consumed
    let err = anon
        .post::<AuthResponse, _>(
            routes::AUTH_WEBAUTHN_LOGIN_FINISH,
            &[],
            &finish(&start.ceremony_id, fake_assertion()),
        )
        .await
        .unwrap_err();
    assert_eq!((err.status, err.body.code), (401, ErrorCode::Unauthorized));
    assert_eq!(
        status(
            anon.post::<AuthResponse, _>(
                routes::AUTH_WEBAUTHN_LOGIN_FINISH,
                &[],
                &finish(&empty.ceremony_id, serde_json::json!(42))
            )
            .await
        ),
        400
    );
}

#[tokio::test]
async fn mfa_ticket_login_ceremonies() {
    let srv = localhost_server().await;
    let alice = srv.user("alice").await;
    // enable TOTP so password login yields an MFA ticket
    let setup: TotpSetupResponse = alice
        .post_empty(routes::AUTH_TOTP_SETUP, &[])
        .await
        .unwrap();
    let secret = totp_rs::Secret::Encoded(setup.secret_base32)
        .to_bytes()
        .unwrap();
    let totp = totp_rs::TOTP::new(
        totp_rs::Algorithm::SHA1,
        6,
        1,
        30,
        secret,
        None,
        "alice".into(),
    )
    .unwrap();
    alice
        .post::<RecoveryCodesResponse, _>(
            routes::AUTH_TOTP_ENABLE,
            &[],
            &TotpEnableRequest {
                code: totp.generate_current().unwrap(),
            },
        )
        .await
        .unwrap();
    let r: LoginResponse = srv
        .client()
        .post(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: "alice".into(),
                password: "correct horse battery".into(),
                device_name: "x".into(),
            },
        )
        .await
        .unwrap();
    let LoginResponse::Mfa { mfa } = r else {
        panic!("expected MFA")
    };

    // forged ticket
    assert_eq!(
        status(
            srv.client()
                .post::<WebauthnStartResponse, _>(
                    routes::AUTH_WEBAUTHN_LOGIN_START,
                    &[],
                    &WebauthnLoginStartRequest {
                        ticket: Some("forged".into())
                    }
                )
                .await
        ),
        401
    );
    // valid ticket but no passkeys
    assert_eq!(
        status(
            srv.client()
                .post::<WebauthnStartResponse, _>(
                    routes::AUTH_WEBAUTHN_LOGIN_START,
                    &[],
                    &WebauthnLoginStartRequest {
                        ticket: Some(mfa.ticket.clone())
                    }
                )
                .await
        ),
        400
    );
    // the MFA ticket was only peeked: TOTP still completes the login
    srv.client()
        .post::<AuthResponse, _>(
            routes::AUTH_MFA_TOTP,
            &[],
            &MfaTotpRequest {
                ticket: mfa.ticket,
                code: totp.generate_current().unwrap(),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn misconfigured_rp_is_reported() {
    // IP-address public URLs can't be WebAuthn relying parties.
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    assert_eq!(
        status(
            alice
                .post_empty::<WebauthnStartResponse>(routes::AUTH_WEBAUTHN_REGISTER_START, &[])
                .await
        ),
        400
    );
    assert_eq!(
        status(
            srv.client()
                .post_empty::<WebauthnStartResponse>(routes::AUTH_WEBAUTHN_LOGIN_START, &[])
                .await
        ),
        400
    );
}
