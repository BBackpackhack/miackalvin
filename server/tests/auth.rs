#[allow(clippy::unwrap_used, clippy::expect_used)]
mod common;

use common::*;
use miackalvin_proto::models::*;
use miackalvin_proto::rest::*;
use miackalvin_proto::*;

#[tokio::test]
async fn register_login_me_logout() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let me: CurrentUser = alice.get(routes::ME, &[]).await.unwrap();
    assert_eq!(me.profile.user.username, "alice");
    assert!(
        me.profile.user.flags.contains(UserFlags::INSTANCE_ADMIN),
        "first user is admin"
    );

    let bob = srv.user("bob").await;
    let bme: CurrentUser = bob.get(routes::ME, &[]).await.unwrap();
    assert!(!bme.profile.user.flags.contains(UserFlags::INSTANCE_ADMIN));

    // duplicate username (case-insensitive)
    let err = srv
        .client()
        .post::<AuthResponse, _>(
            routes::AUTH_REGISTER,
            &[],
            &RegisterRequest {
                username: "alice".into(),
                password: "another long password".into(),
                email: None,
                display_name: None,
                invite_code: None,
                device_name: String::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.body.code, ErrorCode::UsernameTaken);

    // login
    let anon = srv.client();
    let wrong = anon
        .post::<LoginResponse, _>(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: "alice".into(),
                password: "nope nope nope".into(),
                device_name: "x".into(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(wrong.body.code, ErrorCode::InvalidCredentials);
    let ok: LoginResponse = anon
        .post(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: "ALICE".into(),
                password: "correct horse battery".into(),
                device_name: "laptop".into(),
            },
        )
        .await
        .unwrap();
    let LoginResponse::Success(s) = ok else {
        panic!("no mfa expected")
    };
    let mut alice2 = srv.client();
    alice2.token = Some(s.token);
    let sessions: Vec<SessionInfo> = alice2.get(routes::AUTH_SESSIONS, &[]).await.unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions.iter().filter(|s| s.current).count(), 1);

    // logout invalidates token
    alice2
        .post_empty::<()>(routes::AUTH_LOGOUT, &[])
        .await
        .unwrap();
    let err = alice2
        .get::<CurrentUser>(routes::ME, &[])
        .await
        .unwrap_err();
    assert_eq!(err.status, 401);
    // other session still valid
    alice.get::<CurrentUser>(routes::ME, &[]).await.unwrap();
}

#[tokio::test]
async fn validation_errors() {
    let srv = TestServer::start().await;
    let err = srv
        .client()
        .post::<AuthResponse, _>(
            routes::AUTH_REGISTER,
            &[],
            &RegisterRequest {
                username: "Bad Name".into(),
                password: "short".into(),
                email: Some("nope".into()),
                display_name: None,
                invite_code: None,
                device_name: String::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.body.code, ErrorCode::ValidationFailed);
    assert!(err.body.fields.contains_key("username"));
    assert!(err.body.fields.contains_key("password"));
    assert!(err.body.fields.contains_key("email"));
    // unauthenticated access
    assert_eq!(
        srv.client()
            .get::<CurrentUser>(routes::ME, &[])
            .await
            .unwrap_err()
            .status,
        401
    );
    let mut bogus = srv.client();
    bogus.token = Some("mk_notarealtoken".into());
    assert_eq!(
        bogus
            .get::<CurrentUser>(routes::ME, &[])
            .await
            .unwrap_err()
            .status,
        401
    );
}

#[tokio::test]
async fn totp_flow() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let setup: TotpSetupResponse = alice
        .post_empty(routes::AUTH_TOTP_SETUP, &[])
        .await
        .unwrap();
    let secret = base32::decode(
        base32::Alphabet::Rfc4648 { padding: false },
        &setup.secret_base32,
    )
    .unwrap();
    let totp =
        totp_rs::TOTP::new(totp_rs::Algorithm::SHA1, 6, 1, 30, secret, None, "x".into()).unwrap();
    let bad = alice
        .post::<RecoveryCodesResponse, _>(
            routes::AUTH_TOTP_ENABLE,
            &[],
            &TotpEnableRequest {
                code: "000000".into(),
            },
        )
        .await;
    assert!(bad.is_err() || totp.generate_current().unwrap() == "000000");
    let codes: RecoveryCodesResponse = alice
        .post(
            routes::AUTH_TOTP_ENABLE,
            &[],
            &TotpEnableRequest {
                code: totp.generate_current().unwrap(),
            },
        )
        .await
        .unwrap();
    assert_eq!(codes.recovery_codes.len(), 10);

    let anon = srv.client();
    let r: LoginResponse = anon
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
        panic!("expected MFA challenge")
    };
    assert!(mfa.totp);
    let wrong = anon
        .post::<AuthResponse, _>(
            routes::AUTH_MFA_TOTP,
            &[],
            &MfaTotpRequest {
                ticket: mfa.ticket.clone(),
                code: "123456".into(),
            },
        )
        .await;
    assert!(wrong.is_err() || totp.generate_current().unwrap() == "123456");
    // recovery code works once
    let ok: AuthResponse = anon
        .post(
            routes::AUTH_MFA_TOTP,
            &[],
            &MfaTotpRequest {
                ticket: mfa.ticket.clone(),
                code: codes.recovery_codes[0].clone(),
            },
        )
        .await
        .unwrap();
    assert!(ok.token.starts_with("mk_"));
    // ticket consumed
    assert!(
        anon.post::<AuthResponse, _>(
            routes::AUTH_MFA_TOTP,
            &[],
            &MfaTotpRequest {
                ticket: mfa.ticket,
                code: totp.generate_current().unwrap()
            }
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn profile_update_and_gateway_ready() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let mut gw = alice.gateway().await;
    let ready = gw.take_ready();
    assert_eq!(ready.user.profile.user.username, "alice");
    assert_eq!(ready.instance.protocol_version, PROTOCOL_VERSION);

    let me: CurrentUser = alice
        .patch(
            routes::ME,
            &[],
            &UpdateProfileRequest {
                display_name: Patch::Set("Alice ✨".into()),
                bio: Patch::Set("hello **world**".into()),
                pronouns: Patch::Set("she/her".into()),
                accent_color: Patch::Set(ColorStyle {
                    primary: Color(0xff00aa),
                    secondary: Some(Color(0x00aaff)),
                }),
                name_style: Some(NameStyle {
                    color: None,
                    effect: NameEffect::Shimmer,
                    font: Some("rounded".into()),
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(me.profile.user.display_name.as_deref(), Some("Alice ✨"));
    assert_eq!(me.profile.pronouns.as_deref(), Some("she/her"));
    assert_eq!(me.profile.user.name_style.effect, NameEffect::Shimmer);
    gw.expect(|e| {
        matches!(e, miackalvin_proto::gateway::Event::CurrentUserUpdate(_)).then_some(())
    })
    .await;

    // clear
    let me: CurrentUser = alice
        .patch(routes::ME, &[], &serde_json::json!({ "pronouns": null }))
        .await
        .unwrap();
    assert_eq!(me.profile.pronouns, None);

    // bad font rejected
    assert!(
        alice
            .patch::<CurrentUser, _>(
                routes::ME,
                &[],
                &serde_json::json!({ "name_style": { "font": "evil" } })
            )
            .await
            .is_err()
    );

    // settings with theme validation
    let bad_theme = serde_json::json!({ "theme": { "format": 1, "name": "x", "tokens": { "accent": "red;}" } } });
    assert!(
        alice
            .put::<UserSettings, _>(routes::ME_SETTINGS, &[], &bad_theme)
            .await
            .is_err()
    );
    let good: UserSettings = alice
        .put(routes::ME_SETTINGS, &[], &serde_json::json!({ "compact_mode": true, "theme": { "format": 1, "name": "Mine", "tokens": { "accent": "#ff00ff" } } }))
        .await
        .unwrap();
    assert!(good.compact_mode);
    let fetched: UserSettings = alice.get(routes::ME_SETTINGS, &[]).await.unwrap();
    assert_eq!(fetched.theme.unwrap().name, "Mine");
}

#[tokio::test]
async fn csrf_required_for_cookie_auth() {
    let srv = TestServer::start().await;
    let alice = srv.user("alice").await;
    let token = alice.token.clone().unwrap();
    let http = reqwest::Client::new();
    // cookie without CSRF header → rejected for unsafe methods
    let r = http
        .post(format!(
            "{}{}",
            srv.base,
            routes::path(routes::AUTH_TOTP_SETUP, &[])
        ))
        .header("cookie", format!("mk_session={token}; mk_csrf=abc"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // GET is fine
    let r = http
        .get(format!("{}{}", srv.base, routes::path(routes::ME, &[])))
        .header("cookie", format!("mk_session={token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // with matching CSRF → ok
    let r = http
        .post(format!(
            "{}{}",
            srv.base,
            routes::path(routes::AUTH_TOTP_SETUP, &[])
        ))
        .header("cookie", format!("mk_session={token}; mk_csrf=abc"))
        .header("x-csrf-token", "abc")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
}
