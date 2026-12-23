//! Differential test: every repository program in the Mizan Core subset, run through the Rust
//! checker and interpreter and through the Lean reference checker and evaluator, which are
//! proved correct against the Core semantics in proof/MizanCore/{Check,Exec}.lean. They must
//! agree on accept/reject, on trap versus success and on the result value. Skipped when
//! `lake` is not on PATH.
mod lean_link;
use lean_link::*;
use std::path::Path;

fn collect(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut es: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    es.sort();
    for p in es {
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x == "mz") {
            out.push(p);
        }
    }
}

#[test]
fn repository_programs_agree_with_lean() {
    let Some(exe) = lean_exe() else { return };
    let r = root();
    let mut files = Vec::new();
    for d in ["tests", "examples", "bench", "site/samples", "crates/mizan-codegen-c/tests/programs"] {
        collect(&r.join(d), &mut files);
    }
    let all = big_stack(move || {
        let mut all = Vec::new();
        for f in &files {
            let src = std::fs::read_to_string(f).unwrap();
            let name = f.strip_prefix(root()).unwrap().display().to_string();
            all.extend(cases(&name, &src, None));
        }
        all
    });
    let answers = run_lean_cases(&exe, &all);
    let bad = compare(&all, &answers);
    let (rej, trap) = (all.iter().filter(|c| matches!(c.rust, Rust::Reject(_))).count(), all.iter().filter(|c| matches!(c.rust, Rust::Trap(_))).count());
    eprintln!("{} entry functions in the Core subset: {} values, {trap} traps, {rej} rejected", all.len(), all.len() - trap - rej);
    if std::env::var("LEAN_LINK_VERBOSE").is_ok() {
        for c in &all {
            eprintln!("  {} {:?}", c.name, c.rust);
        }
    }
    assert!(bad.is_empty(), "{} disagreements:\n{}", bad.len(), bad.join("\n"));
    assert!(all.len() >= 10, "only {} repository entry functions are in the Core subset", all.len());
}

/// `mizan core` prints the Core term of an entry in the subset and explains a rejection
/// otherwise (no Lean needed).
#[test]
fn core_subcommand() {
    let run = |file: &str, entry: &str| {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_mizan")).args(["core", file, entry]).current_dir(root()).output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let (code, out, _) = run("tests/core/data.mz", "fact20");
    assert_eq!(code, Some(0));
    assert!(out.starts_with("(let (fn (record int) int") && out.contains("(app (var 0) (record))"), "{out}");
    let (code, _, err) = run("tests/conformance/01_hello.mz", "main");
    assert_eq!(code, Some(1));
    assert!(err.contains("outside the Mizan Core subset"), "{err}");
}
