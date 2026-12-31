//! `sys.stdin`, in `mizan run` and in the executables of each backend: the same lines and errors
//! from a pipe, a large input, mixing the methods, and tasks that run while a read waits.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const LINES: &str = r#"fn main(sys: System) -> Unit {
  var n = 0
  var total = 0
  while true {
    match sys.stdin.read_line() {
      Ok(Some(l)) => {
        n += 1
        total += l.len()
        if n <= 6 { sys.out.print_line("[${l}] ${l.len()}") }
      }
      Ok(None) => { break }
      Err(e) => { sys.out.print_line(e.message) }
    }
  }
  sys.out.print_line("lines=${n} total=${total}")
}
"#;

const ITER: &str = r#"import std.iter.{Iter}

fn main(sys: System) -> Unit {
  for (i, line) in sys.stdin.lines().enumerate().take(3) {
    match line {
      Ok(l) => sys.out.print_line("${i} [${l}]")
      Err(e) => sys.out.print_line(e.message)
    }
  }
  sys.out.print_line("${sys.stdin.read_line()}")
}
"#;

const MIX: &str = r#"fn main(sys: System) -> Unit {
  sys.out.print_line("${sys.stdin.read_line()}")
  match sys.stdin.read_bytes() {
    Ok(b) => sys.out.print_line("${b.len()} ${b.to_text_lossy()}")
    Err(e) => sys.out.print_line(e.message)
  }
  sys.out.print_line("${sys.stdin.read_line()} ${sys.stdin.read_text()} ${sys.stdin.read_bytes()}")
}
"#;

const TEXT: &str = r#"fn main(sys: System) -> Unit {
  match sys.stdin.read_text() {
    Ok(t) => sys.out.print_line("ok ${t.len()}")
    Err(e) => sys.out.print_line(e.message)
  }
}
"#;

const TASKS: &str = r#"fn main(sys: System) -> Unit {
  sys.out.print("name? ")
  scope(deadline: none) { s =>
    let reader = s.spawn(fn() {
      match sys.stdin.read_line() {
        Ok(Some(l)) => sys.out.print_line("got ${l}")
        _ => sys.out.print_line("nothing")
      }
    })
    let other = s.spawn(fn() { sys.out.print_line("meanwhile") })
    reader.join()
    other.join()
  }
}
"#;

fn have(cc: &str) -> bool {
    Command::new(cc).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn have_llvm() -> bool {
    ["22", "21", "20", "19", "18", "17"].iter().any(|v| have(&format!("llc-{v}"))) || have("llc")
}

/// How to run `src`: with the interpreter and as an executable of each backend there is.
fn programs(name: &str, src: &str) -> Vec<(String, PathBuf, Vec<PathBuf>)> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stdin");
    std::fs::create_dir_all(&dir).unwrap();
    let file: PathBuf = dir.join(format!("{name}.mz"));
    std::fs::write(&file, src).unwrap();
    let mizan = PathBuf::from(env!("CARGO_BIN_EXE_mizan"));
    let mut out = vec![("run".to_string(), mizan.clone(), vec![PathBuf::from("run"), file.clone()])];
    for (backend, there) in [("c", have("cc")), ("llvm", have_llvm())] {
        if !there {
            eprintln!("skipping the {backend} backend: no compiler");
            continue;
        }
        let exe = dir.join(format!("{name}-{backend}"));
        let o = Command::new(&mizan).arg("build").arg(&file).arg("--backend").arg(backend).arg("-o").arg(&exe).output().unwrap();
        assert!(o.status.success(), "{backend}: {}", String::from_utf8_lossy(&o.stderr));
        out.push((backend.to_string(), exe, Vec::new()));
    }
    out
}

fn feed(exe: &Path, args: &[PathBuf], input: &[u8]) -> String {
    let mut c = Command::new(exe).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut to = c.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || to.write_all(&input));
    let o = c.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(o.status.success());
    String::from_utf8(o.stdout).unwrap()
}

fn check(name: &str, src: &str, cases: &[(&[u8], &str)]) {
    for (who, exe, args) in programs(name, src) {
        for (input, expected) in cases {
            assert_eq!(feed(&exe, &args, input), *expected, "{who}: {}", String::from_utf8_lossy(&input[..input.len().min(80)]));
        }
    }
}

#[test]
fn lines() {
    let big: Vec<u8> = (0..200_000).flat_map(|i| format!("{i:09}\n").into_bytes()).chain(std::iter::repeat_n(b'x', 1_000_000)).collect();
    let big_out: String = (0..6).map(|i| format!("[{i:09}] 9\n")).collect::<String>() + "lines=200001 total=2800000\n";
    check("lines", LINES, &[
        (b"", "lines=0 total=0\n"),
        (b"a", "[a] 1\nlines=1 total=1\n"),
        (b"a\n", "[a] 1\nlines=1 total=1\n"),
        (b"\n\n", "[] 0\n[] 0\nlines=2 total=0\n"),
        // `\r\n` ends a line; a `\r` anywhere else belongs to it.
        (b"a\r\nbb\r\n\r\nc\rd\ne\r", "[a] 1\n[bb] 2\n[] 0\n[c\rd] 3\n[e\r] 2\nlines=5 total=8\n"),
        ("héllo\n".as_bytes(), "[héllo] 5\nlines=1 total=5\n"),
        // the line that is not UTF-8 is an error and is gone
        (b"\xff\xfe\nok\n", "standard input: invalid UTF-8 at byte offset 0\n[ok] 2\nlines=1 total=2\n"),
        (&big, &big_out),
    ]);
}

#[test]
fn lines_one_at_a_time() {
    check("iter", ITER, &[
        (b"", "Ok(None)\n"),
        // `take(3)` reads no fourth line.
        (b"a\r\n\nb\nc\n", "0 [a]\n1 []\n2 [b]\nOk(Some(\"c\"))\n"),
        // An error is the last value.
        (b"a\n\xff\nb\n", "0 [a]\nstandard input: invalid UTF-8 at byte offset 0\nOk(Some(\"b\"))\n"),
    ]);
}

#[test]
fn methods_share_the_buffer() {
    check("mix", MIX, &[
        (b"", "Ok(None)\n0 \nOk(None) Ok(\"\") Ok(Bytes())\n"),
        (b"one\ntwo\nthree", "Ok(Some(\"one\"))\n9 two\nthree\nOk(None) Ok(\"\") Ok(Bytes())\n"),
    ]);
}

#[test]
fn text() {
    check("text", TEXT, &[(b"", "ok 0\n"), (b"a\r\nb", "ok 4\n"), (b"ab\nc\xc3", "standard input: invalid UTF-8 at byte offset 4\n")]);
}

/// The prompt is written before the program waits, and other tasks run while it does.
#[test]
fn a_waiting_read_does_not_stop_other_tasks() {
    for (who, exe, args) in programs("tasks", TASKS) {
        let mut c = Command::new(&exe).args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(c.stdout.take().unwrap());
        let mut first = String::new();
        out.read_line(&mut first).unwrap();
        assert_eq!(first, "name? meanwhile\n", "{who}");
        c.stdin.take().unwrap().write_all(b"ada\n").unwrap();
        let mut rest = String::new();
        out.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "got ada\n", "{who}");
        assert!(c.wait().unwrap().success(), "{who}");
    }
}

const SOME: &str = r#"fn main(sys: System) -> Unit {
  let raw = sys.stdin.set_raw(true)
  var all = Bytes.empty()
  while true {
    match sys.stdin.read_some() {
      Ok(b) => {
        if b.is_empty() { break }
        all.append(b)
      }
      Err(e) => { sys.out.print_line(e.message) }
    }
  }
  sys.out.print_line("${raw} ${all.len()} ${all.to_text_lossy()}")
}
"#;

/// What is not a terminal has no raw mode; `read_some` gives all of it, a piece at a time.
#[test]
fn read_some() {
    check("some", SOME, &[(b"", "false 0 \n"), (b"a\nbc", "false 4 a\nbc\n")]);
}
