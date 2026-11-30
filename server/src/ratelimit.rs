//! In-memory keyed rate limiter (GCRA). Used for per-user / per-IP / per-route
//! limits. For multi-node deployments, swap for a shared store.

use crate::error::ApiError;
use dashmap::DashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Quota {
    /// Max burst.
    pub burst: u32,
    /// Window over which `burst` requests replenish.
    pub per: Duration,
}

impl Quota {
    pub const fn new(burst: u32, per_secs: u64) -> Self {
        Self {
            burst,
            per: Duration::from_secs(per_secs),
        }
    }
}

/// Common quotas.
pub mod quotas {
    use super::Quota;
    pub const LOGIN: Quota = Quota::new(5, 60);
    pub const REGISTER: Quota = Quota::new(3, 3600);
    pub const MESSAGE: Quota = Quota::new(10, 10);
    pub const TYPING: Quota = Quota::new(10, 10);
    pub const REACTION: Quota = Quota::new(20, 10);
    pub const UPLOAD: Quota = Quota::new(20, 60);
    pub const SOUNDBOARD: Quota = Quota::new(5, 10);
    pub const GENERAL_WRITE: Quota = Quota::new(60, 60);
    pub const SEARCH: Quota = Quota::new(20, 60);
    pub const FRIEND_REQUEST: Quota = Quota::new(10, 600);
    pub const GATEWAY_FRAME: Quota = Quota::new(120, 60);
    pub const INVITE_JOIN: Quota = Quota::new(10, 600);
}

#[derive(Default)]
pub struct RateLimiter {
    // key -> theoretical arrival time
    tat: DashMap<String, Instant>,
    disabled: bool,
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// A limiter that never limits (integration tests).
    pub fn disabled() -> Self {
        Self {
            tat: DashMap::new(),
            disabled: true,
        }
    }

    /// Check-and-consume. Returns seconds to wait on failure.
    pub fn check(&self, key: &str, q: Quota) -> Result<(), f64> {
        if self.disabled {
            return Ok(());
        }
        let now = Instant::now();
        let interval = q.per / q.burst.max(1);
        let tolerance = interval * q.burst.saturating_sub(1);
        let mut entry = self.tat.entry(key.to_string()).or_insert(now);
        let tat = (*entry).max(now);
        let allow_at = tat.checked_sub(tolerance).unwrap_or(now);
        if now < allow_at {
            return Err((allow_at - now).as_secs_f64());
        }
        *entry = tat + interval;
        Ok(())
    }

    pub fn enforce(&self, key: &str, q: Quota) -> Result<(), ApiError> {
        self.check(key, q).map_err(ApiError::rate_limited)
    }

    /// Drop stale entries (call periodically).
    pub fn sweep(&self) {
        let now = Instant::now();
        self.tat.retain(|_, t| *t > now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_burst_then_limits() {
        let rl = RateLimiter::new();
        let q = Quota::new(3, 60);
        for _ in 0..3 {
            assert!(rl.check("k", q).is_ok());
        }
        assert!(rl.check("k", q).is_err());
        assert!(rl.check("other", q).is_ok());
    }
}
