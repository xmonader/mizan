//! Differential test of the native backend: every conformance program and example that
//! `mizan build` accepts must behave exactly like `mizan run` (same stdout, same stderr, same
//! exit status), as a development build and as a `--release` build. Programs the backend rejects must be rejected with an `M1000`-range
//! diagnostic, never miscompiled. Skipped (with a note) when no C compiler is installed.
//! On Windows the release build is made of every fifth program only, to keep the CI job short.
#[path = "support/tmp.rs"]
mod tmp;

#[path = "support/only.rs"]
mod only;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The longest a command may take: a program that hangs is one failure in the list, not a
/// suite that never ends.
const LIMIT: Duration = Duration::from_secs(300);

fn out(c: &mut Command) -> (i32, String, String) {
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("run command");
    let text = |mut from: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = from.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let stdout = text(Box::new(child.stdout.take().expect("piped")));
    let stderr = text(Box::new(child.stderr.take().expect("piped")));
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().expect("wait") {
            break s;
        }
        if start.elapsed() > LIMIT {
            // A program that it started may still hold its pipes, so they are not waited for.
            let _ = child.kill();
            let _ = child.wait();
            return (-1, String::new(), format!("still running after {LIMIT:?}\n"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (stdout, stderr) = (stdout.join().expect("read"), stderr.join().expect("read"));
    (status.code().unwrap_or(-1), stdout, stderr)
}

enum Outcome {
    Match,
    Unsupported(String),
    NotRun,
    Fail(String),
}

fn check(path: &Path, tmp: &Path, release: bool) -> Outcome {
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
    let modes: &[Option<&str>] = if release { &[None, Some("--release")] } else { &[None] };
    for &mode in modes {
        // the folder tells apart two programs of one name, which may be built at once
        let folder = dir.file_name().unwrap().to_str().unwrap();
        let exe = tmp.join(format!("{folder}-{}{}{}", path.file_stem().unwrap().to_str().unwrap(), mode.unwrap_or(""), std::env::consts::EXE_SUFFIX));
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
    let numbered: Vec<(usize, PathBuf)> = files.into_iter().enumerate().collect();
    let chunks: Vec<Vec<(usize, PathBuf)>> = (0..workers).map(|w| numbered.iter().skip(w).step_by(workers).cloned().collect()).collect();
    let mut results: Vec<(PathBuf, Outcome)> = std::thread::scope(|s| {
        let tmp = &tmp;
        let hs: Vec<_> = chunks.iter().map(|c| s.spawn(move || c.iter().map(|(i, p)| (p.clone(), check(p, tmp, cfg!(unix) || i % 5 == 0))).collect::<Vec<_>>())).collect();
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

/// What a Windows executable cannot do is refused with one diagnostic when it is built
/// (docs/platforms.md).
#[test]
fn windows_refuses_unix_sockets() {
    if !cfg!(windows) {
        return;
    }
    let tmp = tmp::dir("native-windows");
    let src = "module unix\n\nimport std.path.{Path}\n\nfn main(sys: System) -> Unit {\n  sys.out.print_line(\"${sys.net.listen_unix(Path.from(\"s.sock\")).is_ok()}\")\n}\n";
    let file = tmp.join("unix.mz");
    std::fs::write(&file, src).unwrap();
    let (code, _, err) = out(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&file).arg("-o").arg(tmp.join("unix.exe")));
    assert_eq!((code, err.matches("error[M1004]").count()), (1, 1), "{err}");
}
