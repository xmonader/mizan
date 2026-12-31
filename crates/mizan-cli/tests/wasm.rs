//! Differential test of the wasm32-wasi target: every conformance, stdlib and example program
//! that `mizan build --target wasm32-wasi` accepts is built to a `.wasm` module and, when
//! `wasmtime` is on PATH, run and compared with `mizan run` (same stdout, same stderr, same exit
//! status). Programs the target rejects must be rejected with an `M1000`/`M1200`-range
//! diagnostic, never miscompiled. Skipped (with a note) when clang cannot target wasm32; the
//! run step is skipped (with a note) when there is no `wasmtime`.
#[path = "support/only.rs"]
mod only;

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out(c: &mut Command) -> (i32, String, String) {
    let o = c.output().expect("run command");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

enum Outcome {
    Match(u64),
    Built(u64),
    Unsupported(String),
    NotRun,
    Fail(String),
}

/// Part of what `wasmtime` says about a module with tasks when stack switching is off.
const NEEDS_SWITCHING: &str = "when stack switching is disabled";

/// Whether the installed `wasmtime` can switch stacks here, which programs with tasks need.
/// It cannot on every platform (not on ARM Linux, for one). Any other error of the
/// probe counts as "can", so that it shows up as a failure of the tests.
fn stack_switching() -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN.get_or_init(|| {
        let empty = std::env::temp_dir().join(format!("mizan-empty-{}.wasm", std::process::id()));
        std::fs::write(&empty, b"\0asm\x01\0\0\0").unwrap();
        let (_, _, err) = out(Command::new("wasmtime").args(["run", "-W", "stack-switching=y"]).arg(&empty));
        let _ = std::fs::remove_file(&empty);
        let can = !err.contains("not supported on this compiler configuration");
        if !can {
            eprintln!("note: this `wasmtime` cannot switch stacks here: programs with tasks are built but not run");
        }
        can
    })
}

fn check(path: &Path, tmp: &Path, wasmtime: Option<&str>) -> Outcome {
    let src = std::fs::read_to_string(path).unwrap();
    if !only::runs_here(&src) {
        return Outcome::NotRun;
    }
    let dir = path.parent().unwrap();
    let file = path.file_name().unwrap().to_str().unwrap();
    let mut args: Vec<String> = Vec::new();
    for line in src.lines() {
        let Some(d) = line.strip_prefix("// ") else { continue };
        if d.starts_with("expect-error:") || d.trim() == "mode: test" {
            return Outcome::NotRun;
        }
        if let Some(v) = d.strip_prefix("args:") {
            args = v.split_whitespace().map(String::from).collect();
        }
    }
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let wasm = tmp.join(format!("{}-{}.wasm", dir.file_name().unwrap().to_string_lossy(), path.file_stem().unwrap().to_string_lossy()));
    let (code, _, err) = out(Command::new(mizan).args(["build", "--target", "wasm32-wasi", "--release"]).arg(file).arg("-o").arg(&wasm).current_dir(dir));
    if code != 0 {
        if err.contains("error[M10") || err.contains("error[M12") {
            let mut codes: Vec<String> = err.lines().filter_map(|l| l.strip_prefix("error[").map(|r| r[..5].to_string())).collect();
            codes.sort();
            codes.dedup();
            return Outcome::Unsupported(codes.join(","));
        }
        return Outcome::Fail(format!("build failed:\n{err}"));
    }
    let size = std::fs::metadata(&wasm).map(|m| m.len()).unwrap_or(0);
    let Some(wt) = wasmtime else {
        let _ = std::fs::remove_file(&wasm);
        return Outcome::Built(size);
    };
    let interp = out(Command::new(mizan).arg("run").arg(file).args(&args).current_dir(dir));
    let interp = (interp.0, interp.1, strip_warnings(&interp.2));
    let switching = if stack_switching() { "stack-switching=y" } else { "stack-switching=n" };
    let got = out(Command::new(wt).args(["run", "-W", "max-wasm-stack=33554432", "-W", switching, "--dir", "."]).arg(&wasm).args(&args).current_dir(dir));
    let _ = std::fs::remove_file(&wasm);
    if !stack_switching() && got.2.contains(NEEDS_SWITCHING) {
        return Outcome::Built(size);
    }
    if got != interp {
        return Outcome::Fail(format!(
            "differs from the interpreter\n--- interpreter (exit {})\n{}{}--- wasm (exit {})\n{}{}",
            interp.0, interp.1, interp.2, got.0, got.1, got.2
        ));
    }
    Outcome::Match(size)
}

#[test]
fn wasm_matches_interpreter() {
    let probe = std::env::temp_dir().join(format!("mizan-wasm-probe-{}.c", std::process::id()));
    std::fs::write(&probe, "int f(int x) { return x + 1; }\n").unwrap();
    // Compile and link, so a clang without the wasm32 target or without `wasm-ld` is a skip.
    let ok = Command::new("clang")
        .args(["--target=wasm32-wasi", "-ffreestanding", "-nostdlib", "-Wl,--no-entry", "-Wl,--export=f", "-o"])
        .arg(probe.with_extension("wasm"))
        .arg(&probe)
        .output()
        .is_ok_and(|o| o.status.success());
    let _ = std::fs::remove_file(&probe);
    let _ = std::fs::remove_file(probe.with_extension("wasm"));
    if !ok {
        eprintln!("note: skipping the wasm differential test: `clang --target=wasm32-wasi` or `wasm-ld` is not available");
        return;
    }
    let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok_and(|o| o.status.success()).then_some("wasmtime");
    if wasmtime.is_none() {
        eprintln!("note: no `wasmtime` on PATH: building every accepted program but not running them");
    }
    let tmp = std::env::temp_dir().join(format!("mizan-wasm-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut files = Vec::new();
    for d in ["tests/conformance", "tests/stdlib", "examples", "crates/mizan-codegen-c/tests/programs"] {
        let mut fs: Vec<PathBuf> = std::fs::read_dir(root().join(d))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "mz"))
            .collect();
        fs.sort();
        files.extend(fs);
    }
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let chunks: Vec<Vec<PathBuf>> = (0..workers).map(|w| files.iter().skip(w).step_by(workers).cloned().collect()).collect();
    let mut results: Vec<(PathBuf, Outcome)> = std::thread::scope(|s| {
        let hs: Vec<_> = chunks.iter().map(|c| s.spawn(|| c.iter().map(|p| (p.clone(), check(p, &tmp, wasmtime))).collect::<Vec<_>>())).collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&tmp);
    results.sort_by(|a, b| a.0.cmp(&b.0));
    let name = |p: &Path| p.strip_prefix(root()).unwrap_or(p).display().to_string();
    let (mut matched, mut built, mut unsupported, mut not_run, mut fails, mut sizes) = (0, 0, Vec::new(), 0, Vec::new(), Vec::new());
    for (p, o) in &results {
        match o {
            Outcome::Match(s) => {
                matched += 1;
                sizes.push(*s);
            }
            Outcome::Built(s) => {
                built += 1;
                sizes.push(*s);
            }
            Outcome::Unsupported(c) => unsupported.push(format!("{} ({c})", name(p))),
            Outcome::NotRun => not_run += 1,
            Outcome::Fail(m) => fails.push(format!("{}: {m}", name(p))),
        }
    }
    sizes.sort();
    let median = sizes.get(sizes.len() / 2).copied().unwrap_or(0);
    eprintln!(
        "wasm32-wasi: {matched} programs built and matched the interpreter, {built} built but not run, {} rejected, {not_run} not runnable (compile-error or `mizan test` cases); module sizes {}..{} bytes, median {median}",
        unsupported.len(),
        sizes.first().copied().unwrap_or(0),
        sizes.last().copied().unwrap_or(0)
    );
    for u in &unsupported {
        eprintln!("  rejected: {u}");
    }
    assert!(fails.is_empty(), "{} program(s) failed:\n{}", fails.len(), fails.join("\n"));
    // `dyn Trait` (docs/dyn.md) is supported here: no `dyn` program may be rejected.
    assert!(!unsupported.iter().any(|u| u.contains("_dyn_")), "dyn programs rejected: {unsupported:?}");
    assert!(matched + built >= 100, "only {} programs built", matched + built);
}

/// `stderr` without the rendered warnings (`warning[W...]` and its location, snippet and notes).
fn strip_warnings(stderr: &str) -> String {
    let mut out = String::new();
    let mut in_warning = false;
    for l in stderr.lines() {
        if l.starts_with("warning[") {
            in_warning = true;
            continue;
        }
        let t = l.trim_start();
        let part = t.starts_with("--> ") || t.starts_with('|') || t.starts_with("= ") || t.split_once(" |").is_some_and(|(n, _)| n.chars().all(|c| c.is_ascii_digit()));
        if in_warning && part {
            continue;
        }
        in_warning = false;
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// The deadline of a scope ends waits of a minute at once (docs/parallel.md).
#[test]
fn a_deadline_ends_waits() {
    if !stack_switching() {
        eprintln!("no wasmtime with stack switching: skipped");
        return;
    }
    let dir = root().join("tests/conformance");
    let exe = std::env::temp_dir().join(format!("mizan-wasm-deadline-{}.wasm", std::process::id()));
    let (code, _, err) = out(Command::new(env!("CARGO_BIN_EXE_mizan")).args(["build", "--target", "wasm32-wasi", "402_deadline_order.mz", "-o"]).arg(&exe).current_dir(&dir));
    assert_eq!(code, 0, "{err}");
    let start = std::time::Instant::now();
    let (_, so, err) = out(Command::new("wasmtime").args(["run", "-W", "stack-switching=y"]).arg(&exe));
    assert!(start.elapsed().as_secs() < 20, "took {:?}", start.elapsed());
    assert!(so.starts_with("dropped: body\n") && err.contains("scope deadline of 200ms exceeded"), "{so}{err}");
    let _ = std::fs::remove_file(&exe);
}

/// Constructs the wasm target cannot run are rejected with coded diagnostics, and the target
/// flag is validated. A module with tasks needs stack switching, and only such a module does.
#[test]
fn wasm_rejections_are_coded() {
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let dir = root().join("crates/mizan-codegen-c/tests/programs");
    let tmp = std::env::temp_dir().join(format!("mizan-wasm-rej-{}.wasm", std::process::id()));
    let ex = root().join("examples");
    let (code, _, err) = out(Command::new(mizan).args(["build", "--target", "wasm32-wasi", "http_hello.mz", "-o"]).arg(&tmp).current_dir(&ex));
    assert_eq!(code, 1);
    assert!(err.contains("error[M1205]") && err.contains("docs/wasm.md"), "{err}");
    assert!(!tmp.exists());
    let (code, _, err) = out(Command::new(mizan).args(["build", "--target", "riscv", "values.mz"]).current_dir(&dir));
    assert_eq!(code, 1);
    assert!(err.contains("unknown target `riscv`"), "{err}");
    let (code, _, err) = out(Command::new(mizan).args(["build", "--target", "wasm32-wasi", "--lib", "values.mz"]).current_dir(&dir));
    assert_eq!(code, 1);
    assert!(err.contains("--lib"), "{err}");
    if Command::new("wasmtime").arg("--version").output().is_ok_and(|o| o.status.success()) {
        let (code, _, err) = out(Command::new(mizan).args(["build", "--target", "wasm32-wasi", "concurrency.mz", "-o"]).arg(&tmp).current_dir(&dir));
        assert_eq!(code, 0, "{err}");
        let (code, _, err) = out(Command::new("wasmtime").arg("run").arg(&tmp));
        assert_ne!(code, 0, "a module with tasks ran without stack switching");
        assert!(err.contains("stack") || err.contains("switch") || err.contains("cont"), "{err}");
        if stack_switching() {
            let (code, _, err) = out(Command::new("wasmtime").args(["run", "-W", "stack-switching=y"]).arg(&tmp));
            assert_eq!(code, 0, "{err}");
        }
        let (code, _, err) = out(Command::new(mizan).args(["build", "--target", "wasm32-wasi", "values.mz", "-o"]).arg(&tmp).current_dir(&dir));
        assert_eq!(code, 0, "{err}");
        let (code, _, err) = out(Command::new("wasmtime").arg("run").arg(&tmp));
        assert_eq!(code, 0, "a module without tasks must run without stack switching: {err}");
        let _ = std::fs::remove_file(&tmp);
    }
}
