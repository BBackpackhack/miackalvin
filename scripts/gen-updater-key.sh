#!/usr/bin/env bash
# Generate the minisign key pair that signs desktop auto-updates.
#
# The PRIVATE key is written OUTSIDE the repository (default
# ~/.config/miackalvin/updater.key, mode 600) and must never be committed.
# The public key is printed together with what to do next:
#   1. paste it into apps/desktop/tauri.conf.json → plugins.updater.pubkey
#   2. add the CI secrets TAURI_SIGNING_PRIVATE_KEY (the private key file's
#      contents) and TAURI_SIGNING_PRIVATE_KEY_PASSWORD
#
# Uses `cargo tauri signer generate` (the same code the release build signs
# with). Without tauri-cli on PATH it is installed into a throwaway directory
# first (a few minutes; nothing is added to your ~/.cargo/bin).
#
# Usage: scripts/gen-updater-key.sh [--out PATH] [--force]
#   --out PATH   where to write the private key (PATH.pub gets the public key)
#   --force      overwrite an existing key (old releases then can't update!)
# The key password is prompted for by tauri-cli; set
# MIACKALVIN_UPDATER_KEY_PASSWORD to provide it non-interactively.
set -euo pipefail

out=${XDG_CONFIG_HOME:-$HOME/.config}/miackalvin/updater.key
force=0
while [ $# -gt 0 ]; do
  case $1 in
    --out) out=${2:?--out needs a path}; shift ;;
    --out=*) out=${1#*=} ;;
    --force) force=1 ;;
    -h | --help) sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
mkdir -p "$(dirname "$out")"
out_dir=$(cd "$(dirname "$out")" && pwd -P)
out=$out_dir/$(basename "$out")
case "$out/" in
  "$repo"/*)
    echo "gen-updater-key: refusing to write the private key inside the repository ($out)" >&2
    exit 2 ;;
esac
if [ -e "$out" ] && [ "$force" != 1 ]; then
  echo "gen-updater-key: $out already exists (--force overwrites it; apps signed with the old key" >&2
  echo "                 will then reject new updates, so only do that if the key was lost or leaked)" >&2
  exit 2
fi

tmp=
cleanup() { [ -n "$tmp" ] && rm -rf "$tmp"; return 0; }
trap cleanup EXIT

if cargo tauri --version >/dev/null 2>&1; then
  tauri=(cargo tauri)
else
  tmp=$(mktemp -d)
  echo "gen-updater-key: tauri-cli not found; installing it into $tmp (this takes a few minutes)…" >&2
  cargo install tauri-cli --version "^2" --locked --root "$tmp" --quiet
  tauri=("$tmp/bin/cargo-tauri" tauri)
fi

umask 077
args=(signer generate --write-keys "$out" --ci)
if [ -n "${MIACKALVIN_UPDATER_KEY_PASSWORD:-}" ]; then
  args+=(--password "$MIACKALVIN_UPDATER_KEY_PASSWORD")
else
  # interactive: tauri-cli prompts for the password (twice)
  args=(signer generate --write-keys "$out")
fi
[ "$force" = 1 ] && args+=(--force)
"${tauri[@]}" "${args[@]}" >/dev/null
chmod 600 "$out"
[ -f "$out.pub" ] || { echo "gen-updater-key: $out.pub was not written" >&2; exit 1; }
pub=$(tr -d '\n' <"$out.pub")

cat <<EOF

Updater key pair generated.

  private key: $out   (mode 600 — back it up somewhere safe; never commit it)
  public key:  $out.pub

1. Put the public key into apps/desktop/tauri.conf.json → plugins.updater.pubkey:

   $pub

2. Add two secrets to the GitHub repository (Settings → Secrets and variables → Actions):

   TAURI_SIGNING_PRIVATE_KEY           the contents of $out
                                       (e.g. gh secret set TAURI_SIGNING_PRIVATE_KEY < "$out")
   TAURI_SIGNING_PRIVATE_KEY_PASSWORD  the password you just chose

3. Make sure plugins.updater.endpoints in tauri.conf.json names your repository
   (https://github.com/<owner>/<repo>/releases/latest/download/latest.json), then tag a release:
   git tag v0.2.0 && git push origin v0.2.0
EOF
