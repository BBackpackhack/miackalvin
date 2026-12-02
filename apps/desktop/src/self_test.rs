//! In-process self-test of the desktop shell in the real Tauri runtime
//! (cargo feature `self-test`; run it with `scripts/self-test.sh`).
//!
//! Activated by `MIACKALVIN_SELF_TEST=1`. Once the bundled UI has loaded,
//! `self_test.js` is evaluated in the main window (`WebviewWindow::eval`, no
//! script in the UI itself). It drives every desktop feature through the real
//! IPC path — the same capability / ACL checks as production — and asks this
//! module, via `selftest:action` events, for the few things only the shell can
//! do or observe: launch a second instance, press keys / click / hold a
//! competing key grab on the X display (XTEST), close the window as a window
//! manager would, read back the tray state, the WebKit permission decisions,
//! the autostart entry and the URLs handed to the system opener. The webview
//! reports with a `selftest:report` event; we print it as JSON and exit 0/1.
//! A watchdog fails the run if no report arrives.
//!
//! Self-test mode differs from production only in that:
//! * `open_external` (and the navigation guard) record URLs instead of
//!   launching a browser;
//! * kernel-keyring tokens stay in the throwaway session keyring (never linked
//!   into the per-user persistent keyring);
//! * WebKit's mock capture devices are enabled (no microphone on Xvfb);
//! * the `miackalvin://` scheme is not registered with the desktop (that
//!   writes to `~/.local/share/applications` and runs `xdg-mime`);
//! * one extra command, `self_test_unlisted`, is registered that no
//!   capability grants — the ACL must reject it;
//! * a `securitypolicyviolation` collector is injected at document start;
//! * the native voice engine sees no audio devices at all (it never opens
//!   the machine's sound hardware): it runs with silent output — metered —
//!   and a 660 Hz tone standing in for the missing microphone;
//! * the updater talks to a local fake update server (`bin/update_server.rs`,
//!   `MIACKALVIN_SELF_TEST_UPDATE=<dir>`): its throwaway public key and
//!   `http://127.0.0.1` endpoint replace `plugins.updater`, the first
//!   automatic check runs after 2 s, updates are installed into a copy of an
//!   "installed app" in `<dir>` (never over the running binary) and
//!   `update_restart` is recorded instead of restarting. Without that
//!   variable the updater is disabled (no network access at all).
//!
//! Environment: `MIACKALVIN_SELF_TEST_TIMEOUT` (seconds, default 90),
//! `MIACKALVIN_SELF_TEST_KEYCHAIN` (expected backend: `native` /
//! `kernel-keyring`), `MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC=1` (fail instead
//! of skip when the system WebKitGTK was built without WebRTC),
//! `MIACKALVIN_SELF_TEST_VOICE=<dir>` (a throwaway server + voice peer set
//! up by `scripts/self-test.sh`: `<dir>/voice-setup.json` describes them,
//! `voice-peer.json` is the peer's live status, creating `voice-peer.stop`
//! makes it leave), `MIACKALVIN_SELF_TEST_FORCE_NATIVE=1` (select the native
//! engine through the user setting even when the webview has WebRTC). A deep
//! link passed as the only argument is expected to reach the UI as the
//! cold-start link.

use serde::Deserialize;
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::plugin::{Builder, TauriPlugin};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Listener, Manager, Runtime};

pub const ENV: &str = "MIACKALVIN_SELF_TEST";
const SECOND_INSTANCE: &str = "second-instance";
const INIT_JS: &str = include_str!("self_test_init.js");
const TEST_JS: &str = include_str!("self_test.js");
const VOICE_ENV: &str = "MIACKALVIN_SELF_TEST_VOICE";
const UPDATE_ENV: &str = "MIACKALVIN_SELF_TEST_UPDATE";
const FORCE_NATIVE_ENV: &str = "MIACKALVIN_SELF_TEST_FORCE_NATIVE";
/// The UI's "Use native audio engine" setting (`mk.` = the UI's kv prefix).
const NATIVE_PREF_KEY: &str = "mk.voice_native_engine";

/// The native voice engine's audio in self-test mode: no devices (so no
/// sound hardware is ever opened), a tone as the microphone.
pub fn voice_backend() -> crate::voice::HostBackend {
    use miackalvin_voice_native::{AudioBackend, MemoryAudio, NullAudio, audio};
    let mic = MemoryAudio::new();
    mic.set_generator(Some(audio::tone(660.0, 0.3)));
    crate::voice::HostBackend::new(
        std::sync::Arc::new(NullAudio),
        Box::new(move || mic.open_input(None)),
    )
}

fn voice_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(VOICE_ENV)
        .filter(|v| !v.is_empty())
        .map(Into::into)
}

/// `<dir>/voice-setup.json` written by the voice peer (server URL, user A's
/// credentials, guild / channel names, the peer's user id).
fn voice_setup() -> Value {
    let Some(dir) = voice_dir() else {
        return Value::Null;
    };
    std::fs::read_to_string(dir.join("voice-setup.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({ "error": "voice-setup.json missing or unreadable" }))
}

fn update_dir() -> Option<std::path::PathBuf> {
    mode()?;
    std::env::var_os(UPDATE_ENV)
        .filter(|v| !v.is_empty())
        .map(Into::into)
}

/// `<dir>/update-setup.json` written by the fake update server.
fn update_setup() -> Option<Value> {
    let text = std::fs::read_to_string(update_dir()?.join("update-setup.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Replace `plugins.updater` with the fake server's endpoint and key.
pub fn configure_updater<R: Runtime>(context: &mut tauri::Context<R>) {
    let Some(setup) = update_setup() else { return };
    context.config_mut().plugins.0.insert(
        "updater".into(),
        json!({
            "pubkey": setup["pubkey"],
            "endpoints": [setup["endpoint"]],
            "requireSignedVersion": true,
            // plain http to 127.0.0.1 (also in --release self-test builds)
            "dangerousInsecureTransportProtocol": true,
        }),
    );
}

/// In self-test mode the updater only runs against the fake server.
pub fn updates_allowed() -> bool {
    mode().is_none() || update_setup().is_some()
}

/// Where updates are installed: a copy of an "installed app", not us.
pub fn update_executable() -> Option<std::path::PathBuf> {
    update_setup()?["target"].as_str().map(Into::into)
}

pub fn update_first_check() -> Option<Duration> {
    update_setup().map(|_| Duration::from_secs(2))
}

/// `update_restart` hook: count instead of restarting. `true` in self-test mode.
pub fn record_restart<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Some(st) = app.try_state::<SelfTest>() else {
        return false;
    };
    *lock(&st.restarts) += 1;
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The instance under test.
    Main,
    /// Launched by the test with a deep link; must be absorbed by the
    /// single-instance plugin before reaching `setup`.
    SecondInstance,
}

pub fn mode() -> Option<Mode> {
    match std::env::var(ENV).as_deref() {
        Ok("1") => Some(Mode::Main),
        Ok(SECOND_INSTANCE) => Some(Mode::SecondInstance),
        _ => None,
    }
}

struct SelfTest {
    started: Instant,
    evaluated: AtomicBool,
    finished: AtomicBool,
    opened: Mutex<Vec<String>>,
    emitted_links: Mutex<Vec<String>>,
    taken_links: Mutex<Vec<String>>,
    restarts: Mutex<u32>,
}

/// Registered but granted by no capability: invoking it must fail in the ACL.
#[tauri::command]
pub fn self_test_unlisted() -> &'static str {
    "reached"
}

/// `open_external` hook: record instead of opening. Returns `true` in self-test mode.
pub fn record_open<R: Runtime>(app: &AppHandle<R>, url: &str) -> bool {
    let Some(st) = app.try_state::<SelfTest>() else {
        return false;
    };
    lock(&st.opened).push(url.to_string());
    true
}

pub fn record_deep_link<R: Runtime>(app: &AppHandle<R>, link: &str) {
    if let Some(st) = app.try_state::<SelfTest>() {
        lock(&st.emitted_links).push(link.to_string());
    }
}

pub fn record_take<R: Runtime>(app: &AppHandle<R>, links: &[String]) {
    if let Some(st) = app.try_state::<SelfTest>() {
        lock(&st.taken_links).extend(links.iter().cloned());
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Injects the CSP-violation collector and, once the UI has loaded, the test.
pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    let force_native = std::env::var(FORCE_NATIVE_ENV).is_ok_and(|v| v == "1");
    let init = if force_native {
        // What the user setting stores; read by the UI when it picks an engine.
        format!(
            "try {{ localStorage.setItem('{NATIVE_PREF_KEY}', '1'); }} catch (_) {{}}\n{INIT_JS}"
        )
    } else {
        INIT_JS.to_string()
    };
    Builder::new("miackalvin-self-test")
        .js_init_script(init)
        .on_page_load(|webview, payload| {
            if payload.event() != PageLoadEvent::Finished || webview.label() != "main" {
                return;
            }
            let app = webview.app_handle().clone();
            let Some(st) = app.try_state::<SelfTest>() else { return };
            if st.evaluated.swap(true, Ordering::SeqCst) {
                return;
            }
            let config = json!({
                "platform": std::env::consts::OS,
                "debugBuild": cfg!(debug_assertions),
                "expectKeychain": std::env::var("MIACKALVIN_SELF_TEST_KEYCHAIN").ok(),
                "requireWebRtc": std::env::var("MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC").is_ok_and(|v| v == "1"),
                "coldLink": std::env::args().nth(1).and_then(|a| crate::deep_link::parse(&a)),
                "pageUrl": payload.url().as_str(),
                "voice": voice_setup(),
                "update": update_setup().unwrap_or(Value::Null),
                "forceNative": std::env::var(FORCE_NATIVE_ENV).is_ok_and(|v| v == "1"),
            });
            let script = format!("window.__MK_SELFTEST_CONFIG = {config};\n{TEST_JS}");
            let res = match app.get_webview_window("main") {
                Some(w) => w.eval(script).map_err(|e| e.to_string()),
                None => Err("main window missing".into()),
            };
            if let Err(e) = res {
                finish(&app, &json!({ "results": [{ "name": "inject test script", "ok": false, "detail": e }] }));
            }
        })
        .build()
}

pub fn setup(app: &mut tauri::App, mode: Mode) {
    if mode == Mode::SecondInstance {
        eprintln!("self-test: second instance was not absorbed by the single-instance plugin");
        std::process::exit(3);
    }
    app.manage(SelfTest {
        started: Instant::now(),
        evaluated: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        opened: Mutex::default(),
        emitted_links: Mutex::default(),
        taken_links: Mutex::default(),
        restarts: Mutex::default(),
    });
    let handle = app.handle().clone();
    app.listen_any("selftest:action", move |ev| {
        let handle = handle.clone();
        let payload = ev.payload().to_string();
        // Actions may block (child processes, X round trips): off the main thread.
        std::thread::spawn(move || on_action(&handle, &payload));
    });
    let handle = app.handle().clone();
    app.listen_any("selftest:report", move |ev| {
        let report = serde_json::from_str(ev.payload()).unwrap_or_else(
            |e| json!({ "results": [{ "name": "parse report", "ok": false, "detail": e.to_string() }] }),
        );
        finish(&handle, &report);
    });
    let handle = app.handle().clone();
    let secs = std::env::var("MIACKALVIN_SELF_TEST_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(90);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(secs));
        let evaluated = handle.state::<SelfTest>().evaluated.load(Ordering::SeqCst);
        let detail = if evaluated {
            "the test script was injected but never reported (it hung or the page navigated away)"
        } else {
            "the UI never finished loading, so the test script was never injected"
        };
        finish(
            &handle,
            &json!({ "results": [{ "name": format!("report within {secs}s"), "ok": false, "detail": detail }] }),
        );
    });
}

#[derive(Deserialize)]
struct Action {
    id: u64,
    name: String,
    #[serde(default)]
    args: Value,
}

fn on_action<R: Runtime>(app: &AppHandle<R>, payload: &str) {
    let action: Action = match serde_json::from_str(payload) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("self-test: bad action {payload}: {e}");
            return;
        }
    };
    let result = run_action(app, &action.name, &action.args);
    let reply = match result {
        Ok(value) => json!({ "id": action.id, "ok": true, "value": value }),
        Err(error) => json!({ "id": action.id, "ok": false, "error": error }),
    };
    let _ = app.emit("selftest:action-result", reply);
}

fn run_action<R: Runtime>(app: &AppHandle<R>, name: &str, args: &Value) -> Result<Value, String> {
    let st = app.state::<SelfTest>();
    match name {
        "opened" => Ok(json!(*lock(&st.opened))),
        "tray" => Ok(crate::tray::snapshot(app)),
        "tray-menu" => {
            let id = args.as_str().ok_or("menu id expected")?;
            if !matches!(id, "mute" | "deafen" | "show") {
                return Err(format!("refusing menu item {id}"));
            }
            crate::tray::handle_menu(app, id);
            Ok(Value::Null)
        }
        "deep-links" => {
            Ok(json!({ "emitted": *lock(&st.emitted_links), "taken": *lock(&st.taken_links) }))
        }
        "second-instance" => {
            let args: Vec<String> =
                serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
            second_instance(&args).map(|code| json!(code))
        }
        #[cfg(target_os = "linux")]
        "webkit" => Ok(json!(crate::webkit::applied())),
        #[cfg(target_os = "linux")]
        "permission-log" => Ok(json!(crate::webkit::decisions())),
        // A real left click in the middle of the main window (a user gesture).
        "click" => {
            let w = app.get_webview_window("main").ok_or("no main window")?;
            let pos = w.inner_position().map_err(|e| e.to_string())?;
            let size = w.inner_size().map_err(|e| e.to_string())?;
            let x = pos.x + i32::try_from(size.width / 2).unwrap_or(0);
            let y = pos.y + i32::try_from(size.height / 2).unwrap_or(0);
            click(x, y).map(|()| json!([x, y]))
        }
        "press-keys" => {
            let keysyms: Vec<u32> =
                serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
            press_keys(&keysyms).map(|()| Value::Null)
        }
        // Another X client holding Control+Shift+<key> (like a desktop's own shortcut).
        "grab-key" => {
            let keysym = args
                .as_u64()
                .and_then(|k| u32::try_from(k).ok())
                .ok_or("keysym expected")?;
            grab_key(keysym).map(|()| Value::Null)
        }
        "release-grab" => {
            *lock(&GRAB) = None;
            Ok(Value::Null)
        }
        // Close the main window as the window manager would; report visibility after.
        "close-main" => {
            let w = app.get_webview_window("main").ok_or("no main window")?;
            w.close().map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(500));
            main_visible(app)
        }
        "main-visible" => main_visible(app),
        // What the updater did to the "installed app" and which manifests it fetched.
        "update-files" => {
            let setup = update_setup().ok_or("no update server in this run")?;
            let read = |k: &str| {
                setup[k]
                    .as_str()
                    .ok_or_else(|| format!("{k} missing"))
                    .and_then(|p| std::fs::read(p).map_err(|e| format!("{p}: {e}")))
            };
            let target = read("target")?;
            let requests = std::fs::read_to_string(setup["requests"].as_str().unwrap_or(""))
                .unwrap_or_default();
            Ok(json!({
                "target_len": target.len(),
                "target_is_good": target == read("good")?,
                "target_is_original": target == read("original")?,
                "requests": requests.lines().collect::<Vec<_>>(),
            }))
        }
        "update-restarts" => Ok(json!(*lock(&st.restarts))),
        // The voice peer's live status (see `bin/voice_peer.rs`).
        "voice-peer" => {
            let dir = voice_dir().ok_or("no voice peer in this run")?;
            let text = std::fs::read_to_string(dir.join("voice-peer.json"))
                .map_err(|e| format!("voice-peer.json: {e}"))?;
            serde_json::from_str(&text).map_err(|e| e.to_string())
        }
        // Ask the voice peer to leave the call (it exits afterwards).
        "voice-peer-leave" => {
            let dir = voice_dir().ok_or("no voice peer in this run")?;
            std::fs::write(dir.join("voice-peer.stop"), b"")
                .map(|()| Value::Null)
                .map_err(|e| e.to_string())
        }
        // The autostart entry the plugin wrote (inside the throwaway HOME).
        "autostart-entry" => {
            let home = std::env::var("HOME").map_err(|e| e.to_string())?;
            let dir = std::path::Path::new(&home).join(".config/autostart");
            let mut entries = vec![];
            for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let text = std::fs::read_to_string(f.path()).unwrap_or_default();
                entries.push(json!({ "file": f.file_name().to_string_lossy(), "text": text }));
            }
            Ok(json!(entries))
        }
        other => Err(format!("unknown action {other}")),
    }
}

fn main_visible<R: Runtime>(app: &AppHandle<R>) -> Result<Value, String> {
    let w = app
        .get_webview_window("main")
        .ok_or("main window is gone")?;
    w.is_visible().map(|v| json!(v)).map_err(|e| e.to_string())
}

/// Key grab held on behalf of "another application" (see `grab-key`);
/// dropping the connection releases it.
#[cfg(target_os = "linux")]
static GRAB: Mutex<Option<x11rb::rust_connection::RustConnection>> = Mutex::new(None);
#[cfg(not(target_os = "linux"))]
static GRAB: Mutex<Option<()>> = Mutex::new(None);

#[cfg(target_os = "linux")]
fn x11() -> Result<(x11rb::rust_connection::RustConnection, u32), String> {
    use x11rb::connection::Connection;
    let (conn, screen) = x11rb::connect(None).map_err(|e| e.to_string())?;
    let root = conn.setup().roots.get(screen).ok_or("no X screen")?.root;
    Ok((conn, root))
}

/// Keycodes for keysyms on the current keyboard mapping.
#[cfg(target_os = "linux")]
fn keycodes(conn: &impl x11rb::connection::Connection, keysyms: &[u32]) -> Result<Vec<u8>, String> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn
        .get_keyboard_mapping(min, max - min + 1)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    let per = usize::from(map.keysyms_per_keycode.max(1));
    keysyms
        .iter()
        .map(|sym| {
            map.keysyms
                .chunks(per)
                .position(|c| c.contains(sym))
                .and_then(|i| u8::try_from(usize::from(min) + i).ok())
                .ok_or_else(|| format!("no keycode for keysym {sym:#x}"))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn grab_key(keysym: u32) -> Result<(), String> {
    use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, ModMask};
    let (conn, root) = x11()?;
    let code = keycodes(&conn, &[keysym])?[0];
    conn.grab_key(
        false,
        root,
        ModMask::CONTROL | ModMask::SHIFT,
        code,
        GrabMode::ASYNC,
        GrabMode::ASYNC,
    )
    .map_err(|e| e.to_string())?
    .check()
    .map_err(|e| e.to_string())?;
    *lock(&GRAB) = Some(conn);
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn grab_key(_keysym: u32) -> Result<(), String> {
    Err("key grabs are only implemented for X11".into())
}

/// Move the pointer to root coordinates (x, y) and click button 1 (XTEST).
#[cfg(target_os = "linux")]
fn click(x: i32, y: i32) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, MOTION_NOTIFY_EVENT,
    };
    use x11rb::protocol::xtest::ConnectionExt as _;
    let e = |e: &dyn std::fmt::Display| e.to_string();
    let (conn, root) = x11()?;
    let (x, y) = (
        i16::try_from(x).map_err(|x| e(&x))?,
        i16::try_from(y).map_err(|x| e(&x))?,
    );
    let t = x11rb::CURRENT_TIME;
    conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, t, root, x, y, 0)
        .map_err(|x| e(&x))?;
    conn.flush().map_err(|x| e(&x))?;
    std::thread::sleep(Duration::from_millis(100));
    conn.xtest_fake_input(BUTTON_PRESS_EVENT, 1, t, root, 0, 0, 0)
        .map_err(|x| e(&x))?;
    conn.xtest_fake_input(BUTTON_RELEASE_EVENT, 1, t, root, 0, 0, 0)
        .map_err(|x| e(&x))?;
    conn.flush().map_err(|x| e(&x))?;
    conn.get_input_focus()
        .map_err(|x| e(&x))?
        .reply()
        .map_err(|x| e(&x))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn click(_x: i32, _y: i32) -> Result<(), String> {
    Err("pointer injection is only implemented for X11".into())
}

/// Launch this binary again (as a desktop launcher would for a deep link)
/// and return its exit code; the single-instance plugin must forward the
/// arguments to us and exit 0.
fn second_instance(args: &[String]) -> Result<Option<i32>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .args(args)
        .env(ENV, SECOND_INSTANCE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(status.code());
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return Err("second instance did not exit within 30s".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Press the given keysyms together on `$DISPLAY` (the Xvfb server) with
/// XTEST, then release them in reverse order — a real key event for the
/// global-shortcut grab.
#[cfg(target_os = "linux")]
fn press_keys(keysyms: &[u32]) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
    use x11rb::protocol::xtest::ConnectionExt as _;
    let e = |e: &dyn std::fmt::Display| e.to_string();
    let (conn, root) = x11()?;
    let codes = keycodes(&conn, keysyms)?;
    for &c in &codes {
        conn.xtest_fake_input(KEY_PRESS_EVENT, c, x11rb::CURRENT_TIME, root, 0, 0, 0)
            .map_err(|x| e(&x))?;
    }
    conn.flush().map_err(|x| e(&x))?;
    std::thread::sleep(Duration::from_millis(200));
    for &c in codes.iter().rev() {
        conn.xtest_fake_input(KEY_RELEASE_EVENT, c, x11rb::CURRENT_TIME, root, 0, 0, 0)
            .map_err(|x| e(&x))?;
    }
    conn.flush().map_err(|x| e(&x))?;
    // round trip so the events are processed before we answer
    conn.get_input_focus()
        .map_err(|x| e(&x))?
        .reply()
        .map_err(|x| e(&x))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn press_keys(_keysyms: &[u32]) -> Result<(), String> {
    Err("key injection is only implemented for X11".into())
}

/// Print the report and exit (once).
fn finish<R: Runtime>(app: &AppHandle<R>, report: &Value) {
    let Some(st) = app.try_state::<SelfTest>() else {
        return;
    };
    if st.finished.swap(true, Ordering::SeqCst) {
        return;
    }
    let results = report
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let is = |r: &Value, k: &str| r.get(k) == Some(&Value::Bool(true));
    let failed = results.iter().filter(|r| !is(r, "ok")).count();
    let skipped = results.iter().filter(|r| is(r, "skip")).count();
    let ok = !results.is_empty() && failed == 0;
    for r in &results {
        let name = r.get("name").and_then(Value::as_str).unwrap_or("?");
        let detail = match r.get("detail") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => format!(" — {s}"),
            Some(v) => format!(" — {v}"),
        };
        let label = match (is(r, "ok"), is(r, "skip")) {
            (true, true) => "SKIP",
            (true, false) => "PASS",
            _ => "FAIL",
        };
        eprintln!("{label} {name}{detail}");
    }
    eprintln!(
        "self-test: {} — {} checks, {failed} failed, {skipped} skipped, {:.1}s",
        if ok { "OK" } else { "FAILED" },
        results.len(),
        st.started.elapsed().as_secs_f64()
    );
    let out = json!({
        "ok": ok,
        "failed": failed,
        "skipped": skipped,
        "elapsed_ms": st.started.elapsed().as_millis() as u64,
        "platform": std::env::consts::OS,
        "debug_build": cfg!(debug_assertions),
        "report": report,
    });
    println!("{out}");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let code = if ok { 0 } else { 1 };
    // Don't hang on a wedged event loop.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        std::process::exit(code);
    });
    app.exit(code);
}
