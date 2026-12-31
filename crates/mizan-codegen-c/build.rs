//! Builds the static library that gives native programs TLS (docs/tls.md, "Backends"):
//! `mizan-tls` and its C interface (`tls/capi.rs`), compiled with the same `rustc` as this
//! crate into `$OUT_DIR/libmizan_tls_c.a`, which `src/lib.rs` embeds. On targets where native
//! programs have no networking (neither Unix nor Windows), or when the build fails, the file is
//! left empty and native builds reject TLS (`M1004`).
//!
//! On Windows native programs are compiled with MinGW-w64, so the library is built for the
//! `gnu` target of the architecture, whatever toolchain builds `mizan`: a build with the MSVC
//! toolchain needs `rustup target add x86_64-pc-windows-gnu`.
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let tls_src = manifest.join("../mizan-tls/src");
    println!("cargo:rerun-if-changed=tls/capi.rs");
    println!("cargo:rerun-if-changed={}", tls_src.display());
    println!("cargo:rerun-if-env-changed=MIZAN_NO_NATIVE_TLS");
    let archive = out.join("libmizan_tls_c.a");
    let system = std::env::var("CARGO_CFG_UNIX").is_ok() || std::env::var("CARGO_CFG_WINDOWS").is_ok();
    let ok = system && std::env::var_os("MIZAN_NO_NATIVE_TLS").is_none() && build(&out, &manifest, &tls_src, &archive).map_err(|e| println!("cargo:warning=native TLS is disabled: {e}")).is_ok();
    if !ok {
        std::fs::write(&archive, b"").expect("write an empty archive");
    }
}

fn build(out: &Path, manifest: &Path, tls_src: &Path, archive: &Path) -> Result<(), String> {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let target = std::env::var("TARGET").map_err(|e| e.to_string())?.replace("-windows-msvc", "-windows-gnu");
    let common = ["--edition", "2021", "-C", "opt-level=2", "-C", "panic=abort", "-C", "debuginfo=0", "--cap-lints", "allow"];
    let run = |c: &mut Command| -> Result<(), String> {
        let o = c.output().map_err(|e| format!("cannot run rustc: {e}"))?;
        if o.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).into_owned())
        }
    };
    run(Command::new(&rustc).args(common).args(["--target", &target, "--crate-type", "rlib", "--crate-name", "mizan_tls", "--out-dir"]).arg(out).arg(tls_src.join("lib.rs")))?;
    run(Command::new(&rustc)
        .args(common)
        .args(["--target", &target, "--crate-type", "staticlib", "--crate-name", "mizan_tls_c", "-o"])
        .arg(archive)
        .arg("--extern")
        .arg(format!("mizan_tls={}", out.join("libmizan_tls.rlib").display()))
        .arg("-L")
        .arg(out)
        .arg(manifest.join("tls/capi.rs")))?;
    // The archive carries the standard library's debug information; drop it when `strip` exists.
    let _ = Command::new("strip").arg("--strip-debug").arg(archive).output();
    Ok(())
}
