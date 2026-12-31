//! The packages in `pkg/` and the projects in `examples/`, on a copy of both trees:
//!
//! - every `pkg/*/tests` project is locked, built with the C and the LLVM backend, and run;
//! - `mizan test` runs for every package and example project;
//! - every other project under them is built with the C backend.
//!
//! A program fails when it exits with a non-zero status or reports a failed check. Two programs
//! fail on purpose inside a passing run, and their failures are checked exactly (see `run_program`).
//!
//! On Windows the C backend alone builds them (LLVM's refuses), and the projects that need a C
//! library (`pkg/magic`, `pkg/sqlite`, `pkg/zlib`) or whose `mizan.toml` says `# only: unix` are
//! left out.
//!
//! It needs a release build of `mizan` (the interpreter runs the example tests about ten times
//! slower without optimisation), so it is ignored in a debug build:
//! `cargo test --release -p mizan-cli --test pkgs -- --nocapture`.
//! `MIZAN_PKGS_JOBS` sets the number of jobs (default 4).

#[path = "support/tmp.rs"]
mod tmp;

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MIZAN: &str = env!("CARGO_BIN_EXE_mizan");
const TIMEOUT: Duration = Duration::from_secs(600);

struct Done {
    code: i32,
    out: String,
    err: String,
}

/// Run `cmd` in `dir` with a time limit, with its output in files under `logs`.
fn exec(mut cmd: Command, dir: &Path, logs: &Path, name: &str) -> Result<Done, String> {
    let (out, err) = (logs.join(format!("{name}.out")), logs.join(format!("{name}.err")));
    let file = |p: &Path| std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut child = cmd.current_dir(dir).stdin(Stdio::null()).stdout(file(&out)?).stderr(file(&err)?).spawn().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if start.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name}: still running after {TIMEOUT:?}"));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let read = |p: &Path| String::from_utf8_lossy(&std::fs::read(p).unwrap_or_default()).into_owned();
    Ok(Done { code: status.code().unwrap_or(-1), out: read(&out), err: read(&err) })
}

fn mizan(args: &[&str]) -> Command {
    let mut c = Command::new(MIZAN);
    c.args(args);
    c
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

fn report(what: &str, d: &Done) -> String {
    format!("{what}: exit status {}\n--- stdout ---\n{}\n--- stderr ---\n{}", d.code, tail(&d.out), tail(&d.err))
}

/// A line that says a check failed: `FAIL ...`, or a count like `2 failed`.
fn failed_line(out: &str) -> Option<&str> {
    out.lines().find(|l| {
        let words: Vec<&str> = l.split_whitespace().collect();
        l.starts_with("FAIL") || words.windows(2).any(|w| w[1].starts_with("failed") && w[0].parse::<u64>().is_ok_and(|n| n > 0))
    })
}

fn must_succeed(what: &str, cmd: Command, dir: &Path, logs: &Path, name: &str) -> Result<Done, String> {
    let d = exec(cmd, dir, logs, name)?;
    if d.code != 0 {
        return Err(report(what, &d));
    }
    Ok(d)
}

/// Run a built test program of the project `rel` and judge its output.
fn run_program(rel: &str, exe: &Path, dir: &Path, logs: &Path, name: &str) -> Result<(), String> {
    let d = must_succeed(&format!("{rel} ({name})"), Command::new(exe), dir, logs, name)?;
    let mut checked = d.out.as_str();
    match rel {
        // After its own checks, this program shows what the library reports for planted bugs.
        "pkg/testing/tests" => {
            let Some((own, planted)) = d.out.split_once("--- planted bugs ---") else { return Err(report(&format!("{rel}: no planted bugs section"), &d)) };
            if !planted.contains("\n3 passed, 6 failed\n") || !planted.contains("(exit status would be 1)") {
                return Err(report(&format!("{rel}: the planted bugs were not reported as expected"), &d));
            }
            checked = own;
        }
        // A handler panics on purpose; the server contains it and the panic is printed.
        "pkg/web/tests" if !d.err.contains("index 3 is out of bounds") => {
            return Err(report(&format!("{rel}: the planted panic of a handler was not reported"), &d));
        }
        _ => {}
    }
    match failed_line(checked) {
        Some(l) => Err(report(&format!("{rel} ({name}) reports `{l}`"), &d)),
        None => Ok(()),
    }
}

#[derive(Debug)]
enum Job {
    /// Build with both backends and run.
    Tests(String),
    /// `mizan test`.
    MizanTest(String),
    /// Build with the C backend.
    Build(String),
}

fn run_job(job: &Job, root: &Path) -> Result<(), String> {
    let (Job::Tests(rel) | Job::MizanTest(rel) | Job::Build(rel)) = job;
    let dir = root.join(rel);
    let tag = match job {
        Job::Tests(_) => "tests",
        Job::MizanTest(_) => "test",
        Job::Build(_) => "build",
    };
    let logs = root.join("logs").join(format!("{}-{tag}", rel.replace('/', "-")));
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    must_succeed(&format!("{rel}: mizan pkg lock"), mizan(&["pkg", "lock", "."]), &dir, &logs, "lock")?;
    match job {
        Job::MizanTest(_) => {
            let d = must_succeed(&format!("{rel}: mizan test"), mizan(&["test", "."]), &dir, &logs, "test")?;
            if let Some(l) = failed_line(&d.out) {
                return Err(report(&format!("{rel}: mizan test reports `{l}`"), &d));
            }
        }
        Job::Build(_) | Job::Tests(_) => {
            let backends: &[&str] = if matches!(job, Job::Tests(_)) && !cfg!(windows) { &["c", "llvm"] } else { &["c"] };
            for &backend in backends {
                // The binary goes into the fresh log directory, so a failed build leaves nothing to run.
                let exe = logs.join(format!("{backend}.exe"));
                let mut args = vec!["build", "--backend", backend, ".", "-o", exe.to_str().ok_or("path is not UTF-8")?];
                // LLVM's optimiser takes about two minutes on this program (its width tables).
                if backend == "llvm" && rel == "pkg/terminal/tests" {
                    args.push("-O0");
                }
                let d = exec(mizan(&args), &dir, &logs, &format!("build-{backend}"))?;
                if d.code != 0 {
                    let missing = d.err.contains("cannot find -lmagic") || d.err.contains("library 'magic' not found") || d.err.contains("library not found for -lmagic");
                    if rel.starts_with("pkg/magic") && missing {
                        eprintln!("skipped {rel} ({backend}): libmagic is not installed (no libmagic.so to link)");
                        continue;
                    }
                    let missing = d.err.contains("cannot find -lsqlite3") || d.err.contains("unable to find library -lsqlite3") || d.err.contains("library 'sqlite3' not found") || d.err.contains("library not found for -lsqlite3");
                    if rel.starts_with("pkg/sqlite") && missing {
                        eprintln!("skipped {rel} ({backend}): libsqlite3 is not installed (nothing to link)");
                        continue;
                    }
                    // The build checks `pkg/zlib` against the header, so it needs that too.
                    let missing = d.err.contains("cannot find -lz") || d.err.contains("unable to find library -lz") || d.err.contains("zlib.h");
                    if rel.starts_with("pkg/zlib") && missing {
                        eprintln!("skipped {rel} ({backend}): zlib and its header are not installed");
                        continue;
                    }
                    return Err(report(&format!("{rel}: {backend} build"), &d));
                }
                if matches!(job, Job::Tests(_)) {
                    run_program(rel, &exe, &dir, &logs, backend)?;
                }
            }
        }
    }
    Ok(())
}

/// Copy a source tree without what builds leave behind.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let name = e.file_name();
        if ["target", "build", ".mizan-cache"].iter().any(|s| name == *s) {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        if src.is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// The directories with a `mizan.toml` under `root/rel`, as paths relative to `root`.
fn projects(root: &Path, rel: &str, found: &mut Vec<String>) {
    let dir = root.join(rel);
    if dir.join("mizan.toml").is_file() {
        found.push(rel.to_string());
    }
    let mut subs: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap()).filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect();
    subs.sort();
    for s in subs {
        projects(root, &format!("{rel}/{s}"), found);
    }
}

/// A project that needs a C library, which a Windows machine does not come with, or Unix.
fn left_out_on_windows(root: &Path, rel: &str) -> bool {
    let manifest = std::fs::read_to_string(root.join(rel).join("mizan.toml")).unwrap_or_default();
    ["pkg/magic", "pkg/sqlite", "pkg/zlib"].iter().any(|c| rel == *c || rel.starts_with(&format!("{c}/"))) || manifest.lines().any(|l| l.trim() == "# only: unix")
}

fn jobs(root: &Path) -> Vec<Job> {
    let mut found = Vec::new();
    projects(root, "pkg", &mut found);
    projects(root, "examples", &mut found);
    let (mut tests, mut unit, mut builds) = (Vec::new(), Vec::new(), Vec::new());
    for p in found {
        if cfg!(windows) && left_out_on_windows(root, &p) {
            eprintln!("note: {p}: not run on Windows");
            continue;
        }
        let parts: Vec<&str> = p.split('/').collect();
        match parts.as_slice() {
            ["pkg", _] | ["examples", _] => unit.push(Job::MizanTest(p)),
            ["pkg", _, "tests"] | ["pkg", _, "tests", "integration"] => tests.push(Job::Tests(p)),
            _ => builds.push(Job::Build(p)),
        }
    }
    // The example tests take longest, so they start first.
    unit.sort_by_key(|j| !matches!(j, Job::MizanTest(p) if p.starts_with("examples/")));
    unit.into_iter().chain(tests).chain(builds).collect()
}

#[test]
#[cfg_attr(debug_assertions, ignore = "needs a release build: cargo test --release -p mizan-cli --test pkgs")]
fn packages_and_examples() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = tmp::dir_in(Path::new(env!("CARGO_TARGET_TMPDIR")), "pkgs");
    let _ = std::fs::remove_dir_all(&root);
    copy_tree(&repo.join("pkg"), &root.join("pkg"));
    copy_tree(&repo.join("examples"), &root.join("examples"));

    let mut queue = jobs(&root);
    assert!(queue.iter().filter(|j| matches!(j, Job::Tests(_))).count() >= if cfg!(windows) { 14 } else { 17 }, "test projects are missing: {queue:?}");
    queue.reverse();
    let limit = std::env::var("MIZAN_PKGS_JOBS").ok().and_then(|s| s.parse().ok()).unwrap_or(4usize).max(1);
    let queue = Mutex::new(queue);
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..limit {
            s.spawn(|| loop {
                let Some(job) = queue.lock().unwrap().pop() else { break };
                let start = Instant::now();
                let result = run_job(&job, &root);
                eprintln!("{:>6.1}s {} {job:?}", start.elapsed().as_secs_f64(), if result.is_ok() { "ok  " } else { "FAIL" });
                if let Err(e) = result {
                    failures.lock().unwrap().push(e);
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{} failed (files in {}):\n\n{}", failures.len(), root.display(), failures.join("\n\n"));
    let _ = std::fs::remove_dir_all(&root);
}
