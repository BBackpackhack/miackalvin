//! Integration-test harness: starts a full server on an ephemeral port against
//! a fresh Postgres database, and provides a typed HTTP + gateway client.
//!
//! Requires Postgres reachable at `TEST_DATABASE_URL` (default:
//! `postgres://miackalvin:miackalvin@localhost:55432/miackalvin`). Start one
//! with `scripts/dev-db.sh`.
#![allow(dead_code)]

use futures::{SinkExt, StreamExt};
use miackalvin_proto::gateway::{ClientMessage, Event, Identify, ServerMessage};
use miackalvin_proto::rest::*;
use miackalvin_proto::*;
use miackalvin_server::config::Config;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::net::SocketAddr;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as WsMsg;

pub struct TestServer {
    pub addr: SocketAddr,
    pub base: String,
    pub state: miackalvin_server::AppState,
    pub db_name: String,
    _dir: tempdir::TempDir,
}

mod tempdir {
    pub struct TempDir(pub std::path::PathBuf);
    impl TempDir {
        pub fn new() -> Self {
            let p = std::env::temp_dir().join(format!("miackalvin-test-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn admin_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://miackalvin:miackalvin@localhost:55432/miackalvin".into())
}

impl TestServer {
    pub async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    pub async fn start_with(f: impl FnOnce(&mut Config)) -> Self {
        let admin = admin_url();
        let db_name = format!("t_{}", uuid::Uuid::now_v7().simple());
        let pool = sqlx::PgPool::connect(&admin)
            .await
            .expect("connect to test postgres (run scripts/dev-db.sh)");
        sqlx::query(&format!("CREATE DATABASE {db_name}"))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        let url = match admin.rfind('/') {
            Some(i) => format!("{}/{}", &admin[..i], db_name),
            None => panic!("bad TEST_DATABASE_URL"),
        };
        let dir = tempdir::TempDir::new();
        let mut config = Config::for_tests(url, dir.0.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        config.server.public_url = format!("http://{addr}");
        f(&mut config);
        let state = miackalvin_server::app::build_state(
            config,
            &miackalvin_server::app::BuildOptions {
                disable_rate_limits: true,
            },
        )
        .await
        .unwrap();
        miackalvin_server::app::spawn_background(state.clone());
        miackalvin_server::app::spawn_workers(&state);
        let app = miackalvin_server::app::router(state.clone());
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            addr,
            base: format!("http://{addr}"),
            state,
            db_name,
            _dir: dir,
        }
    }

    pub fn client(&self) -> Client {
        Client {
            base: self.base.clone(),
            http: reqwest::Client::new(),
            token: None,
        }
    }

    /// Register a new user and return an authenticated client.
    pub async fn user(&self, username: &str) -> Client {
        let mut c = self.client();
        let r: AuthResponse = c
            .post(
                routes::AUTH_REGISTER,
                &[],
                &RegisterRequest {
                    username: username.into(),
                    password: "correct horse battery".into(),
                    email: None,
                    display_name: None,
                    invite_code: None,
                    device_name: "test".into(),
                },
            )
            .await
            .expect("register");
        c.token = Some(r.token);
        c
    }
}

#[derive(Clone)]
pub struct Client {
    pub base: String,
    pub http: reqwest::Client,
    pub token: Option<String>,
}

#[derive(Debug)]
pub struct Failure {
    pub status: u16,
    pub body: ApiErrorBody,
}

pub type Res<T> = Result<T, Failure>;

impl Client {
    pub fn url(&self, pattern: &str, args: &[&dyn std::fmt::Display]) -> String {
        format!("{}{}", self.base, routes::path(pattern, args))
    }

    fn req(&self, m: reqwest::Method, url: String) -> reqwest::RequestBuilder {
        let r = self.http.request(m, url);
        match &self.token {
            Some(t) => r.bearer_auth(t),
            None => r,
        }
    }

    async fn finish<T: DeserializeOwned>(resp: reqwest::Response) -> Res<T> {
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.unwrap();
        if status >= 400 {
            let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                ApiErrorBody::new(ErrorCode::Internal, String::from_utf8_lossy(&bytes))
            });
            return Err(Failure { status, body });
        }
        let slice: &[u8] = if bytes.is_empty() { b"null" } else { &bytes };
        Ok(serde_json::from_slice(slice).unwrap_or_else(|e| {
            panic!(
                "decode {}: {e}: {}",
                std::any::type_name::<T>(),
                String::from_utf8_lossy(&bytes)
            )
        }))
    }

    pub async fn get<T: DeserializeOwned>(
        &self,
        p: &str,
        args: &[&dyn std::fmt::Display],
    ) -> Res<T> {
        Self::finish(
            self.req(reqwest::Method::GET, self.url(p, args))
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn get_q<T: DeserializeOwned, Q: Serialize>(
        &self,
        p: &str,
        args: &[&dyn std::fmt::Display],
        q: &Q,
    ) -> Res<T> {
        Self::finish(
            self.req(reqwest::Method::GET, self.url(p, args))
                .query(q)
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn post<T: DeserializeOwned, B: Serialize>(
        &self,
        p: &str,
        args: &[&dyn std::fmt::Display],
        b: &B,
    ) -> Res<T> {
        Self::finish(
            self.req(reqwest::Method::POST, self.url(p, args))
                .json(b)
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn post_empty<T: DeserializeOwned>(
        &self,
        p: &str,
        args: &[&dyn std::fmt::Display],
    ) -> Res<T> {
        Self::finish(
            self.req(reqwest::Method::POST, self.url(p, args))
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn patch<T: DeserializeOwned, B: Serialize>(
        &self,
        p: &str,
        args: &[&dyn std::fmt::Display],
        b: &B,
    ) -> Res<T> {
        Self::finish(
            self.req(reqwest::Method::PATCH, self.url(p, args))
                .json(b)
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn put<T: DeserializeOwned, B: Serialize>(
        &self,
        p: &str,
        args: &[&dyn std::fmt::Display],
        b: &B,
    ) -> Res<T> {
        Self::finish(
            self.req(reqwest::Method::PUT, self.url(p, args))
                .json(b)
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn put_empty(&self, p: &str, args: &[&dyn std::fmt::Display]) -> Res<()> {
        Self::finish(
            self.req(reqwest::Method::PUT, self.url(p, args))
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn delete(&self, p: &str, args: &[&dyn std::fmt::Display]) -> Res<()> {
        Self::finish(
            self.req(reqwest::Method::DELETE, self.url(p, args))
                .send()
                .await
                .unwrap(),
        )
        .await
    }
    pub async fn delete_body<B: Serialize>(
        &self,
        p: &str,
        args: &[&dyn std::fmt::Display],
        b: &B,
    ) -> Res<()> {
        Self::finish(
            self.req(reqwest::Method::DELETE, self.url(p, args))
                .json(b)
                .send()
                .await
                .unwrap(),
        )
        .await
    }

    /// Multipart upload helper.
    pub async fn upload(
        &self,
        kind: UploadKind,
        filename: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> Res<UploadResponse> {
        let part = reqwest::multipart::Part::bytes(data)
            .file_name(filename.to_string())
            .mime_str(content_type)
            .unwrap();
        let form = reqwest::multipart::Form::new().part("file", part);
        let kind = serde_json::to_value(kind).unwrap();
        let resp = self
            .req(reqwest::Method::POST, self.url(routes::UPLOADS, &[]))
            .query(&[("kind", kind.as_str().unwrap())])
            .multipart(form)
            .send()
            .await
            .unwrap();
        Self::finish(resp).await
    }

    /// Connect to the gateway and wait for READY.
    pub async fn gateway(&self) -> Gateway {
        let ws_url = format!(
            "{}/gateway?encoding=json",
            self.base.replacen("http", "ws", 1)
        );
        let (mut ws, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .expect("ws connect");
        let hello = next_server(&mut ws).await;
        assert!(
            matches!(hello, ServerMessage::Hello { .. }),
            "expected hello, got {hello:?}"
        );
        let ident = ClientMessage::Identify(Identify {
            token: self.token.clone().unwrap(),
            protocol_version: PROTOCOL_VERSION,
            properties: Default::default(),
            presence: None,
        });
        ws.send(WsMsg::Text(serde_json::to_string(&ident).unwrap().into()))
            .await
            .unwrap();
        let mut gw = Gateway {
            ws,
            seq: 0,
            backlog: vec![],
        };
        let ready = gw.next_event().await;
        let Event::Ready(r) = ready else {
            panic!("expected READY, got {ready:?}")
        };
        gw.backlog.clear();
        Gateway::with_ready(gw, *r)
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next_server(ws: &mut Ws) -> ServerMessage {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("gateway timeout")
            .expect("closed")
            .expect("ws error");
        if let WsMsg::Text(t) = msg {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

pub struct Gateway {
    pub ws: Ws,
    pub seq: u64,
    backlog: Vec<Event>,
}

pub struct ReadyGateway {
    pub gw: Gateway,
    pub ready: miackalvin_proto::gateway::Ready,
}

impl Gateway {
    fn with_ready(gw: Gateway, ready: miackalvin_proto::gateway::Ready) -> Gateway {
        let mut gw = gw;
        gw.backlog.push(Event::Ready(Box::new(ready)));
        gw
    }

    /// The READY payload (first call only).
    pub fn take_ready(&mut self) -> miackalvin_proto::gateway::Ready {
        match self.backlog.remove(0) {
            Event::Ready(r) => *r,
            other => panic!("expected ready in backlog, got {other:?}"),
        }
    }

    pub async fn send(&mut self, m: &ClientMessage) {
        self.ws
            .send(WsMsg::Text(serde_json::to_string(m).unwrap().into()))
            .await
            .unwrap();
    }

    pub async fn next_event(&mut self) -> Event {
        if !self.backlog.is_empty() && !matches!(self.backlog[0], Event::Ready(_)) {
            return self.backlog.remove(0);
        }
        loop {
            match next_server(&mut self.ws).await {
                ServerMessage::Dispatch { seq, event } => {
                    self.seq = seq;
                    return *event;
                }
                ServerMessage::HeartbeatAck | ServerMessage::Hello { .. } => continue,
                other => panic!("unexpected server message {other:?}"),
            }
        }
    }

    /// Wait (up to 10s) for an event matching `f`, skipping others.
    pub async fn expect<T>(&mut self, mut f: impl FnMut(&Event) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let ev = tokio::time::timeout_at(deadline, self.next_event())
                .await
                .expect("expected event never arrived");
            if let Some(t) = f(&ev) {
                return t;
            }
        }
    }

    /// Assert no event matching `f` arrives within `ms`.
    pub async fn expect_none(&mut self, ms: u64, mut f: impl FnMut(&Event) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
        while let Ok(ev) = tokio::time::timeout_at(deadline, self.next_event()).await {
            assert!(!f(&ev), "unexpected event: {ev:?}");
        }
    }
}
