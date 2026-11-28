// Shared build-script body: compiles assets/app.rc (icon + manifest + version
// info) into a COFF object and hands it to the linker.
//
// It is `include!`d by both the app and the installer so the two binaries get
// identical version metadata. windres ships with every MinGW-w64 distribution
// that can already link this project; on MSVC we fall back to rc.exe. When
// neither is present the build still succeeds, just without the icon, which is
// the right trade-off for a `cargo build` on a machine that only has rustc.

fn embed_resources(rc: &std::path::Path, out_dir: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", rc.display());

    let obj = out_dir.join("app_res.o");
    let include = rc.parent().unwrap_or_else(|| std::path::Path::new("."));

    let windres = std::process::Command::new("windres")
        .arg("--include-dir")
        .arg(include)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj)
        .arg(rc)
        .status();

    match windres {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg={}", obj.display());
        }
        Ok(_) => eprintln!("warning: windres failed; building without the app icon"),
        Err(_) => {
            let rc_exe = std::process::Command::new("rc.exe")
                .arg(format!("/fo{}", obj.display()))
                .arg(rc)
                .status();
            match rc_exe {
                Ok(status) if status.success() => {
                    println!("cargo:rustc-link-arg={}", obj.display());
                }
                _ => eprintln!("warning: no windres/rc.exe found; building without the app icon"),
            }
        }
    }
}
