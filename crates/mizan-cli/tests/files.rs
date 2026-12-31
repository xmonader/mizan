//! Open files on the real file system (std.file, docs/stdlib.md): the same output from the
//! interpreter, C and LLVM, locks between processes, and the confinement of `under`.
#![cfg(unix)]

#[path = "support/loopback.rs"]
mod loopback;

use loopback::{backends, command, out, write_prog};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

const PROGRAM: &str = r#"
import std.fs.{FsError}
import std.file.{File}

fn said(sink r: Result[File, FsError]) -> String = match r {
  Ok(f) => "opened"
  Err(e) => e.message()
}

fn show[T](r: Result[T, FsError]) -> String = match r {
  Ok(v) => "ok ${v}"
  Err(e) => e.message()
}

fn data(fs: Fs, out: Out) -> Result[Unit, FsError] {
  let p = Path.from("data.db")
  out.print_line(said(File.open(fs, path: p)))
  let f = File.create_new(fs, path: p)?
  out.print_line(said(File.create_new(fs, path: p)))
  f.write_at(0, data: Bytes.from_text("hello world"))?
  f.write_at(20, data: Bytes.from_text("end"))?
  out.print_line("len ${f.len()?}: ${f.read_at(0, count: 5)?.to_text()} ${f.read_at(18, count: 100)?.len()} ${f.read_at(100, count: 4)?.len()}")
  f.set_len(5)?
  f.sync()?
  f.sync_data()?
  fs.sync_dir(Path.from("."))?
  out.print_line(show(fs.sync_dir(p)))
  out.print_line(show(fs.sync_dir(Path.from("nope"))))
  out.print_line(show(fs.read_text(p)))
  let r = File.open_read(fs.read_only(), path: p)?
  out.print_line(show(r.write_at(0, data: Bytes.from_text("x"))))
  out.print_line(show(r.try_lock()))
  out.print_line(show(f.try_lock()))
  out.print_line(show(r.try_lock_shared()))
  f.unlock()?
  out.print_line(show(r.try_lock_shared()))
  out.print_line(show(f.try_lock()))
  r.close()
  out.print_line(show(f.try_lock()))
  // A handle follows its file, not the name.
  fs.rename(p, Path.from("moved"))?
  f.write_at(0, data: Bytes.from_text("HELLO"))?
  fs.remove_file(Path.from("moved"))?
  out.print_line("${f.read_at(0, count: 100)?.to_text()} ${fs.exists(Path.from("moved"))}")
  Ok(())
}

fn confined(fs: Fs, out: Out) -> Result[Unit, FsError] {
  let inner = fs.under(Path.from("root"))
  for p in ["../outside", "/etc/passwd", "escape", "dangling", "up/outside"] {
    out.print_line(said(File.open(inner, path: Path.from(p))))
    out.print_line(said(File.open_or_create(inner, path: Path.from(p))))
    out.print_line(said(File.open_read(inner.read_only(), path: Path.from(p))))
  }
  out.print_line(said(File.open(inner, path: Path.from("sub"))))
  out.print_line(said(File.open_read(inner.read_only(), path: Path.from("sub"))))
  out.print_line(said(File.open_or_create(inner, path: Path.from("no/such"))))
  out.print_line(said(File.open_read(fs.read_only(), path: Path.from("pipe"))))
  out.print_line(show(inner.sync_dir(Path.from("up"))))
  out.print_line("${fs.metadata(Path.from("outside"))} ${fs.metadata(Path.from("root/escape"))}")
  Ok(())
}

fn main(sys: System) {
  match data(sys.fs, out: sys.out) {
    Ok(_) => {}
    Err(e) => sys.out.print_line("FAIL " + e.message())
  }
  match confined(sys.fs, out: sys.out) {
    Ok(_) => {}
    Err(e) => sys.out.print_line("FAIL " + e.message())
  }
}
"#;

const EXPECTED: &str = r#"data.db: not found
data.db: already exists
len 23: Ok("hello") 5 0
data.db: Not a directory (os error 20)
nope: not found
ok hello
data.db: permission denied
data.db: permission denied
ok true
ok false
ok true
ok false
ok true
Ok("HELLO") false
../outside: path escapes the root
../outside: path escapes the root
../outside: path escapes the root
/etc/passwd: path escapes the root
/etc/passwd: path escapes the root
/etc/passwd: path escapes the root
escape: path escapes the root
escape: path escapes the root
escape: path escapes the root
dangling: path escapes the root
dangling: path escapes the root
dangling: path escapes the root
up/outside: path escapes the root
up/outside: path escapes the root
up/outside: path escapes the root
sub: is a directory
sub: is a directory
no/such: not found
pipe: not a regular file
up: path escapes the root
Ok(FileInfo(size: 6, is_dir: false, is_link: false)) Ok(FileInfo(size: 6, is_dir: false, is_link: true))
"#;

/// A fresh folder with links that lead out of `root`, and a named pipe.
fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mizan-files-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root/sub")).unwrap();
    std::fs::write(dir.join("outside"), "secret").unwrap();
    for (target, link) in [("../outside", "root/escape"), ("../nothing", "root/dangling"), ("..", "root/up")] {
        std::os::unix::fs::symlink(target, dir.join(link)).unwrap();
    }
    assert!(std::process::Command::new("mkfifo").arg(dir.join("pipe")).status().unwrap().success());
    dir
}

#[test]
fn open_files_behave_the_same_on_every_backend() {
    let p = write_prog("files", PROGRAM);
    for b in backends() {
        let dir = folder("same");
        let mut c = command(b, &p);
        c.current_dir(&dir);
        let (code, stdout, stderr) = out(c);
        assert_eq!((code, stdout.as_str()), (0, EXPECTED), "{b:?}: {stderr}");
        assert_eq!(std::fs::read_to_string(dir.join("outside")).unwrap(), "secret", "{b:?}");
        assert!(!dir.join("nothing").exists(), "{b:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Holds the lock until a line arrives on standard input.
const HOLDER: &str = r#"
import std.file.{File}
import std.io.{In}

fn main(sys: System) {
  match File.open_or_create(sys.fs, path: Path.from("lock")) {
    Ok(f) => {
      let _ = f.try_lock()
      sys.out.print_line("locked")
      let _ = sys.stdin.read_line()
    }
    Err(e) => sys.out.print_line(e.message())
  }
}
"#;

const WAITER: &str = r#"
import std.file.{File}

fn main(sys: System) {
  match File.open(sys.fs, path: Path.from("lock")) {
    Ok(f) => {
      sys.out.print_line("${f.try_lock()} ${f.lock_shared(30.millis)}")
      sys.out.print_line("waiting")
      sys.out.print_line("${f.lock(20.seconds)}")
    }
    Err(e) => sys.out.print_line(e.message())
  }
}
"#;

const SIBLING: &str = r#"
import std.file.{File}
import std.fs.{FsError}

fn wait(sink f: File) {
  let _ = f.lock(60.seconds)
}

fn fail() -> Int {
  let none: List[Int] = []
  none[0]
}

fn run(fs: Fs) -> Result[Unit, FsError] {
  let a = File.open_or_create(fs, path: Path.from("lock"))?
  let b = File.open_or_create(fs, path: Path.from("lock"))?
  let _ = a.try_lock()
  scope(deadline: 120.seconds) { s =>
    let _ = s.spawn(fn() => wait(b))
    let _ = s.spawn(fn() => fail())
  }
  Ok(())
}

fn main(sys: System) {
  let _ = run(sys.fs)
}
"#;

#[test]
fn a_lock_holds_between_processes_and_cancellation_ends_the_wait() {
    let holder = write_prog("lock_holder", HOLDER);
    let waiter = write_prog("lock_waiter", WAITER);
    let sibling = write_prog("lock_sibling", SIBLING);
    for b in backends() {
        let dir = folder("lock");
        let mut c = command(b, &holder);
        let mut held = c.current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut said = BufReader::new(held.stdout.take().unwrap()).lines();
        assert_eq!(said.next().unwrap().unwrap(), "locked", "{b:?}");
        let mut c = command(b, &waiter);
        let mut waiting = c.current_dir(&dir).stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(waiting.stdout.take().unwrap()).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "Ok(false) Ok(false)", "{b:?}");
        assert_eq!(lines.next().unwrap().unwrap(), "waiting", "{b:?}");
        held.stdin.take().unwrap().write_all(b"go\n").unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "Ok(true)", "{b:?}");
        assert!(held.wait().unwrap().success() && waiting.wait().unwrap().success(), "{b:?}");

        let mut c = command(b, &sibling);
        c.current_dir(&dir);
        let start = std::time::Instant::now();
        let (code, _, stderr) = out(c);
        assert!(code != 0 && stderr.contains("out of bounds"), "{b:?}: {code} {stderr}");
        assert!(start.elapsed().as_secs() < 30, "{b:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn only_std_file_reaches_the_handle() {
    let (code, said) = loopback::check(
        "file_handle",
        "import std.file.{File}\nfn peek(f: File) -> Int {\n  let _ = f.handle.len()\n  0\n}\nfn main() {}\n",
    );
    assert!(code != 0 && said.contains("private to `std.file`"), "{said}");
    let (code, said) = loopback::check(
        "file_handle_copy",
        "import std.file.{File}\nfn twin(f: File) -> File = File(handle: f.handle)\nfn main() {}\n",
    );
    assert!(code != 0 && said.contains("private to `std.file`"), "{said}");
}

/// What a capability narrowed with `under` makes of things that are not regular files, and what
/// the unnarrowed one still reads.
const SPECIAL: &str = r#"
import std.fs.{FsError}
import std.file.{File}

fn said[T](r: Result[T, FsError]) -> String = match r {
  Ok(_) => "done"
  Err(e) => e.message()
}

fn opened(sink r: Result[File, FsError]) -> String = match r {
  Ok(f) => "opened"
  Err(e) => e.message()
}

fn main(sys: System) {
  let root = sys.fs.under(Path.from("root"))
  let out = sys.out
  for name in ["pipe", "link", "socket"] {
    let p = Path.from(name)
    out.print_line(said(root.read_text(p)))
    out.print_line(said(root.read_bytes(p)))
    out.print_line(said(root.read_only().read_text(p)))
    out.print_line(said(root.write_text(p, "x")))
    out.print_line(said(root.append_bytes(p, data: Bytes.from_text("x"))))
  }
  out.print_line(opened(File.open_read(root.read_only(), path: Path.from("pipe"))))
  out.print_line(said(root.write_text(Path.from("plain"), "new")))
  out.print_line(said(root.append_text(Path.from("plain"), " more")))
  out.print_line("${root.read_text(Path.from("plain"))}")
  out.print_line("${sys.fs.read_text(Path.from("/dev/stdin"))}")
  out.print_line("${sys.fs.under(Path.from("/proc")).read_text(Path.from("version")).is_ok()}")
  out.print_line("${sys.fs.write_text(Path.from("/dev/null"), "x").is_ok()}")
}
"#;

#[test]
fn a_narrowed_file_system_takes_regular_files_only() {
    let p = write_prog("special", SPECIAL);
    let mut want = String::new();
    for name in ["pipe", "link", "socket"] {
        want.push_str(&format!("{name}: not a regular file\n").repeat(5));
    }
    want.push_str("pipe: not a regular file\ndone\ndone\nOk(\"new more\")\nOk(\"from the pipe\")\n");
    want.push_str(if cfg!(target_os = "linux") { "true\n" } else { "false\n" });
    want.push_str("true\n");
    for b in backends() {
        let dir = folder("special");
        assert!(std::process::Command::new("mkfifo").arg(dir.join("root/pipe")).status().unwrap().success());
        std::os::unix::fs::symlink("pipe", dir.join("root/link")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(dir.join("root/socket")).unwrap();
        let mut c = command(b, &p);
        c.current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"from the pipe").unwrap();
        // A read that waits for the other end of a pipe never ends.
        let start = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed().as_secs() > 60 {
                child.kill().unwrap();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let o = child.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{b:?}: {}", String::from_utf8_lossy(&o.stderr));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
