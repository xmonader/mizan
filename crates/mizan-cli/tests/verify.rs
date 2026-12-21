//! Runs `mizan prove` on every program in tests/verify against its header expectations:
//!   // expect-proved: N                 exactly N obligations, all proved (exit 0)
//!   // expect-fail: M09xx               exit 1 and an `error[M09xx]` diagnostic (repeatable)
//!   // expect-counterexample: <text>    a counterexample note containing text
//!   // expect-stderr: <text>            stderr contains text
//!   // expect-run: <line>               `mizan run` prints exactly these lines
//!   // expect-run-panic: <text>         `mizan run` panics with a message containing text
//!   // args: ...                        extra arguments for `mizan prove`
//! Skipped, with a note, when no SMT solver is installed.
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn mizan(args: &[&str], dir: &Path, env: &[(&str, &str)]) -> (i32, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mizan"));
    c.args(args).current_dir(dir);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().expect("run mizan");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn solver_available() -> bool {
    let probe = root().join("tests/verify/01_clamp.mz");
    let (_, _, err) = mizan(&["prove", probe.to_str().unwrap(), "--no-cache"], &root(), &[]);
    !err.contains("M0900")
}

fn check_file(path: &Path) -> Result<(), String> {
    let src = std::fs::read_to_string(path).unwrap();
    let dir = path.parent().unwrap();
    let file = path.file_name().unwrap().to_str().unwrap();
    let (mut proved, mut fails, mut cex, mut stderr, mut run, mut panic, mut extra) = (None, vec![], vec![], vec![], vec![], vec![], vec![]);
    for line in src.lines() {
        let Some(d) = line.strip_prefix("// ") else { continue };
        let val = |p: &str| d.strip_prefix(p).map(|v| v.strip_prefix(' ').unwrap_or(v).to_string());
        if let Some(v) = val("expect-proved:") {
            proved = Some(v.trim().parse::<usize>().unwrap());
        } else if let Some(v) = val("expect-fail:") {
            fails.push(v.trim().to_string());
        } else if let Some(v) = val("expect-counterexample:") {
            cex.push(v);
        } else if let Some(v) = val("expect-stderr:") {
            stderr.push(v);
        } else if let Some(v) = val("expect-run-panic:") {
            panic.push(v);
        } else if let Some(v) = val("expect-run:") {
            run.push(v);
        } else if let Some(v) = val("args:") {
            extra.extend(v.split_whitespace().map(String::from));
        }
    }
    if proved.is_none() && fails.is_empty() {
        return Err("no expect-proved or expect-fail header".into());
    }
    let mut args = vec!["prove", file, "--no-cache"];
    args.extend(extra.iter().map(String::as_str));
    let (code, out, err) = mizan(&args, dir, &[]);
    if let Some(n) = proved {
        let want = format!("{n} obligations, {n} proved, 0 cached, 0 failed, 0 unknown");
        if code != 0 || !out.contains(&want) {
            return Err(format!("expected `{want}`, exit {code}\nstdout: {out}\nstderr: {err}"));
        }
    }
    if !fails.is_empty() && code != 1 {
        return Err(format!("expected exit 1, got {code}\nstdout: {out}\nstderr: {err}"));
    }
    for f in &fails {
        if !err.contains(&format!("error[{f}]")) {
            return Err(format!("expected error[{f}]\nstderr: {err}"));
        }
    }
    for c in &cex {
        if !err.lines().any(|l| l.contains("counterexample:") && l.contains(c.as_str())) {
            return Err(format!("expected a counterexample containing `{c}`\nstderr: {err}"));
        }
    }
    for s in &stderr {
        if !err.contains(s.as_str()) {
            return Err(format!("expected stderr to contain `{s}`\nstderr: {err}"));
        }
    }
    if !run.is_empty() || !panic.is_empty() {
        let (rc, rout, rerr) = mizan(&["run", file], dir, &[]);
        let got: Vec<&str> = rout.lines().collect();
        if got != run.iter().map(String::as_str).collect::<Vec<_>>() {
            return Err(format!("mizan run printed {got:?}, expected {run:?}\nstderr: {rerr}"));
        }
        for p in &panic {
            if rc != 1 || !rerr.contains(p.as_str()) {
                return Err(format!("expected run to panic with `{p}`, exit {rc}\nstderr: {rerr}"));
            }
        }
        if panic.is_empty() && rc != 0 {
            return Err(format!("mizan run failed with exit {rc}\nstderr: {rerr}"));
        }
    }
    Ok(())
}

#[test]
fn verify_suite() {
    if !solver_available() {
        eprintln!("note: no SMT solver (z3 or cvc5) found; skipping tests/verify");
        return;
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("tests/verify")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "mz")).collect();
    files.sort();
    assert!(files.len() >= 35, "expected at least 35 verification programs, found {}", files.len());
    let failures: Vec<String> = files.iter().filter_map(|f| check_file(f).err().map(|e| format!("{}: {e}", f.display()))).collect();
    assert!(failures.is_empty(), "{} of {} failed:\n{}", failures.len(), files.len(), failures.join("\n\n"));
}

#[test]
fn bank_example_proves_and_runs() {
    if !solver_available() {
        eprintln!("note: no SMT solver found; skipping");
        return;
    }
    let ex = root().join("examples");
    let (code, out, err) = mizan(&["prove", "proved_bank.mz", "--no-cache"], &ex, &[]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("0 failed, 0 unknown") && !out.contains(" 0 obligations"), "{out}");
    let (code, out, err) = mizan(&["run", "proved_bank.mz"], &ex, &[]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("moved: true, alice: -2500, bob: 12500"), "{out}");
}

#[test]
fn proof_cache_is_reused() {
    if !solver_available() {
        eprintln!("note: no SMT solver found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("mizan-cache-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root().join("tests/verify/07_gcd.mz"), dir.join("gcd.mz")).unwrap();
    let (c1, o1, e1) = mizan(&["prove", "gcd.mz"], &dir, &[]);
    assert_eq!(c1, 0, "{o1}{e1}");
    assert!(o1.contains(" 0 cached"), "{o1}");
    let (c2, o2, _) = mizan(&["prove", "gcd.mz"], &dir, &[]);
    assert_eq!(c2, 0);
    let n: usize = o2.split(": ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!(o2.contains(&format!("0 proved, {n} cached")), "{o2}");
    assert!(dir.join(".mizan-cache/proofs").read_dir().unwrap().count() >= n);
    let (_, o3, _) = mizan(&["prove", "gcd.mz", "--no-cache"], &dir, &[]);
    assert!(o3.contains(" 0 cached"), "{o3}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_solver_is_m0900() {
    let f = root().join("tests/verify/01_clamp.mz");
    let (code, _, err) = mizan(&["prove", f.to_str().unwrap(), "--no-cache"], &root(), &[("MIZAN_Z3", "/nonexistent/z3")]);
    assert_eq!(code, 1);
    assert!(err.contains("error[M0900]"), "{err}");
}

#[test]
fn json_output() {
    if !solver_available() {
        return;
    }
    let f = root().join("tests/verify/23_div_zero.mz");
    let (code, out, _) = mizan(&["prove", f.to_str().unwrap(), "--no-cache", "--format", "json"], &root(), &[]);
    assert_eq!(code, 1);
    assert!(out.contains("\"obligation\":\"division-by-zero\",") && out.contains("\"status\":\"failed\""), "{out}");
    assert!(out.contains("\"code\":\"M0902\"") && out.contains("\"summary\":{\"obligations\":2,"), "{out}");
}

#[test]
fn check_is_unaffected_by_levels() {
    // Implicit narrowing is accepted only in verified code; checked code still needs `.check`.
    let f = root().join("tests/verify/10_percent_narrowing.mz");
    let (code, out, _) = mizan(&["check", f.to_str().unwrap()], &root(), &[]);
    assert_eq!(code, 0, "{out}");
    let dir = std::env::temp_dir();
    let p = dir.join(format!("mizan-narrow-{}.mz", std::process::id()));
    std::fs::write(&p, "type Percent = Int range 0..=100\nfn f(x: Int) -> Percent {\n  if x >= 0 and x <= 100 { x } else { 0 }\n}\n").unwrap();
    let (code, _, err) = mizan(&["check", p.to_str().unwrap()], &dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("error[M0302]"), "{err}");
    let _ = std::fs::remove_file(&p);
}

/// `--trust-proofs` drops the `ensures` checks of functions that `mizan prove` has proved (all
/// queries in the proof cache of the current directory), and nothing before they are proved.
#[test]
fn trust_proofs_uses_the_proof_cache() {
    let dir = std::env::temp_dir().join(format!("mizan-trust-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root().join("tests/verify/42_runtime_erasure.mz"), dir.join("e.mz")).unwrap();
    let (code, out, err) = mizan(&["run", "e.mz", "--trust-proofs"], &dir, &[]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "3 5\n8\n");
    assert!(err.contains("dropped for 0 proved"), "{err}");
    let (code, _, err) = mizan(&["prove", "e.mz"], &dir, &[]);
    if err.contains("M0900") {
        eprintln!("note: no SMT solver; skipping the rest of trust_proofs_uses_the_proof_cache");
        return;
    }
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = mizan(&["run", "e.mz", "--trust-proofs"], &dir, &[]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "3 5\n8\n");
    assert!(err.contains("dropped for 2 proved"), "{err}");
    let (_, _, err) = mizan(&["run", "e.mz"], &dir, &[]);
    assert!(!err.contains("--trust-proofs"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
