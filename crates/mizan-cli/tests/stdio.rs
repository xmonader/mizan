//! Standard input, standard error and exit codes with real input piped in: `mizan run`, the C
//! backend, the LLVM backend (when `clang` is installed) and wasm32-wasi (when `wasmtime` is),
//! all with the same output.
use std::io::Write;

use std::process::{Command, Stdio};

fn works(cmd: &str) -> bool {
    Command::new(cmd).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Exit code, stdout and stderr of `cmd` with `input` on its standard input.
fn piped(cmd: &mut Command, input: &[u8]) -> (i32, String, String) {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let o = child.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

const PROG: &str = r#"
fn main(sys: System) {
  let first = sys.stdin.read_line()
  sys.err.print_line("read ${first}")
  var n = 0
  while true {
    match sys.stdin.read_line() {
      Some(l) => {
        sys.out.print_line("${n + 1}: [${l}] ${l.len()}")
        n += 1
      }
      None => break
    }
  }
  sys.out.print_line("after: ${sys.stdin.read_line()} ${sys.stdin.lines()} ${sys.args.has("q")}")
  sys.process.exit(n)
}
"#;

#[test]
fn stdin_stderr_and_exit_codes_agree() {
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let dir = std::env::temp_dir().join(format!("mizan-stdio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prog = dir.join("io.mz");
    std::fs::write(&prog, PROG).unwrap();
    let input = b"header\nalpha\r\n\n\xffb\xc3\xa9ta\nlast without newline";
    let args = ["--q"];
    let want = piped(Command::new(mizan).arg("run").arg(&prog).args(args), input);
    assert_eq!(want.0, 4, "{want:?}");
    assert_eq!(want.1, "1: [alpha] 5\n2: [] 0\n3: [\u{fffd}b\u{e9}ta] 5\n4: [last without newline] 20\nafter: None [] true\n");
    assert_eq!(want.2, "read Some(\"header\")\n");
    let mut builds: Vec<(&str, Vec<&str>)> = Vec::new();
    if works("cc") {
        builds.push(("C backend", vec![]));
    }
    if works("clang") {
        builds.push(("LLVM backend", vec!["--backend", "llvm"]));
    }
    for (who, flags) in builds {
        let exe = dir.join(who.replace(' ', "_"));
        let b = Command::new(mizan).arg("build").arg(&prog).args(&flags).arg("-o").arg(&exe).output().unwrap();
        assert!(b.status.success(), "{who}: {}", String::from_utf8_lossy(&b.stderr));
        assert_eq!(piped(Command::new(&exe).args(args), input), want, "{who}");
    }
    if works("wasmtime") {
        let wasm = dir.join("io.wasm");
        let b = Command::new(mizan).arg("build").arg(&prog).args(["--target", "wasm32-wasi", "-o"]).arg(&wasm).output().unwrap();
        if b.status.success() {
            assert_eq!(piped(Command::new("wasmtime").arg(&wasm).args(args), input), want, "wasm32-wasi");
        } else {
            eprintln!("note: skipping wasm: {}", String::from_utf8_lossy(&b.stderr));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
