//! Entry point. The UI only runs in a browser / webview (wasm32); a native
//! build exists so `cargo build --workspace` and `cargo test` keep working.

#[cfg(target_arch = "wasm32")]
fn main() {
    miackalvin_ui::start();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!(
        "miackalvin-ui is a web application. Build it with `trunk build --release` in apps/ui \
         (or `trunk serve` for development)."
    );
}
