fn main() {
    println!("cargo:rerun-if-env-changed=SLINT_STYLE");
    println!("cargo:rerun-if-env-changed=SLINT_EMIT_DEBUG_INFO");
    let path = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("ui");
    println!(
        "cargo:rustc-env=SLINT_INCLUDE_GENERATED={}",
        path.join("generated.rs").display()
    );

    let emit_debug_info = std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some()
        || std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");

    // Compile review/test roots first. `include_modules!()` consumes the last
    // generated module, so public compatibility components remain last until
    // application migration begins.
    for source in [
        "foundation/gallery.slint",
        "foundation/icon-grid.slint",
        "foundation/numeric_field_probe.slint",
        "foundation/local_menu_probe.slint",
        "foundation/font_picker_probe.slint",
        "foundation/welcome_guide_probe.slint",
        "foundation/start_hub_probe.slint",
        "foundation/caret_probe.slint",
        "foundation/gpui_primitives_probe.slint",
        "foundation/rtl-specimen.slint",
        "smoke.slint",
    ] {
        slint_build::compile_with_config(
            path.join(source),
            slint_build::CompilerConfiguration::new()
                .with_include_paths(vec![path.clone()])
                .with_debug_info(emit_debug_info)
            .with_style(native_style()),
        )
        .unwrap();
    }

    slint_build::compile_with_config(
        path.join("components.slint"),
        slint_build::CompilerConfiguration::new()
            .with_include_paths(vec![path.clone()])
            .with_debug_info(emit_debug_info)
            .with_style(native_style()),
    )
    .unwrap();
}

/// Native std-widgets: Cupertino on macOS, Fluent elsewhere (Qt ignores the Loom theme). `SLINT_STYLE` still wins.
fn native_style() -> String {
    std::env::var("SLINT_STYLE").unwrap_or_else(|_| {
        match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
            Ok("macos") => "cupertino",
            _ => "fluent",
        }
        .into()
    })
}
