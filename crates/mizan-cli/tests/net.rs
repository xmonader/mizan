//! std.net and std.http over real loopback sockets (docs/net.md). Every program binds
//! 127.0.0.1 port 0 or a port picked by the test, so tests can run in parallel. Each program
//! runs in the interpreter and, when the tools are installed, as a native executable from the
//! C backend and from the LLVM backend; all of them must print the same thing.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn write_prog(name: &str, src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mizan-net-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.mz"));
    std::fs::write(&p, src).unwrap();
    p
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Backend {
    Interp,
    C,
    Llvm,
}

/// The interpreter, then each native backend whose tools are installed.
fn backends() -> Vec<Backend> {
    let ok = |t: &str| Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success());
    let mut v = vec![Backend::Interp];
    if ok("cc") {
        v.push(Backend::C);
    }
    if ok("clang") && ok("opt") && ok("llvm-link") {
        v.push(Backend::Llvm);
    }
    v
}

/// A command that runs the program `p` on `b` (building it first for a native backend).
fn command(b: Backend, p: &Path) -> Command {
    let mizan = env!("CARGO_BIN_EXE_mizan");
    if b == Backend::Interp {
        let mut c = Command::new(mizan);
        c.env("MIZAN_ENGINE", "interp");
        c.arg("run").arg(p);
        return c;
    }
    let exe = p.with_extension(format!("{b:?}.bin"));
    let o = Command::new(mizan).arg("build").args(["--backend", if b == Backend::C { "c" } else { "llvm" }]).arg(p).arg("-o").arg(&exe).output().expect("run mizan build");
    assert!(o.status.success(), "{b:?} build of {} failed: {}", p.display(), String::from_utf8_lossy(&o.stderr));
    Command::new(exe)
}

fn out(mut c: Command) -> (i32, String, String) {
    let o = c.output().expect("run program");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// Run the program on every backend; they must agree. Returns the interpreter's result.
fn run(name: &str, src: &str) -> (i32, String, String) {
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
fn strip_warnings(stderr: &str) -> String {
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

fn check(name: &str, src: &str) -> (i32, String) {
    let p = write_prog(name, src);
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("check").arg(&p).output().expect("run mizan");
    (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

fn spawn(b: Backend, name: &str, src: &str) -> Child {
    let p = write_prog(name, src);
    command(b, &p).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("run program")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Connect to a server that a Mizan program is starting, retrying for a few seconds.
fn connect(port: u16) -> TcpStream {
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

fn exchange(port: u16, raw: &[u8]) -> String {
    let mut s = connect(port);
    s.write_all(raw).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn finish(c: Child) -> String {
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "server failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn tcp_echo_between_two_tasks() {
    let (code, out, err) = run(
        "echo",
        r#"import std.net.{Net, NetError, TcpListener, TcpStream}

fn serve(l: TcpListener) -> Result[Int, NetError] {
  let c = l.accept()?
  var lines = 0
  while true {
    match c.read_line()? {
      Some(line) => {
        c.write_text(line.to_upper() + "\n")?
        lines += 1
      }
      None => {
        c.close()
        return Ok(lines)
      }
    }
  }
  Ok(lines)
}

fn client(net: Net, port: Int) -> Result[String, NetError] {
  let c = net.connect("127.0.0.1:${port}")?
  c.write_text("hello\r\nworld\n")?
  c.write([98, 121, 101, 10])?
  c.shutdown()
  var got = ""
  while true {
    let chunk = c.read(3)?
    if chunk.is_empty() { return Ok(got) }
    got = got + String.from_utf8(chunk)
  }
  Ok(got)
}

fn run(net: Net) -> Result[String, NetError] {
  let l = net.listen("127.0.0.1:0")?
  let port = l.port()
  scope(deadline: 10.seconds) { s =>
    let srv = s.spawn(fn() => serve(l))
    let got = client(net, port: port)?
    let n = srv.join()?
    Ok("${n} lines: " + got.replace("\n", "|"))
  }
}

fn main(sys: System) -> Unit {
  match run(sys.net) {
    Ok(s) => sys.out.print_line(s)
    Err(e) => sys.out.print_line(e.code() + " " + e.message())
  }
}
"#,
    );
    assert_eq!(out.trim(), "3 lines: HELLO|WORLD|BYE|", "exit {code}: {err}");
}

#[test]
fn udp_round_trip() {
    let (code, out, err) = run(
        "udp",
        r#"import std.net.{Net, NetError, Datagram, UdpSocket}

fn run(net: Net) -> Result[String, NetError] {
  let a = net.udp("127.0.0.1:0")?
  let b = net.udp("127.0.0.1:0")?
  a.set_timeout(5.seconds)
  b.set_timeout(5.seconds)
  a.send_text_to("ping", "127.0.0.1:${b.port()}")?
  let d = b.recv_from(1500)?
  b.send_to([112, 111, 110, 103], d.from)?
  let e = a.recv_from(1500)?
  Ok(d.text + " " + e.text + " ${e.data} " + (if e.from == b.local_addr() { "from b" } else { "from ?" }))
}

fn main(sys: System) -> Unit {
  match run(sys.net) {
    Ok(s) => sys.out.print_line(s)
    Err(e) => sys.out.print_line(e.code() + " " + e.message())
  }
}
"#,
    );
    assert_eq!(out.trim(), "ping pong [112, 111, 110, 103] from b", "exit {code}: {err}");
}

const HTTP_PAIR: &str = r#"import std.http.{Request, Response, HttpError, HttpLimits, http_get, http_request, http_serve_on}
import std.net.{Net, NetError, TcpListener}

fn hello(req: Request) -> Response {
  let who = req.query.get("name").or("?")
  Response.text(200, body: req.method + " " + req.path + " " + who + " [" + req.body + "] " + req.header("X-TEST").or("-")).with_header("X-Served-By", value: "mizan")
}

fn run(net: Net, l: TcpListener) -> Result[String, HttpError] {
  let port = l.port()
  scope(deadline: 10.seconds) { s =>
    let srv = s.spawn(fn() => http_serve_on(l, handler: hello, max_requests: Some(2), limits: HttpLimits.standard()))
    let a = http_get(net, url: "http://127.0.0.1:${port}/greet?name=x%20y&z")?
    var h: Map[String, String] = Map.empty()
    h["x-test"] = "yes"
    let b = http_request(net, method: "POST", url: "http://127.0.0.1:${port}/p%C3%A9", headers: h, body: "héllo")?
    srv.join()?
    Ok("${a.status} ${a.body} | ${b.status} ${b.body} ${b.header("Content-Length")} ${b.header("x-served-by")}")
  }
}

fn main(sys: System) -> Unit {
  match sys.net.listen("127.0.0.1:0") {
    Ok(l) => match run(sys.net, l: l) {
      Ok(s) => sys.out.print_line(s)
      Err(e) => sys.out.print_line("error: " + e.message())
    }
    Err(e) => sys.out.print_line("listen: " + e.message())
  }
}
"#;

#[test]
fn http_server_and_client_in_one_program() {
    let (code, out, err) = run("http_pair", HTTP_PAIR);
    assert_eq!(out.trim(), r#"200 GET /greet x y [] - | 200 POST /pé ? [héllo] yes Some("24") Some("mizan")"#, "exit {code}: {err}");
}

#[test]
fn http_client_reads_chunked_and_length_bodies() {
    for b in backends() {
        chunked_on(b);
    }
}

fn chunked_on(b: Backend) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let bodies: [&[u8]; 2] = [
            // "héllo, chunked world" with the two bytes of `é` in different chunks, a chunk
            // extension and a trailer.
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\n\r\n2\r\nh\xc3\r\n4;ext=1\r\n\xa9llo\r\nF\r\n, chunked world\r\n0\r\nX-Trailer: t\r\n\r\n",
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 7\r\n\r\nmissing",
        ];
        for b in bodies {
            let (mut s, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while !req.ends_with(b"\r\n\r\n") {
                let n = s.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            assert!(req.starts_with(b"GET /x HTTP/1.1\r\n"), "{}", String::from_utf8_lossy(&req));
            s.write_all(b).unwrap();
        }
    });
    let src = r#"import std.http.{Response, HttpError, http_get}
import std.net.{Net}

fn fetch(net: Net, url: String) -> String = match http_get(net, url: url) {
  Ok(r) => "${r.status} <" + r.body + "> ${r.header("x-trailer")}"
  Err(e) => "error: " + e.message()
}

fn main(sys: System) -> Unit {
  sys.out.print_line(fetch(sys.net, url: "http://127.0.0.1:PORT/x"))
  sys.out.print_line(fetch(sys.net, url: "http://127.0.0.1:PORT/x"))
  sys.out.print_line(fetch(sys.net, url: "ftp://example.com/"))
}
"#
    .replace("PORT", &port.to_string());
    let (code, out, err) = out(command(b, &write_prog(&format!("chunked_{b:?}"), &src)));
    server.join().unwrap();
    assert_eq!(
        out,
        "200 <héllo, chunked world> None\n404 <missing> None\nerror: bad URL `ftp://example.com/` (expected http:// or https://host[:port]/path)\n",
        "{b:?} exit {code}: {err}"
    );
}

fn server_src(port: u16, n: usize) -> String {
    format!(
        r#"import std.http.{{Request, Response, http_serve}}

fn echo(req: Request) -> Response = Response.text(200, body: "len ${{req.body.len()}}")

fn main(sys: System) -> Unit {{
  match http_serve(sys.net, addr: "127.0.0.1:{port}", handler: echo, max_requests: Some({n})) {{
    Ok(u) => sys.out.print_line("served")
    Err(e) => sys.out.print_line("error: " + e.message())
  }}
}}
"#
    )
}

#[test]
fn http_server_rejects_malformed_and_oversize_requests() {
    for b in backends() {
        limits_on(b);
    }
}

fn limits_on(b: Backend) {
    let port = free_port();
    let child = spawn(b, &format!("limits_{b:?}"), &server_src(port, 5));
    let bad = exchange(port, b"GARBAGE\r\n\r\n");
    assert!(bad.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{bad}");
    let bad_header = exchange(port, b"GET / HTTP/1.1\r\nno colon here\r\n\r\n");
    assert!(bad_header.starts_with("HTTP/1.1 400 "), "{bad_header}");
    let big = exchange(port, b"POST /up HTTP/1.1\r\nHost: x\r\nContent-Length: 5000000\r\n\r\n");
    assert!(big.starts_with("HTTP/1.1 413 Content Too Large\r\n"), "{big}");
    let long = format!("GET / HTTP/1.1\r\nX-Big: {}\r\n\r\n", "a".repeat(9000));
    let huge_header = exchange(port, long.as_bytes());
    assert!(huge_header.starts_with("HTTP/1.1 431 "), "{huge_header}");
    let fine = exchange(port, b"POST /up HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 5\r\n\r\nabcde");
    assert!(fine.starts_with("HTTP/1.1 200 OK\r\n") && fine.ends_with("len 5"), "{fine}");
    assert!(fine.to_ascii_lowercase().contains("connection: close"), "{fine}");
    assert_eq!(finish(child).trim(), "served");
}

#[test]
fn net_only_refuses_other_hosts_and_ports() {
    let (code, out, err) = run(
        "only",
        r#"import std.net.{Net, NetError, TcpListener}

fn show(r: Result[TcpListener, NetError]) -> String = match r {
  Ok(l) => "ok"
  Err(e) => e.code()
}

fn main(sys: System) -> Unit {
  let api = sys.net.only("api.example.com")
  match api.connect("127.0.0.1:80") {
    Ok(c) => sys.out.print_line("connected?!")
    Err(e) => sys.out.print_line(e.code() + ": " + e.message())
  }
  let local = sys.net.only("127.0.0.1").only_port(1)
  sys.out.print_line(show(local.listen("127.0.0.1:0")))
  sys.out.print_line(show(sys.net.only("127.0.0.1").listen("127.0.0.1:0")))
  sys.out.print_line(show(sys.net.only("127.0.0.1").only("10.0.0.1").listen("127.0.0.1:0")))
  sys.out.print_line(show(sys.net.listen("nonsense")))
  match sys.net.listen("127.0.0.1:0") {
    Ok(l) => {
      l.set_timeout(1.seconds)
      match l.accept() {
        Ok(c) => sys.out.print_line("accepted?!")
        Err(e) => sys.out.print_line(e.code())
      }
    }
    Err(e) => sys.out.print_line(e.code())
  }
  sys.out.print_line("${api}")
}
"#,
    );
    assert_eq!(
        out,
        "net.denied: connection to 127.0.0.1:80 (this Net allows host api.example.com) denied by the capability\nnet.denied\nok\nnet.denied\nnet.bad_address\nnet.timeout\n<Net: host api.example.com>\n",
        "exit {code}: {err}"
    );
}

#[test]
fn functions_without_net_cannot_reach_the_network() {
    let (code, out) = check(
        "purity",
        r#"import std.net.{Net, TcpStream, NetError}

fn sneaky() -> Result[TcpStream, NetError] = Net.connect("127.0.0.1:80")

fn main(sys: System) -> Unit {
  let r = sneaky()
}
"#,
    );
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("M0105") || out.contains("M0101"), "{out}");
    // `sys.net` exists only on `System`; the only way in is a parameter.
    let (code, out) = check("purity2", "fn f(x: Int) -> Int = x\n\nfn main() -> Unit {\n  let n = sys.net\n}\n");
    assert_eq!(code, 1, "{out}");
}

#[test]
fn wasm_target_rejects_net() {
    let p = write_prog("wasm", HTTP_PAIR);
    let out_bin = p.with_extension("wasm");
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["build", "--target", "wasm32-wasi"]).arg(&p).arg("-o").arg(&out_bin).output().expect("run mizan");
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(!o.status.success() && text.contains("M1205"), "{text}");
    assert!(!out_bin.exists());
}
