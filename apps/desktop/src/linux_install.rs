//! AppImage self-integration on Linux: the first run (and any run after the
//! file moved) adds Miackalvin to the app menu with its icon, pointing at the
//! AppImage, so a downloaded AppImage behaves like an installed app. The
//! entry follows the AppImage when it updates itself (same path). Nothing
//! needs root: everything goes under `~/.local/share`.
//!
//! Skipped when not running from an AppImage (packages install their own
//! entry) or when `MIACKALVIN_NO_DESKTOP_ENTRY` is set.

use std::path::{Path, PathBuf};

const ENTRY: &str = "app.miackalvin.desktop.desktop";
const ICON_NAME: &str = "miackalvin";
const ICONS: &[(&str, &[u8])] = &[
    ("128x128", include_bytes!("../icons/128x128.png")),
    ("256x256", include_bytes!("../icons/128x128@2x.png")),
    ("512x512", include_bytes!("../icons/icon.png")),
];

fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
}

/// Desktop Entry `Exec` argument quoting (spec: double quotes, escape `"`,
/// `` ` ``, `$`, `\`).
fn quote_exec(path: &Path) -> String {
    let mut s = String::from("\"");
    for c in path.to_string_lossy().chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('"');
    s
}

pub fn desktop_entry(appimage: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Miackalvin\n\
         Comment=Self-hosted, secure community chat\n\
         Exec={} %u\n\
         Icon={ICON_NAME}\n\
         Terminal=false\n\
         Categories=Network;InstantMessaging;Chat;\n\
         MimeType=x-scheme-handler/miackalvin;\n\
         StartupNotify=true\n",
        quote_exec(appimage)
    )
}

/// Write `bytes` to `path` unless it already holds exactly that.
fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    if std::fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, bytes)?;
    Ok(true)
}

/// Install / refresh the menu entry and icons for the running AppImage.
pub fn integrate() {
    if std::env::var_os("MIACKALVIN_NO_DESKTOP_ENTRY").is_some() {
        return;
    }
    let Some(appimage) = std::env::var_os("APPIMAGE").map(PathBuf::from) else {
        return;
    };
    if !appimage.is_absolute() {
        return;
    }
    let Some(data) = data_home() else { return };
    if let Err(e) = install(&data, &appimage) {
        eprintln!("miackalvin: couldn't add the app-menu entry: {e}");
    }
}

fn install(data: &Path, appimage: &Path) -> std::io::Result<()> {
    let mut changed = false;
    for (size, png) in ICONS {
        let p = data.join(format!("icons/hicolor/{size}/apps/{ICON_NAME}.png"));
        changed |= write_if_changed(&p, png)?;
    }
    let apps = data.join("applications");
    changed |= write_if_changed(&apps.join(ENTRY), desktop_entry(appimage).as_bytes())?;
    if changed {
        // Best effort: refresh the menu / MIME caches where the tools exist.
        let run = |cmd: &str, args: &[&std::ffi::OsStr]| {
            let _ = std::process::Command::new(cmd)
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        };
        run("update-desktop-database", &[apps.as_os_str()]);
        run(
            "xdg-mime",
            &[
                "default".as_ref(),
                ENTRY.as_ref(),
                "x-scheme-handler/miackalvin".as_ref(),
            ],
        );
        let hicolor = data.join("icons/hicolor");
        run(
            "gtk-update-icon-cache",
            &["-q".as_ref(), "-t".as_ref(), hicolor.as_os_str()],
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_quotes_the_path() {
        let e = desktop_entry(Path::new("/home/a b/Apps/Mi$ack\"alvin.AppImage"));
        assert!(e.contains("Exec=\"/home/a b/Apps/Mi\\$ack\\\"alvin.AppImage\" %u\n"));
        assert!(e.contains("MimeType=x-scheme-handler/miackalvin;"));
    }

    #[test]
    fn installs_once_and_follows_moves() {
        let dir = std::env::temp_dir().join(format!("mk-li-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        install(&dir, Path::new("/x/A.AppImage")).unwrap();
        let entry = dir.join("applications").join(ENTRY);
        assert!(
            std::fs::read_to_string(&entry)
                .unwrap()
                .contains("/x/A.AppImage")
        );
        assert!(
            dir.join("icons/hicolor/512x512/apps/miackalvin.png")
                .exists()
        );
        assert!(
            !write_if_changed(&entry, desktop_entry(Path::new("/x/A.AppImage")).as_bytes())
                .unwrap()
        );
        install(&dir, Path::new("/y/B.AppImage")).unwrap();
        assert!(
            std::fs::read_to_string(&entry)
                .unwrap()
                .contains("/y/B.AppImage")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
