#!/usr/bin/env bash
# Build and publish a desktop release from this Linux machine: the Linux
# AppImage natively, Windows (NSIS .exe) cross-compiled with cargo-xwin. macOS can't be
# built here (it needs Apple's SDK) — use the GitHub workflow for that.
#
#   scripts/release-local.sh build     # bundles → dist/release/<version>/
#   scripts/release-local.sh publish   # sign, write latest.json, create the GitHub release
#
# Needs: rustup target x86_64-pc-windows-msvc, cargo-xwin, makensis (AUR: nsis),
# clang + lld + llvm (llvm-rc), trunk, cargo-tauri, gh.
# `publish` asks for the updater key password (key: ~/.config/miackalvin/updater.key).
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
version=$(jq -r .version apps/desktop/tauri.conf.json)
out=$repo/dist/release/$version
gh_repo=${GH_REPO:-BBackpackhack/miackalvin}
tag=v$version
# Signing happens in `publish`, so the build doesn't need the key.
no_updater='{"bundle":{"createUpdaterArtifacts":false}}'

build() {
  local cargo_v
  cargo_v=$(sed -n 's/^version = "\(.*\)"/\1/p' apps/desktop/Cargo.toml | head -n1)
  [ "$cargo_v" = "$version" ] || { echo "apps/desktop/Cargo.toml ($cargo_v) != tauri.conf.json ($version)" >&2; exit 1; }
  for t in makensis trunk; do
    command -v "$t" >/dev/null || { echo "missing: $t" >&2; exit 1; }
  done
  for t in xwin tauri; do # cargo subcommands (may live in ~/.cargo/bin only)
    cargo "$t" --version >/dev/null 2>&1 || { echo "missing: cargo-$t" >&2; exit 1; }
  done
  rm -rf "$out"; mkdir -p "$out"
  local tdir=$repo/target/desktop
  # NO_STRIP: linuxdeploy's bundled strip can't read the newer libraries on
  # rolling distros.
  (cd apps/desktop && NO_STRIP=true CARGO_TARGET_DIR=$tdir cargo tauri build --config "$no_updater" --bundles appimage)
  # Distro NSIS packages ship only amd64 stubs; Tauri's installer is x86, so
  # point makensis at the official Windows distribution's stubs and plugins.
  local nsis=$HOME/.cache/tauri/nsis-win/nsis-3.11
  if [ ! -d "$nsis/Stubs" ]; then
    mkdir -p "${nsis%/*}"
    curl -sSLf -o "${nsis%/*}/nsis.zip" https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.11/nsis-3.11.zip
    (cd "${nsis%/*}" && unzip -qo nsis.zip)
  fi
  # makensis loads the default (amd64) stub before switching target: alias it.
  for f in "$nsis"/Stubs/*-x86-unicode; do ln -sf "${f##*/}" "${f/x86/amd64}"; done
  # Wrapper Tauri finds first on PATH: official stubs/plugins, x86 target.
  local shim=${nsis%/*}/bin real
  real=$(command -v makensis)
  mkdir -p "$shim"
  printf '#!/bin/sh\nNSISDIR=%q exec %q -XTarget\\ x86-unicode "$@"\n' "$nsis" "$real" >"$shim/makensis"
  chmod +x "$shim/makensis"
  (cd apps/desktop && PATH=$shim:$PATH CARGO_TARGET_DIR=$tdir cargo tauri build --config "$no_updater" \
    --runner "$(command -v cargo-xwin || echo "$HOME/.cargo/bin/cargo-xwin")" --target x86_64-pc-windows-msvc --bundles nsis)
  cp "$tdir"/release/bundle/appimage/*_"$version"_*.AppImage \
     "$tdir"/x86_64-pc-windows-msvc/release/bundle/nsis/*_"$version"_*-setup.exe "$out"/
  ls -lh "$out"
}

publish() {
  [ -d "$out" ] || { echo "run '$0 build' first" >&2; exit 1; }
  local key=${TAURI_SIGNING_PRIVATE_KEY_PATH:-$HOME/.config/miackalvin/updater.key}
  if [ -z "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" ]; then
    read -rsp "Updater key password: " TAURI_SIGNING_PRIVATE_KEY_PASSWORD; echo
  fi
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD
  local sigdir; sigdir=$(mktemp -d); trap 'rm -rf "$sigdir"' RETURN
  for f in "$out"/*.AppImage "$out"/*.exe; do
    cargo tauri signer sign -f "$key" "$f" >/dev/null
    mv "$f.sig" "$sigdir/"
  done
  local base=https://github.com/$gh_repo/releases/download/$tag
  sig() { cat "$sigdir/$(basename "$1").sig"; }
  local appimage exe
  appimage=$(basename "$out"/*.AppImage); exe=$(basename "$out"/*.exe)
  jq -n --arg v "$version" --arg d "$(date -u +%Y-%m-%dT%H:%M:%SZ)" --arg b "$base" \
    --arg ai "$appimage" --arg ais "$(sig "$appimage")" \
    --arg exe "$exe" --arg exes "$(sig "$exe")" '{
      version: $v, notes: "", pub_date: $d,
      platforms: {
        "linux-x86_64":          {signature: $ais,  url: "\($b)/\($ai)"},
        "linux-x86_64-appimage": {signature: $ais,  url: "\($b)/\($ai)"},
        "windows-x86_64":        {signature: $exes, url: "\($b)/\($exe)"},
        "windows-x86_64-nsis":   {signature: $exes, url: "\($b)/\($exe)"}
      }}' >"$out/latest.json"
  git rev-parse -q --verify "refs/tags/$tag" >/dev/null || git tag "$tag"
  # Pushing the tag would start the CI release too; the local release is made
  # from the commit directly instead.
  gh release create "$tag" -R "$gh_repo" --target "$(git rev-parse HEAD)" --latest \
    --title "Miackalvin $tag" \
    --notes "Desktop apps for Linux and Windows. Installed apps update themselves from this release.

**Windows:** \`$exe\`. Not code-signed yet, so SmartScreen warns: More info → Run anyway.
**Linux:** \`$appimage\` (chmod +x, then run; it updates itself)." \
    "$out"/*.AppImage "$out"/*.exe "$out/latest.json"
}

case ${1:-} in
  build) build ;;
  publish) publish ;;
  *) sed -n '2,11p' "$0"; exit 1 ;;
esac
