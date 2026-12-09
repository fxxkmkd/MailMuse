// Tauri v2 build script. `tauri_build::build()` generates the context from
// tauri.conf.json (so `tauri::generate_context!()` in lib.rs works) and embeds
// the window icon / version info / application manifest declared in the
// `bundle` config.
//
// `cargo test` fix: Tauri links the compiled Windows resources with
// `cargo:rustc-link-arg-bins=…`, which covers *bin* targets only. The lib's
// unit-test executable therefore ships without the application manifest, so
// Windows binds it to the legacy comctl32 v5 instead of Common Controls v6 —
// and the very first load fails with STATUS_ENTRYPOINT_NOT_FOUND
// (0xC0000139) because `TaskDialogIndirect` does not exist there. The tests
// themselves never touch the GUI; the loader fails before `main` runs. Linking
// the same resource library into test targets gives them the manifest too.
// Works for both toolchains: GNU emits `libresource.a`, MSVC emits
// `resource.lib`, both inside OUT_DIR.
fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new().app_manifest(include_str!("windows-manifest.xml")),
    ))
    .expect("failed to run tauri-build");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        link_windows_resources_into_tests();
    }
}

fn link_windows_resources_into_tests() {
    let Some(manifest_dir) = std::env::var_os("CARGO_MANIFEST_DIR").map(std::path::PathBuf::from)
    else {
        return;
    };
    let Some(out_dir) = std::env::var_os("OUT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    let Some(resource) = ["libresource.a", "resource.lib"]
        .into_iter()
        .map(|name| out_dir.join(name))
        .find(|path| path.is_file())
    else {
        // Nothing compiled (e.g. cross-compiling without a resource compiler):
        // Tauri already warned, stay silent here.
        return;
    };

    // Needed by the `#[cfg(all(test, windows))] #[link(name = "resource")]`
    // block in lib.rs: that block is only compiled into the lib's unit-test
    // harness, and it resolves `libresource.a` / `resource.lib` from here.
    println!("cargo:rustc-link-search=native={}", out_dir.display());

    // Binaries: covered by Tauri's `rustc-link-arg-bins`. Lib unit tests: the
    // cfg(test) extern block above. What remains are `tests/` integration tests
    // and the *bin's* unit-test harness, both covered by `rustc-link-arg-tests`.
    // Cargo only accepts that instruction when the package declares a `tests/`
    // target; `tests/command_parity.rs` is that target. All three mechanisms
    // cover disjoint target kinds, so no executable gets the resource twice.
    let has_integration_tests = std::fs::read_dir(manifest_dir.join("tests"))
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "rs"))
        })
        .unwrap_or(false);

    if has_integration_tests {
        println!("cargo:rustc-link-arg-tests={}", resource.display());
    }
}
