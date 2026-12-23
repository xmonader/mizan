//! FFI: foreign calls into libc and libm in both backends, run-time checks of foreign
//! contracts, the trust and capability rules, `@export("C")` libraries and `mizan audit`.
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn ffi(p: &str) -> PathBuf {
    root().join("tests/ffi").join(p)
}

fn mizan(args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(args).output().expect("run mizan");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mizan-ffi-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Foreign calls need `dlopen` and the SysV/AAPCS64 conventions (docs/ffi.md); native builds
/// are supported on Linux and macOS only.
fn unix() -> bool {
    if !cfg!(unix) {
        eprintln!("note: foreign calls are supported on Unix systems only, skipped");
    }
    cfg!(unix)
}

fn have_cc() -> bool {
    unix() && Command::new("cc").arg("--version").output().is_ok_and(|o| o.status.success())
}

const CALLS: &str = "strlen(\"hello, ffi\") = 10\nabs(-42) = 42\nlabs(-5000000000) = 5000000000\ngetpid() > 0: true\ncos(0.0) = 1.0\nsqrt(2.25) = 1.5\nPATH set: true\nunset var is null: true\nhtons(0x1234) = 13330 htonl(1) = 16777216\nabs(-7 as Int32) = 7\nstrtoull = 18446744073709551615\n";

fn native(project: &str) -> (i32, String, String) {
    let exe = tmp(project).join(project);
    let (c, _, e) = mizan(&["build", ffi(project).to_str().unwrap(), "-o", exe.to_str().unwrap()]);
    assert_eq!(c, 0, "build {project}: {e}");
    let o = Command::new(&exe).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn libc_and_libm_in_the_interpreter() {
    if !unix() {
        return;
    }
    let (c, out, err) = mizan(&["run", ffi("calls").to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, CALLS);
}

#[test]
fn libc_and_libm_in_the_c_backend() {
    if !have_cc() {
        eprintln!("note: no C compiler, skipped");
        return;
    }
    let (c, out, err) = native("calls");
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, CALLS);
}

#[test]
fn foreign_postcondition_violation_panics_in_both_backends() {
    if !unix() {
        return;
    }
    let (c, out, err) = mizan(&["run", ffi("contract").to_str().unwrap()]);
    assert_ne!(c, 0);
    assert_eq!(out, "atoi(\"42\") = 42\n");
    assert!(err.contains("postcondition failed: `result < 100`") && err.contains("`atoi` broke its own guarantee"), "{err}");
    if have_cc() {
        let (c, out, err) = native("contract");
        assert_ne!(c, 0);
        assert_eq!(out, "atoi(\"42\") = 42\n");
        assert!(err.contains("postcondition failed"), "{err}");
    }
}

fn expect_code(path: &Path, code: &str, text: &str) {
    let (c, _, err) = mizan(&["check", path.to_str().unwrap()]);
    assert_ne!(c, 0, "{} should be rejected", path.display());
    assert!(err.contains(&format!("error[{code}]")) && err.contains(text), "{}: expected {code} `{text}`, got:\n{err}", path.display());
}

#[test]
fn trust_and_capability_rules() {
    expect_code(&ffi("untrusted"), "M0125", "does not set `trusted = true`");
    expect_code(&ffi("single_trusted.mz"), "M0125", "a single file has no mizan.toml");
    expect_code(&ffi("pubraw"), "M0127", "raw C type `CInt` appears in the signature of public function `leaky`");
    expect_code(&ffi("nocap"), "M0128", "calling foreign function `c_abs` needs the `Foreign` capability");
    expect_code(&ffi("unapproved"), "M0122", "package `clib` uses the capability `Foreign`");
    expect_code(&ffi("badsig"), "M0129", "takes 7 integer/pointer");
    expect_code(&ffi("badsig"), "M0129", "parameter `xs` of foreign function `listy` must have a C type");
}

#[test]
fn raw_types_outside_trusted_modules_are_rejected() {
    let d = tmp("raw");
    let f = d.join("raw.mz");
    std::fs::write(&f, "module main\n\nfn f(p: Ptr[Int]) -> Int = 0\n\nfn main(sys: System) -> Unit {\n  sys.out.print_line(\"x\")\n}\n").unwrap();
    expect_code(&f, "M0126", "raw C type `Ptr` is only allowed inside a trusted module");
}

#[test]
fn exported_functions_link_into_a_c_program() {
    if !have_cc() {
        eprintln!("note: no C compiler, skipped");
        return;
    }
    let d = tmp("export");
    let (c, _, err) = mizan(&["build", "--lib", ffi("export").to_str().unwrap(), "-o", d.join("export").to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    let h = std::fs::read_to_string(d.join("export.h")).unwrap();
    assert!(h.contains("int64_t add(int64_t p0, int64_t p1);") && h.contains("bool is_even(int64_t p0);"), "{h}");
    assert!(h.contains("uint8_t add_bytes(uint8_t p0, uint8_t p1);") && h.contains("uint64_t widen(uint32_t p0);"), "{h}");
    let exe = d.join("use_lib");
    let o = Command::new("cc").arg("-I").arg(&d).arg(ffi("export/use_lib.c")).arg(d.join("libexport.a")).args(["-lm", "-lpthread", "-o"]).arg(&exe).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = Command::new(&exe).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "add(40, 2) = 42\nnorm(3, 4) = 5.0\nis_even(7) = 0, is_even(8) = 1\nfib(50) = 12586269025\nadd_bytes(200, 100) = 44\nwiden(4000000000) = 16000000000\n");
    // The interpreter ignores `@export`.
    let (c, out, _) = mizan(&["run", ffi("export").to_str().unwrap()]);
    assert_eq!((c, out.as_str()), (0, "5 true 55\n"));
}

#[test]
fn audit_snapshot() {
    let (c, out, err) = mizan(&["audit", ffi("calls").to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, std::fs::read_to_string(ffi("calls/audit.expected")).unwrap());
}

#[test]
fn fmt_leaves_ffi_files_alone() {
    let (c, _, err) = mizan(&["fmt", "--check", ffi("contract/src/main.mz").to_str().unwrap()]);
    assert_ne!(c, 0);
    assert!(err.contains("does not format FFI syntax"), "{err}");
}
