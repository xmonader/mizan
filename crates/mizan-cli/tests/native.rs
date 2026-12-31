//! Differential test of the native backend: every conformance program and example that
//! `mizan build` accepts must behave exactly like `mizan run` (same stdout, same stderr, same
//! exit status), as a development build and as a `--release` build. Programs the backend rejects must be rejected with an `M1000`-range
//! diagnostic, never miscompiled. Skipped (with a note) when no C compiler is installed.
#[path = "support/tmp.rs"]
mod tmp;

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
    for mode in [None, Some("--release")] {
        let exe = tmp.join(format!("{}{}", path.file_stem().unwrap().to_str().unwrap(), mode.unwrap_or("")));
        let (code, _, err) = out(Command::new(mizan).arg("build").arg(file).args(mode).arg("-o").arg(&exe).current_dir(dir));
        let mode = mode.unwrap_or("development build");
        if code != 0 {
            if err.contains("error[M10") {
                let mut codes: Vec<String> = err.lines().filter_map(|l| l.strip_prefix("error[").map(|r| r[..5].to_string())).collect();
                codes.dedup();
                return Outcome::Unsupported(codes.join(","));
            }
            return Outcome::Fail(format!("{mode}: build failed:\n{err}"));
        }
        // the deterministic schedule runs tasks in the interpreter's order (docs/parallel.md)
        let native = out(Command::new(&exe).args(&args).current_dir(dir).env("MIZAN_SCHEDULE", "deterministic"));
        let _ = std::fs::remove_file(&exe);
        if native != interp {
            return Outcome::Fail(format!(
                "differs from the interpreter ({mode})\n--- interpreter (exit {})\n{}{}--- native (exit {})\n{}{}",
                interp.0, interp.1, interp.2, native.0, native.1, native.2
            ));
        }
    }
    Outcome::Match
}

#[test]
fn native_matches_interpreter() {
    if cfg!(windows) {
        eprintln!("note: skipping the native differential test on Windows; `windows_native_builds` covers it (docs/platforms.md)");
        return;
    }
    let cc = std::env::var("CC").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "cc".into());
    if Command::new(&cc).arg("--version").output().is_err() {
        eprintln!("note: skipping the native differential test: no C compiler `{cc}`");
        return;
    }
    let tmp = tmp::dir("native");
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
        "native backend: {matched} programs compiled and matched the interpreter, {} rejected as unsupported, {not_run} not runnable programs (compile-error or `mizan test` cases)",
        unsupported.len()
    );
    for u in &unsupported {
        eprintln!("  unsupported: {u}");
    }
    assert!(fails.is_empty(), "{} program(s) differ:\n{}", fails.len(), fails.join("\n"));
    // `dyn Trait` (docs/dyn.md) is supported here: no `dyn` program may be rejected.
    assert!(!unsupported.iter().any(|u| u.contains("_dyn_")), "dyn programs rejected: {unsupported:?}");
    assert!(matched >= 40, "only {matched} programs matched");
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

/// On Windows the C backend has tasks, networking and OS capabilities but no Unix sockets
/// (docs/platforms.md): a program without them builds and behaves as under `mizan run`, one that
/// needs them is refused with one diagnostic when it is built.
#[test]
fn windows_native_builds() {
    if !cfg!(windows) || Command::new("cc").arg("--version").output().is_err() {
        eprintln!("note: skipping the Windows native test: not Windows, or no C compiler `cc`");
        return;
    }
    let tmp = tmp::dir("native-windows");
    let programs = [
        "tests/conformance/01_hello.mz",
        "tests/conformance/02_bindings.mz",
        "examples/invoice.mz",
        "tests/conformance/123_par_map_panic.mz",
        "tests/conformance/187_resource_tasks.mz",
        "crates/mizan-codegen-c/tests/programs/concurrency.mz",
        "crates/mizan-codegen-c/tests/programs/enum_values.mz",
        "tests/stdlib/100_net_tcp_tasks.mz",
        "tests/stdlib/91_tls_loopback.mz",
        "tests/stdlib/92_https_loopback.mz",
        "tests/stdlib/503_tasks_sleep_yield.mz",
        "tests/stdlib/395_file_fake.mz",
        "tests/stdlib/511_own_temp_dir.mz",
        "tests/stdlib/502_signals_fake.mz",
        "tests/stdlib/551_process_fake.mz",
        "tests/stdlib/40_fs_fake.mz",
        "tests/stdlib/41_fs_under_fake.mz",
        "tests/stdlib/113_os_tasks.mz",
        "tests/stdlib/338_fs_fake_utf8.mz",
        "tests/stdlib/563_file_lines.mz",
        "tests/stdlib/368_glob_walk_fake.mz",
        "tests/stdlib/107_os_under_dotdot_panic.mz",
        "tests/stdlib/393_timezone_load.mz",
        "tests/stdlib/561_watch.mz",
    ];
    // All of them run before the test fails: a run on Windows is far away for most who work on this.
    let mut failed = Vec::new();
    for name in programs {
        match check(&root().join(name), &tmp) {
            Outcome::Match => {}
            Outcome::Fail(m) => failed.push(format!("{name}: {m}")),
            Outcome::Unsupported(c) => failed.push(format!("{name}: rejected ({c})")),
            Outcome::NotRun => failed.push(format!("{name}: not run")),
        }
    }
    assert!(failed.is_empty(), "{} program(s) failed:\n{}", failed.len(), failed.join("\n"));
    let refused = [
        ("unix", "module unix\n\nimport std.path.{Path}\n\nfn main(sys: System) -> Unit {\n  sys.out.print_line(\"${sys.net.listen_unix(Path.from(\"s.sock\")).is_ok()}\")\n}\n"),
    ];
    for (name, src) in refused {
        let file = tmp.join(format!("{name}.mz"));
        std::fs::write(&file, src).unwrap();
        let (code, _, err) = out(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&file).arg("-o").arg(tmp.join(name)));
        assert_eq!((code, err.matches("error[M1004]").count()), (1, 1), "{name}: {err}");
    }
}
