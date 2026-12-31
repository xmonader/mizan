//! FFI: foreign calls into libc and libm in both backends, run-time checks of foreign
//! contracts, the trust and capability rules, `@export("C")` libraries and `mizan audit`.
#[path = "support/tmp.rs"]
mod tmp;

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

fn tmp(name: &str) -> tmp::TempDir {
    tmp::dir(&format!("ffi-{name}"))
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

/// The LLVM backend also needs a host whose C convention its bridge fits (docs/llvm.md).
fn have_llvm() -> bool {
    unix()
        && cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        && ["clang", "opt", "llvm-link"].iter().all(|t| Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success()))
}

fn native(project: &str) -> (i32, String, String) {
    native_with(project, &[])
}

/// Build the project with `mizan build <flags>` and run it.
fn native_with(project: &str, flags: &[&str]) -> (i32, String, String) {
    let exe = tmp(&format!("{project}{}", flags.join(""))).file(project);
    let mut args = vec!["build"];
    args.extend_from_slice(flags);
    let (c, _, e) = mizan(&[&args[..], &[ffi(project).to_str().unwrap(), "-o", exe.to_str().unwrap()]].concat());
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
fn libc_and_libm_in_the_llvm_backend() {
    if !have_llvm() {
        eprintln!("note: no clang/opt/llvm-link, skipped");
        return;
    }
    for o in ["-O0", "-O2"] {
        let (c, out, err) = native_with("calls", &["--backend", "llvm", o]);
        assert_eq!(c, 0, "{o}: {err}");
        assert_eq!(out, CALLS, "{o}");
    }
}

#[test]
fn foreign_postcondition_violation_panics_in_every_backend() {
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
    if have_llvm() {
        let (c, out, err) = native_with("contract", &["--backend", "llvm"]);
        assert_ne!(c, 0);
        assert_eq!(out, "atoi(\"42\") = 42\n");
        assert!(err.contains("postcondition failed") && err.contains("`atoi` broke its own guarantee"), "{err}");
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
    expect_code(&ffi("badsig"), "M0129", "takes 13 integer/pointer");
    expect_code(&ffi("badsig"), "M0129", "the C symbol `abs` is declared here as `long (long)` but by `twice` as `int (int)`");
    expect_code(&ffi("badsig"), "M0129", "constant `ODD` of a `foreign` block must have a C integer type");
    expect_code(&ffi("badsig"), "M0129", "parameter `m` of foreign function `sized` is a length, so it must be a C integer type");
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
    let mut flags: Vec<Vec<&str>> = vec![vec![]];
    if have_llvm() {
        flags.push(vec!["--backend", "llvm", "-O0"]);
        flags.push(vec!["--backend", "llvm", "-O2"]);
    }
    for f in flags {
        let d = tmp(&format!("export{}", f.join("")));
        let mut args = vec!["build", "--lib"];
        args.extend_from_slice(&f);
        let (c, out, err) = mizan(&[&args[..], &[ffi("export").to_str().unwrap(), "-o", d.join("export").to_str().unwrap()]].concat());
        assert_eq!(c, 0, "{f:?}: {err}");
        // What the build says to link with is enough, here for a folder without spaces.
        let hint = out.trim_end().split_once("(link with: ").and_then(|x| x.1.strip_suffix(')')).expect("a link hint");
        let h = std::fs::read_to_string(d.join("export.h")).unwrap();
        assert!(h.contains("int64_t add(int64_t p0, int64_t p1);") && h.contains("bool is_even(int64_t p0);"), "{h}");
        assert!(h.contains("uint8_t add_bytes(uint8_t p0, uint8_t p1);") && h.contains("uint64_t widen(uint32_t p0);"), "{h}");
        let exe = d.join("use_lib");
        let o = Command::new("cc").arg("-I").arg(&d).arg(ffi("export/use_lib.c")).args(hint.split(' ')).arg("-o").arg(&exe).output().unwrap();
        assert!(o.status.success(), "{f:?}: {}", String::from_utf8_lossy(&o.stderr));
        let o = Command::new(&exe).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), "add(40, 2) = 42\nnorm(3, 4) = 5.0\nis_even(7) = 0, is_even(8) = 1\nfib(50) = 12586269025\nadd_bytes(200, 100) = 44\nwiden(4000000000) = 16000000000\n", "{f:?}");
    }
    // A C caller could not lend a Mizan variable.
    for b in ["c", "llvm"] {
        let (c, _, err) = mizan(&["build", "--lib", "--backend", b, ffi("export_inout.mz").to_str().unwrap(), "-o", tmp("export_inout").file("x").to_str().unwrap()]);
        assert!(c != 0 && err.contains("error[M1010]") && err.contains("`inout` parameters (`n`) of exported functions"), "{b}: {err}");
    }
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
fn fmt_formats_ffi_syntax() {
    let messy = "@trusted\nmodule main\nforeign \"C\" lib \"c\" header \"stdlib.h\" { // libc\n  pub fn c_abs( x:CInt )->CInt\n    requires x > -1000 // why\n    = \"abs\"\n  fn fill(data: CBytes, n: CSize=len(data), out used: CSize) -> CInt\n  const EXIT_FAILURE:CInt=1\n  @blocking   pub fn pause( )->CInt\n  @blocking\n  fn wait(out status:CInt)->CInt\n  // last\n}\nforeign \"C\" lib \"m\" {}\n@export(\"C\")\npub fn twice(n: Int) -> Int = n*2\n";
    let tidy = "@trusted\nmodule main\n\nforeign \"C\" lib \"c\" header \"stdlib.h\" { // libc\n  pub fn c_abs(x: CInt) -> CInt\n    requires x > -1000 // why\n  = \"abs\"\n  fn fill(data: CBytes, n: CSize = len(data), out used: CSize) -> CInt\n  const EXIT_FAILURE: CInt = 1\n  @blocking pub fn pause() -> CInt\n  @blocking fn wait(out status: CInt) -> CInt\n  // last\n}\n\nforeign \"C\" lib \"m\" {}\n\n@export(\"C\")\npub fn twice(n: Int) -> Int = n * 2\n";
    let once = mizan_syntax::fmt::format(messy).expect("parses");
    assert_eq!(once, tidy);
    assert_eq!(mizan_syntax::fmt::format(&once).expect("parses"), tidy);
    let tree = |src: &str| mizan_syntax::fmt::fingerprint(&mizan_syntax::parse_file(0, src, &mut 0).0);
    assert_eq!(tree(messy), tree(tidy));
}

/// On wasm32-wasi a foreign function is an import from another wasm module; pointers and strings
/// cannot cross (M1203).
#[test]
fn foreign_functions_are_wasm_imports() {
    let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok_and(|o| o.status.success());
    let probe = Command::new("clang").args(["--target=wasm32-wasi", "-ffreestanding", "-c", "-x", "c", "-", "-o", "/dev/null"]).stdin(std::process::Stdio::null()).output().is_ok_and(|o| o.status.success());
    if !wasmtime || !probe {
        eprintln!("note: no wasmtime or no clang for wasm32, skipped");
        return;
    }
    let d = tmp("wasm-import");
    let m = d.join("m.wasm");
    let (c, _, err) = mizan(&["build", "--target", "wasm32-wasi", ffi("wasm_import").to_str().unwrap(), "-o", m.to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    let o = Command::new("wasmtime").arg("run").arg("--preload").arg(format!("mathx={}", ffi("wasm_import/mathx.wat").display())).arg(&m).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "42 2.5 44\n", "{}", String::from_utf8_lossy(&o.stderr));
    let (c, _, err) = mizan(&["build", "--target", "wasm32-wasi", ffi("calls").to_str().unwrap(), "-o", d.join("calls.wasm").to_str().unwrap()]);
    assert_ne!(c, 0);
    assert!(err.contains("error[M1203]") && err.contains("pointers, strings, bytes and `out` parameters cannot cross"), "{err}");
}

/// `out` parameters, pointer and length, nullable strings, `float`, `unsigned int`, `char`,
/// stack arguments, constants from a header and resources that close C handles, against a small
/// C library, with the same output from every backend.
#[test]
fn a_c_library_of_every_feature() {
    if !cfg!(target_os = "linux") || !have_cc() {
        eprintln!("note: needs Linux and a C compiler, skipped");
        return;
    }
    let d = tmp("features");
    let c = ffi("features/c");
    let o = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(d.join("libmzffi.so")).arg(c.join("mzffi.c")).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // The library and its header are found through the environment, by the builds and the runs.
    let with = |cmd: &mut Command| {
        let o = cmd.env("LIBRARY_PATH", &d).env("LD_LIBRARY_PATH", &d).env("C_INCLUDE_PATH", &c).output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let expected = std::fs::read_to_string(ffi("features/expected.txt")).unwrap();
    let project = ffi("features");
    let (code, out, err) = with(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&project));
    assert_eq!((code, out.as_str()), (0, expected.as_str()), "run: {err}");
    let mut backends: Vec<&[&str]> = vec![&[]];
    if have_llvm() {
        backends.push(&["--backend", "llvm"]);
    }
    for flags in backends {
        let exe = d.join("features.bin");
        let (code, _, err) = with(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").args(flags).arg(&project).arg("-o").arg(&exe));
        assert_eq!(code, 0, "{flags:?}: {err}");
        let (code, out, err) = with(&mut Command::new(&exe));
        assert_eq!((code, out.as_str()), (0, expected.as_str()), "{flags:?}: {err}");
    }
}

/// `struct` and `callback` of a `foreign` block against a small C library: the same output and
/// the same panic (from inside a callback) in every backend, and a build that checks the layouts
/// against the header.
#[test]
fn structs_and_callbacks() {
    if !cfg!(target_os = "linux") || !have_cc() {
        eprintln!("note: needs Linux and a C compiler, skipped");
        return;
    }
    let d = tmp("structs");
    let c = ffi("structs/c");
    let o = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(d.join("libmzs.so")).arg(c.join("mzs.c")).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let with = |cmd: &mut Command| {
        let o = cmd.env("LIBRARY_PATH", &d).env("LD_LIBRARY_PATH", &d).env("C_INCLUDE_PATH", &c).output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let expected = std::fs::read_to_string(ffi("structs/expected.txt")).unwrap();
    let project = ffi("structs");
    let (code, out, run_err) = with(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&project));
    assert_eq!((code, out.as_str()), (1, expected.as_str()), "run: {run_err}");
    assert!(run_err.starts_with("panic: division by zero: 10 / 0\n"), "{run_err}");
    let mut backends: Vec<&[&str]> = vec![&[]];
    if have_llvm() {
        backends.push(&["--backend", "llvm"]);
    }
    for flags in backends {
        let exe = d.join("structs.bin");
        let (code, _, err) = with(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").args(flags).arg(&project).arg("-o").arg(&exe));
        assert_eq!(code, 0, "{flags:?}: {err}");
        let (code, out, err) = with(&mut Command::new(&exe));
        assert_eq!((code, out.as_str(), err.as_str()), (1, expected.as_str(), run_err.as_str()), "{flags:?}");
    }
    // A callback without `user_data` that C kept: fatal, never the closure of a later call.
    let project = ffi("stale");
    let exe = d.join("stale.bin");
    let mut runs = vec![with(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&project))];
    for flags in [&[] as &[&str], &["--backend", "llvm"]] {
        if flags.is_empty() || have_llvm() {
            let (code, _, err) = with(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").args(flags).arg(&project).arg("-o").arg(&exe));
            assert_eq!(code, 0, "{flags:?}: {err}");
            runs.push(with(&mut Command::new(&exe)));
        }
    }
    for (code, out, err) in runs {
        assert_ne!(code, 0);
        assert_eq!(out, "remembered 500500\n", "{err}");
        assert!(err.starts_with("fatal: C called a callback after the foreign call that passed it had returned"), "{err}");
    }
    let (code, _, err) = mizan(&["build", ffi("badlayout").to_str().unwrap(), "-o", d.join("bad").to_str().unwrap()]);
    assert_ne!(code, 0);
    assert!(err.contains("struct Quotient, field rem: signed in the header") && err.contains("struct Short: its size is not that of `ldiv_t`"), "{err}");
    expect_code(&ffi("badstruct"), "M0129", "struct `Loop` contains itself");
    expect_code(&ffi("badstruct"), "M0129", "field `s` must have a C number type");
    expect_code(&ffi("badstruct"), "M0129", "callback `Name` must return a C number type");
    expect_code(&ffi("badvalue"), "M0129", "struct `Big` has 24 bytes; only structs of up to 16 bytes are passed by value");
    expect_code(&ffi("badvalue"), "M0129", "`Kept[Plain]` needs a `callback Plain(..)` with `user_data`");
}

/// A `@blocking` function runs beside the other tasks, and its callback may print, wait and panic.
#[test]
fn a_blocking_function_stops_one_task() {
    if !cfg!(target_os = "linux") || !have_cc() {
        eprintln!("note: needs Linux and a C compiler, skipped");
        return;
    }
    let d = tmp("blocking");
    let project = ffi("blocking");
    let o = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(d.join("libmzb.so")).arg(project.join("c/mzb.c")).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let with = |cmd: &mut Command| {
        let o = cmd.env("LIBRARY_PATH", &d).env("LD_LIBRARY_PATH", &d).output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let expected = std::fs::read_to_string(project.join("expected.txt")).unwrap();
    // The interpreter runs one task at a time: the call comes before the ticks.
    let (code, out, err) = with(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&project));
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, expected.replacen("ten ticks\nlater: 12\n", "later: 12\nten ticks\n", 1));
    for backend in ["c", "llvm"] {
        if backend == "llvm" && !have_llvm() {
            continue;
        }
        let exe = d.join(format!("blocking-{backend}"));
        let (code, _, err) = with(Command::new(env!("CARGO_BIN_EXE_mizan")).args(["build", "--backend", backend]).arg(&project).arg("-o").arg(&exe));
        assert_eq!(code, 0, "{backend}: {err}");
        for threads in ["1", "2", "8"] {
            // Its scope has a deadline of a minute, so a stall ends the program.
            let (code, out, err) = with(Command::new(&exe).env("MIZAN_SCHEDULE", "parallel").env("MIZAN_THREADS", threads));
            assert_eq!((code, out.as_str()), (0, expected.as_str()), "{backend}, {threads} threads: {err}");
        }
    }
    expect_code(&ffi("badblocking"), "M0129", "a `@blocking` function runs on another one and takes only `Kept[..]` callbacks");
}

/// What `mizan bind` takes from the headers that a header includes, and what it says.
#[test]
fn bind_follows_the_headers_of_one_library() {
    if !unix() || !Command::new("clang").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("note: needs Unix and clang, skipped");
        return;
    }
    let (c, draft, err) = mizan(&["bind", ffi("bindinc/top.h").to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    for part in ["fn inner(x: CInt) -> CInt", "fn more(x: CDouble, times: CInt) -> CDouble", "fn twice(t: Ptr[twice_]) -> CInt", "struct twice_ = \"struct twice\" {", "stdlib.h (", "//   pub fn call_inner(ffi: Foreign, x: Int) -> Int = inner(x)"] {
        assert!(draft.contains(part), "no `{part}` in:\n{draft}");
    }
    assert!(!draft.contains("fn __hidden") && !draft.contains("fn atoi"), "{draft}");
    assert!(err.contains("trusted = true") && !err.contains("warning"), "{err}");
    // The wrapper that the draft shows is one that works.
    let d = tmp("bindinc");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("mizan.toml"), "[package]\nname = \"bound\"\nversion = \"0.1.0\"\ntrusted = true\n\n[capabilities]\nuses = [\"Foreign\"]\n").unwrap();
    let program = draft.replace("module top\n", "module main\n").replace("//   pub fn", "pub fn") + "\nfn main(sys: System) {\n  sys.out.print_line(\"ok\")\n}\n";
    std::fs::write(d.join("src/main.mz"), program).unwrap();
    let (c, _, err) = mizan(&["check", d.to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    // In a package that is trusted there is nothing to add; a draft without functions is named.
    let (c, _, err) = mizan(&["bind", ffi("bindinc/none.h").to_str().unwrap(), "-o", d.join("src/none.mz").to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    assert!(err.contains("has no functions") && !err.contains("trusted"), "{err}");
}

/// `mizan bind` drafts a block that checks, is formatted, and (the header being checked by the
/// build) has the layouts that the header has.
#[test]
fn bind_drafts_a_foreign_block() {
    if !unix() || !Command::new("clang").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("note: needs Unix and clang, skipped");
        return;
    }
    let header = ffi("structs/c/mzs.h");
    let (c, draft, err) = mizan(&["bind", header.to_str().unwrap()]);
    assert_eq!(c, 0, "{err}");
    for line in [
        "foreign \"C\" lib \"mzs\" header \"mzs.h\" {",
        "  const MZS_NAME: CInt = 8",
        "  struct mzs_box = \"struct mzs_box\" {",
        "    corners: mzs_point[2]",
        "    in_: Ptr[UInt8] = \"in\"",
        "  callback mzs_compare(a0: Ptr[mzs_point], a1: Ptr[mzs_point]) -> CInt",
        "  fn mzs_add(a: mzs_point, b: mzs_point) -> mzs_point",
        "  fn mzs_divide(a: CInt, b: CInt, out ok: CInt) -> mzs_point",
    ] {
        assert!(draft.lines().any(|l| l == line), "no line `{line}` in:\n{draft}");
    }
    let d = tmp("bind");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("mizan.toml"), "[package]\nname = \"bound\"\nversion = \"0.1.0\"\ntrusted = true\n\n[capabilities]\nuses = [\"Foreign\"]\n").unwrap();
    let program = draft.replace("module mzs\n", "module main\n") + "\nfn main(sys: System) {\n  sys.out.print_line(\"ok\")\n}\n";
    std::fs::write(d.join("src/main.mz"), program).unwrap();
    for args in [["check", ""], ["fmt", "--check"]] {
        let path = if args[0] == "fmt" { d.join("src/main.mz") } else { d.clone() };
        let args: Vec<&str> = args.into_iter().filter(|a| !a.is_empty()).chain([path.to_str().unwrap()]).collect();
        let (c, _, err) = mizan(&args);
        assert_eq!(c, 0, "{args:?}: {err}");
    }
    // Only what is asked for, and the structs that it needs.
    let (c, part, err) = mizan(&["bind", header.to_str().unwrap(), "--only", "mzs_sw*", "--lib", "x"]);
    assert_eq!(c, 0, "{err}");
    assert!(part.contains("lib \"x\"") && part.contains("fn mzs_swap(") && part.contains("struct mzs_tagged {") && !part.contains("mzs_point"), "{part}");
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).env("MIZAN_CLANG", "no-such-clang").arg("bind").arg(&header).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("install clang"));
}
