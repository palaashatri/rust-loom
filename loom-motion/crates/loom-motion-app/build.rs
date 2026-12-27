fn main() {
    // Slint's ElementHandle lookups need generated debug metadata. Enable it
    // for the dev/test profile so `cargo test` can inspect the element tree;
    // release builds keep the metadata opt-in.
    println!("cargo:rerun-if-env-changed=SLINT_EMIT_DEBUG_INFO");
    let emit_debug_info = std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some()
        || std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    let config = slint_build::CompilerConfiguration::new()
        .with_include_paths(vec![std::path::PathBuf::from(
            "../../../loom-core/crates/loom-ui/ui",
        )])
        .with_debug_info(emit_debug_info);
    slint_build::compile_with_config("ui/app.slint", config).unwrap();
}
