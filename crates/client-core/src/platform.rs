//! Tiny runtime abstraction so the rest of the crate is target-agnostic.
//!
//! * native: tokio (`tokio::spawn`, `tokio::time::sleep`), `rand` for jitter.
//! * wasm32: `wasm_bindgen_futures::spawn_local`, `gloo_timers`, `Math.random`.
//!
//! Futures spawned on native must be `Send`; on wasm they need not be. The
//! [`MaybeSend`] marker expresses that bound once.

use std::future::Future;
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;

    pub trait MaybeSend: Send {}
    impl<T: Send> MaybeSend for T {}

    pub type BoxFut<'a, T> = futures::future::BoxFuture<'a, T>;

    pub fn spawn<F: Future<Output = ()> + Send + 'static>(f: F) {
        // Spawning outside a tokio runtime is a programmer error; degrade to a
        // dedicated thread with its own runtime rather than panicking.
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn(f);
            }
            Err(_) => {
                std::thread::spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        rt.block_on(f);
                    }
                });
            }
        }
    }

    pub fn sleep(d: Duration) -> BoxFut<'static, ()> {
        Box::pin(tokio::time::sleep(d))
    }

    pub fn now_ms() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0)
    }

    pub fn random() -> f64 {
        use rand::Rng;
        rand::thread_rng().r#gen::<f64>()
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::*;

    pub trait MaybeSend {}
    impl<T> MaybeSend for T {}

    pub type BoxFut<'a, T> = futures::future::LocalBoxFuture<'a, T>;

    pub fn spawn<F: Future<Output = ()> + 'static>(f: F) {
        wasm_bindgen_futures::spawn_local(f);
    }

    pub fn sleep(d: Duration) -> BoxFut<'static, ()> {
        let ms = d.as_millis().min(u32::MAX as u128) as u32;
        Box::pin(gloo_timers::future::TimeoutFuture::new(ms))
    }

    pub fn now_ms() -> f64 {
        js_sys::Date::now()
    }

    pub fn random() -> f64 {
        js_sys::Math::random()
    }
}

pub use imp::*;

/// Current wall-clock time as a proto timestamp.
pub fn now() -> miackalvin_proto::models::Timestamp {
    chrono::DateTime::from_timestamp_millis(now_ms() as i64).unwrap_or_default()
}

/// Exponential backoff with full jitter: `min(max, base * 2^attempt) * U(0.5, 1.0)`.
pub fn backoff(attempt: u32, base: Duration, max: Duration) -> Duration {
    let exp = base.as_millis() as f64 * 2f64.powi(attempt.min(16) as i32);
    let capped = exp.min(max.as_millis() as f64);
    let jittered = capped * (0.5 + random() * 0.5);
    Duration::from_millis(jittered as u64)
}

/// Short name of the running platform for `ClientProperties.os`.
pub fn os_name() -> &'static str {
    if cfg!(target_arch = "wasm32") {
        "web"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "other"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        let base = Duration::from_millis(500);
        let max = Duration::from_secs(30);
        for attempt in 0..20 {
            let d = backoff(attempt, base, max);
            assert!(d <= max, "{attempt}: {d:?}");
            let lower = (base.as_millis() as f64 * 2f64.powi(attempt.min(16) as i32))
                .min(max.as_millis() as f64)
                * 0.5;
            assert!(d.as_millis() as f64 >= lower - 1.0, "{attempt}: {d:?}");
        }
    }
}
