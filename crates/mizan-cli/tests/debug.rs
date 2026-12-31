//! `mizan build` programs under gdb (docs/debugging.md): breakpoints at Mizan lines, a backtrace
//! with Mizan names and the values printed by `tools/mizan_gdb.py`, the same on both backends.
//! Skipped, with a note, without gdb.
use std::io::Write as _;
use std::path::Path;
use std::process::Command;

const PROGRAM: &str = r#"record Item {
  name: String
  qty: Int
}

fn total(items: List[Item], bonus: Int) -> Int {
  var sum = bonus
  for it in items {
    let doubled = it.qty * 2
    sum += doubled
  }
  sum
}

fn main(sys: System) -> Unit {
  let int = Map.from([("a", Some(2.5))])
  let t = total([Item(name: "apple", qty: 3)], bonus: 1)
  sys.out.print_line("${t} ${int.len()}")
}
"#;

const PANIC: &str = r#"fn divide(a: Int, by: Int) -> Int = a / by

fn main(sys: System) -> Unit {
  let f = fn(x: Int) => divide(x, by: 0)
  sys.out.print_line("${f(1)}")
}
"#;

#[test]
fn a_panic_has_a_backtrace_when_asked_for_the_same_on_both_backends() {
    if cfg!(windows) || !runs("cc") {
        eprintln!("note: skipping the backtrace test: it needs a C compiler");
        return;
    }
    let dir = std::env::temp_dir().join(format!("mizan-backtrace-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.mz"), PANIC).unwrap();
    let mut modes = vec![vec![], vec!["--release"]];
    if mizan_codegen_llvm::tools_available() {
        modes.extend([vec!["--backend", "llvm"], vec!["--backend", "llvm", "--release"]]);
    }
    let want = "backtrace:\n  0: divide at p.mz:1:37\n  1: closure in main at p.mz:4:25\n  2: main at p.mz:5:25\n";
    for mode in modes {
        let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["build", "p.mz", "-o", "p"]).args(&mode).current_dir(&dir).output().unwrap();
        assert!(o.status.success(), "{mode:?}: {}", String::from_utf8_lossy(&o.stderr));
        let run = |asked: &str| String::from_utf8_lossy(&Command::new(dir.join("p")).env("MIZAN_BACKTRACE", asked).output().unwrap().stderr).into_owned();
        let (with, without) = (run("1"), run("0"));
        assert!(with.starts_with(&without) && !without.contains("backtrace"), "{mode:?}:\n{without}");
        assert!(with.ends_with(want), "{mode:?}:\n{with}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn runs(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
}

#[test]
fn gdb_shows_mizan_lines_names_and_values() {
    if cfg!(windows) || cfg!(target_os = "macos") || !runs("gdb") || !runs("cc") {
        eprintln!("note: skipping the debugger test: it needs gdb and a C compiler");
        return;
    }
    let printer = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/mizan_gdb.py");
    let dir = std::env::temp_dir().join(format!("mizan-gdb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.mz"), PROGRAM).unwrap();
    let mut backends = vec!["c"];
    if mizan_codegen_llvm::tools_available() {
        backends.push("llvm");
    }
    for backend in backends {
        let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["build", "p.mz", "-g", "--backend", backend, "-o", backend]).current_dir(&dir).output().unwrap();
        assert!(o.status.success(), "{backend}: {}", String::from_utf8_lossy(&o.stderr));
        let mut gdb = Command::new("gdb");
        gdb.args(["-batch", "-nx", "-iex", "set debuginfod enabled off", "-ex"]).arg(format!("source {}", printer.display()));
        for c in ["break p.mz:10", "run", "backtrace", "mz-locals", "next", "print sum", "up", "print int_"] {
            gdb.args(["-ex", c]);
        }
        let o = gdb.arg(dir.join(backend)).current_dir(&dir).output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        // A system may forbid tracing (containers, hardened kernels).
        if said.contains("ptrace: Operation not permitted") {
            eprintln!("note: skipping the debugger test: ptrace is not allowed here");
            break;
        }
        for want in [
            "main__total (items=[Item(name: \"apple\", qty: 3)], bonus=1) at ",
            "p.mz:10",
            "main__main (sys=<capability>",
            "p.mz:17",
            "it = Item(name: \"apple\", qty: 3)",
            "doubled = 6",
            "$1 = 7",
            "$2 = {\"a\": Some(2.5)}",
        ] {
            assert!(said.contains(want), "{backend}: no {want:?} in\n{said}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mizan_debug_starts_gdb_with_mizan_names_only() {
    if cfg!(windows) || cfg!(target_os = "macos") || !runs("gdb") || !runs("cc") {
        eprintln!("note: skipping the `mizan debug` test: it needs gdb and a C compiler");
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mizan-debug");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.mz"), "fn scale(price: Float64, inout total: Int) -> Float64 {\n  total += 1\n  price * 2.0\n}\n\nfn main(sys: System) -> Unit {\n  var total = 0\n  let got = scale(2.5, total: inout total)\n  sys.out.print_line(\"${got} ${total} ${sys.args.all()}\")\n}\n").unwrap();
    let mut mizan = Command::new(env!("CARGO_BIN_EXE_mizan"))
        .args(["debug", "p.mz", "--", "one"])
        .current_dir(&dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // gdb reads its commands from a pipe as from a terminal.
    mizan.stdin.take().unwrap().write_all(b"set debuginfod enabled off\nbreak p.mz:2\nrun\nbacktrace\nbacktrace full\ninfo args\nnext\nfinish\ninfo locals\n").unwrap();
    let o = mizan.wait_with_output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    if !said.contains("ptrace: Operation not permitted") {
        for want in ["main__scale (price=2.5, total=0) at ", "main__main (sys=<capability>)", "price = 2.5\ntotal = 0", "got = "] {
            assert!(said.contains(want), "no {want:?} in\n{said}");
        }
        for hidden in ["mz_frame", "mz_t", "x_price", "ret = ", "mz_program"] {
            let listed: Vec<&str> = said.lines().filter(|l| l.contains(hidden) && !l.contains("Run till exit")).collect();
            assert!(listed.is_empty(), "{hidden} shown: {listed:?}\n{said}");
        }
    }
    let made = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["debug", "--vscode", "p.mz"]).current_dir(&dir).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let launch = std::fs::read_to_string(dir.join(".vscode/launch.json")).unwrap();
    assert!(launch.contains("${workspaceFolder}/.mizan-cache/debug/p") && dir.join(".vscode/tasks.json").is_file(), "{launch}");
    let _ = std::fs::remove_dir_all(&dir);
}
