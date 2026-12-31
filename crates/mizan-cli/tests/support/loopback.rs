//! Helpers for the tests that run Mizan programs over loopback sockets (net.rs, http.rs).
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub fn write_prog(name: &str, src: &str) -> crate::tmp::TempDir {
    let p = crate::tmp::dir_in(Path::new(env!("CARGO_TARGET_TMPDIR")), &format!("net-{name}")).file(&format!("{name}.mz"));
    std::fs::write(&p, src).unwrap();
    p
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Backend {
    Interp,
    C,
    Llvm,
}

/// The interpreter, then each native backend whose tools are installed.
pub fn backends() -> Vec<Backend> {
    let ok = |t: &str| Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success());
    let mut v = vec![Backend::Interp];
    // Native Windows executables have no networking, `SecureRandom` or `Clock` (docs/platforms.md).
    if cfg!(windows) {
        eprintln!("note: running under `mizan run` only: native builds on Windows lack what this test needs");
        return v;
    }
    if ok("cc") {
        v.push(Backend::C);
    }
    if ok("clang") && ok("opt") && ok("llvm-link") {
        v.push(Backend::Llvm);
    }
    v
}

/// A command that runs the program `p` on `b` (building it first for a native backend).
pub fn command(b: Backend, p: &Path) -> Command {
    let mizan = env!("CARGO_BIN_EXE_mizan");
    if b == Backend::Interp {
        let mut c = Command::new(mizan);
        c.arg("run").arg(p);
        return c;
    }
    let exe = p.with_extension(format!("{b:?}.bin"));
    let o = Command::new(mizan).arg("build").args(["--backend", if b == Backend::C { "c" } else { "llvm" }]).arg(p).arg("-o").arg(&exe).output().expect("run mizan build");
    assert!(o.status.success(), "{b:?} build of {} failed: {}", p.display(), String::from_utf8_lossy(&o.stderr));
    Command::new(exe)
}

pub fn out(mut c: Command) -> (i32, String, String) {
    let o = c.output().expect("run program");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// Run the program on every backend; they must agree. Returns the interpreter's result.
pub fn run(name: &str, src: &str) -> (i32, String, String) {
    let p = write_prog(name, src);
    let mut first: Option<(i32, String, String)> = None;
    for b in backends() {
        let (code, o, e) = out(command(b, &p));
        let got = (code, o, strip_warnings(&e));
        match &first {
            None => first = Some(got),
            Some(want) => assert_eq!(&got, want, "{name}: the {b:?} backend differs from the interpreter"),
        }
    }
    first.unwrap()
}

/// `stderr` without the warnings `mizan run` prints while checking.
pub fn strip_warnings(stderr: &str) -> String {
    let mut out = String::new();
    let mut in_warning = false;
    for l in stderr.lines() {
        if l.starts_with("warning[") {
            in_warning = true;
            continue;
        }
        let t = l.trim_start();
        let part = t.starts_with("--> ") || t.starts_with('|') || t.starts_with("= ") || t.split_once(" |").is_some_and(|(n, _)| n.chars().all(|c| c.is_ascii_digit()));
        if in_warning && part {
            continue;
        }
        in_warning = false;
        out.push_str(l);
        out.push('\n');
    }
    out
}

pub fn check(name: &str, src: &str) -> (i32, String) {
    let p = write_prog(name, src);
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("check").arg(&p).output().expect("run mizan");
    (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// Start the program. It is there for as long as the second value is kept.
pub fn spawn(b: Backend, name: &str, src: &str) -> (Child, crate::tmp::TempDir) {
    let p = write_prog(name, src);
    let child = command(b, &p).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("run program");
    (child, p)
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Connect to a server that a Mizan program is starting, retrying for a few seconds.
pub fn connect(port: u16) -> TcpStream {
    let start = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                return s;
            }
            Err(e) if start.elapsed() > Duration::from_secs(10) => panic!("connect: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

pub fn exchange(port: u16, raw: &[u8]) -> String {
    let mut s = connect(port);
    s.write_all(raw).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

pub fn finish(c: Child) -> String {
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "server failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}
