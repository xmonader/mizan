//! `mizan build` programs under gdb (docs/debugging.md): breakpoints at Mizan lines, a backtrace
//! with Mizan names and the values printed by `tools/mizan_gdb.py`, the same on both backends.
//! Skipped, with a note, without gdb.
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
        let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["build", "p.mz", "--backend", backend, "-o", backend]).current_dir(&dir).output().unwrap();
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
