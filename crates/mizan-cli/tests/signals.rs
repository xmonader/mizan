//! `sys.signals` with real signals, in `mizan run` and in native programs: a server that asked
//! ends the requests in progress and returns, and a program that did not ask is ended as usual.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

fn have(cc: &str) -> bool {
    Command::new(cc).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// How to run `src`: with the interpreter and as an executable of each backend there is.
fn programs(name: &str, src: &str) -> Vec<(String, Command)> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("signals");
    std::fs::create_dir_all(&dir).unwrap();
    let file: PathBuf = dir.join(format!("{name}.mz"));
    std::fs::write(&file, src).unwrap();
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let mut run = Command::new(mizan);
    run.arg("run").arg(&file);
    let mut out = vec![("run".to_string(), run)];
    let llvm = ["22", "21", "20", "19", "18", "17"].iter().any(|v| have(&format!("llc-{v}"))) || have("llc");
    for (backend, there) in [("c", have("cc")), ("llvm", llvm)] {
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

/// A running program and its output, whose first line has been read.
fn start(mut cmd: Command) -> (Child, BufReader<ChildStdout>, String) {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    out.read_line(&mut first).unwrap();
    (child, out, first.trim_end().to_string())
}

fn send(child: &Child, signal: i32) {
    assert!(Command::new("kill").arg(format!("-{signal}")).arg(child.id().to_string()).status().unwrap().success());
}

/// The exit status and the rest of the output; a program that does not end fails the test.
fn end(mut child: Child, mut out: BufReader<ChildStdout>, how: &str) -> (std::process::ExitStatus, String) {
    let until = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > until {
            let _ = child.kill();
            panic!("{how}: the program did not end");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut rest = String::new();
    out.read_to_string(&mut rest).unwrap();
    (status, rest)
}

const SERVER: &str = r#"
import std.http.{HttpServer, Request, Response}

fn answer(req: Request) -> Response = Response.text(200, body: "got ${req.body.len()}")

fn main(sys: System) -> Unit {
  match sys.net.listen("127.0.0.1:0") {
    Ok(l) => {
      let server = HttpServer.new().with_signals(sys.signals, limit: 20.seconds)
      sys.out.print_line("${l.port()}")
      let _ = sys.out.flush()
      match server.serve(l, handler: answer) {
        Ok(_) => sys.out.print_line("stopped")
        Err(e) => sys.out.print_line(e.message())
      }
    }
    Err(e) => sys.out.print_line(e.message())
  }
}
"#;

#[test]
fn a_server_ends_the_requests_in_progress_and_returns() {
    for signal in [SIGINT, SIGTERM] {
        for (how, cmd) in programs(&format!("server{signal}"), SERVER) {
            let (child, out, port) = start(cmd);
            let addr = format!("127.0.0.1:{port}");
            let mut slow = TcpStream::connect(&addr).unwrap();
            slow.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            slow.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\n12345").unwrap();
            std::thread::sleep(Duration::from_millis(300));
            send(&child, signal);
            // The server stops accepting while the request is still on its way.
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                std::thread::sleep(Duration::from_millis(50));
                let Ok(mut late) = TcpStream::connect(&addr) else { break };
                late.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
                let _ = late.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
                let mut got = String::new();
                if late.read_to_string(&mut got).is_err() || got.is_empty() {
                    break;
                }
                assert!(Instant::now() < until, "{how}: still serving new connections");
            }
            slow.write_all(b"67890").unwrap();
            let mut answer = String::new();
            slow.read_to_string(&mut answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("got 10"), "{how}: {answer}");
            let (status, rest) = end(child, out, &how);
            assert_eq!((status.code(), rest.as_str()), (Some(0), "stopped\n"), "{how}");
        }
    }
}

#[test]
fn a_wait_in_a_task_and_a_second_signal() {
    let src = "fn main(sys: System) -> Unit {\n  sys.signals.watch()\n  sys.out.print_line(\"ready\")\n  let _ = sys.out.flush()\n  scope(deadline: none) { s =>\n    let waiter = s.spawn(fn() {\n      while not sys.signals.wait(1.minutes) {}\n      \"asked\"\n    })\n    sys.out.print_line(waiter.join())\n    let _ = sys.out.flush()\n  }\n  sys.clock.sleep(30.seconds)\n  sys.out.print_line(\"slept\")\n}\n";
    for (how, cmd) in programs("twice", src) {
        let (child, mut out, first) = start(cmd);
        assert_eq!(first, "ready", "{how}");
        send(&child, SIGTERM);
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert_eq!(line, "asked\n", "{how}");
        send(&child, SIGTERM);
        let (status, rest) = end(child, out, &how);
        assert_eq!((status.signal(), rest.as_str()), (Some(SIGTERM), ""), "{how}");
    }
}

/// `sys.signals` changes nothing until the program uses it.
#[test]
fn a_program_that_does_not_ask_is_ended_by_the_signal() {
    let src = "fn main(sys: System) -> Unit {\n  sys.out.print_line(\"ready\")\n  let _ = sys.out.flush()\n  sys.clock.sleep(30.seconds)\n}\n";
    for signal in [SIGINT, SIGTERM] {
        for (how, cmd) in programs(&format!("default{signal}"), src) {
            let (child, out, _) = start(cmd);
            send(&child, signal);
            assert_eq!(end(child, out, &how).0.signal(), Some(signal), "{how}");
        }
    }
}

/// The two services among the examples, signalled while a request is on its way.
#[test]
fn the_example_services_stop_cleanly() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("signals");
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("ledger.db");
    let examples: [(&str, Vec<String>, &str); 2] = [
        ("examples/ledger", vec!["serve".into(), "0".into(), db.display().to_string()], ""),
        ("pkg/web/examples/notes", vec!["serve".into(), "0".into(), "quiet".into()], "stopped\n"),
    ];
    for (project, args, last) in examples {
        let _ = std::fs::remove_file(&db);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mizan"));
        cmd.arg("run").arg(root.join(project)).args(&args).env("LEDGER_KEYS", "shop:some-secret-of-16-chars-or-more");
        cmd.stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = cmd.spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let port = loop {
            let mut line = String::new();
            assert!(out.read_line(&mut line).unwrap() > 0, "{project}: no address");
            if let Some((_, port)) = line.trim_end().split_once("127.0.0.1:") {
                break port.to_string();
            }
        };
        let mut slow = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        slow.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        slow.write_all(b"POST /nothing HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\n12").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        send(&child, SIGTERM);
        std::thread::sleep(Duration::from_millis(200));
        slow.write_all(b"34").unwrap();
        let mut answer = String::new();
        slow.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 4"), "{project}: {answer}");
        let (status, rest) = end(child, out, project);
        assert_eq!((status.code(), rest.as_str()), (Some(0), last), "{project}");
    }
}
