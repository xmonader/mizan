//! Runs every project in tests/projects against its `expect.txt`:
//!   cmd: run|check|test|prove           the subcommand, given the project directory
//!   expect-output: <line>               exact stdout, one directive per line (run)
//!   expect-stdout-contains: <text>      stdout contains text
//!   expect-error: M0xxx                 `mizan check --format json` reports exactly these codes
//!   expect-stderr: <text>               stderr contains text
//!   expect-exit: <n>                    exit code (default 0, or 1 with expect-error)
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn mizan(args: &[&str], dir: &Path) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).env("MIZAN_ENGINE", "interp").args(args).current_dir(dir).output().expect("run mizan");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn check_project(dir: &Path) -> Result<(), String> {
    let spec = std::fs::read_to_string(dir.join("expect.txt")).map_err(|e| format!("no expect.txt: {e}"))?;
    let (mut cmd, mut out, mut contains, mut errors, mut stderr, mut exit) = (String::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), None);
    for l in spec.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.strip_prefix(' ').unwrap_or(v).to_string();
        match k {
            "cmd" => cmd = v,
            "expect-output" => out.push(v),
            "expect-stdout-contains" => contains.push(v),
            "expect-error" => errors.push(v),
            "expect-stderr" => stderr.push(v),
            "expect-exit" => exit = Some(v.parse::<i32>().unwrap()),
            _ => return Err(format!("unknown directive `{k}`")),
        }
    }
    let target = dir.to_str().unwrap();
    let here = root();
    if !errors.is_empty() {
        let (code, so, _) = mizan(&["check", target, "--format", "json"], &here);
        let mut got: Vec<String> = so.lines().filter_map(|l| l.split("\"code\":\"").nth(1).map(|r| r[..5].to_string())).collect();
        got.sort();
        errors.sort();
        if code != 1 || got != errors {
            return Err(format!("expected errors {errors:?}, got {got:?} (exit {code})\n{so}"));
        }
    }
    let args: Vec<&str> = if cmd == "prove" { vec!["prove", target, "--no-cache"] } else { vec![cmd.as_str(), target] };
    let (code, so, se) = mizan(&args, &here);
    let want_exit = exit.unwrap_or(if errors.is_empty() { 0 } else { 1 });
    if code != want_exit {
        return Err(format!("exit {code}, expected {want_exit}\nstdout:\n{so}\nstderr:\n{se}"));
    }
    if !out.is_empty() {
        let want = out.join("\n") + "\n";
        if so != want {
            return Err(format!("stdout mismatch\nexpected:\n{want}got:\n{so}"));
        }
    }
    for c in &contains {
        if !so.contains(c.as_str()) {
            return Err(format!("stdout lacks `{c}`:\n{so}"));
        }
    }
    for c in &stderr {
        if !se.contains(c.as_str()) {
            return Err(format!("stderr lacks `{c}`:\n{se}"));
        }
    }
    Ok(())
}

#[test]
fn projects() {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root().join("tests/projects")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    assert!(dirs.len() >= 6);
    let needs_solver = Command::new("z3").arg("--version").output().is_ok() || std::env::var("MIZAN_Z3").is_ok();
    let mut failures = Vec::new();
    for d in &dirs {
        let spec = std::fs::read_to_string(d.join("expect.txt")).unwrap_or_default();
        if spec.contains("cmd: prove") && !needs_solver {
            eprintln!("skipping {} (no SMT solver)", d.display());
            continue;
        }
        if let Err(e) = check_project(d) {
            failures.push(format!("{}: {e}", d.display()));
        }
    }
    assert!(failures.is_empty(), "{} project(s) failed:\n{}", failures.len(), failures.join("\n\n"));
}

#[test]
fn new_scaffolds_a_runnable_project() {
    let base = std::env::temp_dir().join(format!("mizan-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let (code, so, se) = mizan(&["new", "hello_app"], &base);
    assert_eq!(code, 0, "{so}{se}");
    let manifest = std::fs::read_to_string(base.join("hello_app/mizan.toml")).unwrap();
    assert!(manifest.contains("name = \"hello_app\"") && manifest.contains("version = \"0.1.0\""), "{manifest}");
    let (code, so, se) = mizan(&["run", "hello_app"], &base);
    assert_eq!((code, so.as_str()), (0, "hello from hello_app\n"), "{se}");
    let (code, _, _) = mizan(&["new", "hello_app"], &base);
    assert_eq!(code, 1, "refuses to overwrite");
    let _ = std::fs::remove_dir_all(&base);
}
