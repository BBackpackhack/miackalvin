fn main() {
    // `generate_context!` embeds `apps/ui/dist` when the crate is compiled, but
    // nothing tells cargo to recompile when only the UI was rebuilt — so a
    // stale UI would be shipped. Watching the directory fixes that.
    println!("cargo:rerun-if-changed=../ui/dist");
    tauri_build::build()
}
