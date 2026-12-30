//! Printing to an output that cannot be written, in `mizan run` and in native programs: the
//! program is told by `sys.out.flush()`, or else ends with an error.

#![cfg(target_os = "linux")]

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn have(cc: &str) -> bool {
    Command::new(cc).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn have_llvm() -> bool {
    ["22", "21", "20", "19", "18", "17"].iter().any(|v| have(&format!("llc-{v}"))) || have("llc")
}

/// How to run `src`: with the interpreter and as an executable of each backend there is.
fn programs(name: &str, src: &str) -> Vec<(String, Command)> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("output");
    std::fs::create_dir_all(&dir).unwrap();
    let file: PathBuf = dir.join(format!("{name}.mz"));
    std::fs::write(&file, src).unwrap();
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let mut run = Command::new(mizan);
    run.arg("run").arg(&file);
    let mut out = vec![("run".to_string(), run)];
    for (backend, there) in [("c", have("cc")), ("llvm", have_llvm())] {
        if !there {
            eprintln!("skipping the {backend} backend: no compiler");
            continue;
        }
        let bin = dir.join(format!("{name}_{backend}"));
        let o = Command::new(mizan).args(["build", "--backend", backend]).arg(&file).arg("-o").arg(&bin).output().unwrap();
        assert!(o.status.success(), "{backend}: {}", String::from_utf8_lossy(&o.stderr));
        out.push((backend.to_string(), Command::new(bin)));
    }
    out
}

fn full() -> Stdio {
    OpenOptions::new().write(true).open("/dev/full").unwrap().into()
}

#[test]
fn a_failed_write_ends_the_program_with_an_error() {
    for (body, code) in [("", 1), ("  sys.process.exit(0)\n", 1), ("  sys.process.exit(7)\n", 7)] {
        let src = format!("fn main(sys: System) -> Unit {{\n  sys.out.print_line(\"lost\")\n{body}}}\n");
        for (how, mut cmd) in programs(&format!("lost{code}{}", body.len()), &src) {
            let o = cmd.stdout(full()).output().unwrap();
            assert_eq!(o.status.code(), Some(code), "{how}");
            let want = if code == 1 { "error: cannot write to standard output: No space left on device (os error 28)\n" } else { "" };
            assert_eq!(String::from_utf8_lossy(&o.stderr), want, "{how}");
        }
    }
}

/// Output is flushed before a wait, where nobody can be told that it failed. That failure is kept.
#[test]
fn a_write_that_fails_before_a_wait_is_reported() {
    let waits = [
        ("sleep", "  sys.clock.sleep(1.millis)\n"),
        ("tasks", "  scope(deadline: none) { s =>\n    let (tx, rx) = channel[Int](capacity: 1)\n    s.spawn(fn() {\n      sys.clock.sleep(1.millis)\n      let _ = tx.send(1)\n    })\n    let _ = rx.recv()\n  }\n"),
        ("run", "  let _ = sys.process.run(\"true\", [])\n"),
    ];
    for (name, wait) in waits {
        for (end, code, err) in [("", 1, "error: cannot write to standard output: No space left on device (os error 28)\n"), ("  match sys.out.flush() {\n    Ok(_) => ()\n    Err(_) => sys.process.exit(3)\n  }\n", 3, "")] {
            let src = format!("fn main(sys: System) -> Unit {{\n  sys.out.print_line(\"lost\")\n{wait}{end}}}\n");
            for (how, mut cmd) in programs(&format!("wait_{name}{code}"), &src) {
                let o = cmd.stdout(full()).output().unwrap();
                assert_eq!((o.status.code(), &*String::from_utf8_lossy(&o.stderr)), (Some(code), err), "{how}, {name}");
            }
        }
    }
}

#[test]
fn flush_returns_the_failure() {
    // The second program fails while printing, long before `flush`.
    for (name, text) in [("told_small", "\"x\""), ("told_big", "\"x\".repeat(1_000_000)")] {
        let src = format!(
            "fn main(sys: System) -> Unit {{\n  sys.out.print_line({text})\n  match sys.out.flush() {{\n    Ok(_) => ()\n    Err(e) => sys.process.exit(if e.message == \"No space left on device (os error 28)\" {{ 3 }} else {{ 4 }})\n  }}\n}}\n"
        );
        for (how, mut cmd) in programs(name, &src) {
            let o = cmd.stdout(full()).output().unwrap();
            assert_eq!((o.status.code(), &*String::from_utf8_lossy(&o.stderr)), (Some(3), ""), "{how}");
        }
    }
    let src = "fn main(sys: System) -> Unit {\n  sys.out.print_line(\"x\")\n  let _ = sys.out.flush()\n}\n";
    for (how, mut cmd) in programs("ignored", src) {
        let o = cmd.stdout(full()).output().unwrap();
        assert_eq!((o.status.code(), &*String::from_utf8_lossy(&o.stderr)), (Some(0), ""), "{how}: the program chose to ignore it");
    }
}

#[test]
fn a_closed_pipe_stops_the_program() {
    use std::os::unix::process::ExitStatusExt;
    let src = "fn main(sys: System) -> Unit {\n  while true {\n    sys.out.print_line(\"again\")\n  }\n}\n";
    for (how, mut cmd) in programs("again", src) {
        let mut p = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        drop(p.stdout.take());
        let s = p.wait().unwrap();
        // Killed by SIGPIPE, or the exit code a shell gives that.
        assert!(s.signal() == Some(13) || s.code() == Some(141), "{how}: {s}");
    }
}

/// Standard output and standard error into one pipe keep the order of the program, up to a panic.
#[test]
fn errors_stay_in_order_with_output_and_panics() {
    let src = "fn main(sys: System) -> Unit {\n  for i in 0..<3 {\n    sys.out.print_line(\"out ${i}\")\n    sys.err.print_line(\"err ${i}\")\n  }\n  sys.out.print(\"last \")\n  sys.err.print_line(\"words\")\n  sys.out.print_line(\"before the panic\")\n  let xs = [1]\n  let _ = xs[3]\n}\n";
    for (how, mut cmd) in programs("order", src) {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("output").join(format!("order_{how}.txt"));
        let file = std::fs::File::create(&path).unwrap();
        cmd.stdout(file.try_clone().unwrap()).stderr(file).status().unwrap();
        let got = std::fs::read_to_string(&path).unwrap();
        let want = "out 0\nerr 0\nout 1\nerr 1\nout 2\nerr 2\nlast words\nbefore the panic\npanic: ";
        assert!(got.starts_with(want), "{how}: {got}");
    }
}

#[test]
fn a_failed_write_to_standard_error_is_told_by_flush() {
    let src = "fn main(sys: System) -> Unit {\n  sys.err.print_line(\"lost\")\n  match sys.err.flush() {\n    Ok(_) => sys.process.exit(3)\n    Err(_) => sys.out.print_line(\"told\")\n  }\n}\n";
    for (how, mut cmd) in programs("err_full", src) {
        let o = cmd.stderr(full()).output().unwrap();
        assert_eq!((o.status.code(), &*String::from_utf8_lossy(&o.stdout)), (Some(0), "told\n"), "{how}");
    }
}
