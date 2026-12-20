//! `mizan fmt` properties over every .mz file in tests/ and examples/: the formatter is
//! idempotent, preserves the program (same syntax tree up to spans and node ids), keeps every
//! comment, and the repository's own files are already canonical. Files that do not parse
//! (the syntax-error conformance programs) are skipped.
use mizan_syntax::fmt::{fingerprint, format};
use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "mz") {
            out.push(p);
        }
    }
}

fn fp(src: &str) -> String {
    let mut n = 0;
    fingerprint(&mizan_syntax::parse_file(0, src, &mut n).0)
}

fn comments(src: &str) -> Vec<String> {
    let (toks, _) = mizan_syntax::lexer::lex(0, src);
    let mut out = Vec::new();
    let mut prev = 0;
    let mut gaps = Vec::new();
    for t in &toks {
        let s = (t.span.start as usize).min(src.len());
        if s > prev {
            gaps.push(&src[prev..s]);
        }
        prev = prev.max((t.span.end as usize).min(src.len()));
    }
    gaps.push(&src[prev.min(src.len())..]);
    for g in gaps {
        for l in g.lines() {
            if let Some(k) = l.find("//") {
                out.push(l[k..].trim_end().to_string());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn fmt_properties_over_repository_programs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut all = Vec::new();
    files(&root.join("tests"), &mut all);
    files(&root.join("examples"), &mut all);
    all.sort();
    let (mut checked, mut problems) = (0, Vec::new());
    for f in &all {
        let src = std::fs::read_to_string(f).unwrap();
        let Ok(once) = format(&src) else { continue };
        checked += 1;
        let name = f.strip_prefix(&root).unwrap_or(f).display().to_string();
        match format(&once) {
            Ok(twice) if twice == once => {}
            Ok(twice) => problems.push(format!("{name}: not idempotent\n--- once\n{once}\n--- twice\n{twice}")),
            Err(_) => problems.push(format!("{name}: formatted output does not parse\n{once}")),
        }
        if fp(&src) != fp(&once) {
            problems.push(format!("{name}: formatting changed the program\n{once}"));
        }
        if comments(&src) != comments(&once) {
            problems.push(format!("{name}: comments changed: {:?} -> {:?}", comments(&src), comments(&once)));
        }
        if once != src {
            problems.push(format!("{name}: not in canonical format (run `mizan fmt`)"));
        }
    }
    assert!(checked > 100, "only {checked} files checked");
    assert!(problems.is_empty(), "{} problem(s):\n{}", problems.len(), problems.join("\n\n"));
}
