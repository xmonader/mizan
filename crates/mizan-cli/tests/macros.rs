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
    // The macro programs of the conformance suite (230-239), which the backends also run.
    files.extend(
        std::fs::read_dir(root().join("tests/conformance"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("23") && n.as_bytes().get(2).is_some_and(u8::is_ascii_digit) && n.ends_with(".mz"))),
    );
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
fn derive_json_imports_std_json_once() {
    let (code, out, err) = mizan(&["expand", "19_derive_json_record.mz"], &root().join("tests/macros"));
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.matches("import std.json.{Json as DeriveJson, JsonData as DeriveJsonData}").count(), 1, "{out}");
    assert!(out.contains("impl DeriveJsonData for User") && out.contains("-> Result[User, String]"), "{out}");
}

#[test]
fn expand_shows_repetition_types_and_patterns() {
    let dir = root().join("tests/conformance");
    let (code, out, err) = mizan(&["expand", "230_macro_repetition.mz"], &dir);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("\"${[1, 2, 3]}\"") && out.contains("0 + 1 * 1 + 2 * 2 + 3 * 3") && out.contains("[[1, 2], [], [3]]"), "{out}");
    assert!(!out.contains("$(") && !out.contains("splice_at"), "{out}");
    let (code, out, err) = mizan(&["expand", "232_macro_types.mz"], &dir);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("fn swap(p: (Int, Int)) -> (Int, Int)") && out.contains("fn apply(f: fn(Int, Int) -> Int"), "{out}");
    assert!(out.contains("type Grid = List[(Int, Int)]") && out.contains("let t: List[(String, Int)]"), "{out}");
    let (code, out, err) = mizan(&["expand", "233_macro_patterns.mz"], &dir);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Ok((x, 0)) =>") && out.contains("let (a, b) = (7, 8)") && out.contains("for (i, j, _) in"), "{out}");
    // The quote's own binder `x` is renamed; the user's `x` in the arm body is not.
    assert!(out.contains("Rect(w: x__") && out.contains("\"x is still ${x}\""), "{out}");
}

#[test]
fn shared_macros_project() {
    let dir = root().join("tests/projects/12_macros_shared");
    let target = dir.to_str().unwrap();
    let (code, out, err) = mizan(&["expand", target], &root());
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("import dsl.{total, doubled}") && !out.contains("list_of") && !out.contains("macro fn"), "{out}");
    assert!(out.contains("fn swap(p: (Int, Int)) -> (Int, Int)") && out.contains("Ok((0, y)) =>") && out.contains("let xs = [1, 2, 3, doubled(2)]"), "{out}");
    assert!(out.contains("pub fn doubled(n: Int) -> Int = n + n"), "{out}");
    // Every backend agrees with the interpreter on the project.
    let (code, want, err) = mizan(&["run", target], &root());
    assert_eq!(code, 0, "{err}");
    let tmp = std::env::temp_dir().join(format!("mizan-shared-macros-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut builds: Vec<(&str, Vec<&str>, PathBuf)> = Vec::new();
    let cc = std::env::var("CC").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "cc".into());
    if !cfg!(windows) && Command::new(&cc).arg("--version").output().is_ok() {
        builds.push(("c", vec![], tmp.join("c")));
    }
    if mizan_codegen_llvm::tools_available() {
        builds.push(("llvm", vec!["--backend", "llvm"], tmp.join("llvm")));
    }
    let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok_and(|o| o.status.success());
    if wasmtime {
        builds.push(("wasm", vec!["--target", "wasm32-wasi"], tmp.join("p.wasm")));
    }
    for (name, flags, exe) in &builds {
        let mut args = vec!["build", target, "-o", exe.to_str().unwrap()];
        args.extend(flags.iter());
        let (code, _, err) = mizan(&args, &root());
        assert_eq!(code, 0, "{name} build failed:\n{err}");
        let o = if *name == "wasm" { Command::new("wasmtime").arg(exe).output() } else { Command::new(exe).env("MIZAN_SCHEDULE", "deterministic").output() }.unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{name} differs from the interpreter");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
