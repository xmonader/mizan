//! The command line: the table in `src/cli.rs` as users meet it.
use std::path::{Path, PathBuf};
use std::process::Command;

fn mizan(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(args).current_dir(dir).output().expect("run mizan");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let (code, out, err) = mizan(dir, args);
    assert_eq!(code, 0, "{args:?}: {out}{err}");
    out
}

fn refused(dir: &Path, args: &[&str]) -> String {
    let (code, out, err) = mizan(dir, args);
    assert!(code == 1 && out.is_empty(), "{args:?}: {code} {out}{err}");
    assert!(!err.contains("cannot read"), "{err}");
    err
}

/// A project `shop` with a test; returns it and a folder inside it.
fn project(test: &str) -> (PathBuf, PathBuf) {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{test}"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    ok(&base, &["new", "shop"]);
    let main = "module main\n\npub fn main(sys: System) -> Unit {\n  for a in sys.args.all() {\n    sys.out.print_line(a)\n  }\n}\n\ntest \"one\" {\n  assert 1 == 1\n}\n";
    std::fs::write(base.join("shop/src/main.mz"), main).unwrap();
    (base.join("shop"), base.join("shop/src"))
}

#[test]
fn the_page_in_docs_is_the_table() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/cli.md");
    let page = std::fs::read_to_string(docs).unwrap().replace("\r\n", "\n");
    assert_eq!(page, ok(Path::new("."), &["help", "--markdown"]), "run `mizan help --markdown > docs/cli.md`");
}

#[test]
fn every_command_explains_itself() {
    let here = Path::new(".");
    let page = ok(here, &["help", "--markdown"]);
    let names: Vec<&str> = page.lines().filter_map(|l| l.strip_prefix("### `mizan ")).filter_map(|l| l.strip_suffix('`')).collect();
    assert!(names.len() > 20);
    let all = ok(here, &["--help"]);
    for name in names {
        assert!(all.contains(&format!("  {name} ")), "{name}");
        let words: Vec<&str> = name.split(' ').collect();
        let asked = ok(here, &[&["help"], &words[..]].concat());
        assert!(asked.contains("usage: mizan ") && asked.contains("example: "), "{asked}");
        // `help` takes `--help` like the others.
        assert_eq!(ok(here, &[&words[..], &["--help"]].concat()), asked);
    }
    assert_eq!(ok(here, &["--version"]).trim(), format!("mizan {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn every_build_option_is_read_by_build() {
    let source = include_str!("../src/build.rs");
    for line in ok(Path::new("."), &["help", "build"]).lines() {
        let Some(name) = line.strip_prefix("  -").map(|l| format!("-{}", l.split_whitespace().next().unwrap_or(""))) else { continue };
        let shared = matches!(name.as_str(), "--trust-proofs" | "--elide-proved-checks");
        assert!(shared || source.contains(&format!("\"{name}\"")), "build.rs does not read {name}");
    }
}

#[test]
fn options_stand_anywhere_and_the_project_is_found() {
    let (root, inside) = project("options");
    for args in [&["test", "--coverage"][..], &["test", "--coverage", ".."], &["test", "..", "--coverage"], &["test", "--coverage-out=cov"]] {
        assert!(ok(&inside, args).contains("coverage (interpreter)"), "{args:?}");
    }
    assert!(inside.join("cov/lcov.info").is_file() && root.join(".mizan-cache/coverage/lcov.info").is_file());
    for args in [&["check"][..], &["check", "--format", "json"], &["audit"], &["pkg", "tree"], &["fmt", "--check"], &["doc", "--missing"], &["prove"], &["expand"]] {
        ok(&inside, args);
    }
    ok(&inside, &["build", "-o", "made"]);
    assert!(std::fs::read_dir(&inside).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("made")));
}

#[test]
fn the_program_gets_its_arguments_unchanged() {
    let (root, inside) = project("program");
    assert_eq!(ok(&inside, &["run", "--", "--coverage", "--", "x"]), "--coverage\n--\nx\n");
    assert_eq!(ok(&root, &["run", ".", "--top", "3", "--trust-proofs"]), "--top\n3\n--trust-proofs\n");
    assert_eq!(ok(&root, &["run", ".", "--trust-proofs", "a", "--help"]), "a\n--help\n");
    assert_eq!(ok(&root, &["run", "--trust-proofs", ".", "--", "--trust-proofs"]), "--trust-proofs\n");
    assert_eq!(ok(&root, &["profile", "-o", "p", ".", "-o", "q", "--", "-o"]), "-o\n");
}

#[test]
fn mistakes_are_named_with_a_suggestion() {
    let (root, inside) = project("mistakes");
    assert!(refused(&inside, &["test", "--covrage"]).contains("did you mean `--coverage`?"));
    assert!(refused(&inside, &["chek"]).contains("did you mean `mizan check`?"));
    assert!(refused(&inside, &["run", "--top", "3"]).contains("-- --top"));
    assert!(refused(&inside, &["run", "missing.mz"]).contains("`missing.mz` does not exist"));
    assert!(refused(&inside, &["check", "a", "b"]).contains("unexpected argument `b`"));
    assert!(refused(&inside, &["build", "-o"]).contains("needs a value"));
    assert!(refused(&inside, &["pkg", "tee"]).contains("unknown command"));
    let outside = root.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    // Only true where no directory above has a mizan.toml, as under a target folder.
    assert!(refused(&outside, &["test"]).contains("no mizan.toml"));
}

#[test]
fn completion_scripts() {
    let here = Path::new(".");
    for shell in ["bash", "zsh", "fish"] {
        let script = ok(here, &["completion", shell]);
        assert!(script.contains("coverage") && script.contains("vendor"), "{shell}: {script}");
    }
    assert!(refused(here, &["completion", "tcsh"]).contains("unknown shell"));
}

#[test]
fn watch_runs_again_when_a_source_changes() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let (shop, _) = project("watch");
    let program = |word: &str| format!("module main\n\npub fn main(sys: System) -> Unit {{\n  sys.out.print_line(\"{word}\")\n}}\n");
    std::fs::write(shop.join("src/main.mz"), program("first")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["run", "--watch"]).current_dir(&shop).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
    let next = || rx.recv_timeout(std::time::Duration::from_secs(60));
    let first = next();
    std::fs::write(shop.join("src/main.mz"), program("second")).unwrap();
    let second = next();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!((first.as_deref(), second.as_deref()), (Ok("first"), Ok("second")));
}
