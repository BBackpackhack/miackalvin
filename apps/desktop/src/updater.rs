//! Signed auto-updates, driven entirely from the shell.
//!
//! The webview has **no** access to the updater plugin's own commands (no
//! `updater:*` permission is granted); it talks to these narrow commands:
//!
//! * `update_status` → [`Status`] (whether updates are enabled, preferences,
//!   the update on offer and download progress);
//! * `update_check` → [`Info`] or `null`;
//! * `update_install` — downloads the update (emitting `update-progress`
//!   `{downloaded, total}`), lets the plugin verify its minisign signature
//!   against the public key compiled into the app, installs it and emits
//!   `update-ready` `{version}`. On Windows the installer can only run as the
//!   app exits, so there the verified package is kept until…
//! * `update_restart` — restarts into the new version. Only ever called after
//!   the user clicked "Restart to update": nothing restarts on its own.
//! * `update_set_prefs {auto_check, channel}` → [`Status`].
//!
//! Automatic checks run 30 s after startup and then every 6 h unless the user
//! turned them off; a found update is announced with `update-available`.
//!
//! Updates come from the project's release channel (GitHub Releases), never
//! from the chat instance the user is signed in to: instances can't sign
//! builds. The endpoint and public key live in `tauri.conf.json` →
//! `plugins.updater`. While either is still the placeholder (a dev build or
//! a fork that hasn't generated its own key), the updater stays disabled: a
//! warning is logged at startup and the UI shows nothing.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

pub const EVENT_AVAILABLE: &str = "update-available";
pub const EVENT_PROGRESS: &str = "update-progress";
pub const EVENT_READY: &str = "update-ready";

/// First automatic check after startup (don't compete with the app's boot).
pub const FIRST_CHECK: Duration = Duration::from_secs(30);
/// Then every …
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// Release notes beyond this are cut (they are shown as plain text).
const MAX_NOTES: usize = 20_000;
const PREFS_FILE: &str = "updater.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Beta,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
}

/// User preferences, persisted by the shell (`<app config dir>/updater.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub auto_check: bool,
    pub channel: Channel,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            auto_check: true,
            channel: Channel::Stable,
        }
    }
}

// ── pure helpers (unit-tested) ─────────────────────────────────────────────

/// Is `key` a real minisign public key as `tauri signer generate` prints it
/// (base64 of the `.pub` file: a comment line, then base64 of "Ed" + key id +
/// 32-byte Ed25519 key)? Anything else — notably the placeholder — is not.
pub fn pubkey_is_valid(key: &str) -> bool {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    let Ok(text) = STANDARD.decode(key.trim()) else {
        return false;
    };
    let Ok(text) = String::from_utf8(text) else {
        return false;
    };
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let (Some(comment), Some(body)) = (lines.next(), lines.next()) else {
        return false;
    };
    comment.starts_with("untrusted comment:")
        && STANDARD
            .decode(body)
            .is_ok_and(|raw| raw.len() == 42 && raw.starts_with(b"Ed"))
}

/// Does the endpoint still point at the placeholder repository / host?
pub fn endpoint_is_placeholder(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("");
    let path = url.path().to_ascii_lowercase();
    host.is_empty()
        || host.ends_with(".invalid")
        || host == "example.com"
        || host.ends_with(".example.com")
        || path.contains("/owner/repo/")
        || path.contains("%3cowner%3e")
}

/// Why the updater is off, or the configured endpoint. `plugin_config` is
/// `tauri.conf.json` → `plugins.updater`.
pub fn configured_endpoint(plugin_config: Option<&serde_json::Value>) -> Result<Url, String> {
    let cfg = plugin_config.ok_or("plugins.updater is missing from tauri.conf.json")?;
    let pubkey = cfg.get("pubkey").and_then(|v| v.as_str()).unwrap_or("");
    if !pubkey_is_valid(pubkey) {
        return Err(
            "the updater public key in tauri.conf.json is still a placeholder \
             (run scripts/gen-updater-key.sh)"
                .into(),
        );
    }
    let endpoint = cfg
        .get("endpoints")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .ok_or("no updater endpoint in tauri.conf.json")?;
    let url = Url::parse(endpoint).map_err(|e| format!("invalid updater endpoint: {e}"))?;
    if endpoint_is_placeholder(&url) {
        return Err(
            "the updater endpoint in tauri.conf.json still names the placeholder repository \
             (set <owner>/<repo>)"
                .into(),
        );
    }
    Ok(url)
}

/// The manifest URL for a channel.
///
/// * An endpoint containing `{{channel}}` gets `stable` / `beta` substituted.
/// * A GitHub "latest release" URL
///   (`https://github.com/<o>/<r>/releases/latest/download/<file>`) is the
///   stable channel — GitHub's *latest* skips pre-releases. Beta reads the same
///   file from the rolling `channel-beta` release, which the release workflow
///   points at every published release, pre-release or not.
/// * Any other endpoint serves both channels.
pub fn channel_endpoint(base: &Url, channel: Channel) -> Result<Url, String> {
    let raw = base.as_str();
    if raw.contains("{{channel}}") || raw.contains("%7B%7Bchannel%7D%7D") {
        let s = raw
            .replace("{{channel}}", channel.as_str())
            .replace("%7B%7Bchannel%7D%7D", channel.as_str());
        return Url::parse(&s).map_err(|e| e.to_string());
    }
    if channel == Channel::Stable || base.host_str() != Some("github.com") {
        return Ok(base.clone());
    }
    let segs: Vec<&str> = base
        .path_segments()
        .map(Iterator::collect)
        .unwrap_or_default();
    match segs.as_slice() {
        [owner, repo, "releases", "latest", "download", file] => {
            let mut u = base.clone();
            u.set_path(&format!(
                "/{owner}/{repo}/releases/download/{BETA_TAG}/{file}"
            ));
            Ok(u)
        }
        _ => Ok(base.clone()),
    }
}

/// The rolling GitHub release the beta channel reads (see `release.yml`).
pub const BETA_TAG: &str = "channel-beta";

/// Should `remote` be offered to an app running `current` on `channel`?
/// Only newer versions; pre-releases (`1.2.0-beta.1`) only on the beta channel.
pub fn should_offer(current: &semver::Version, remote: &semver::Version, channel: Channel) -> bool {
    remote > current && (channel == Channel::Beta || remote.pre.is_empty())
}

// ── state ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Idle,
    Available,
    Downloading,
    Ready,
    Error,
}

/// An update on offer, as the UI sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Info {
    pub version: String,
    pub current_version: String,
    /// Plain text (the UI must not render it as HTML).
    pub notes: Option<String>,
    /// RFC 3339.
    pub date: Option<String>,
    pub channel: Channel,
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    /// False while the build has no real public key / endpoint.
    pub enabled: bool,
    pub current_version: String,
    pub auto_check: bool,
    pub channel: Channel,
    pub phase: Phase,
    pub available: Option<Info>,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
    /// Unix seconds of the last successful check.
    pub last_check: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Progress {
    downloaded: u64,
    total: Option<u64>,
}

struct Inner {
    phase: Phase,
    offer: Option<(Update, Info)>,
    downloaded: u64,
    total: Option<u64>,
    error: Option<String>,
    last_check: Option<u64>,
    /// Windows: the verified package, installed on restart.
    #[cfg_attr(not(windows), allow(dead_code))]
    package: Option<Vec<u8>>,
}

pub struct Updates {
    endpoint: Option<Url>,
    prefs: Mutex<Prefs>,
    prefs_path: Option<PathBuf>,
    inner: Mutex<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Updates {
    /// Reads the plugin configuration and the saved preferences. Logs (once)
    /// why updates are disabled.
    pub fn new<R: Runtime>(app: &AppHandle<R>) -> Self {
        let endpoint = match configured_endpoint(app.config().plugins.0.get("updater")) {
            Ok(u) => Some(u),
            Err(why) => {
                eprintln!("miackalvin: auto-updates disabled: {why}");
                None
            }
        };
        #[cfg(feature = "self-test")]
        let endpoint = endpoint.filter(|_| crate::self_test::updates_allowed());
        let prefs_path = app.path().app_config_dir().ok().map(|d| d.join(PREFS_FILE));
        let prefs = prefs_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            endpoint,
            prefs: Mutex::new(prefs),
            prefs_path,
            inner: Mutex::new(Inner {
                phase: Phase::Idle,
                offer: None,
                downloaded: 0,
                total: None,
                error: None,
                last_check: None,
                package: None,
            }),
        }
    }

    pub fn enabled(&self) -> bool {
        self.endpoint.is_some()
    }

    fn prefs(&self) -> Prefs {
        *lock(&self.prefs)
    }

    fn status<R: Runtime>(&self, app: &AppHandle<R>) -> Status {
        let prefs = self.prefs();
        let inner = lock(&self.inner);
        Status {
            enabled: self.enabled(),
            current_version: app.package_info().version.to_string(),
            auto_check: prefs.auto_check,
            channel: prefs.channel,
            phase: inner.phase,
            available: inner.offer.as_ref().map(|(_, i)| i.clone()),
            downloaded: inner.downloaded,
            total: inner.total,
            error: inner.error.clone(),
            last_check: inner.last_check,
        }
    }

    fn set_prefs(&self, prefs: Prefs) -> Result<(), String> {
        let changed_channel = {
            let mut p = lock(&self.prefs);
            let changed = p.channel != prefs.channel;
            *p = prefs;
            changed
        };
        if changed_channel {
            // An offer from the other channel no longer applies (unless it
            // is already downloading / installed).
            let mut inner = lock(&self.inner);
            if matches!(inner.phase, Phase::Available | Phase::Error | Phase::Idle) {
                inner.offer = None;
                inner.phase = Phase::Idle;
                inner.error = None;
            }
        }
        let Some(path) = &self.prefs_path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(&prefs).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| format!("couldn't save update settings: {e}"))
    }

    /// Ask the release channel. Doesn't touch an update that is downloading
    /// or already installed.
    async fn check<R: Runtime>(&self, app: &AppHandle<R>) -> Result<Option<Info>, String> {
        let base = self
            .endpoint
            .as_ref()
            .ok_or("updates are not configured in this build")?;
        {
            let inner = lock(&self.inner);
            if matches!(inner.phase, Phase::Downloading | Phase::Ready) {
                return Ok(inner.offer.as_ref().map(|(_, i)| i.clone()));
            }
        }
        let channel = self.prefs().channel;
        let url = channel_endpoint(base, channel)?;
        let builder = app
            .updater_builder()
            .endpoints(vec![url])
            .map_err(|e| e.to_string())?
            .timeout(Duration::from_secs(60))
            .version_comparator(move |current, release| {
                should_offer(&current, &release.version, channel)
            });
        #[cfg(feature = "self-test")]
        let builder = match crate::self_test::update_executable() {
            Some(p) => builder.executable_path(p),
            None => builder,
        };
        let result = builder
            .build()
            .map_err(|e| e.to_string())?
            .check()
            .await
            .map_err(|e| e.to_string());
        let mut inner = lock(&self.inner);
        if matches!(inner.phase, Phase::Downloading | Phase::Ready) {
            // an install started meanwhile
            return Ok(inner.offer.as_ref().map(|(_, i)| i.clone()));
        }
        let found = match result {
            Ok(found) => found,
            Err(e) => {
                inner.error = Some(e.clone());
                return Err(e);
            }
        };
        inner.last_check = Some(now());
        inner.error = None;
        inner.downloaded = 0;
        inner.total = None;
        inner.package = None;
        match found {
            Some(update) => {
                let info = Info {
                    version: update.version.clone(),
                    current_version: update.current_version.clone(),
                    notes: update.body.as_ref().map(|n| {
                        let mut n = n.trim().to_string();
                        if n.len() > MAX_NOTES {
                            let mut cut = MAX_NOTES;
                            while !n.is_char_boundary(cut) {
                                cut -= 1;
                            }
                            n.truncate(cut);
                            n.push('…');
                        }
                        n
                    }),
                    date: update.date.and_then(|d| {
                        d.format(&time::format_description::well_known::Rfc3339)
                            .ok()
                    }),
                    channel,
                };
                inner.phase = Phase::Available;
                inner.offer = Some((update, info.clone()));
                drop(inner);
                let _ = app.emit(EVENT_AVAILABLE, &info);
                Ok(Some(info))
            }
            None => {
                inner.phase = Phase::Idle;
                inner.offer = None;
                Ok(None)
            }
        }
    }

    async fn install<R: Runtime>(&self, app: &AppHandle<R>) -> Result<(), String> {
        let update = {
            let mut inner = lock(&self.inner);
            match inner.phase {
                Phase::Downloading => return Err("the update is already downloading".into()),
                Phase::Ready => return Ok(()),
                _ => {}
            }
            let update = inner
                .offer
                .as_ref()
                .map(|(u, _)| u.clone())
                .ok_or("no update to install (check first)")?;
            inner.phase = Phase::Downloading;
            inner.downloaded = 0;
            inner.total = None;
            inner.error = None;
            update
        };
        let result = self.download_and_apply(app, &update).await;
        let mut inner = lock(&self.inner);
        match result {
            Ok(package) => {
                inner.phase = Phase::Ready;
                inner.package = package;
                drop(inner);
                let _ = app.emit(
                    EVENT_READY,
                    serde_json::json!({ "version": update.version }),
                );
                Ok(())
            }
            Err(e) => {
                inner.phase = Phase::Error;
                inner.error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// Download (the plugin verifies the signature before returning the
    /// bytes) and install. Returns the package to keep for Windows.
    async fn download_and_apply<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        update: &Update,
    ) -> Result<Option<Vec<u8>>, String> {
        let mut downloaded: u64 = 0;
        let mut last_pct: Option<u64> = None;
        let bytes = update
            .download(
                |chunk, total| {
                    downloaded += chunk as u64;
                    {
                        let mut inner = lock(&self.inner);
                        inner.downloaded = downloaded;
                        inner.total = total;
                    }
                    // at most ~100 events per download
                    let pct = total.filter(|t| *t > 0).map(|t| downloaded * 100 / t);
                    if pct.is_none() || pct != last_pct {
                        last_pct = pct;
                        let _ = app.emit(EVENT_PROGRESS, Progress { downloaded, total });
                    }
                },
                || {},
            )
            .await
            .map_err(|e| format!("update download failed: {e}"))?;
        if cfg!(windows) {
            // The installer can only run as the app exits: keep the verified
            // package until the user restarts.
            return Ok(Some(bytes));
        }
        let update = update.clone();
        tauri::async_runtime::spawn_blocking(move || update.install(bytes))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("couldn't install the update: {e}"))?;
        Ok(None)
    }

    fn restart<R: Runtime>(&self, app: &AppHandle<R>) -> Result<(), String> {
        let inner = lock(&self.inner);
        if inner.phase != Phase::Ready {
            return Err("no update is ready to install".into());
        }
        #[cfg(feature = "self-test")]
        if crate::self_test::record_restart(app) {
            return Ok(());
        }
        #[cfg(windows)]
        if let (Some((update, _)), Some(bytes)) = (&inner.offer, &inner.package) {
            // Launches the installer, which restarts the app, and exits.
            return update
                .install(bytes)
                .map_err(|e| format!("couldn't install the update: {e}"));
        }
        drop(inner);
        app.restart()
    }
}

/// Automatic checks: once after [`FIRST_CHECK`], then every
/// [`CHECK_INTERVAL`], skipped while the user has them turned off.
pub fn spawn_background_checks<R: Runtime>(app: &AppHandle<R>) {
    let updates = app.state::<Updates>();
    if !updates.enabled() {
        return;
    }
    #[cfg(feature = "self-test")]
    let first = crate::self_test::update_first_check().unwrap_or(FIRST_CHECK);
    #[cfg(not(feature = "self-test"))]
    let first = FIRST_CHECK;
    let app = app.clone();
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            std::thread::sleep(first);
            loop {
                let updates = app.state::<Updates>();
                if updates.prefs().auto_check
                    && let Err(e) = tauri::async_runtime::block_on(updates.check(&app))
                {
                    eprintln!("miackalvin: update check failed: {e}");
                }
                std::thread::sleep(CHECK_INTERVAL);
            }
        })
        .map(|_| ())
        .unwrap_or_else(|e| eprintln!("miackalvin: couldn't start update checks: {e}"));
}

// ── commands ───────────────────────────────────────────────────────────────

#[tauri::command(rename_all = "snake_case")]
pub fn update_status(app: AppHandle, updates: tauri::State<'_, Updates>) -> Status {
    updates.status(&app)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn update_check(
    app: AppHandle,
    updates: tauri::State<'_, Updates>,
) -> Result<Option<Info>, String> {
    updates.check(&app).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn update_install(
    app: AppHandle,
    updates: tauri::State<'_, Updates>,
) -> Result<(), String> {
    updates.install(&app).await
}

#[tauri::command(rename_all = "snake_case")]
pub fn update_restart(app: AppHandle, updates: tauri::State<'_, Updates>) -> Result<(), String> {
    updates.restart(&app)
}

#[tauri::command(rename_all = "snake_case")]
pub fn update_set_prefs(
    app: AppHandle,
    updates: tauri::State<'_, Updates>,
    auto_check: bool,
    channel: Channel,
) -> Result<Status, String> {
    updates.set_prefs(Prefs {
        auto_check,
        channel,
    })?;
    Ok(updates.status(&app))
}

#[cfg(test)]
mod tests {
    use super::*;
    use semver::Version;

    /// A real public key from `scripts/gen-updater-key.sh` (a throwaway pair;
    /// the private half was discarded).
    const REAL_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDE4MDA3OTVGOUZDMkJBMTYKUldRV3VzS2ZYM2tBR0dFTUoxN3ptdDI0MmNTT05hQUFMdS9qV1UvZXlRbm5lcFZMVEVYT3VEZXQK";

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn version_comparison_respects_the_channel() {
        use Channel::*;
        assert!(should_offer(&v("0.1.0"), &v("0.2.0"), Stable));
        assert!(should_offer(&v("0.1.0"), &v("0.1.1"), Beta));
        assert!(
            !should_offer(&v("0.2.0"), &v("0.2.0"), Stable),
            "same version"
        );
        assert!(
            !should_offer(&v("0.2.0"), &v("0.1.9"), Beta),
            "never downgrade"
        );
        assert!(!should_offer(&v("0.1.0"), &v("0.2.0-beta.1"), Stable));
        assert!(should_offer(&v("0.1.0"), &v("0.2.0-beta.1"), Beta));
        assert!(should_offer(&v("0.2.0-beta.1"), &v("0.2.0-beta.2"), Beta));
        // a beta user going back to stable gets the final release…
        assert!(should_offer(&v("0.2.0-beta.2"), &v("0.2.0"), Stable));
        // …but no older stable one
        assert!(!should_offer(&v("0.2.0-beta.2"), &v("0.1.9"), Stable));
        assert!(
            should_offer(&v("1.9.0"), &v("1.10.0"), Stable),
            "numeric, not lexical"
        );
    }

    #[test]
    fn channel_urls() {
        let gh =
            Url::parse("https://github.com/acme/miackalvin/releases/latest/download/latest.json")
                .unwrap();
        assert_eq!(channel_endpoint(&gh, Channel::Stable).unwrap(), gh);
        assert_eq!(
            channel_endpoint(&gh, Channel::Beta).unwrap().as_str(),
            "https://github.com/acme/miackalvin/releases/download/channel-beta/latest.json"
        );
        let templ = Url::parse("https://updates.example.org/{{channel}}/latest.json").unwrap();
        assert_eq!(
            channel_endpoint(&templ, Channel::Stable).unwrap().as_str(),
            "https://updates.example.org/stable/latest.json"
        );
        assert_eq!(
            channel_endpoint(&templ, Channel::Beta).unwrap().as_str(),
            "https://updates.example.org/beta/latest.json"
        );
        let q =
            Url::parse("https://u.example.org/latest.json?ch={{channel}}&v={{current_version}}")
                .unwrap();
        let beta = channel_endpoint(&q, Channel::Beta).unwrap();
        assert!(beta.as_str().contains("ch=beta"), "{beta}");
        assert!(
            beta.as_str().contains("{{current_version}}"),
            "plugin variables are kept"
        );
        let other = Url::parse("https://u.example.org/latest.json").unwrap();
        assert_eq!(channel_endpoint(&other, Channel::Beta).unwrap(), other);
        let odd = Url::parse("https://github.com/acme/miackalvin/releases/download/v1/latest.json")
            .unwrap();
        assert_eq!(channel_endpoint(&odd, Channel::Beta).unwrap(), odd);
    }

    #[test]
    fn placeholder_detection() {
        assert!(pubkey_is_valid(REAL_PUBKEY));
        assert!(!pubkey_is_valid(""));
        assert!(!pubkey_is_valid(
            "REPLACE_WITH_MINISIGN_PUBLIC_KEY (tauri signer generate)"
        ));
        // valid base64 but not a minisign key
        assert!(!pubkey_is_valid("aGVsbG8gd29ybGQ="));
        // a minisign *secret* key box is not a public key
        assert!(!pubkey_is_valid(
            "dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5ClJXUlRZMEl5AAAA"
        ));
        for p in [
            "https://github.com/OWNER/REPO/releases/latest/download/latest.json",
            "https://github.com/<owner>/<repo>/releases/latest/download/latest.json",
            "https://releases.example.invalid/miackalvin/latest.json",
            "https://example.com/latest.json",
        ] {
            assert!(endpoint_is_placeholder(&Url::parse(p).unwrap()), "{p}");
        }
        assert!(!endpoint_is_placeholder(
            &Url::parse("https://github.com/acme/miackalvin/releases/latest/download/latest.json")
                .unwrap()
        ));
    }

    #[test]
    fn configuration_gate() {
        let cfg = |pubkey: &str, endpoint: &str| serde_json::json!({ "pubkey": pubkey, "endpoints": [endpoint] });
        let good = "https://github.com/acme/miackalvin/releases/latest/download/latest.json";
        assert!(configured_endpoint(Some(&cfg(REAL_PUBKEY, good))).is_ok());
        assert!(configured_endpoint(None).is_err());
        let e = configured_endpoint(Some(&cfg("REPLACE_ME", good))).unwrap_err();
        assert!(e.contains("public key"), "{e}");
        let e = configured_endpoint(Some(&cfg(
            REAL_PUBKEY,
            "https://github.com/OWNER/REPO/releases/latest/download/latest.json",
        )))
        .unwrap_err();
        assert!(e.contains("placeholder repository"), "{e}");
        assert!(
            configured_endpoint(Some(
                &serde_json::json!({ "pubkey": REAL_PUBKEY, "endpoints": [] })
            ))
            .is_err()
        );
    }

    /// The committed `tauri.conf.json` either has a real key + endpoint or
    /// is recognised as unconfigured (so dev builds stay quiet) — never a
    /// half-configured state that would fail at runtime.
    #[test]
    fn committed_config_is_consistent() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json"))
            .expect("tauri.conf.json is JSON");
        let up = &conf["plugins"]["updater"];
        let key_ok = pubkey_is_valid(up["pubkey"].as_str().unwrap_or(""));
        let url = Url::parse(up["endpoints"][0].as_str().expect("one endpoint")).expect("url");
        assert_eq!(url.scheme(), "https");
        assert_eq!(
            key_ok,
            !endpoint_is_placeholder(&url),
            "set both the public key and the repository in plugins.updater, or neither"
        );
        assert_eq!(
            configured_endpoint(Some(up)).is_ok(),
            key_ok,
            "{:?}",
            configured_endpoint(Some(up))
        );
        assert_eq!(
            up["requireSignedVersion"], true,
            "signatures must bind the version (anti-downgrade)"
        );
        assert!(
            up.get("dangerousInsecureTransportProtocol").is_none()
                && up.get("dangerousAcceptInvalidCerts").is_none(),
            "never ship the insecure updater options"
        );
    }

    #[test]
    fn prefs_round_trip_and_defaults() {
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(p, Prefs::default());
        assert!(p.auto_check);
        let p: Prefs = serde_json::from_str(r#"{"auto_check":false,"channel":"beta"}"#).unwrap();
        assert_eq!(
            p,
            Prefs {
                auto_check: false,
                channel: Channel::Beta
            }
        );
        assert!(serde_json::from_str::<Channel>(r#""nightly""#).is_err());
    }
}
