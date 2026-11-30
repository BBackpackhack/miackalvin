//! Spins up the real server in-process (same approach as
//! `server/tests/common`) against a fresh Postgres database, and drives
//! `miackalvin-client-core` clients against it.
//!
//! Requires Postgres at `TEST_DATABASE_URL` (default
//! `postgres://miackalvin:miackalvin@localhost:55432/miackalvin`, see
//! `scripts/dev-db.sh`).
#![allow(dead_code, clippy::unwrap_used)]

use miackalvin_client_core::proto::rest::*;
use miackalvin_client_core::store::Store;
use miackalvin_client_core::{Client, ClientConfig, Credentials, Http};
use std::net::SocketAddr;
use std::time::Duration;

pub struct TestServer {
    pub base: String,
    pub state: miackalvin_server::AppState,
    _dir: TempDir,
}

pub struct TempDir(pub std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn admin_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://miackalvin:miackalvin@localhost:55432/miackalvin".into())
}

pub const PASSWORD: &str = "correct horse battery";

impl TestServer {
    pub async fn start() -> Self {
        let admin = admin_url();
        let db_name = format!("t_{}", uuid_simple());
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
        let dir = TempDir(std::env::temp_dir().join(format!("mk-client-test-{}", uuid_simple())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut config = miackalvin_server::config::Config::for_tests(url, dir.0.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        config.server.public_url = format!("http://{addr}");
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
            base: format!("http://{addr}"),
            state,
            _dir: dir,
        }
    }

    pub fn anon(&self) -> Http {
        Http::new(self.base.clone(), Credentials::None)
    }

    /// Register a user and return a connected client (READY received).
    pub async fn user(&self, username: &str) -> Client {
        let r = self
            .anon()
            .register(&RegisterRequest {
                username: username.into(),
                password: PASSWORD.into(),
                email: None,
                display_name: None,
                invite_code: None,
                device_name: "client-core test".into(),
            })
            .await
            .expect("register");
        let c = Client::new(ClientConfig::new(
            self.base.clone(),
            Credentials::Bearer(r.token),
        ));
        c.connect();
        wait_for(&c, "READY", |s| s.is_ready()).await;
        c
    }
}

fn uuid_simple() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

/// Poll the client's store until `cond` holds (10 s timeout).
pub async fn wait_for(c: &Client, what: &str, cond: impl Fn(&Store) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if c.store().read(&cond) {
            return;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// Assert `cond` stays false for `ms`.
pub async fn never(c: &Client, ms: u64, cond: impl Fn(&Store) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    while tokio::time::Instant::now() < deadline {
        assert!(!c.store().read(&cond), "condition unexpectedly became true");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}
