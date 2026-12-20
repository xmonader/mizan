//! Runs every program in tests/macros against its header expectations:
//!   // expect-output: <line>      exact stdout, one directive per line
//!   // expect-panic: <text>       `mizan run` panics with a message containing text
//!   // expect-error: M0xxx        `mizan check` reports exactly these codes
//!   // expect-stderr: <text>      stderr (of `run`, or of `check` for error programs) contains text
//! Programs that run are also expanded with `mizan expand`, and the expansion must run alone
//! with the same output: expansion is faithful and its output is valid Mizan.
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn mizan(args: &[&str], dir: &Path) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(args).current_dir(dir).output().expect("run mizan");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn check_file(path: &Path) -> Result<(), String> {
    let src = std::fs::read_to_string(path).unwrap();
    let dir = path.parent().unwrap();
    let file = path.file_name().unwrap().to_str().unwrap();
    let (mut out, mut errors, mut panics, mut stderr) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for line in src.lines() {
        let Some(d) = line.strip_prefix("// ") else { continue };
        if let Some(v) = d.strip_prefix("expect-output:") {
            out.push(v.strip_prefix(' ').unwrap_or(v).to_string());
        } else if let Some(v) = d.strip_prefix("expect-error:") {
            errors.push(v.trim().to_string());
        } else if let Some(v) = d.strip_prefix("expect-panic:") {
            panics.push(v.trim().to_string());
        } else if let Some(v) = d.strip_prefix("expect-stderr:") {
            stderr.push(v.trim().to_string());
        }
    }
    if !errors.is_empty() {
        let (code, so, _) = mizan(&["check", file, "--format", "json"], dir);
        let mut got: Vec<String> = so.lines().filter_map(|l| l.split("\"code\":\"").nth(1).map(|r| r[..5].to_string())).collect();
        got.sort();
        errors.sort();
        if code != 1 || got != errors {
            return Err(format!("expected errors {errors:?}, got {got:?} (exit {code})\n{so}"));
        }
        let (_, _, se) = mizan(&["check", file], dir);
        for s in &stderr {
            if !se.contains(s.as_str()) {
                return Err(format!("stderr lacks {s:?}:\n{se}"));
            }
        }
        return Ok(());
    }
    let (code, so, se) = mizan(&["run", file], dir);
    let want = if out.is_empty() { String::new() } else { out.join("\n") + "\n" };
    if !panics.is_empty() {
        if code != 1 || !panics.iter().all(|p| se.contains(p.as_str())) {
            return Err(format!("expected a panic with {panics:?}, got exit {code}\n{se}"));
        }
    } else if code != 0 || so != want {
        return Err(format!("expected exit 0 and\n{want}got exit {code}\n{so}{se}"));
    }
    for s in &stderr {
        if !se.contains(s.as_str()) {
            return Err(format!("stderr lacks {s:?}:\n{se}"));
        }
    }
    let (ec, eo, ee) = mizan(&["expand", file], dir);
    if ec != 0 {
        return Err(format!("`mizan expand` failed:\n{ee}"));
    }
    let tmp = std::env::temp_dir().join(format!("mizan-expanded-{}-{file}", std::process::id()));
    std::fs::write(&tmp, &eo).unwrap();
    let (rc, ro, re) = mizan(&["run", tmp.to_str().unwrap()], dir);
    let _ = std::fs::remove_file(&tmp);
    if panics.is_empty() && (rc != 0 || ro != want) {
        return Err(format!("the expansion does not run the same (exit {rc}):\n{ro}{re}\n--- expansion\n{eo}"));
    }
    if !panics.is_empty() && rc != 1 {
        return Err(format!("the expansion does not panic (exit {rc})\n--- expansion\n{eo}"));
    }
    Ok(())
}

#[test]
fn macro_programs() {
    let dir = root().join("tests/macros");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "mz")).collect();
    files.sort();
    assert!(files.len() >= 20, "expected at least 20 macro programs");
    let failures: Vec<String> = files.iter().filter_map(|f| check_file(f).err().map(|e| format!("{}: {e}", f.display()))).collect();
    assert!(failures.is_empty(), "{} of {} failed:\n{}", failures.len(), files.len(), failures.join("\n\n"));
}

#[test]
fn expand_shows_hygienic_names() {
    let (code, out, err) = mizan(&["expand", "05_hygiene_no_capture.mz"], &root().join("tests/macros"));
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("let tmp__1 = 100") && out.contains("tmp__1 + tmp"), "{out}");
    assert!(!out.contains("macro fn"), "{out}");
}

#[test]
fn derive_json_brings_its_runtime_once() {
    let (code, out, err) = mizan(&["expand", "19_derive_json_record.mz"], &root().join("tests/macros"));
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.matches("enum JsonValue").count(), 1, "{out}");
    assert!(out.contains("fn from_json(") && out.contains("-> Result[User, String]"), "{out}");
}
