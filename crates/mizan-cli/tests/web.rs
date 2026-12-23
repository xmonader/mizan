//! Servers on std.http and std.web driven over raw TCP (docs/web.md): the HTTP features fixture
//! (keep-alive, pipelining, chunked request bodies, streamed responses, size limits, idle
//! timeouts, a panicking handler) and the examples/web to-do service (JSON API on SQLite, an
//! HTML page from std.template, a form post, static files). Each runs in the interpreter and as a
//! native build from the C backend (and the LLVM backend when clang and llvm-link are present).
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Clone, Copy, Debug)]
enum Runner {
    Interp,
    C,
    Llvm,
}

fn runners() -> Vec<Runner> {
    let mut v = vec![Runner::Interp];
    if cfg!(windows) || Command::new("cc").arg("--version").output().is_err() {
        return v;
    }
    v.push(Runner::C);
    if Command::new("clang").arg("--version").output().is_ok() && Command::new("llvm-link").arg("--version").output().is_ok() {
        v.push(Runner::Llvm);
    }
    v
}

fn command(r: Runner, prog: &Path) -> Command {
    match r {
        Runner::Interp => {
            let mut c = Command::new(env!("CARGO_BIN_EXE_mizan"));
            c.arg("run").arg(prog).arg("--");
            c
        }
        Runner::C | Runner::Llvm => {
            let backend = if matches!(r, Runner::C) { "c" } else { "llvm" };
            let exe = std::env::temp_dir().join(format!("mizan-web-{}-{}-{backend}", std::process::id(), prog.file_stem().unwrap().to_string_lossy()));
            let b = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(prog).arg("-o").arg(&exe).args(["--backend", backend]).output().unwrap();
            assert!(b.status.success(), "{backend} build of {}: {}", prog.display(), String::from_utf8_lossy(&b.stderr));
            Command::new(exe)
        }
    }
}

/// Start `prog` (run from `dir`) with `args` and wait until it listens on `port`.
fn start(r: Runner, prog: &Path, dir: &Path, port: u16, args: &[&str]) -> Server {
    let mut cmd = command(r, prog);
    cmd.args(["--port", &port.to_string()]).args(args).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let s = Server(cmd.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "{r:?}: nothing listens on {port}");
        std::thread::sleep(Duration::from_millis(30));
    }
    s
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// Read one response from `rd`: a content-length body, a chunked body, or (without either) the
/// rest of the stream.
fn read_resp(rd: &mut BufReader<TcpStream>) -> Option<Resp> {
    let mut line = String::new();
    if rd.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let status = line.split_whitespace().nth(1)?.parse().ok()?;
    let mut headers = Vec::new();
    loop {
        line.clear();
        rd.read_line(&mut line).ok()?;
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':')?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
    }
    let mut body = Vec::new();
    let len = headers.iter().find(|(k, _)| k == "content-length").map(|(_, v)| v.parse::<usize>().unwrap());
    if status == 204 || status == 304 || status < 200 {
        // no body
    } else if let Some(n) = len {
        body.resize(n, 0);
        rd.read_exact(&mut body).ok()?;
    } else if headers.iter().any(|(k, v)| k == "transfer-encoding" && v.contains("chunked")) {
        loop {
            line.clear();
            rd.read_line(&mut line).ok()?;
            let n = usize::from_str_radix(line.trim(), 16).ok()?;
            let mut chunk = vec![0; n + 2];
            rd.read_exact(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
    } else {
        rd.read_to_end(&mut body).ok()?;
    }
    Some(Resp { status, headers, body: String::from_utf8(body).unwrap() })
}

fn conn(port: u16) -> (TcpStream, BufReader<TcpStream>) {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let r = BufReader::new(s.try_clone().unwrap());
    (s, r)
}

fn send(port: u16, raw: &str) -> Resp {
    let (mut s, mut r) = conn(port);
    s.write_all(raw.as_bytes()).unwrap();
    read_resp(&mut r).expect("a response")
}

fn req(method: &str, path: &str, body: &str, ctype: &str) -> String {
    format!("{method} {path} HTTP/1.1\r\nhost: t\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\n\r\n{body}", body.len())
}

#[test]
fn http_server_features() {
    let prog = root().join("crates/mizan-cli/tests/web/http_features.mz");
    for r in runners() {
        let port = free_port();
        let _srv = start(r, &prog, prog.parent().unwrap(), port, &[]);
        // keep-alive: three requests on one connection, the third pipelined behind the second
        let (mut s, mut rd) = conn(port);
        s.write_all(b"GET /a HTTP/1.1\r\nhost: t\r\n\r\n").unwrap();
        let a = read_resp(&mut rd).unwrap();
        assert_eq!((a.status, a.body.as_str()), (200, "GET /a 0 "), "{r:?}");
        s.write_all(b"POST /echo HTTP/1.1\r\nhost: t\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\nx-trailer: y\r\n\r\nGET /b HTTP/1.1\r\nhost: t\r\n\r\n").unwrap();
        let b = read_resp(&mut rd).unwrap();
        assert_eq!(b.body, "POST /echo 11 hello world", "{r:?} chunked request body");
        let c = read_resp(&mut rd).unwrap();
        assert_eq!(c.body, "GET /b 0 ", "{r:?} pipelined");
        // a streamed response: chunked on HTTP/1.1 and the connection stays usable
        s.write_all(b"GET /stream HTTP/1.1\r\nhost: t\r\n\r\n").unwrap();
        let st = read_resp(&mut rd).unwrap();
        assert_eq!(st.header("transfer-encoding"), Some("chunked"), "{r:?}");
        assert_eq!(st.body, "part 0\npart 1\npart 2\n\u{2713}\n", "{r:?}");
        s.write_all(b"GET /after HTTP/1.1\r\nhost: t\r\n\r\n").unwrap();
        assert_eq!(read_resp(&mut rd).unwrap().body, "GET /after 0 ", "{r:?}");
        // HTTP/1.0: the streamed body ends when the server closes
        let old = send(port, "GET /stream HTTP/1.0\r\n\r\n");
        assert_eq!((old.header("transfer-encoding"), old.body.as_str()), (None, "part 0\npart 1\npart 2\n\u{2713}\n"), "{r:?}");
        // limits: a declared body over 1024 bytes, a chunked one that grows past it, a header section over 1024
        assert_eq!(send(port, "POST /x HTTP/1.1\r\nhost: t\r\ncontent-length: 5000\r\n\r\n").status, 413, "{r:?}");
        let big = format!("POST /x HTTP/1.1\r\nhost: t\r\ntransfer-encoding: chunked\r\n\r\n400\r\n{}\r\n400\r\n{}\r\n0\r\n\r\n", "a".repeat(1024), "b".repeat(1024));
        assert_eq!(send(port, &big).status, 413, "{r:?}");
        let hdr = format!("GET / HTTP/1.1\r\nhost: t\r\nx-big: {}\r\n\r\n", "h".repeat(2000));
        assert!([431, 400].contains(&send(port, &hdr).status), "{r:?}");
        assert_eq!(send(port, "GET / HTTP/1.1\r\nhost: t\r\ncontent-length: 1\r\ncontent-length: 2\r\n\r\nab").status, 400, "{r:?} conflicting lengths");
        assert_eq!(send(port, "GET / HTTP/1.1\r\nhost: t\r\ntransfer-encoding: chunked\r\n\r\nzz\r\n").status, 400, "{r:?} bad chunk size");
        assert_eq!(send(port, "POST / HTTP/1.1\r\nhost: t\r\ntransfer-encoding: gzip\r\n\r\nxx").status, 501, "{r:?} unknown coding");
        assert_eq!(send(port, "GET / HTTP/2.0\r\nhost: t\r\n\r\n").status, 505, "{r:?}");
        // a handler that panics answers 500 and the server goes on
        assert_eq!(send(port, "GET /panic HTTP/1.1\r\nhost: t\r\n\r\n").status, 500, "{r:?}");
        assert_eq!(send(port, "GET /ok HTTP/1.1\r\nhost: t\r\n\r\n").status, 200, "{r:?}");
        // an idle connection is closed after the 400 ms idle timeout
        let (_s2, mut rd2) = conn(port);
        let t = Instant::now();
        let mut buf = [0u8; 16];
        let n = rd2.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "{r:?}");
        assert!(t.elapsed() >= Duration::from_millis(300) && t.elapsed() < Duration::from_secs(5), "{r:?} idle close after {:?}", t.elapsed());
        // the pooled client: reuse, a streamed body, parallel requests, a retry after the server closed an idle connection
        let o = command(r, &prog.with_file_name("client.mz")).args(["--port", &port.to_string()]).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&o.stdout),
            "200 GET /one 0\nidle 1\n200 POST /two 7 naïve ✓\n200 part 0\npart 1\npart 2\n✓\nidle 1\n200 GET /par/0 0\n200 GET /par/1 0\n200 GET /par/2 0\n200 GET /par/3 0\nidle after parallel true\n200 GET /after-idle 0\n",
            "{r:?} client\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

#[test]
fn todo_example() {
    let dir = root().join("examples/web");
    let prog = dir.join("todo.mz");
    let rs = runners();
    // the interpreter and one native build are enough for the example
    for r in rs.into_iter().take(2) {
        let db = std::env::temp_dir().join(format!("mizan-todo-{}-{r:?}.db", std::process::id()));
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", db.display()));
        }
        let port = free_port();
        let srv = start(r, &prog, &dir, port, &["--db", db.to_str().unwrap()]);
        let j = "application/json";
        let a = send(port, &req("POST", "/api/todos", r#"{"title": "  write <docs>  "}"#, j));
        assert_eq!((a.status, a.body.as_str()), (201, r#"{"id":1,"title":"write <docs>","done":false}"#), "{r:?}");
        assert_eq!(a.header("location"), Some("/api/todos/1"));
        let b = send(port, &req("POST", "/api/todos", r#"{"title": "Robert'); DROP TABLE todo;--"}"#, j));
        assert_eq!(b.status, 201, "{r:?}");
        assert_eq!(send(port, &req("POST", "/api/todos", r#"{"title": "   "}"#, j)).status, 422);
        assert_eq!(send(port, &req("POST", "/api/todos", r#"{"done": true}"#, j)).status, 422);
        assert_eq!(send(port, &req("POST", "/api/todos", "not json", j)).status, 400);
        let p = send(port, &req("PATCH", "/api/todos/1", r#"{"done": true}"#, j));
        assert_eq!(p.body, r#"{"id":1,"title":"write <docs>","done":true}"#, "{r:?}");
        assert_eq!(send(port, &req("PATCH", "/api/todos/99", r#"{"done": true}"#, j)).status, 404);
        let l = send(port, "GET /api/todos HTTP/1.1\r\nhost: t\r\n\r\n");
        assert_eq!(l.body, r#"[{"id":1,"title":"write <docs>","done":true},{"id":2,"title":"Robert'); DROP TABLE todo;--","done":false}]"#, "{r:?}");
        assert_eq!(send(port, "GET /api/todos/2 HTTP/1.1\r\nhost: t\r\n\r\n").status, 200);
        assert_eq!(send(port, "GET /api/todos/x HTTP/1.1\r\nhost: t\r\n\r\n").status, 400);
        let f = send(port, &req("POST", "/todos", "title=buy+milk+%26+eggs", "application/x-www-form-urlencoded"));
        assert_eq!((f.status, f.header("location")), (303, Some("/")), "{r:?}");
        let html = send(port, "GET / HTTP/1.1\r\nhost: t\r\n\r\n");
        assert_eq!(html.header("content-type"), Some("text/html; charset=utf-8"));
        assert!(html.body.contains("<title>To-do (2 open)</title>"), "{r:?}\n{}", html.body);
        assert!(html.body.contains("<li class=\"done\">write &lt;docs&gt;</li>"), "{}", html.body);
        assert!(html.body.contains("<li class=\"open\">buy milk &amp; eggs</li>"), "{}", html.body);
        let css = send(port, "GET /static/style.css HTTP/1.1\r\nhost: t\r\n\r\n");
        assert_eq!((css.status, css.header("content-type")), (200, Some("text/css; charset=utf-8")), "{r:?}");
        assert_eq!(send(port, "GET /static/../todo.mz HTTP/1.1\r\nhost: t\r\n\r\n").status, 404);
        assert_eq!(send(port, &req("DELETE", "/api/todos/2", "", j)).status, 204);
        assert_eq!(send(port, &req("DELETE", "/api/todos/2", "", j)).status, 404);
        assert_eq!(send(port, &req("PUT", "/api/todos/1", "{}", j)).status, 405);
        let huge = format!(r#"{{"title": "{}"}}"#, "x".repeat(20000));
        assert_eq!(send(port, &req("POST", "/api/todos", &huge, j)).status, 413);
        // concurrent clients, each with its own keep-alive connection
        std::thread::scope(|sc| {
            for i in 0..8 {
                sc.spawn(move || {
                    let (mut s, mut rd) = conn(port);
                    for k in 0..5 {
                        s.write_all(req("POST", "/api/todos", &format!(r#"{{"title": "t{i}-{k}"}}"#), j).as_bytes()).unwrap();
                        assert_eq!(read_resp(&mut rd).unwrap().status, 201);
                    }
                });
            }
        });
        let all = send(port, "GET /api/todos HTTP/1.1\r\nhost: t\r\n\r\n");
        assert_eq!(all.body.matches("\"id\":").count(), 42, "{r:?}");
        drop(srv);
        // the data is in the file: a new server sees it
        let port2 = free_port();
        let _srv2 = start(r, &prog, &dir, port2, &["--db", db.to_str().unwrap()]);
        assert!(send(port2, "GET /api/todos/1 HTTP/1.1\r\nhost: t\r\n\r\n").body.contains("write <docs>"));
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", db.display()));
        }
    }
}
