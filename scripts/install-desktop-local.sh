#!/usr/bin/env bash
# Install (or remove) the Miackalvin desktop app for the current user on Linux,
# without root: binary in ~/.local/bin, launcher + icon in ~/.local/share, and
# the miackalvin:// link handler (invites, browser sign-in hand-back).
#
#   scripts/install-desktop-local.sh            # install the release build
#   scripts/install-desktop-local.sh --uninstall
#
# Build first:
#   (cd apps/ui && trunk build --release)
#   (cd apps/desktop && CARGO_TARGET_DIR=../../target/desktop cargo build --release --features custom-protocol)
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
bin_dir=${XDG_BIN_HOME:-$HOME/.local/bin}
data=${XDG_DATA_HOME:-$HOME/.local/share}
apps=$data/applications
desktop_file=$apps/app.miackalvin.desktop.desktop

if [ "${1:-}" = --uninstall ]; then
  rm -f "$bin_dir/miackalvin" "$desktop_file"
  for s in 32 128 256 512; do rm -f "$data/icons/hicolor/${s}x${s}/apps/miackalvin.png"; done
  command -v update-desktop-database >/dev/null && update-desktop-database "$apps" || true
  echo "Miackalvin removed (settings in ~/.local/share/app.miackalvin.desktop and the keychain are kept)."
  exit 0
fi

src=$repo/target/desktop/release/miackalvin-desktop
[ -x "$src" ] || { echo "release build not found: $src (see the header of this script)" >&2; exit 1; }

install -Dm755 "$src" "$bin_dir/miackalvin"
icons=$repo/apps/desktop/icons
install -Dm644 "$icons/32x32.png" "$data/icons/hicolor/32x32/apps/miackalvin.png"
install -Dm644 "$icons/128x128.png" "$data/icons/hicolor/128x128/apps/miackalvin.png"
install -Dm644 "$icons/128x128@2x.png" "$data/icons/hicolor/256x256/apps/miackalvin.png"
install -Dm644 "$icons/icon.png" "$data/icons/hicolor/512x512/apps/miackalvin.png"

mkdir -p "$apps"
cat >"$desktop_file" <<EOF
[Desktop Entry]
Type=Application
Name=Miackalvin
Comment=Self-hosted, secure community chat
Exec=$bin_dir/miackalvin %u
Icon=miackalvin
Terminal=false
Categories=Network;InstantMessaging;Chat;
MimeType=x-scheme-handler/miackalvin;
EOF

command -v update-desktop-database >/dev/null && update-desktop-database "$apps" || true
command -v xdg-mime >/dev/null && xdg-mime default "$(basename "$desktop_file")" x-scheme-handler/miackalvin || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" 2>/dev/null || true

echo "Installed Miackalvin → $bin_dir/miackalvin (launcher: $desktop_file)"
case ":$PATH:" in *":$bin_dir:"*) ;; *) echo "note: $bin_dir is not on your PATH (the launcher works regardless)";; esac
