// Compiles the small C decoder shim and links the bundled static FFmpeg + dav1d.
// LOOPSAVER_DEPS must point at the folder made by build-deps.sh.
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=csrc/decode.c");
    println!("cargo:rerun-if-changed=packaging/windows");
    println!("cargo:rerun-if-env-changed=LOOPSAVER_DEPS");
    let deps = std::env::var("LOOPSAVER_DEPS")
        .expect("set LOOPSAVER_DEPS to the folder made by build-deps.sh");
    cc::Build::new()
        .file("csrc/decode.c")
        .include(format!("{deps}/include"))
        .opt_level(2)
        .compile("lsdecode");
    println!("cargo:rustc-link-search=native={deps}/lib");
    for l in ["avformat", "avcodec", "swscale", "avutil", "dav1d"] {
        println!("cargo:rustc-link-lib=static={l}");
    }
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        println!("cargo:rustc-link-lib=bcrypt");
        // Icon, version details and the manifest.
        let out = std::env::var("OUT_DIR").unwrap();
        let ok = Command::new("x86_64-w64-mingw32-windres")
            .args(["-I", "packaging/windows", "packaging/windows/loopsaver.rc", "-O", "coff", "-o"])
            .arg(format!("{out}/resources.o"))
            .status().is_ok_and(|s| s.success());
        assert!(ok, "windres failed");
        println!("cargo:rustc-link-arg-bins={out}/resources.o");
    } else {
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
    }
}
