//! Runs every program in tests/conformance against its header expectations:
//!   // expect-output: <line>            exact stdout, one directive per line
//!   // expect-output-contains: <text>   stdout contains text
//!   // expect-error: M0xxx              `mizan check` reports exactly these codes
//!   // expect-panic: <text>             run panics with a message containing text
//!   // expect-stderr: <text>            stderr contains text
//!   // expect-exit: <n>                 exit code (default 0, or 1 for errors/panics)
//!   // args: a b c                      program arguments
//!   // only: linux | unix | windows   skipped on other systems
//!   // mode: test                       run `mizan test` instead of `mizan run`
#[path = "support/only.rs"]
mod only;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn mizan(args: &[&str], dir: &Path) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mizan"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run mizan");
    let (so, se) = (collect(child.stdout.take().unwrap()), collect(child.stderr.take().unwrap()));
    // A program that hangs is one failure, not the end of the whole run.
    let end = Instant::now() + LIMIT;
    let code = loop {
        if let Some(s) = child.try_wait().expect("wait for mizan") {
            break s.code().unwrap_or(-1);
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            let text = |r: Receiver<String>| r.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
            return (-1, text(so), format!("{}\nstopped after {LIMIT:?}\n", text(se)));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    (code, so.recv().unwrap(), se.recv().unwrap())
}

/// The slowest programs take about 20 s in a release build, and several times that without optimization.
const LIMIT: Duration = Duration::from_secs(if cfg!(debug_assertions) { 400 } else { 120 });

fn collect(mut from: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = from.read_to_end(&mut b);
        let _ = tx.send(String::from_utf8_lossy(&b).into_owned());
    });
    rx
}

fn check_file(path: &Path) -> Result<(), String> {
    let src = std::fs::read_to_string(path).unwrap();
    if !only::runs_here(&src) {
        return Ok(());
    }
    let dir = path.parent().unwrap();
    let file = path.file_name().unwrap().to_str().unwrap();
    let (mut out, mut contains, mut errors, mut panics, mut stderr) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut exit, mut args, mut test_mode) = (None, Vec::new(), false);
    for line in src.lines() {
        let Some(d) = line.strip_prefix("// ") else { continue };
        if let Some(v) = d.strip_prefix("expect-output-contains:") {
            contains.push(v.trim_start().to_string());
        } else if let Some(v) = d.strip_prefix("expect-output:") {
            out.push(v.strip_prefix(' ').unwrap_or(v).to_string());
        } else if let Some(v) = d.strip_prefix("expect-error:") {
            errors.push(v.trim().to_string());
        } else if let Some(v) = d.strip_prefix("expect-panic:") {
            panics.push(v.trim().to_string());
        } else if let Some(v) = d.strip_prefix("expect-stderr:") {
            stderr.push(v.trim().to_string());
        } else if let Some(v) = d.strip_prefix("expect-exit:") {
            exit = Some(v.trim().parse::<i32>().unwrap());
        } else if let Some(v) = d.strip_prefix("args:") {
            args = v.split_whitespace().map(String::from).collect();
        } else if d.trim() == "mode: test" {
            test_mode = true;
        }
    }
    if !errors.is_empty() {
        let (code, so, se) = mizan(&["check", file, "--format", "json"], dir);
        let mut got: Vec<String> = so
            .lines()
            .filter_map(|l| l.split("\"code\":\"").nth(1).map(|r| r[..5].to_string()))
            .collect();
        got.sort();
        errors.sort();
        if code != 1 || got != errors {
            return Err(format!("expected errors {errors:?}, got {got:?} (exit {code})\n{so}{se}"));
        }
        if !stderr.is_empty() {
            let (_, _, text) = mizan(&["check", file], dir);
            if let Some(w) = stderr.iter().find(|w| !text.contains(w.as_str())) {
                return Err(format!("the errors do not contain {w:?}\n{text}"));
            }
        }
        return Ok(());
    }
    let mut cmd: Vec<&str> = vec![if test_mode { "test" } else { "run" }, file];
    cmd.extend(args.iter().map(|s| s.as_str()));
    let (code, so, se) = mizan(&cmd, dir);
    let want_exit = exit.unwrap_or(if panics.is_empty() { 0 } else { 1 });
    if code != want_exit {
        return Err(format!("exit code {code}, expected {want_exit}\nstdout:\n{so}stderr:\n{se}"));
    }
    if !out.is_empty() {
        let want = out.join("\n") + "\n";
        if so != want {
            return Err(format!("stdout mismatch\n--- expected\n{want}--- got\n{so}--- stderr\n{se}"));
        }
    }
    for c in &contains {
        if !so.contains(c.as_str()) {
            return Err(format!("stdout does not contain {c:?}\n--- got\n{so}--- stderr\n{se}"));
        }
    }
    for p in &panics {
        if !se.contains("panic: ") || !se.contains(p.as_str()) {
            return Err(format!("expected panic containing {p:?}\n--- stderr\n{se}"));
        }
    }
    for s in &stderr {
        if !se.contains(s.as_str()) {
            return Err(format!("stderr does not contain {s:?}\n--- stderr\n{se}"));
        }
    }
    Ok(())
}

#[test]
fn conformance_suite() {
    let dir = root().join("tests/conformance");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "mz")).collect();
    files.sort();
    assert!(files.len() >= 60, "conformance suite has only {} programs", files.len());
    let failures: Vec<String> = files
        .iter()
        .filter_map(|f| check_file(f).err().map(|e| format!("== {}\n{e}", f.file_name().unwrap().to_string_lossy())))
        .collect();
    assert!(failures.is_empty(), "{} of {} conformance programs failed:\n{}", failures.len(), files.len(), failures.join("\n"));
}

/// The standard library suite (tests/stdlib, docs/stdlib.md), in the same format.
#[test]
fn stdlib_suite() {
    let dir = root().join("tests/stdlib");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "mz")).collect();
    files.sort();
    assert!(files.len() >= 30, "stdlib suite has only {} programs", files.len());
    let failures: Vec<String> = files
        .iter()
        .filter_map(|f| check_file(f).err().map(|e| format!("== {}\n{e}", f.file_name().unwrap().to_string_lossy())))
        .collect();
    assert!(failures.is_empty(), "{} of {} stdlib programs failed:\n{}", failures.len(), files.len(), failures.join("\n"));
}

#[test]
fn wordfreq_example() {
    let ex = root().join("examples");
    let (code, so, se) = mizan(&["run", "wordfreq.mz", "--top", "3", "sample.txt"], &ex);
    assert_eq!(code, 0, "{se}");
    assert_eq!(so, "4\tthe\n2\tdog\n2\tfox\n");
    let (_, so, _) = mizan(&["run", "wordfreq.mz", "--top", "2", "sample.txt", "sample.txt"], &ex);
    assert_eq!(so, "8\tthe\n4\tdog\n");
    let (code, _, se) = mizan(&["run", "wordfreq.mz", "--top", "0", "sample.txt"], &ex);
    assert_eq!(code, 1);
    assert!(se.contains("Usage(message: \"--top must be 1..1000\")"), "{se}");
    let (code, _, se) = mizan(&["run", "wordfreq.mz", "missing.txt"], &ex);
    assert_eq!(code, 1);
    assert!(se.contains("Read(path: \"missing.txt\", cause: FsNotFound(path: \"missing.txt\")"), "{se}");
    let (code, _, se) = mizan(&["run", "wordfreq.mz"], &ex);
    assert_eq!(code, 1);
    assert!(se.contains("give at least one file"), "{se}");
}

#[test]
fn services_example() {
    let ex = root().join("examples");
    let run = |args: &[&str]| {
        let mut a = vec!["run", "services.mz"];
        a.extend_from_slice(args);
        mizan(&a, &ex)
    };
    let (code, so, se) = run(&["list", "services.toml"]);
    assert_eq!(code, 0, "{se}");
    assert_eq!(so, "api eu-1 x3\nworker us-2 x1\ncache eu-1 x1\n");
    let (_, so, _) = run(&["list", "services.toml", "-r", "us-2"]);
    assert_eq!(so, "worker us-2 x1\n");
    let (_, so, _) = run(&["show", "services.toml", "api"]);
    assert_eq!(so, "name: api\nport: 8080\nreplicas: 3\nenv: LOG = \"info\"\nregion: eu-1\n");
    let (_, so, _) = run(&["show", "services.toml", "cache", "--format=toml"]);
    assert_eq!(so, "name = \"cache\"\nport = 6379\nreplicas = 1\nregion = \"eu-1\"\n");
    let (code, so, _) = run(&["show", "--help"]);
    assert_eq!(code, 0);
    assert!(so.contains("Usage: services show [options] <file> <name>"), "{so}");
    let (code, _, se) = run(&["shwo"]);
    assert_eq!(code, 1);
    assert!(se.contains("unknown command `shwo`; did you mean `show`?"), "{se}");
}

#[test]
fn inventory_example() {
    let (code, so, se) = mizan(&["run", "inventory.mz"], &root().join("examples"));
    assert_eq!(code, 0, "{se}");
    assert_eq!(so, "first: Ok(()), second: Err(OutOfStock(sku: \"apple\"))\n");
}

#[test]
fn diagnostics_formats() {
    let dir = root().join("tests/conformance");
    let (code, so, _) = mizan(&["check", "08_literal_out_of_range.mz", "--format", "json"], &dir);
    assert_eq!(code, 1);
    assert_eq!(
        so.trim(),
        "{\"code\":\"M0301\",\"severity\":\"error\",\"file\":\"08_literal_out_of_range.mz\",\"line\":5,\"col\":20,\"message\":\"integer literal 101 is outside the range of `Percent` (0..=100)\",\"notes\":[]}"
    );
    let (_, _, se) = mizan(&["check", "08_literal_out_of_range.mz"], &dir);
    assert!(se.contains("error[M0301]"), "{se}");
    assert!(se.contains("5 |   let p: Percent = 101\n  |                    ^^^"), "{se}");
    let (code, so, _) = mizan(&["check", "01_hello.mz"], &dir);
    assert_eq!((code, so.trim()), (0, "01_hello.mz: ok"));
}

#[test]
fn tour_example() {
    let readme = std::fs::read_to_string(root().join("README.md")).unwrap();
    let code = readme.split("## A tour\n\n```mizan run\n").nth(1).unwrap().split("```").next().unwrap();
    let tour = std::fs::read_to_string(root().join("examples/tour.mz")).unwrap();
    assert!(tour.ends_with(code), "examples/tour.mz is out of sync with the README tour");
    let ex = root().join("examples");
    let (code, so, se) = mizan(&["run", "tour.mz"], &ex);
    assert_eq!(code, 0, "{se}");
    assert_eq!(so, "42 100 [2, 8] 3.141592653589793 6\n{\"a\": 2, \"b\": 1}\ntotal = 7\n");
    let (code, so, _) = mizan(&["test", "tour.mz"], &ex);
    assert_eq!(code, 0);
    assert!(so.ends_with("2 passed, 0 failed, 0 skipped\n"), "{so}");
}
