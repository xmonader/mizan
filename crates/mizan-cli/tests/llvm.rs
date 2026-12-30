//! Differential test of the LLVM backend: every conformance program and example that
//! `mizan build --backend llvm` accepts must behave exactly like `mizan run` (same stdout, same
//! stderr, same exit status), at `-O0` and at `-O2`. Programs the backend rejects must be
//! rejected with an `M1300`-range diagnostic, never miscompiled. Skipped (with a note) when
//! clang, opt or llvm-link is missing.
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
    Match,
    Unsupported(String),
    NotRun,
    Fail(String),
}

fn check(path: &Path, tmp: &Path) -> Outcome {
    let src = std::fs::read_to_string(path).unwrap();
    if !only::runs_here(&src) {
        return Outcome::NotRun;
    }
    let dir = path.parent().unwrap();
    let file = path.file_name().unwrap().to_str().unwrap();
    let mut args: Vec<String> = Vec::new();
    for line in src.lines() {
        let Some(d) = line.strip_prefix("// ") else { continue };
        if d.starts_with("expect-error:") {
            return Outcome::NotRun;
        }
        if d.trim() == "mode: test" {
            return Outcome::NotRun;
        }
        if let Some(v) = d.strip_prefix("args:") {
            args = v.split_whitespace().map(String::from).collect();
        }
    }
    if file == "wordfreq.mz" {
        args = ["--top", "3", "sample.txt"].map(String::from).to_vec();
    }
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let interp = out(Command::new(mizan).arg("run").arg(file).args(&args).current_dir(dir));
    // Warnings are reported when the program is checked: by `mizan run` and by `mizan build`, not by the executable.
    let interp = (interp.0, interp.1, strip_warnings(&interp.2));
    let mut res = Outcome::Match;
    for o in ["-O0", "-O2"] {
        res = build_and_run(mizan, file, dir, tmp, path, &args, o, &interp);
        if !matches!(res, Outcome::Match) {
            break;
        }
    }
    res
}

#[allow(clippy::too_many_arguments)]
fn build_and_run(mizan: &str, file: &str, dir: &Path, tmp: &Path, path: &Path, args: &[String], opt: &str, interp: &(i32, String, String)) -> Outcome {
    let exe = tmp.join(format!("{}{opt}", path.file_stem().unwrap().to_str().unwrap()));
    let (code, _, err) = out(Command::new(mizan).arg("build").arg("--backend").arg("llvm").arg(opt).arg(file).arg("-o").arg(&exe).current_dir(dir));
    if code != 0 {
        if err.contains("error[M13") {
            let mut codes: Vec<String> = err.lines().filter_map(|l| l.strip_prefix("error[").map(|r| r[..5].to_string())).collect();
            codes.dedup();
            return Outcome::Unsupported(codes.join(","));
        }
        return Outcome::Fail(format!("build failed:\n{err}"));
    }
    // the deterministic schedule runs tasks in the interpreter's order (docs/parallel.md)
    let native = out(Command::new(&exe).args(args).current_dir(dir).env("MIZAN_SCHEDULE", "deterministic"));
    let _ = std::fs::remove_file(&exe);
    if native != *interp {
        return Outcome::Fail(format!(
            "differs from the interpreter at {opt}\n--- interpreter (exit {})\n{}{}--- llvm (exit {})\n{}{}",
            interp.0, interp.1, interp.2, native.0, native.1, native.2
        ));
    }
    Outcome::Match
}

#[test]
fn llvm_matches_interpreter() {
    if !mizan_codegen_llvm::tools_available() {
        eprintln!("note: skipping the LLVM differential test: clang, opt or llvm-link is missing");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("mizan-llvm-{}", std::process::id()));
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
        let hs: Vec<_> = chunks.iter().map(|c| s.spawn(|| c.iter().map(|p| (p.clone(), check(p, &tmp))).collect::<Vec<_>>())).collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&tmp);
    results.sort_by(|a, b| a.0.cmp(&b.0));
    let name = |p: &Path| p.strip_prefix(root()).unwrap_or(p).display().to_string();
    let (mut matched, mut unsupported, mut not_run, mut fails) = (0, Vec::new(), 0, Vec::new());
    for (p, o) in &results {
        match o {
            Outcome::Match => matched += 1,
            Outcome::Unsupported(c) => unsupported.push(format!("{} ({c})", name(p))),
            Outcome::NotRun => not_run += 1,
            Outcome::Fail(m) => fails.push(format!("{}: {m}", name(p))),
        }
    }
    eprintln!(
        "llvm backend: {matched} programs compiled and matched the interpreter, {} rejected as unsupported, {not_run} not runnable programs (compile-error or `mizan test` cases)",
        unsupported.len()
    );
    for u in &unsupported {
        eprintln!("  unsupported: {u}");
    }
    assert!(fails.is_empty(), "{} program(s) differ:\n{}", fails.len(), fails.join("\n"));
    // `dyn Trait` (docs/dyn.md) is supported here: no `dyn` program may be rejected.
    assert!(!unsupported.iter().any(|u| u.contains("_dyn_")), "dyn programs rejected: {unsupported:?}");
    // Resource types (docs/resources.md) are supported here too.
    assert!(!unsupported.iter().any(|u| u.contains("_resource_")), "resource programs rejected: {unsupported:?}");
    assert!(matched >= 100, "only {matched} programs matched");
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
