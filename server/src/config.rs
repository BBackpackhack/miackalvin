//! Configuration: `config.toml` (path from `--config` / `MIACKALVIN_CONFIG`)
//! overlaid with environment variables `MIACKALVIN_<SECTION>__<KEY>`.

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use miackalvin_proto::models::RegistrationMode;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct Config {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub storage: StorageConfig,
    pub security: SecurityConfig,
    pub instance: InstanceConfig,
    pub voice: VoiceConfig,
    pub gifs: GifConfig,
    pub embeds: EmbedConfig,
    pub search: SearchConfig,
    /// Expression caps (`[limits]`): emoji / stickers / sounds per guild,
    /// GIFs per library.
    pub limits: miackalvin_proto::models::ExpressionLimits,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: SocketAddr,
    /// Externally reachable base URL, e.g. `https://chat.example.com`.
    pub public_url: String,
    /// Directory with the built web client (`trunk build` output). Served at `/`.
    pub web_root: Option<PathBuf>,
    /// Honour `X-Forwarded-For` (only enable behind a trusted reverse proxy).
    pub trust_proxy: bool,
    /// With `trust_proxy`: read the client IP from this single-value header
    /// (e.g. `cf-connecting-ip` behind Cloudflare) instead of the rightmost
    /// `X-Forwarded-For` entry.
    pub client_ip_header: Option<String>,
    /// Additional allowed CORS origins (desktop app uses `tauri://localhost`).
    pub cors_origins: Vec<String>,
    /// Prometheus metrics listener (keep private).
    pub metrics_bind: Option<SocketAddr>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: ([0, 0, 0, 0], 8080).into(),
            public_url: "http://localhost:8080".into(),
            web_root: None,
            trust_proxy: false,
            client_ip_header: None,
            cors_origins: vec![
                "tauri://localhost".into(),
                "http://tauri.localhost".into(),
                "https://tauri.localhost".into(),
                "http://localhost:1420".into(),
            ],
            metrics_bind: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    pub url: String,
    pub max_connections: u32,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: "postgres://miackalvin:miackalvin@localhost:55432/miackalvin".into(),
            max_connections: 20,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// `fs` (default) or `s3`.
    pub backend: String,
    pub path: PathBuf,
    pub s3_bucket: Option<String>,
    pub s3_endpoint: Option<String>,
    pub s3_region: Option<String>,
    /// Per-user total upload quota in bytes (0 = unlimited).
    pub user_quota_bytes: u64,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            backend: "fs".into(),
            path: "data/media".into(),
            s3_bucket: None,
            s3_endpoint: None,
            s3_region: None,
            user_quota_bytes: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    /// 32+ byte secret (base64). Used to encrypt TOTP secrets at rest and to
    /// derive TURN credentials. REQUIRED in production; a random one is
    /// generated at startup in dev (sessions then survive but TOTP won't).
    pub secret_key: Option<String>,
    pub session_ttl_days: u32,
    /// Set `Secure` on cookies (disable only for plain-http local dev).
    pub cookie_secure: bool,
    /// Argon2id memory cost in KiB.
    pub argon2_memory_kib: u32,
    pub argon2_iterations: u32,
    pub max_failed_logins: u32,
    pub lockout_minutes: u32,
    /// Allow link-preview / GIF fetches to private IP ranges (tests only!).
    pub allow_private_fetch: bool,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            secret_key: None,
            session_ttl_days: 30,
            cookie_secure: true,
            argon2_memory_kib: 19 * 1024,
            argon2_iterations: 2,
            max_failed_logins: 10,
            lockout_minutes: 15,
            allow_private_fetch: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct InstanceConfig {
    pub name: String,
    /// Initial registration mode (admins can change it at runtime).
    pub registration: RegistrationMode,
    pub webauthn_rp_id: Option<String>,
    /// Store the bundled avatar decorations and default soundboard sounds on
    /// boot when those catalogues are empty (see `seed.rs`).
    pub seed_builtin_content: bool,
}

impl Default for InstanceConfig {
    fn default() -> Self {
        Self {
            name: "Miackalvin".into(),
            registration: RegistrationMode::InviteOnly,
            webauthn_rp_id: None,
            seed_builtin_content: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    pub enabled: bool,
    /// UDP port the SFU listens on (single port, ICE-lite).
    pub udp_bind: SocketAddr,
    /// Public IP advertised in ICE candidates (auto-detected if unset).
    pub public_ip: Option<std::net::IpAddr>,
    pub stun_urls: Vec<String>,
    pub turn_urls: Vec<String>,
    /// Shared secret for TURN REST credentials (coturn `static-auth-secret`).
    pub turn_secret: Option<String>,
    pub default_bitrate: u32,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            udp_bind: ([0, 0, 0, 0], 3478).into(),
            public_ip: None,
            stun_urls: vec![],
            turn_urls: vec![],
            turn_secret: None,
            default_bitrate: 64_000,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GifConfig {
    /// `none` | `tenor` | `klipy` | `giphy`
    pub provider: Option<String>,
    pub api_key: Option<String>,
    /// Override the provider's API base URL (self-hosted mirrors / tests).
    pub base_url: Option<String>,
    /// Extra media hosts (`host` or `host:port`) the GIF proxy may fetch from,
    /// in addition to the provider's built-in CDN allow-list.
    pub media_hosts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedConfig {
    pub enabled: bool,
    pub max_fetch_bytes: u64,
    pub timeout_secs: u64,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_fetch_bytes: 2 * 1024 * 1024,
            timeout_secs: 8,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    pub enabled: bool,
    pub index_path: PathBuf,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            index_path: "data/search".into(),
        }
    }
}

impl Config {
    pub fn load(path: Option<&std::path::Path>) -> anyhow::Result<Self> {
        let mut fig = Figment::from(Serialized::defaults(Config::default()));
        if let Some(p) = path {
            fig = fig.merge(Toml::file(p));
        }
        fig = fig.merge(Env::prefixed("MIACKALVIN_").split("__"));
        Ok(fig.extract()?)
    }

    /// Config suitable for integration tests.
    pub fn for_tests(database_url: String, data_dir: PathBuf) -> Self {
        let mut c = Config::default();
        c.database.url = database_url;
        c.database.max_connections = 5;
        c.storage.path = data_dir.join("media");
        c.search.index_path = data_dir.join("search");
        c.security.cookie_secure = false;
        // Fast hashing in tests only.
        c.security.argon2_memory_kib = 1024;
        c.security.argon2_iterations = 1;
        c.security.secret_key = Some("dGVzdC1zZWNyZXQta2V5LXRoYXQtaXMtMzItYnl0ZXMhIQ==".into());
        c.instance.registration = RegistrationMode::Open;
        // Keep per-test storage small; `tests/seed.rs` opts back in.
        c.instance.seed_builtin_content = false;
        c.voice.udp_bind = ([127, 0, 0, 1], 0).into();
        c.voice.public_ip = Some([127, 0, 0, 1].into());
        c.embeds.enabled = false;
        c
    }
}
