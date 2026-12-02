#!/usr/bin/env bash
# Headless self-test of the Miackalvin desktop shell in the real Tauri runtime.
#
# Builds the UI (if apps/ui/dist is missing) and the desktop binary with the
# `self-test` feature, then runs it with MIACKALVIN_SELF_TEST=1 in a fully
# isolated session, so it never touches the user's desktop:
#   * its own Xvfb display (xvfb-run); GDK_BACKEND=x11, no WAYLAND_DISPLAY
#   * a private D-Bus session bus with NO activatable services, so nothing
#     (KWallet, gnome-keyring, portals, …) can be auto-started on it
#   * a scrubbed environment (env -i) with a throwaway HOME / XDG_* dirs /
#     XDG_RUNTIME_DIR (no PipeWire / PulseAudio / Wayland sockets)
#   * a fresh anonymous kernel session keyring (keyctl session -)
# The app evaluates its test script inside the webview, prints one JSON line
# on stdout and exits 0 (pass) / 1 (fail). See apps/desktop/src/self_test.rs.
#
# Keychain runs (--keychain=…, default "both"):
#   kernel-keyring  no Secret Service on the bus → kernel keyring fallback
#   native          a throwaway mock Secret Service (scripts/mock-secret-service.py,
#                   needs python3 with dbus-python, PyGObject and cryptography)
#                   on the private bus → the production Secret Service path
#
# Voice (--voice=first|all|none, default first = the first keychain run): a
# throwaway server (fresh Postgres database t_desktop_selftest_* on :55432,
# random ports, SFU on 127.0.0.1) plus a second participant
# (miackalvin-voice-peer: native engine, in-memory tone) are started outside
# the isolated session; the app signs in through its UI, joins the voice
# channel and must exchange audio with the peer through the SFU. Both are
# stopped and the database dropped afterwards. Skipped without Postgres.
# MIACKALVIN_SELF_TEST_FORCE_NATIVE=1 selects the native engine via the user
# setting on webviews that do have WebRTC.
#
# Updates (--update=first|all|none, default first): a local fake update
# server (miackalvin-update-server: latest.json + artifacts signed with a
# throwaway key generated for the run, one of them tampered with) is started
# and the app is pointed at it; the app must detect the update, reject the
# tampered artifact, and download → verify → install the good one into a copy
# of an "installed app" (never over itself). Runs without it check that the
# updater stays disabled and invisible, as with the placeholder key.
#
# Usage: apps/desktop/scripts/self-test.sh [--release] [--no-build] [--rebuild-ui]
#            [--keychain=both|kernel-keyring|native] [--voice=first|all|none]
#            [--update=first|all|none] [--timeout=SECONDS] [--keep]
#   --release     test the release profile (LTO; slow to build)
#   --rebuild-ui  run `trunk build --release` even if apps/ui/dist exists
#   --keep        keep the temporary session directory (logs) even on success
# The system WebKitGTK may be built without WebRTC (e.g. Arch); that check is
# then reported as SKIP unless MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC=1.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

# ── inside the isolated session (re-invoked by ourselves) ──────────────────
if [ "${1:-}" = --inner ]; then
  keychain=$2 bin=$3 secs=$4
  # Paranoia: refuse to run against the user's session.
  if [ -n "${WAYLAND_DISPLAY:-}" ] || [ -z "${DISPLAY:-}" ]; then
    echo "self-test: not isolated (WAYLAND_DISPLAY='${WAYLAND_DISPLAY:-}' DISPLAY='${DISPLAY:-}')" >&2
    exit 3
  fi
  case "${DBUS_SESSION_BUS_ADDRESS:-}" in
    *"$TMPDIR"*) ;;
    *) echo "self-test: unexpected session bus '${DBUS_SESSION_BUS_ADDRESS:-}'" >&2; exit 3 ;;
  esac
  ss_pid=
  if [ "$keychain" = native ]; then
    python3 -I "$here/mock-secret-service.py" &
    ss_pid=$!
    for _ in $(seq 100); do
      if dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
        org.freedesktop.DBus.NameHasOwner string:org.freedesktop.secrets 2>/dev/null | grep -q 'boolean true'; then
        break
      fi
      sleep 0.1
    done
  fi
  status=0
  # The deep link is the cold-start link the UI must receive.
  timeout -k 5 "$((secs + 15))" "$bin" "miackalvin://invite/coldStart42" || status=$?
  [ -n "$ss_pid" ] && kill "$ss_pid" 2>/dev/null || true
  exit "$status"
fi

# ── driver ─────────────────────────────────────────────────────────────────
desktop=$(dirname "$here")
repo=$(cd "$desktop/../.." && pwd)
target=${CARGO_TARGET_DIR:-$repo/target/desktop}
profile=debug build=1 ui=auto keychains=both secs= keep=0 voice=first update=first
for arg in "$@"; do
  case $arg in
    --voice=*) voice=${arg#*=} ;;
    --update=*) update=${arg#*=} ;;
    --release) profile=release ;;
    --no-build) build=0 ;;
    --rebuild-ui) ui=always ;;
    --keychain=*) keychains=${arg#*=} ;;
    --timeout=*) secs=${arg#*=} ;;
    --keep) keep=1 ;;
    -h | --help) sed -n '2,46p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done
case $keychains in
  both) keychains="kernel-keyring native" ;;
  kernel-keyring | native) ;;
  *) echo "--keychain must be both, kernel-keyring or native" >&2; exit 2 ;;
esac
case $voice in first | all | none) ;; *) echo "--voice must be first, all or none" >&2; exit 2 ;; esac
case $update in first | all | none) ;; *) echo "--update must be first, all or none" >&2; exit 2 ;; esac
[ -n "$secs" ] || { [ "$voice" = none ] && secs=90 || secs=180; }

need() { command -v "$1" >/dev/null 2>&1 || { echo "self-test: '$1' not found ($2)" >&2; exit 2; }; }
need xvfb-run "Xvfb: xorg-server-xvfb / xvfb"
need xauth "xorg-xauth / xauth"
need dbus-run-session "dbus"
need dbus-send "dbus"
need keyctl "keyutils"
need timeout "coreutils"

if [ "$build" = 1 ]; then
  if [ "$ui" = always ] || [ ! -f "$repo/apps/ui/dist/index.html" ]; then
    need trunk "cargo install trunk"
    echo "self-test: building the UI (trunk build --release)…" >&2
    (cd "$repo/apps/ui" && trunk build --release)
  fi
  flags=(--features self-test)
  [ "$profile" = release ] && flags+=(--release)
  (cd "$desktop" && CARGO_TARGET_DIR="$target" cargo build "${flags[@]}")
fi
bin=$target/$profile/miackalvin-desktop
[ -x "$bin" ] || { echo "self-test: $bin not built" >&2; exit 2; }

# ── voice: a throwaway server (fresh database, own ports, SFU on 127.0.0.1)
# and a second participant (bin/voice_peer.rs) for a real call. Needs the
# dev Postgres on :55432 (scripts/dev-db.sh) and psql's createdb/dropdb.
peer_bin=$target/$profile/miackalvin-voice-peer
update_bin=$target/$profile/miackalvin-update-server
[ "$update" = none ] || [ -x "$update_bin" ] || { echo "self-test: $update_bin not built" >&2; exit 2; }
server_bin=$repo/target/debug/miackalvin-server
export PGPASSWORD=miackalvin
pg=(-h localhost -p 55432 -U miackalvin)
if [ "$voice" != none ]; then
  if ! command -v createdb >/dev/null || ! command -v dropdb >/dev/null; then
    echo "self-test: SKIP voice call (createdb/dropdb not found)" >&2; voice=none
  elif ! psql "${pg[@]}" -d miackalvin -Atc 'select 1' >/dev/null 2>&1; then
    echo "self-test: SKIP voice call (no Postgres on localhost:55432; run scripts/dev-db.sh)" >&2; voice=none
  elif [ "$build" = 1 ]; then
    (cd "$repo" && CARGO_TARGET_DIR="$repo/target" cargo build -p miackalvin-server --bin miackalvin-server)
  fi
  if [ "$voice" != none ] && { [ ! -x "$server_bin" ] || [ ! -x "$peer_bin" ]; }; then
    echo "self-test: $server_bin or $peer_bin not built" >&2; exit 2
  fi
fi
srv_pid= peer_pid= db=
stop_voice() {
  [ -n "$peer_pid" ] && { kill "$peer_pid" 2>/dev/null || true; }; [ -n "$srv_pid" ] && { kill "$srv_pid" 2>/dev/null || true; }
  [ -n "$peer_pid" ] && { wait "$peer_pid" 2>/dev/null || true; }; [ -n "$srv_pid" ] && { wait "$srv_pid" 2>/dev/null || true; }
  [ -n "$db" ] && { dropdb "${pg[@]}" --force --if-exists "$db" 2>/dev/null || true; }
  srv_pid= peer_pid= db=
  return 0
}
# ── updates: a local fake update server (bin/update_server.rs) with a
# throwaway signing key; <dir>/update-setup.json describes it.
upd_pid=
stop_update() {
  [ -n "$upd_pid" ] && { kill "$upd_pid" 2>/dev/null || true; wait "$upd_pid" 2>/dev/null || true; }
  upd_pid=
  return 0
}
start_update() {
  local dir=$1
  mkdir -p "$dir"
  "$update_bin" "$dir" "$((secs + 60))" >"$dir/server.log" 2>&1 &
  upd_pid=$!
  for _ in $(seq 100); do
    [ -f "$dir/update-setup.json" ] && return 0
    kill -0 "$upd_pid" 2>/dev/null || break
    sleep 0.1
  done
  echo "self-test: fake update server failed to start (see $dir/server.log)" >&2
  return 1
}
trap 'stop_voice; stop_update' EXIT INT TERM
# start_voice <dir>: server + peer; succeeds once <dir>/voice-setup.json exists.
start_voice() {
  local dir=$1 try port udp
  mkdir -p "$dir"
  db=t_desktop_selftest_$(date +%s)_$RANDOM
  createdb "${pg[@]}" "$db" || return 1
  for try in 1 2 3 4 5; do
    port=$((20000 + RANDOM % 30000)); udp=$((port + 1))
    (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && continue
    env -i PATH="$PATH" HOME="$dir" RUST_LOG=warn,miackalvin_sfu=info \
      MIACKALVIN_DATABASE__URL="postgres://miackalvin:miackalvin@localhost:55432/$db" \
      MIACKALVIN_SERVER__BIND="127.0.0.1:$port" MIACKALVIN_SERVER__PUBLIC_URL="http://localhost:$port" \
      MIACKALVIN_STORAGE__PATH="$dir/media" MIACKALVIN_SEARCH__INDEX_PATH="$dir/search" \
      MIACKALVIN_SECURITY__COOKIE_SECURE=false MIACKALVIN_SECURITY__ARGON2_MEMORY_KIB=1024 \
      MIACKALVIN_SECURITY__SECRET_KEY="$(head -c 32 /dev/urandom | base64)" \
      MIACKALVIN_INSTANCE__REGISTRATION=open MIACKALVIN_INSTANCE__SEED_BUILTIN_CONTENT=false \
      MIACKALVIN_VOICE__ENABLED=true MIACKALVIN_VOICE__UDP_BIND="127.0.0.1:$udp" \
      MIACKALVIN_VOICE__PUBLIC_IP=127.0.0.1 MIACKALVIN_EMBEDS__ENABLED=false \
      "$server_bin" >>"$dir/server.log" 2>&1 &
    srv_pid=$!
    for _ in $(seq 100); do
      (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break
      kill -0 "$srv_pid" 2>/dev/null || break
      sleep 0.2
    done
    kill -0 "$srv_pid" 2>/dev/null && break
    srv_pid=
  done
  [ -n "$srv_pid" ] || { echo "self-test: voice server failed to start (see $dir/server.log)" >&2; return 1; }
  "$peer_bin" "http://localhost:$port" "$dir" "$((secs + 60))" >"$dir/peer.log" 2>&1 &
  peer_pid=$!
  for _ in $(seq 300); do
    [ -f "$dir/voice-setup.json" ] && return 0
    kill -0 "$peer_pid" 2>/dev/null || break
    sleep 0.2
  done
  echo "self-test: voice peer setup failed (see $dir/peer.log)" >&2
  return 1
}

overall=0
first=1
for keychain in $keychains; do
  if [ "$keychain" = native ] && ! python3 -I -c 'import dbus, gi, cryptography' 2>/dev/null; then
    echo "self-test: SKIP native keychain run (python3 dbus-python / PyGObject / cryptography missing)" >&2
    continue
  fi
  # Under /tmp, not $TMPDIR: the D-Bus socket path must stay short (< 108 bytes).
  work=$(mktemp -d /tmp/miackalvin-self-test.XXXXXX)
  mkdir -p "$work/home" "$work/run" "$work/bus"
  chmod 700 "$work" "$work/run"
  cat >"$work/bus.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir=$work/bus</listen>
  <auth>EXTERNAL</auth>
  <!-- deliberately no <servicedir>: nothing can be D-Bus-activated here -->
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
  voice_dir=
  if [ "$voice" = all ] || { [ "$voice" = first ] && [ "$first" = 1 ]; }; then
    if start_voice "$work/voice"; then
      voice_dir=$work/voice
    else
      overall=1 keep=1
    fi
  fi
  update_dir=
  if [ "$update" = all ] || { [ "$update" = first ] && [ "$first" = 1 ]; }; then
    if start_update "$work/update"; then
      update_dir=$work/update
    else
      overall=1 keep=1
    fi
  fi
  first=0
  echo "self-test: running ($profile, keychain=$keychain${voice_dir:+, voice call}${update_dir:+, updates}) in $work" >&2
  status=0
  env -i \
    PATH="$PATH" LANG=C.UTF-8 USER="${USER:-selftest}" \
    HOME="$work/home" TMPDIR="$work" XDG_RUNTIME_DIR="$work/run" \
    XDG_CONFIG_HOME="$work/home/.config" XDG_DATA_HOME="$work/home/.local/share" \
    XDG_CACHE_HOME="$work/home/.cache" XDG_STATE_HOME="$work/home/.local/state" \
    GDK_BACKEND=x11 NO_AT_BRIDGE=1 GTK_A11Y=none \
    WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 \
    MIACKALVIN_SELF_TEST=1 MIACKALVIN_SELF_TEST_TIMEOUT="$secs" MIACKALVIN_SELF_TEST_KEYCHAIN="$keychain" \
    MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC="${MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC:-0}" \
    MIACKALVIN_SELF_TEST_VOICE="$voice_dir" MIACKALVIN_SELF_TEST_UPDATE="$update_dir" \
    MIACKALVIN_SELF_TEST_FORCE_NATIVE="${MIACKALVIN_SELF_TEST_FORCE_NATIVE:-0}" \
    keyctl session - \
    xvfb-run -a -s "-screen 0 1280x1024x24 -nolisten tcp" \
    dbus-run-session --config-file="$work/bus.conf" -- \
    "$here/self-test.sh" --inner "$keychain" "$bin" "$secs" \
    >"$work/result.json" 2>"$work/log.txt" || status=$?
  stop_voice
  stop_update
  grep -E '^(PASS|FAIL|SKIP|self-test:)' "$work/log.txt" >&2 || true
  out="$target/self-test-$keychain.json"
  grep '^{' "$work/result.json" | tail -n 1 >"$out" || true
  if [ "$status" = 0 ]; then
    echo "self-test: keychain=$keychain PASSED (JSON: $out)" >&2
  else
    overall=1
    echo "self-test: keychain=$keychain FAILED with status $status (JSON: $out; log: $work/log.txt)" >&2
    keep=1
  fi
  [ "$keep" = 1 ] || rm -rf "$work"
done
exit "$overall"
