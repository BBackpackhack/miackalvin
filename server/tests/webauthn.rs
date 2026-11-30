//! Passkeys: ceremony creation, RP configuration, single-use ceremonies and
//! every rejection path, plus complete registration / second-factor /
//! passwordless flows driven by a software authenticator (`soft` below:
//! ES256 keys, `none` attestation, optional signature counter).
#![allow(clippy::unwrap_used)] // test code: panics are the failure mode

mod common;
mod features_common;

use common::*;
use features_common::*;
#[allow(unused_imports)]
use features_common::{join, make_channel, make_role, uid};
use miackalvin_proto::gateway::Event;
use miackalvin_proto::models::{CurrentUser, SessionInfo};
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

// ─── software authenticator ───────────────────────────────────────────────

/// A minimal software authenticator plus the browser half of the WebAuthn
/// client: ES256 credentials, `none` attestation, user presence + user
/// verification, and either a hardware-style signature counter or the
/// always-zero counter (backup eligible + backed up) of synced passkeys.
mod soft {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
    use p256::ecdsa::signature::Signer;
    use p256::ecdsa::{Signature, SigningKey};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    const UP: u8 = 0x01;
    const UV: u8 = 0x04;
    const BE: u8 = 0x08;
    const BS: u8 = 0x10;
    const AT: u8 = 0x40;

    fn cbor_head(major: u8, n: u64, out: &mut Vec<u8>) {
        let m = major << 5;
        if n < 24 {
            out.push(m | n as u8);
        } else if n <= 0xff {
            out.extend_from_slice(&[m | 24, n as u8]);
        } else {
            out.push(m | 25);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
    }

    fn cbor_int(v: i64, out: &mut Vec<u8>) {
        if v >= 0 {
            cbor_head(0, v as u64, out);
        } else {
            cbor_head(1, (-1 - v) as u64, out);
        }
    }

    fn cbor_bytes(b: &[u8], out: &mut Vec<u8>) {
        cbor_head(2, b.len() as u64, out);
        out.extend_from_slice(b);
    }

    fn cbor_text(s: &str, out: &mut Vec<u8>) {
        cbor_head(3, s.len() as u64, out);
        out.extend_from_slice(s.as_bytes());
    }

    pub fn b64(b: &[u8]) -> String {
        B64.encode(b)
    }

    fn sha256(b: &[u8]) -> Vec<u8> {
        Sha256::digest(b).to_vec()
    }

    fn client_data(kind: &str, options: &Value, origin: &str) -> Vec<u8> {
        json!({
            "type": kind,
            "challenge": options["publicKey"]["challenge"].as_str().expect("challenge"),
            "origin": origin,
            "crossOrigin": false,
        })
        .to_string()
        .into_bytes()
    }

    #[derive(Clone)]
    pub struct Passkey {
        pub cred_id: Vec<u8>,
        key: SigningKey,
        /// The WebAuthn user handle stored with the credential.
        pub user_handle: Vec<u8>,
        /// Signature counter (`None`: synced passkey, always reports 0).
        pub counter: Option<u32>,
    }

    /// `navigator.credentials.create()`: returns the authenticator's state and
    /// the `PublicKeyCredential` JSON for the server.
    pub fn register(options: &Value, origin: &str, counter: Option<u32>) -> (Passkey, Value) {
        let pk = &options["publicKey"];
        let rp_id = pk["rp"]["id"].as_str().expect("rp.id");
        let user_handle = B64
            .decode(pk["user"]["id"].as_str().expect("user.id"))
            .expect("user.id is base64url");
        let key = loop {
            if let Ok(k) = SigningKey::from_slice(&rand::random::<[u8; 32]>()) {
                break k;
            }
        };
        let passkey = Passkey {
            cred_id: rand::random::<[u8; 16]>().to_vec(),
            key,
            user_handle,
            counter,
        };
        let point = passkey.key.verifying_key().to_encoded_point(false);
        let mut cose = Vec::new();
        cbor_head(5, 5, &mut cose);
        // kty EC2, alg ES256, crv P-256
        for (k, v) in [(1, 2), (3, -7), (-1, 1)] {
            cbor_int(k, &mut cose);
            cbor_int(v, &mut cose);
        }
        cbor_int(-2, &mut cose);
        cbor_bytes(point.x().expect("x"), &mut cose);
        cbor_int(-3, &mut cose);
        cbor_bytes(point.y().expect("y"), &mut cose);

        let mut auth_data = sha256(rp_id.as_bytes());
        auth_data.push(UP | UV | AT | passkey.backup_flags());
        auth_data.extend_from_slice(&counter.unwrap_or(0).to_be_bytes());
        auth_data.extend_from_slice(&[0; 16]); // AAGUID
        auth_data.extend_from_slice(&(passkey.cred_id.len() as u16).to_be_bytes());
        auth_data.extend_from_slice(&passkey.cred_id);
        auth_data.extend_from_slice(&cose);

        let mut attestation = Vec::new();
        cbor_head(5, 3, &mut attestation);
        cbor_text("fmt", &mut attestation);
        cbor_text("none", &mut attestation);
        cbor_text("attStmt", &mut attestation);
        cbor_head(5, 0, &mut attestation);
        cbor_text("authData", &mut attestation);
        cbor_bytes(&auth_data, &mut attestation);

        let credential = json!({
            "id": b64(&passkey.cred_id),
            "rawId": b64(&passkey.cred_id),
            "type": "public-key",
            "response": {
                "attestationObject": b64(&attestation),
                "clientDataJSON": b64(&client_data("webauthn.create", options, origin)),
                "transports": ["internal"],
            },
            "extensions": {},
        });
        (passkey, credential)
    }

    impl Passkey {
        fn backup_flags(&self) -> u8 {
            if self.counter.is_none() { BE | BS } else { 0 }
        }

        /// `navigator.credentials.get()` answered with this credential.
        pub fn assert(&mut self, options: &Value, origin: &str) -> Value {
            let rp_id = options["publicKey"]["rpId"]
                .as_str()
                .expect("rpId")
                .to_string();
            self.assert_for_rp(options, origin, &rp_id)
        }

        /// Like [`assert`](Self::assert) but scoped to an arbitrary RP id.
        pub fn assert_for_rp(&mut self, options: &Value, origin: &str, rp_id: &str) -> Value {
            if let Some(c) = self.counter.as_mut() {
                *c += 1;
            }
            let mut auth_data = sha256(rp_id.as_bytes());
            auth_data.push(UP | UV | self.backup_flags());
            auth_data.extend_from_slice(&self.counter.unwrap_or(0).to_be_bytes());
            let client_data_json = client_data("webauthn.get", options, origin);
            let mut signed = auth_data.clone();
            signed.extend_from_slice(&sha256(&client_data_json));
            let signature: Signature = self.key.sign(&signed);
            json!({
                "id": b64(&self.cred_id),
                "rawId": b64(&self.cred_id),
                "type": "public-key",
                "response": {
                    "authenticatorData": b64(&auth_data),
                    "clientDataJSON": b64(&client_data_json),
                    "signature": b64(signature.to_der().as_bytes()),
                    "userHandle": b64(&self.user_handle),
                },
                "extensions": {},
            })
        }
    }
}

// ─── full flows ───────────────────────────────────────────────────────────

/// The origin the web UI runs on (`server.public_url`).
fn origin(srv: &TestServer) -> String {
    srv.base.replace("127.0.0.1", "localhost")
}

async fn register_passkey(srv: &TestServer, c: &Client, counter: Option<u32>) -> soft::Passkey {
    let start: WebauthnStartResponse = c
        .post_empty(routes::AUTH_WEBAUTHN_REGISTER_START, &[])
        .await
        .unwrap();
    let (key, credential) = soft::register(&start.options, &origin(srv), counter);
    c.post::<(), _>(
        routes::AUTH_WEBAUTHN_REGISTER_FINISH,
        &[],
        &finish(&start.ceremony_id, credential),
    )
    .await
    .unwrap();
    key
}

async fn password_login(srv: &TestServer, username: &str) -> LoginResponse {
    srv.client()
        .post(
            routes::AUTH_LOGIN,
            &[],
            &LoginRequest {
                username: username.into(),
                password: "correct horse battery".into(),
                device_name: "password".into(),
            },
        )
        .await
        .unwrap()
}

async fn mfa_ticket(srv: &TestServer, username: &str) -> MfaChallenge {
    match password_login(srv, username).await {
        LoginResponse::Mfa { mfa } => mfa,
        other => panic!("expected an MFA challenge, got {other:?}"),
    }
}

async fn mfa_ceremony(srv: &TestServer, ticket: &str) -> WebauthnStartResponse {
    srv.client()
        .post(
            routes::AUTH_WEBAUTHN_LOGIN_START,
            &[],
            &WebauthnLoginStartRequest {
                ticket: Some(ticket.into()),
            },
        )
        .await
        .unwrap()
}

async fn discoverable_ceremony(srv: &TestServer) -> WebauthnStartResponse {
    srv.client()
        .post_empty(routes::AUTH_WEBAUTHN_LOGIN_START, &[])
        .await
        .unwrap()
}

async fn finish_login(
    srv: &TestServer,
    ceremony: &WebauthnStartResponse,
    credential: serde_json::Value,
    ticket: Option<&str>,
) -> Res<AuthResponse> {
    srv.client()
        .post(
            routes::AUTH_WEBAUTHN_LOGIN_FINISH,
            &[],
            &WebauthnFinishRequest {
                ceremony_id: ceremony.ceremony_id.clone(),
                credential,
                name: None,
                ticket: ticket.map(str::to_string),
                device_name: "passkey device".into(),
            },
        )
        .await
}

fn authed(srv: &TestServer, r: AuthResponse) -> Client {
    let mut c = srv.client();
    c.token = Some(r.token);
    c
}

/// A verification failure (as opposed to an unknown ceremony).
#[track_caller]
fn rejected(r: Res<AuthResponse>) {
    let f = fails(r, 401);
    assert_eq!(f.body.code, ErrorCode::InvalidCredentials, "{:?}", f.body);
}

async fn stored_counter(srv: &TestServer, key: &soft::Passkey) -> i64 {
    sqlx::query_scalar(
        "SELECT (credential->'passkey'->'cred'->>'counter')::bigint FROM webauthn_credentials
         WHERE credential->>'cred_id' = $1",
    )
    .bind(soft::b64(&key.cred_id))
    .fetch_one(&srv.state.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn passkey_as_second_factor() {
    let srv = localhost_server().await;
    let origin = origin(&srv);
    let alice = srv.user("alice").await;
    let alice_id = uid(&alice).await;
    let mut gw = alice.gateway().await;

    let mut key = register_passkey(&srv, &alice, Some(0)).await;
    assert_eq!(key.user_handle, alice_id.0.as_bytes());
    gw.expect(|e| matches!(e, Event::CurrentUserUpdate(u) if u.passkeys == 1).then_some(()))
        .await;
    let me: CurrentUser = alice.get(routes::ME, &[]).await.unwrap();
    assert_eq!(me.passkeys, 1);
    let list: Vec<PasskeyInfo> = alice
        .get(routes::AUTH_WEBAUTHN_CREDENTIALS, &[])
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Laptop key");
    assert!(list[0].last_used_at.is_none());
    // a new registration excludes the existing credential
    let again: WebauthnStartResponse = alice
        .post_empty(routes::AUTH_WEBAUTHN_REGISTER_START, &[])
        .await
        .unwrap();
    assert_eq!(
        again.options["publicKey"]["excludeCredentials"][0]["id"],
        soft::b64(&key.cred_id)
    );

    // password login now asks for the passkey
    let mfa = mfa_ticket(&srv, "alice").await;
    assert!(mfa.webauthn && !mfa.totp);
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    let opts = &cer.options["publicKey"];
    assert_eq!(opts["allowCredentials"][0]["id"], soft::b64(&key.cred_id));
    assert_eq!(opts["userVerification"], "required");
    assert_eq!(opts["rpId"], "localhost");

    // wrong origin (a phishing page relaying the challenge)
    let bad = key.assert(&cer.options, "http://evil.localhost:8080");
    rejected(finish_login(&srv, &cer, bad, Some(&mfa.ticket)).await);
    // the right host on a port that isn't configured
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    let bad = key.assert(&cer.options, "http://localhost:9");
    rejected(finish_login(&srv, &cer, bad, Some(&mfa.ticket)).await);
    // signed for another relying party
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    let bad = key.assert_for_rp(&cer.options, &origin, "example.com");
    rejected(finish_login(&srv, &cer, bad, Some(&mfa.ticket)).await);
    // valid assertion with a forged ticket: rejected, and the ceremony is spent
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    let unused = key.assert(&cer.options, &origin);
    rejected(finish_login(&srv, &cer, unused.clone(), Some("forged")).await);
    let f = fails(
        finish_login(&srv, &cer, unused.clone(), Some(&mfa.ticket)).await,
        401,
    );
    assert_eq!(f.body.code, ErrorCode::Unauthorized);
    // ... and it can't be replayed into a fresh ceremony (other challenge)
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    rejected(finish_login(&srv, &cer, unused, Some(&mfa.ticket)).await);

    // failed attempts didn't burn the MFA ticket: the real thing works
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    let assertion = key.assert(&cer.options, &origin);
    let auth = finish_login(&srv, &cer, assertion.clone(), Some(&mfa.ticket))
        .await
        .unwrap();
    assert_eq!(auth.user_id, alice_id);
    let session = authed(&srv, auth);
    let me: CurrentUser = session.get(routes::ME, &[]).await.unwrap();
    assert_eq!(me.profile.user.id, alice_id);
    let sessions: Vec<SessionInfo> = session.get(routes::AUTH_SESSIONS, &[]).await.unwrap();
    assert!(
        sessions
            .iter()
            .any(|s| s.current && s.device_name == "passkey device")
    );

    // the ticket is spent and the accepted assertion can't be replayed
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
        401
    );
    let f = fails(
        finish_login(&srv, &cer, assertion.clone(), Some(&mfa.ticket)).await,
        401,
    );
    assert_eq!(f.body.code, ErrorCode::Unauthorized);
    let mfa2 = mfa_ticket(&srv, "alice").await;
    let cer = mfa_ceremony(&srv, &mfa2.ticket).await;
    rejected(finish_login(&srv, &cer, assertion, Some(&mfa2.ticket)).await);

    // the use is recorded; only the accepted assertion advanced the counter
    let list: Vec<PasskeyInfo> = alice
        .get(routes::AUTH_WEBAUTHN_CREDENTIALS, &[])
        .await
        .unwrap();
    assert!(list[0].last_used_at.is_some());
    assert_eq!(key.counter, Some(5));
    assert_eq!(stored_counter(&srv, &key).await, 5);
}

#[tokio::test]
async fn passwordless_login_wrong_user_and_clone_detection() {
    let srv = localhost_server().await;
    let origin = origin(&srv);
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let (alice_id, bob_id) = (uid(&alice).await, uid(&bob).await);
    let mut key = register_passkey(&srv, &alice, Some(10)).await;
    let mut synced = register_passkey(&srv, &alice, None).await;
    let bob_key = register_passkey(&srv, &bob, Some(0)).await;

    // passwordless: the authenticator picks the credential and names the user
    let cer = discoverable_ceremony(&srv).await;
    assert!(
        cer.options["publicKey"]["allowCredentials"]
            .as_array()
            .is_none_or(|a| a.is_empty())
    );
    let r = finish_login(&srv, &cer, key.assert(&cer.options, &origin), None)
        .await
        .unwrap();
    assert_eq!(r.user_id, alice_id);
    let me: CurrentUser = authed(&srv, r).get(routes::ME, &[]).await.unwrap();
    assert_eq!(me.profile.user.id, alice_id);
    assert_eq!(stored_counter(&srv, &key).await, 11);
    // synced passkeys always report counter 0 and keep working
    for _ in 0..2 {
        let cer = discoverable_ceremony(&srv).await;
        let r = finish_login(&srv, &cer, synced.assert(&cer.options, &origin), None)
            .await
            .unwrap();
        assert_eq!(r.user_id, alice_id);
    }
    // the configured dev UI origin (CORS list, same RP id) is accepted too
    let cer = discoverable_ceremony(&srv).await;
    let r = finish_login(
        &srv,
        &cer,
        synced.assert(&cer.options, "http://localhost:1420"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(r.user_id, alice_id);

    // wrong user: alice's credential presented as bob's, and vice versa
    let cer = discoverable_ceremony(&srv).await;
    let mut forged = key.clone();
    forged.user_handle = bob_id.0.as_bytes().to_vec();
    rejected(finish_login(&srv, &cer, forged.assert(&cer.options, &origin), None).await);
    let cer = discoverable_ceremony(&srv).await;
    let mut forged = bob_key.clone();
    forged.user_handle = alice_id.0.as_bytes().to_vec();
    rejected(finish_login(&srv, &cer, forged.assert(&cer.options, &origin), None).await);
    // bob's passkey can't answer alice's second-factor challenge
    let mfa = mfa_ticket(&srv, "alice").await;
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    let mut other = bob_key.clone();
    rejected(
        finish_login(
            &srv,
            &cer,
            other.assert(&cer.options, &origin),
            Some(&mfa.ticket),
        )
        .await,
    );
    // nor can alice's passkey complete bob's
    let bob_mfa = mfa_ticket(&srv, "bob").await;
    let cer = mfa_ceremony(&srv, &bob_mfa.ticket).await;
    let mut mine = key.clone();
    rejected(
        finish_login(
            &srv,
            &cer,
            mine.assert(&cer.options, &origin),
            Some(&bob_mfa.ticket),
        )
        .await,
    );
    assert_eq!(stored_counter(&srv, &key).await, 11);

    // clone detection: a copy of the authenticator that fell behind is refused
    let mut clone = key.clone(); // next assertion: 12
    let cer = discoverable_ceremony(&srv).await;
    finish_login(&srv, &cer, key.assert(&cer.options, &origin), None)
        .await
        .unwrap(); // 12
    let cer = discoverable_ceremony(&srv).await;
    rejected(finish_login(&srv, &cer, clone.assert(&cer.options, &origin), None).await); // 12 again
    // ... even if its ceremony started before the genuine login advanced the
    // counter (the ceremony state still holds the old value)
    let early_mfa = mfa_ticket(&srv, "alice").await;
    let early = mfa_ceremony(&srv, &early_mfa.ticket).await;
    let mfa = mfa_ticket(&srv, "alice").await;
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    finish_login(
        &srv,
        &cer,
        key.assert(&cer.options, &origin),
        Some(&mfa.ticket),
    )
    .await
    .unwrap(); // 13
    let mut clone = key.clone();
    clone.counter = Some(12);
    rejected(
        finish_login(
            &srv,
            &early,
            clone.assert(&early.options, &origin), // 13 again
            Some(&early_mfa.ticket),
        )
        .await,
    );
    // the genuine authenticator keeps working
    let cer = discoverable_ceremony(&srv).await;
    finish_login(&srv, &cer, key.assert(&cer.options, &origin), None)
        .await
        .unwrap(); // 14
    assert_eq!(stored_counter(&srv, &key).await, 14);
    assert_eq!(stored_counter(&srv, &synced).await, 0);
}

#[tokio::test]
async fn passkey_management() {
    let srv = localhost_server().await;
    let origin = origin(&srv);
    let alice = srv.user("alice").await;
    let bob = srv.user("bob").await;
    let mut key = register_passkey(&srv, &alice, Some(0)).await;
    register_passkey(&srv, &alice, None).await;

    let list: Vec<PasskeyInfo> = alice
        .get(routes::AUTH_WEBAUTHN_CREDENTIALS, &[])
        .await
        .unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].created_at <= list[1].created_at);
    assert!(
        bob.get::<Vec<PasskeyInfo>>(routes::AUTH_WEBAUTHN_CREDENTIALS, &[])
            .await
            .unwrap()
            .is_empty()
    );
    fails(
        srv.client()
            .get::<Vec<PasskeyInfo>>(routes::AUTH_WEBAUTHN_CREDENTIALS, &[])
            .await,
        401,
    );
    let id = list[0].id; // `key`

    // rename
    let rename = |name: &str| UpdatePasskeyRequest { name: name.into() };
    let renamed: PasskeyInfo = alice
        .patch(
            routes::AUTH_WEBAUTHN_CREDENTIAL,
            &[&id],
            &rename("  YubiKey  "),
        )
        .await
        .unwrap();
    assert_eq!((renamed.id, renamed.name.as_str()), (id, "YubiKey"));
    for bad in [" ", &"x".repeat(65)] {
        fails(
            alice
                .patch::<PasskeyInfo, _>(routes::AUTH_WEBAUTHN_CREDENTIAL, &[&id], &rename(bad))
                .await,
            400,
        );
    }
    fails(
        bob.patch::<PasskeyInfo, _>(routes::AUTH_WEBAUTHN_CREDENTIAL, &[&id], &rename("mine"))
            .await,
        404,
    );
    fails(
        alice
            .patch::<PasskeyInfo, _>(
                routes::AUTH_WEBAUTHN_CREDENTIAL,
                &[&uuid::Uuid::now_v7()],
                &rename("ghost"),
            )
            .await,
        404,
    );
    let list: Vec<PasskeyInfo> = alice
        .get(routes::AUTH_WEBAUTHN_CREDENTIALS, &[])
        .await
        .unwrap();
    assert_eq!(list[0].name, "YubiKey");

    // delete: owner only, password required
    let pw = |p: &str| PasswordConfirm { password: p.into() };
    let f = fails(
        alice
            .delete_body(
                routes::AUTH_WEBAUTHN_CREDENTIAL,
                &[&id],
                &pw("wrong password"),
            )
            .await,
        400,
    );
    assert_eq!(f.body.code, ErrorCode::ValidationFailed, "{:?}", f.body);
    fails(
        bob.delete_body(
            routes::AUTH_WEBAUTHN_CREDENTIAL,
            &[&id],
            &pw("correct horse battery"),
        )
        .await,
        404,
    );
    fails(
        srv.client()
            .delete_body(
                routes::AUTH_WEBAUTHN_CREDENTIAL,
                &[&id],
                &pw("correct horse battery"),
            )
            .await,
        401,
    );
    // a ceremony started before the deletion can't be completed with it
    let mfa = mfa_ticket(&srv, "alice").await;
    let cer = mfa_ceremony(&srv, &mfa.ticket).await;
    let mut gw = alice.gateway().await;
    alice
        .delete_body(
            routes::AUTH_WEBAUTHN_CREDENTIAL,
            &[&id],
            &pw("correct horse battery"),
        )
        .await
        .unwrap();
    gw.expect(|e| matches!(e, Event::CurrentUserUpdate(u) if u.passkeys == 1).then_some(()))
        .await;
    rejected(
        finish_login(
            &srv,
            &cer,
            key.assert(&cer.options, &origin),
            Some(&mfa.ticket),
        )
        .await,
    );
    let cer = discoverable_ceremony(&srv).await;
    rejected(finish_login(&srv, &cer, key.assert(&cer.options, &origin), None).await);
    fails(
        alice
            .delete_body(
                routes::AUTH_WEBAUTHN_CREDENTIAL,
                &[&id],
                &pw("correct horse battery"),
            )
            .await,
        404,
    );

    // removing the last passkey turns the second factor off again (no TOTP)
    let last = alice
        .get::<Vec<PasskeyInfo>>(routes::AUTH_WEBAUTHN_CREDENTIALS, &[])
        .await
        .unwrap()[0]
        .id;
    alice
        .delete_body(
            routes::AUTH_WEBAUTHN_CREDENTIAL,
            &[&last],
            &pw("correct horse battery"),
        )
        .await
        .unwrap();
    let me: CurrentUser = alice.get(routes::ME, &[]).await.unwrap();
    assert_eq!(me.passkeys, 0);
    assert!(matches!(
        password_login(&srv, "alice").await,
        LoginResponse::Success(_)
    ));
}

#[test]
fn extra_webauthn_origins() {
    use miackalvin_server::api::webauthn::extra_origins;
    let allowed = |cors: &[&str], rp: &str| -> Vec<String> {
        let cors: Vec<String> = cors.iter().map(|s| s.to_string()).collect();
        extra_origins(&cors, rp)
            .iter()
            .map(|u| u.to_string())
            .collect()
    };
    let defaults = [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
        "http://localhost:1420",
    ];
    assert!(allowed(&defaults, "chat.example.com").is_empty());
    assert_eq!(
        allowed(&["http://localhost:1420", "tauri://localhost"], "localhost"),
        vec!["http://localhost:1420/"]
    );
    assert_eq!(
        allowed(
            &[
                "https://app.example.com",
                "http://app.example.com",
                "https://example.com.evil.net",
                "https://notexample.com",
                "https://example.com",
                "https://example.com/path",
                "not a url",
            ],
            "example.com"
        ),
        vec!["https://app.example.com/", "https://example.com/"]
    );
}
