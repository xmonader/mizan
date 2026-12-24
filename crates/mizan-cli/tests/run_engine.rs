//! `mizan run` engines (docs/performance.md): the default (`auto`) runs a cached native
//! executable when the C backend supports the program and otherwise the interpreter, and must
//! behave exactly like `--engine interp` (stdout, stderr, exit status) on every program. Also
//! the cache itself (hits, keys, `mizan cache`), the fallbacks, and `--engine native`.
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out(c: &mut Command) -> (i32, String, String) {
    let o = c.output().expect("run command");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn have_cc() -> bool {
    let cc = std::env::var("CC").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "cc".into());
    !cfg!(windows) && Command::new(&cc).arg("--version").output().is_ok()
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mizan-run-engine-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `mizan run` with a private cache directory.
fn run(cache: &Path, engine: Option<&str>, args: &[&str], dir: &Path) -> (i32, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mizan"));
    c.env("MIZAN_CACHE_DIR", cache).env_remove("MIZAN_ENGINE").env_remove("MIZAN_RUN_LOG").current_dir(dir).arg("run");
    if let Some(e) = engine {
        c.arg(format!("--engine={e}"));
    }
    out(c.args(args))
}

fn entries(cache: &Path) -> usize {
    std::fs::read_dir(cache.join("run")).into_iter().flatten().flatten().map(|d| std::fs::read_dir(d.path()).into_iter().flatten().count()).sum()
}

#[test]
fn auto_matches_interpreter_on_every_program() {
    if !have_cc() {
        eprintln!("note: skipping: no C compiler");
        return;
    }
    let cache = tmp("all");
    let mut files = Vec::new();
    for d in ["tests/conformance", "tests/stdlib", "examples", "tests/macros", "crates/mizan-codegen-c/tests/programs"] {
        let mut fs: Vec<PathBuf> = std::fs::read_dir(root().join(d)).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "mz")).collect();
        fs.sort();
        files.extend(fs);
    }
    let check = |path: &PathBuf| -> Option<Result<(), String>> {
        let src = std::fs::read_to_string(path).unwrap();
        let mut args: Vec<String> = Vec::new();
        for line in src.lines() {
            let Some(d) = line.strip_prefix("// ") else { continue };
            // Programs that fail to compile are compared too: both engines must report the same.
            if d.trim() == "mode: test" {
                return None;
            }
            if let Some(v) = d.strip_prefix("args:") {
                args = v.split_whitespace().map(String::from).collect();
            }
        }
        let file = path.file_name().unwrap().to_str().unwrap();
        if file == "wordfreq.mz" {
            args = ["--top", "3", "sample.txt"].map(String::from).to_vec();
        }
        let mut a: Vec<&str> = vec![file];
        a.extend(args.iter().map(String::as_str));
        let dir = path.parent().unwrap();
        let want = run(&cache, Some("interp"), &a, dir);
        let got = run(&cache, None, &a, dir);
        // The second run may start the executable from the source index without checking.
        let again = run(&cache, None, &a, dir);
        Some(if got == want && again == want { Ok(()) } else { Err(format!("{}\n--- interp {want:?}\n--- auto {got:?}\n--- auto again {again:?}", path.display())) })
    };
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let chunks: Vec<Vec<PathBuf>> = (0..workers).map(|w| files.iter().skip(w).step_by(workers).cloned().collect()).collect();
    let results: Vec<Option<Result<(), String>>> = std::thread::scope(|s| {
        let hs: Vec<_> = chunks.iter().map(|c| s.spawn(|| c.iter().map(check).collect::<Vec<_>>())).collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let ran = results.iter().flatten().count();
    let fails: Vec<String> = results.into_iter().flatten().filter_map(Result::err).collect();
    let native = entries(&cache);
    eprintln!("mizan run: {ran} programs, {native} through the native cache, {} in the interpreter", ran - native);
    assert!(fails.is_empty(), "{} program(s) differ:\n{}", fails.len(), fails.join("\n"));
    assert!(native >= 100, "only {native} programs used the native path");
    let _ = std::fs::remove_dir_all(&cache);
}

/// Every project in tests/projects (multi-file programs, packages of macros, compile errors):
/// `mizan run <dir>` behaves the same in both engines.
#[test]
fn auto_matches_interpreter_on_projects() {
    if !have_cc() {
        eprintln!("note: skipping: no C compiler");
        return;
    }
    let cache = tmp("projects");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root().join("tests/projects")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.join("mizan.toml").exists()).collect();
    dirs.sort();
    let mut fails = Vec::new();
    for d in &dirs {
        let spec = std::fs::read_to_string(d.join("expect.txt")).unwrap_or_default();
        if spec.lines().any(|l| l.trim() == "cmd: prove" || l.trim() == "cmd: test") {
            continue;
        }
        let want = run(&cache, Some("interp"), &["."], d);
        let got = run(&cache, None, &["."], d);
        let again = run(&cache, None, &["."], d);
        if got != want || again != want {
            fails.push(format!("{}\n--- interp {want:?}\n--- auto {got:?}\n--- auto again {again:?}", d.display()));
        }
    }
    assert!(dirs.len() >= 10, "only {} projects", dirs.len());
    assert!(fails.is_empty(), "{} project(s) differ:\n{}", fails.len(), fails.join("\n"));
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn cache_hits_keys_and_fallbacks() {
    if !have_cc() {
        eprintln!("note: skipping: no C compiler");
        return;
    }
    let cache = tmp("cache");
    let dir = tmp("src");
    let prog = dir.join("p.mz");
    let write = |body: &str| std::fs::write(&prog, format!("fn main(sys: System) -> Result[Unit, IoError] {{\n  {body}\n}}\n")).unwrap();
    write("sys.out.print_line(\"one ${sys.args.positional().len()}\")");
    let log = |args: &[&str]| out(Command::new(env!("CARGO_BIN_EXE_mizan")).env("MIZAN_CACHE_DIR", &cache).env("MIZAN_RUN_LOG", "1").env_remove("MIZAN_ENGINE").current_dir(&dir).arg("run").args(args));
    let (c, o, e) = log(&["p.mz", "a", "b"]);
    assert_eq!((c, o.as_str()), (0, "one 2\n"), "{e}");
    assert!(e.contains("note: mizan run: compiled"), "{e}");
    let (c, o, e) = log(&["p.mz"]);
    assert_eq!((c, o.as_str()), (0, "one 0\n"));
    assert!(e.contains("note: mizan run: cache hit"), "{e}");
    assert_eq!(entries(&cache), 1);
    // A changed program is a new entry; the old one stays.
    write("sys.out.print_line(\"two\")");
    let (_, o, e) = log(&["p.mz"]);
    assert_eq!(o, "two\n");
    assert!(e.contains("compiled"), "{e}");
    assert_eq!(entries(&cache), 2);
    // A panic: same message and exit status as the interpreter.
    write("let xs = [1, 2]\n  sys.out.print_line(\"${xs[5]}\")");
    let want = run(&cache, Some("interp"), &["p.mz"], &dir);
    assert_eq!(want.0, 1);
    assert_eq!(run(&cache, None, &["p.mz"], &dir), want);
    assert_eq!(run(&cache, Some("native"), &["p.mz"], &dir), want);
    // `main` returning `Err`.
    std::fs::write(&prog, "fn main(sys: System) -> Result[Unit, String] {\n  Err(\"bad\")\n}\n").unwrap();
    let want = run(&cache, Some("interp"), &["p.mz"], &dir);
    assert_eq!(want, (1, String::new(), "error: main returned Err(\"bad\")\n".into()));
    assert_eq!(run(&cache, None, &["p.mz"], &dir), want);
    // A program the C runtime lacks a built-in for (`std.clock`, M1004) runs in the interpreter.
    std::fs::write(&prog, "import std.time.{Clock}\nfn main(sys: System) -> Result[Unit, IoError] {\n  let c = Clock.fake(5)\n  sys.out.print_line(\"${c.ticks().to_millis()}\")\n}\n").unwrap();
    let want = run(&cache, Some("interp"), &["p.mz"], &dir);
    let (c, o, e) = log(&["p.mz"]);
    assert_eq!((c, o, e.contains("does not support this program (M1004")), (want.0, want.1.clone(), true), "{e}");
    let (c, _, e) = run(&cache, Some("native"), &["p.mz"], &dir);
    assert_eq!(c, 1);
    assert!(e.contains("error[M1004]"), "{e}");
    // No C compiler: auto falls back, native refuses.
    write("sys.out.print_line(\"three\")");
    let nocc = |engine: &str| out(Command::new(env!("CARGO_BIN_EXE_mizan")).env("MIZAN_CACHE_DIR", &cache).env("CC", "/nonexistent/cc").current_dir(&dir).args(["run", engine, "p.mz"]));
    assert_eq!(nocc("--engine=auto"), (0, "three\n".into(), String::new()));
    let (c, _, e) = nocc("--engine=native");
    assert_eq!(c, 1);
    assert!(e.contains("no C compiler"), "{e}");
    // MIZAN_ENGINE, and bad engine names.
    let (c, o, _) = out(Command::new(env!("CARGO_BIN_EXE_mizan")).env("MIZAN_CACHE_DIR", &cache).env("MIZAN_ENGINE", "interp").env("MIZAN_RUN_LOG", "1").current_dir(&dir).args(["run", "p.mz"]));
    assert_eq!((c, o.as_str()), (0, "three\n"));
    let (c, _, e) = run(&cache, Some("fast"), &["p.mz"], &dir);
    assert_eq!(c, 1);
    assert!(e.contains("unknown engine `fast`"), "{e}");
    // `--engine` after the file is a program argument.
    write("sys.out.print_line(\"${sys.args.positional()}\")");
    assert_eq!(run(&cache, None, &["p.mz", "--engine=interp"], &dir).1, run(&cache, Some("interp"), &["p.mz", "--engine=interp"], &dir).1);
    // The source index: an unchanged file skips the front end and prints the same warnings.
    std::fs::write(&prog, "fn f() -> Result[Int, String] = Ok(1)\nfn main(sys: System) -> Result[Unit, IoError] {\n  f()\n  sys.out.print_line(\"w\")\n}\n").unwrap();
    let want = run(&cache, Some("interp"), &["p.mz"], &dir);
    assert!(want.2.contains("warning["), "{want:?}");
    let (c, o, e) = log(&["p.mz"]);
    assert_eq!((c, o.as_str()), (0, "w\n"));
    assert!(e.contains("compiled") && e.contains("warning["), "{e}");
    let (c, o, e) = log(&["p.mz"]);
    assert_eq!((c, o.as_str()), (0, "w\n"));
    assert!(e.contains("unchanged source") && e.contains("warning["), "{e}");
    assert_eq!(run(&cache, None, &["p.mz"], &dir), want);
    // The same text at another path is another program (its panics name the path).
    std::fs::copy(&prog, dir.join("q.mz")).unwrap();
    let (_, _, e) = log(&["q.mz"]);
    assert!(!e.contains("unchanged source"), "{e}");
    // `--trust-proofs` never takes the source index.
    let (_, _, e) = log(&["--trust-proofs", "p.mz"]);
    assert!(!e.contains("unchanged source"), "{e}");
    // `mizan cache dir | clean`.
    let cachecmd = |a: &str| out(Command::new(env!("CARGO_BIN_EXE_mizan")).env("MIZAN_CACHE_DIR", &cache).args(["cache", a]));
    assert_eq!(cachecmd("dir").1.trim(), cache.display().to_string());
    assert_eq!(cachecmd("clean").0, 0);
    assert_eq!(entries(&cache), 0);
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&dir);
}
