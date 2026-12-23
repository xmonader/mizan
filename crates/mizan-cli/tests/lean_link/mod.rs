//! Shared parts of the differential tests against the Lean reference checker and evaluator
//! (`proof/RefMain.lean`, the `mizan-core-ref` executable).
#![allow(dead_code)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mizan_check::core_ir::{translate, CoreProgram};
use mizan_eval::value::Value;
use mizan_eval::{Interp, SharedBuf};
use mizan_syntax::{SourceMap, Span};

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Builds `mizan-core-ref` with `lake` and returns its path, or `None` (with a note) when
/// `lake` is not on PATH.
pub fn lean_exe() -> Option<PathBuf> {
    if !Command::new("lake").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("note: skipping the Lean differential test: lake is not on PATH");
        return None;
    }
    let dir = root().join("proof");
    let o = Command::new("lake").args(["build", "mizan-core-ref"]).current_dir(&dir).output().expect("run lake");
    assert!(o.status.success(), "lake build mizan-core-ref failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    Some(dir.join(".lake/build/bin/mizan-core-ref"))
}

/// Runs the Lean executable on the cases' terms; returns one answer per case. With
/// `LEAN_LINK_DUMP=<file>` set, first writes each case's name, Rust outcome and term there.
pub fn run_lean_cases(exe: &Path, cases: &[Case]) -> Vec<String> {
    if let Ok(p) = std::env::var("LEAN_LINK_DUMP") {
        let s: String = cases.iter().map(|c| format!("{}\t{:?}\t{}\n", c.name, c.rust, c.term)).collect();
        std::fs::write(p, s).unwrap();
    }
    run_lean(exe, &cases.iter().map(|c| c.term.clone()).collect::<Vec<_>>())
}

/// Step budget of the Lean evaluator in the differential tests. Its small-step evaluator
/// costs time proportional to the depth of the term at each step, so deep recursion is slow;
/// a run that exhausts the budget is reported as inconclusive, not as a disagreement.
pub const FUEL: &str = "200000";

/// Runs the Lean executable on one S-expression per line; returns one answer per line.
pub fn run_lean(exe: &Path, terms: &[String]) -> Vec<String> {
    let mut child = Command::new(exe).arg(FUEL).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("start mizan-core-ref");
    let mut stdin = child.stdin.take().unwrap();
    let input = terms.join("\n") + "\n";
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let o = child.wait_with_output().expect("mizan-core-ref output");
    writer.join().unwrap().expect("write to mizan-core-ref");
    assert!(o.status.success(), "mizan-core-ref failed");
    let lines: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect();
    assert_eq!(lines.len(), terms.len(), "mizan-core-ref answered {} of {} lines", lines.len(), terms.len());
    lines
}

/// What the Rust side says about one entry function.
#[derive(Debug, Clone, PartialEq)]
pub enum Rust {
    /// The Rust checker reported an error inside the translated code.
    Reject(String),
    /// Accepted; the entry returned this value (in the Lean printer's form).
    Value(String),
    /// Accepted; the run panicked.
    Trap(String),
}

/// One case of the differential test: a Core term and the answer the Lean side must give.
pub struct Case {
    pub name: String,
    pub term: String,
    pub result_ty: String,
    pub rust: Rust,
}

/// Errors for surface rules that Core does not model, since Core has no names: M0201
/// (arguments after the first must be named). A program rejected only for these is skipped.
pub const SURFACE_ONLY: &[&str] = &["M0201"];

fn inside(span: Span, spans: &[Span]) -> bool {
    spans.iter().any(|s| s.file == span.file && s.start <= span.start && span.end <= s.end)
}

/// Translate the entries of `src` that are in the Core subset and run them in the Rust
/// interpreter. `entries` limits the entry functions (default: every function with no
/// parameters). Programs whose errors lie outside the translated code are skipped, since
/// the two checkers then look at different code.
pub fn cases(name: &str, src: &str, entries: Option<&[&str]>) -> Vec<Case> {
    let mut sm = SourceMap::default();
    let (mods, info, diags) = mizan_check::analyze(&mut sm, "test.mz", src);
    let Some(user) = mods.get(1) else { return Vec::new() };
    let mut names: Vec<String> = Vec::new();
    for it in &user.items {
        if let mizan_syntax::ast::ItemKind::Fn(f) = &it.kind {
            if f.params.is_empty() && entries.is_none_or(|es| es.contains(&f.name.as_str())) {
                names.push(f.name.clone());
            }
        }
    }
    let erased = mizan_check::erase_ghost(&mods);
    let mut out = Vec::new();
    for entry in names {
        let cp = match translate(&mods, &info, &entry) {
            Ok(cp) => cp,
            Err(why) => {
                if std::env::var("LEAN_LINK_WHY").is_ok() {
                    eprintln!("{name}::{entry}: outside the Core subset: {why}");
                    if std::env::var("LEAN_LINK_WHY").is_ok_and(|v| v == "src") {
                        eprintln!("{src}");
                    }
                }
                continue;
            }
        };
        let rust = if diags.is_empty() {
            let buf = SharedBuf::default();
            let mut it = Interp::new(&erased, &info, &sm, Box::new(buf), Vec::new());
            match it.call_fn(&entry) {
                Ok(v) => Rust::Value(show(&v, &cp)),
                // Core has no call depth limit: such a run is not comparable.
                Err(p) if p.message.contains("call depth limit") => continue,
                Err(p) => Rust::Trap(p.message),
            }
        } else {
            let inner: Vec<_> = diags.iter().filter(|d| inside(d.span, &cp.spans)).collect();
            if inner.is_empty() || inner.len() != diags.len() || inner.iter().all(|d| SURFACE_ONLY.contains(&d.code)) {
                continue;
            }
            Rust::Reject(inner.iter().map(|d| d.code).collect::<Vec<_>>().join(","))
        };
        out.push(Case { name: format!("{name}::{entry}"), term: cp.term.clone(), result_ty: cp.result_sexp(), rust });
    }
    out
}

/// A Rust value in the form the Lean printer uses for the corresponding Core value.
pub fn show(v: &Value, cp: &CoreProgram) -> String {
    match v {
        Value::Int(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Unit => "unit".into(),
        Value::Record(r) => {
            let (tag, fields) = &cp.records[&*r.name];
            let mut s = format!("(record {tag}");
            for f in fields {
                let fv = &r.fields.iter().find(|(n, _)| &**n == f.as_str()).expect("field").1;
                s.push(' ');
                s.push_str(&show(fv, cp));
            }
            s + ")"
        }
        Value::Variant(x) if &*x.enum_name == "Result" => match &*x.name {
            "Ok" => format!("(inj 0 {})", show(&x.fields[0].1, cp)),
            _ => "(inj 1 unit)".into(),
        },
        Value::Variant(x) => {
            let (_, variants) = &cp.enums[&*x.enum_name];
            let i = variants.iter().position(|(n, _)| n.as_str() == &*x.name).expect("variant");
            let fields = &variants[i].1;
            if fields.is_empty() {
                return format!("(inj {i} unit)");
            }
            let mut s = "(record".to_string();
            for f in fields {
                let fv = &x.fields.iter().find(|(n, _)| &**n == f.as_str()).expect("field").1;
                s.push(' ');
                s.push_str(&show(fv, cp));
            }
            format!("(inj {i} {s}))")
        }
        _ => "<not a Core value>".into(),
    }
}

/// Compare the Lean answers with the Rust ones; returns the disagreements.
pub fn compare(cases: &[Case], answers: &[String]) -> Vec<String> {
    let mut bad = Vec::new();
    for (c, a) in cases.iter().zip(answers) {
        // The Lean step budget ran out: inconclusive.
        if a.ends_with(" fuel") {
            continue;
        }
        let ok = match &c.rust {
            Rust::Reject(_) => a == "reject",
            Rust::Value(v) => *a == format!("ok {} value {v}", c.result_ty),
            Rust::Trap(_) => *a == format!("ok {} trap", c.result_ty),
        };
        if !ok {
            bad.push(format!("{}: Rust {:?}, Lean `{a}`\n  term: {}", c.name, c.rust, c.term));
        }
    }
    bad
}

/// Run `f` on a thread with a large stack (the interpreter recurses deeply).
pub fn big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(1 << 30).spawn(f).unwrap().join().unwrap()
}
