//! Shared application state, cheaply cloneable (`Arc` inside).

use crate::auth::SecretBox;
use crate::bus::EventBus;
use crate::config::Config;
use crate::gateway::registry::Registry;
use crate::media::Storage;
use crate::perms::PermService;
use crate::ratelimit::RateLimiter;
use crate::voice::VoiceService;
use sqlx::PgPool;
use std::ops::Deref;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
    pub db: PgPool,
    pub config: Config,
    /// Encrypts small secrets at rest (TOTP seeds).
    pub secrets: SecretBox,
    pub bus: EventBus,
    pub registry: Registry,
    pub perms: PermService,
    pub storage: Arc<dyn Storage>,
    pub ratelimit: RateLimiter,
    pub voice: Arc<dyn VoiceService>,
    /// Outbound HTTP client (embeds, GIF provider, bot interactions). All
    /// outbound fetches MUST go through `crate::media::safe_fetch` for SSRF
    /// protection.
    pub http: reqwest::Client,
    pub started_at: chrono::DateTime<chrono::Utc>,
}

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(inner: Inner) -> Self {
        Self(Arc::new(inner))
    }
}
