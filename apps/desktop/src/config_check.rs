//! Static checks of the `cargo tauri build` inputs that a plain `cargo build`
//! doesn't fully validate (the build script already rejects unknown
//! permission identifiers and a malformed capability file).

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(path(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn conf() -> Value {
    serde_json::from_str(&read("tauri.conf.json")).expect("tauri.conf.json is JSON")
}

/// Commands registered in `main.rs` (production handler).
const COMMANDS: &[&str] = &[
    "secret_get",
    "secret_set",
    "secret_delete",
    "keychain_status",
    "set_ptt_shortcut",
    "open_external",
    "set_tray_status",
    "deep_link_take",
    "update_status",
    "update_check",
    "update_install",
    "update_restart",
    "update_set_prefs",
    "voice_capabilities",
    "voice_join",
    "voice_leave",
    "voice_signal",
    "voice_set_mute",
    "voice_set_deaf",
    "voice_set_input_mode",
    "voice_set_ptt",
    "voice_set_vad_threshold",
    "voice_set_noise_suppression",
    "voice_apply_settings",
    "voice_set_input_device",
    "voice_set_output_device",
    "voice_refresh_devices",
    "voice_set_user_volume",
    "voice_set_output_volume",
    "voice_play_clip",
    "voice_stats",
    "voice_mic_test_start",
    "voice_mic_test_stop",
];

/// Every command must be registered in `main.rs` (a granted permission for a
/// command that isn't registered, or vice versa, is a silent breakage).
#[test]
fn every_listed_command_is_registered() {
    let main = read("src/main.rs");
    for cmd in COMMANDS {
        assert!(
            main.contains(&format!(" {cmd},"))
                || main.contains(&format!("::{cmd},"))
                || main.contains(&format!("::{cmd}\n"))
                || main.contains(&format!(" {cmd}\n")),
            "{cmd} is not in generate_handler!"
        );
    }
}

/// `permissions/commands.toml`: identifier → allowed commands.
fn app_permissions() -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let mut current: Option<String> = None;
    let quoted = |s: &str| {
        s.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    for line in read("permissions/commands.toml").lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("identifier =") {
            current = quoted(rest).into_iter().next();
        } else if let Some(rest) = line.strip_prefix("commands.allow =")
            && let Some(id) = current.take()
        {
            out.insert(id, quoted(rest));
        }
    }
    out
}

#[test]
fn tauri_conf_is_a_valid_tauri_2_config() {
    let parsed: tauri::utils::config::Config = serde_json::from_str(&read("tauri.conf.json"))
        .expect("tauri.conf.json matches the Tauri 2 schema");
    assert_eq!(parsed.identifier, "app.miackalvin.desktop");
    assert!(
        !parsed.identifier.ends_with(".app"),
        "identifier must not end in .app (macOS bundle clash)"
    );
    let c = conf();
    assert_eq!(c["app"]["withGlobalTauri"], false);
    assert_eq!(c["app"]["security"]["freezePrototype"], true);
    assert_eq!(
        c["app"]["windows"][0]["label"], "main",
        "capabilities/default.json targets the `main` window"
    );
    let csp = &c["app"]["security"]["csp"];
    assert_eq!(csp["script-src"], "'self' 'wasm-unsafe-eval'");
    assert_eq!(csp["object-src"], "'none'");
    assert_eq!(csp["frame-ancestors"], "'none'");
    assert_eq!(
        c["plugins"]["deep-link"]["desktop"]["schemes"],
        serde_json::json!(["miackalvin"])
    );
}

/// `cargo tauri dev/build` run `beforeDevCommand` / `beforeBuildCommand` in the
/// CLI's "frontend dir": the nearest folder with a `package.json` below the
/// current directory, or else the parent of the tauri dir (`apps/`). This repo
/// has no `package.json`, so the hooks must `cd` relative to `apps/`.
#[test]
fn build_hooks_run_from_the_tauri_dir_parent() {
    let c = conf();
    let apps = path("..");
    assert!(
        !apps.join("..").join("package.json").exists() && !apps.join("package.json").exists(),
        "a package.json would move the CLI's hook directory"
    );
    for hook in ["beforeDevCommand", "beforeBuildCommand"] {
        let cmd = c["build"][hook].as_str().expect(hook);
        let dir = cmd
            .strip_prefix("cd ")
            .and_then(|r| r.split(" && ").next())
            .unwrap_or_else(|| panic!("{hook} should start with `cd <dir> &&`: {cmd}"));
        assert!(
            apps.join(dir).join("Trunk.toml").exists(),
            "{hook}: `cd {dir}` from apps/ doesn't reach the UI crate"
        );
    }
    let dist = c["build"]["frontendDist"].as_str().expect("frontendDist");
    assert_eq!(
        path(dist).parent().map(|p| p.join("Trunk.toml").exists()),
        Some(true),
        "frontendDist is relative to tauri.conf.json and must be apps/ui/dist"
    );
}

#[test]
fn bundle_icons_exist_with_the_sizes_their_names_claim() {
    let c = conf();
    let icons = c["bundle"]["icon"].as_array().expect("bundle.icon");
    assert!(
        icons
            .iter()
            .any(|i| i.as_str().is_some_and(|s| s.ends_with(".ico"))),
        "Windows bundles need an .ico"
    );
    for icon in icons {
        let rel = icon.as_str().expect("icon path");
        let bytes = std::fs::read(path(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        if rel.ends_with(".png") {
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "{rel} is not a PNG");
            let dim =
                |o: usize| u32::from_be_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
            let (w, h) = (dim(16), dim(20));
            assert_eq!(w, h, "{rel} must be square");
            assert_eq!(bytes[25], 6, "{rel} must be RGBA (Tauri requirement)");
            let expected = match Path::new(rel).file_name().and_then(|f| f.to_str()) {
                Some("32x32.png") => Some(32),
                Some("128x128.png") => Some(128),
                Some("128x128@2x.png") => Some(256),
                _ => None,
            };
            if let Some(px) = expected {
                assert_eq!(w, px, "{rel}");
            } else {
                assert!(
                    w >= 512,
                    "{rel}: the main icon should be at least 512px (got {w})"
                );
            }
        } else if rel.ends_with(".ico") {
            assert_eq!(&bytes[..4], &[0, 0, 1, 0], "{rel} is not an ICO");
        } else {
            panic!("unexpected icon type {rel}");
        }
    }
}

#[test]
fn every_command_has_exactly_one_granted_permission() {
    let perms = app_permissions();
    let cap: Value =
        serde_json::from_str(&read("capabilities/default.json")).expect("capability JSON");
    assert_eq!(cap["windows"], serde_json::json!(["main"]));
    let granted: Vec<&str> = cap["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    // App permissions (no `plugin:` prefix) granted by the capability must be defined…
    for p in granted.iter().filter(|p| !p.contains(':')) {
        assert!(
            perms.contains_key(*p),
            "capability grants undefined app permission {p}"
        );
    }
    // …and every command must be reachable through exactly one of them.
    for cmd in COMMANDS {
        let by: Vec<&String> = perms
            .iter()
            .filter(|(_, cmds)| cmds.iter().any(|c| c == cmd))
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            by.len(),
            1,
            "{cmd} should have exactly one permission, has {by:?}"
        );
        assert!(
            granted.contains(&by[0].as_str()),
            "{cmd}'s permission {} is not granted",
            by[0]
        );
    }
    // No stale permissions for commands that don't exist.
    for (id, cmds) in &perms {
        for c in cmds {
            assert!(
                COMMANDS.contains(&c.as_str()),
                "{id} allows unknown command {c}"
            );
        }
    }
    // The self-test relies on its probe command having no permission at all.
    assert!(perms.values().flatten().all(|c| c != "self_test_unlisted"));
    // The webview must not be able to bypass `open_external` / `set_ptt_shortcut`.
    for p in &granted {
        assert!(
            !p.starts_with("opener:")
                && !p.starts_with("global-shortcut:")
                && !p.starts_with("shell:")
                && !p.starts_with("updater:"),
            "{p}: the webview must go through the shell's update_* commands"
        );
    }
}
