#!/usr/bin/env bash
# Build and publish a desktop release from this Linux machine: the Linux
# AppImage natively, Windows (NSIS .exe) cross-compiled with cargo-xwin. macOS can't be
# built here (it needs Apple's SDK) — use the GitHub workflow for that.
#
#   scripts/release-local.sh           # build + publish (asks for the key password once)
#   scripts/release-local.sh build     # signed bundles → dist/release/<version>/
#   scripts/release-local.sh publish   # write latest.json, create/update the GitHub release
#
# Needs: docker (AppImage), rustup target x86_64-pc-windows-msvc, cargo-xwin, makensis (AUR: nsis),
# clang + lld + llvm (llvm-rc), trunk, cargo-tauri, gh.
# `build` asks for the updater key password (key: ~/.config/miackalvin/updater.key).
# The bundler signs during the build: its signatures carry the version, which
# the app's updater requires (requireSignedVersion); `tauri signer sign`'s don't.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
# cargo-installed tools (tauri-cli 2.13, cargo-xwin) win over distro packages.
export PATH=$HOME/.cargo/bin:$PATH
# Older tauri-cli releases don't put the version in updater signatures.
tauri_min=2.13.0
cd "$repo"
version=$(jq -r .version apps/desktop/tauri.conf.json)
out=$repo/dist/release/$version
gh_repo=${GH_REPO:-BBackpackhack/miackalvin}
tag=v$version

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
  local tv; tv=$(cargo tauri --version | awk '{print $2}')
  [ "$(printf '%s\n' "$tauri_min" "$tv" | sort -V | head -n1)" = "$tauri_min" ] ||
    { echo "tauri-cli $tv is too old (need $tauri_min): cargo install tauri-cli --version $tauri_min --locked" >&2; exit 1; }
  local key=${TAURI_SIGNING_PRIVATE_KEY_PATH:-$HOME/.config/miackalvin/updater.key}
  if [ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then
    TAURI_SIGNING_PRIVATE_KEY=$(cat "$key")
  fi
  if [ -z "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD+x}" ]; then
    read -rsp "Updater key password: " TAURI_SIGNING_PRIVATE_KEY_PASSWORD; echo
  fi
  export TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD
  rm -rf "$out"; mkdir -p "$out"
  local tdir=$repo/target/desktop
  # AppImage: built in an Ubuntu 22.04 container (deploy/release-linux.Dockerfile)
  # so it runs on older distros and bundles the WebKitGTK we test against.
  # Tagged by the Dockerfile's hash, so editing it (e.g. adding a bundled
  # GStreamer plugin) rebuilds the image instead of reusing a stale one.
  local img cache=$HOME/.cache/miackalvin-build
  img=miackalvin-release-linux:$(sha256sum deploy/release-linux.Dockerfile | cut -c1-12)
  docker image inspect "$img" >/dev/null 2>&1 ||
    docker build -t "$img" -f deploy/release-linux.Dockerfile deploy
  mkdir -p "$cache/registry" "$cache/home"
  docker run --rm --user "$(id -u):$(id -g)" \
    -v "$repo:/src" -v "$cache/registry:/opt/cargo/registry" -v "$cache/home:/home/build" \
    -e HOME=/home/build -e CARGO_TARGET_DIR=/src/target/desktop-linux \
    -e TAURI_SIGNING_PRIVATE_KEY -e TAURI_SIGNING_PRIVATE_KEY_PASSWORD \
    -w /src/apps/desktop "$img" cargo tauri build --bundles appimage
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
  (cd apps/desktop && PATH=$shim:$PATH CARGO_TARGET_DIR=$tdir cargo tauri build \
    --runner "$(command -v cargo-xwin || echo "$HOME/.cargo/bin/cargo-xwin")" --target x86_64-pc-windows-msvc --bundles nsis)
  cp "$repo"/target/desktop-linux/release/bundle/appimage/*_"$version"_*.AppImage{,.sig} \
     "$tdir"/x86_64-pc-windows-msvc/release/bundle/nsis/*_"$version"_*-setup.exe{,.sig} "$out"/
  ls -lh "$out"
}

publish() {
  ls "$out"/*.AppImage.sig "$out"/*.exe.sig >/dev/null 2>&1 || { echo "run '$0 build' first" >&2; exit 1; }
  for f in "$out"/*.sig; do
    base64 -d <"$f" | grep -q "version:$version" ||
      { echo "$f isn't bound to version $version (rebuild with tauri-cli >= $tauri_min)" >&2; exit 1; }
  done
  git fetch -q origin 2>/dev/null || true
  git branch -r --contains HEAD 2>/dev/null | grep -q . ||
    { echo "HEAD isn't on GitHub yet: run 'git push' first, then '$0 publish'" >&2; exit 1; }
  local base=https://github.com/$gh_repo/releases/download/$tag
  sig() { cat "$out/$1.sig"; }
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
  local files=("$out"/*.AppImage "$out"/*.exe "$out/latest.json")
  if gh release view "$tag" -R "$gh_repo" --json isDraft --jq .isDraft 2>/dev/null | grep -qx false &&
     [ -z "${REPLACE_PUBLISHED:-}" ]; then
    echo "$tag is already published. Bump the version in apps/desktop/tauri.conf.json and" >&2
    echo "apps/desktop/Cargo.toml for a new release (or set REPLACE_PUBLISHED=1 to overwrite it)." >&2
    exit 1
  fi
  if gh release view "$tag" -R "$gh_repo" >/dev/null 2>&1; then
    gh release upload "$tag" -R "$gh_repo" --clobber "${files[@]}"
    echo "Updated $tag"; return
  fi
  # Pushing the tag would start the CI release too; the local release is made
  # from the commit directly instead.
  gh release create "$tag" -R "$gh_repo" --target "$(git rev-parse HEAD)" --latest \
    --title "Miackalvin $tag" \
    --notes "Desktop apps for Linux and Windows. Installed apps update themselves from this release.

**Windows:** \`$exe\`. Not code-signed yet, so SmartScreen warns: More info → Run anyway.
**Linux:** \`$appimage\`: move it somewhere in your home folder (e.g. ~/Applications), \`chmod +x\` it and run it once. It adds itself to the app menu and updates itself. Needs FUSE 2: \`sudo apt install libfuse2t64\` (Ubuntu 24.04+) or \`libfuse2\` (Ubuntu 22.04, Debian 12)." \
    "${files[@]}"
}

case ${1:-} in
  build) build ;;
  publish) publish ;;
  "") build; publish ;;
  *) sed -n '2,14p' "$0"; exit 1 ;;
esac
