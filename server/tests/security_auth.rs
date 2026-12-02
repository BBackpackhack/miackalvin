//! Security regression: login must not leak whether an account exists, via
//! either the error envelope or (see password.rs unit test + docs MK-02) the
//! response timing. This test pins the error-envelope channel: a wrong password
//! for a real user and any password for an unknown user return byte-identical
//! `invalid_credentials` responses.
#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn login_does_not_reveal_whether_account_exists() {
    let srv = TestServer::start().await;
    let _alice = srv.user("alice").await;
    let c = srv.client();

    let real_user_wrong_pw: Res<serde_json::Value> = c
        .post(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: "alice".into(),
                password: "definitely-not-the-password".into(),
                device_name: "t".into(),
            },
        )
        .await;
    let unknown_user: Res<serde_json::Value> = c
        .post(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: "no_such_person_xyz".into(),
                password: "definitely-not-the-password".into(),
                device_name: "t".into(),
            },
        )
        .await;

    let a = real_user_wrong_pw.unwrap_err();
    let b = unknown_user.unwrap_err();
    assert_eq!(a.status, 401);
    assert_eq!(b.status, 401);
    assert_eq!(a.body.code, ErrorCode::InvalidCredentials);
    assert_eq!(b.body.code, ErrorCode::InvalidCredentials);
    assert_eq!(
        a.body.message, b.body.message,
        "error message must be identical for existing and unknown accounts"
    );
}
