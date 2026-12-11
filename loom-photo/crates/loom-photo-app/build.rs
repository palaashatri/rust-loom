fn main() {
    println!("cargo:rerun-if-env-changed=SLINT_EMIT_DEBUG_INFO");
    // Slint's ElementHandle assertions need generated debug metadata. Enable
    // it for the normal dev/test profile so plain `cargo test` can inspect
    // the accessibility tree; release builds keep the metadata opt-in.
    let emit_debug_info = std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some()
        || std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    let config = slint_build::CompilerConfiguration::new()
        .with_include_paths(vec![std::path::PathBuf::from(
            "../../../loom-core/crates/loom-ui/ui",
        )])
        .with_debug_info(emit_debug_info);
    slint_build::compile_with_config("ui/app.slint", config).unwrap();
}
