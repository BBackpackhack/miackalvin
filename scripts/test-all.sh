#!/usr/bin/env bash
# Full verification pass: format, lints, all Rust tests, wasm builds, web bundle,
# desktop shell, and (if installed) browser end-to-end tests.
set -uo pipefail
cd "$(dirname "$0")/.."
FAIL=0
step() { echo; echo "━━ $1"; shift; if "$@"; then echo "✔ ok"; else echo "✘ FAILED: $*"; FAIL=1; fi; }

scripts/dev-db.sh
step "rustfmt"            cargo fmt --all -- --check
step "clippy (workspace)" cargo clippy --workspace --all-targets -- -D warnings
step "tests (workspace)"  cargo test --workspace --no-fail-fast
for c in miackalvin-proto miackalvin-markdown miackalvin-crypto miackalvin-client-core; do
  step "wasm build $c"    cargo build -p "$c" --target wasm32-unknown-unknown
done
if cargo metadata --no-deps --format-version 1 | grep -q '"miackalvin-voice-web"'; then
  step "wasm build voice-web" cargo build -p miackalvin-voice-web --target wasm32-unknown-unknown
fi
step "web bundle (trunk)" bash -c "cd apps/ui && trunk build --release"
step "desktop shell"      bash -c "cd apps/desktop && CARGO_TARGET_DIR=../../target/desktop cargo test"
# Real Tauri runtime, headless + isolated (Xvfb, private D-Bus, throwaway HOME/keyring).
if command -v xvfb-run >/dev/null && command -v dbus-run-session >/dev/null; then
  step "desktop self-test"  apps/desktop/scripts/self-test.sh
fi
if [ -f tests/e2e/package.json ] && command -v npx >/dev/null; then
  step "browser e2e"      bash -c "cd tests/e2e && npx playwright test"
fi
scripts/clean-test-dbs.sh >/dev/null 2>&1 || true
echo
if [ $FAIL -eq 0 ]; then echo "ALL CHECKS PASSED"; else echo "SOME CHECKS FAILED"; fi
exit $FAIL
