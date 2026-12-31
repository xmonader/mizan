//! std.tls and HTTPS against OpenSSL (docs/tls.md): Mizan programs as clients of
//! `openssl s_server` and as servers for `openssl s_client`, with a throw-away CA, plus the
//! negative cases (wrong host, untrusted CA, expired certificate, a record tampered with in
//! transit). Offline, on 127.0.0.1. Each test returns early when `openssl` is not installed.
#[path = "support/tmp.rs"]
mod tmp;

#[path = "../../mizan-tls/tests/support/pki.rs"]
mod pki;

#[path = "support/loopback.rs"]
mod loopback;

use pki::{openssl_bin, Pki};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn wait_port(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "nothing listens on port {port}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn s_server(p: &Pki, cert: &str, key: &str, extra: &[&str]) -> (Kill, u16) {
    let port = free_port();
    let mut args = vec!["s_server".to_string(), "-accept".into(), format!("127.0.0.1:{port}"), "-cert".into(), p.path(cert), "-key".into(), p.path(key), "-tls1_3".into(), "-www".into(), "-quiet".into()];
    args.extend(extra.iter().map(|s| s.to_string()));
    let c = Command::new(openssl_bin().unwrap()).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    wait_port(port);
    (Kill(c), port)
}

fn mizan_run(p: &Pki, name: &str, src: &str) -> Command {
    let file = p.dir.join(format!("{name}.mz"));
    std::fs::write(&file, src).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_mizan"));
    c.arg("run").arg(&file).current_dir(&p.dir);
    c
}

fn output(mut c: Command) -> (String, String) {
    let o = c.output().unwrap();
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

const CLIENT: &str = r#"import std.http.{Response, HttpError, HttpClient, HttpCall}
import std.tls.{TlsError, TlsClientConfig}
import std.fs.{Path}

fn fetch(sys: System, ca: String, url: String) -> String {
  let client = HttpClient.new().with_tls(TlsClientConfig.trusting(ca).with_server_name("NAME"))
  match client.send(sys.net.only("127.0.0.1"), call: HttpCall.get(url)) {
    Ok(r) => "${r.status} " + match r.body_text() {
      Ok(t) => if t.contains("TLSv1.3") { "tls13" } else { t }
      Err(e) => e.message()
    }
    Err(e) => match e {
      HttpTls(error: t) => match t {
        TlsCertificate(kind: k, detail: _) => "certificate " + k
        _ => t.code() + " " + t.message()
      }
      _ => e.message()
    }
  }
}

fn main(sys: System) -> Unit {
  match sys.fs.read_text(Path.from("CA")) {
    Ok(ca) => {
      sys.out.print_line(fetch(sys, ca: ca, url: "https://127.0.0.1:PORT/"))
    }
    Err(e) => {
      sys.out.print_line(e.message())
    }
  }
}
"#;

fn client(p: &Pki, port: u16, name: &str, ca: &str) -> String {
    let src = CLIENT.replace("PORT", &port.to_string()).replace("NAME", name).replace("\"CA\"", &format!("\"{ca}\""));
    let (out, err) = output(mizan_run(p, "client", &src));
    format!("{}{}", out.trim(), if out.trim().is_empty() { err } else { String::new() })
}

#[test]
fn mizan_https_client_against_s_server() {
    let Some(p) = Pki::new("cli-ok") else { return };
    for (cert, key, extra) in [
        ("ec.pem", "ec.key", vec![]),
        ("p384.pem", "p384.key", vec!["-groups".to_string(), "P-256".into()]),
        ("rsa.pem", "rsa.key", vec!["-cert_chain".to_string(), p.path("inter.pem")]),
        ("ec.pem", "ec.key", vec!["-ciphersuites".to_string(), "TLS_CHACHA20_POLY1305_SHA256".into()]),
    ] {
        let extra: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
        let (_srv, port) = s_server(&p, cert, key, &extra);
        assert_eq!(client(&p, port, "localhost", "ca.pem"), "200 tls13", "{cert} {extra:?}");
    }
}

#[test]
fn mizan_https_client_rejects_bad_certificates() {
    let Some(p) = Pki::new("cli-neg") else { return };
    let (_s, port) = s_server(&p, "ec.pem", "ec.key", &[]);
    assert_eq!(client(&p, port, "example.org", "ca.pem"), "certificate name_mismatch");
    assert_eq!(client(&p, port, "localhost", "other.pem"), "certificate unknown_issuer");
    let (_s, port) = s_server(&p, "expired.pem", "expired.key", &[]);
    assert_eq!(client(&p, port, "localhost", "ca.pem"), "certificate expired");
    let (_s, port) = s_server(&p, "untrusted.pem", "untrusted.key", &[]);
    assert_eq!(client(&p, port, "localhost", "ca.pem"), "certificate unknown_issuer");
    let (_s, port) = s_server(&p, "wrongname.pem", "wrongname.key", &[]);
    assert_eq!(client(&p, port, "localhost", "ca.pem"), "certificate name_mismatch");
    // A bundle that is not PEM is a configuration error, before any connection.
    std::fs::write(p.dir.join("junk.pem"), "not a certificate").unwrap();
    assert!(client(&p, port, "localhost", "junk.pem").starts_with("tls.config"), "{}", client(&p, port, "localhost", "junk.pem"));
}

const SERVER: &str = r#"import std.http.{Request, Response, HttpServer}
import std.tls.{TlsServerConfig}
import std.fs.{Path}

fn hello(req: Request) -> Response = Response.text(200, body: "hello " + req.path + " from mizan")

fn main(sys: System) -> Result[Unit, String] {
  let cert = sys.fs.read_text(Path.from("CERT")).map_err(fn(e) => e.message())?
  let key = sys.fs.read_text(Path.from("KEY")).map_err(fn(e) => e.message())?
  let tls = TlsServerConfig.new(cert, key_pem: key).with_alpn(["http/1.1"])
  let l = sys.net.tls_listen("127.0.0.1:PORT", tls).map_err(fn(e) => e.message())?
  sys.out.print_line("listening")
  HttpServer.new().with_max_requests(N).serve_tls(l, handler: hello).map_err(fn(e) => e.message())?
  sys.out.print_line("done")
  Ok(())
}
"#;

fn s_client(p: &Pki, port: u16, extra: &[&str]) -> String {
    let mut args = vec!["s_client".to_string(), "-connect".into(), format!("127.0.0.1:{port}"), "-CAfile".into(), p.path("ca.pem"), "-verify_return_error".into(), "-ign_eof".into(), "-servername".into(), "localhost".into()];
    args.extend(extra.iter().map(|s| s.to_string()));
    let mut c = Command::new(openssl_bin().unwrap()).args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(b"GET /hi HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let o = c.wait_with_output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn s_client_against_mizan_https_server() {
    let Some(p) = Pki::new("srv") else { return };
    for (cert, key) in [("ec.pem", "ec.key"), ("rsa-chain.pem", "rsa.key")] {
        let port = free_port();
        let src = SERVER.replace("PORT", &port.to_string()).replace("CERT", cert).replace("KEY", key).replace("requests(N)", "requests(2)");
        let mut cmd = mizan_run(&p, "server", &src);
        let child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut srv = Kill(child);
        // Output is buffered until exit: wait for the port. The probe connection fails its
        // handshake and is skipped, like the client below.
        wait_port(port);
        // A client that does not trust the server: the server skips it.
        let bad = s_client(&p, port, &["-verify_hostname", "example.org"]);

        assert!(!bad.contains("from mizan"), "{bad}");
        for extra in [vec!["-alpn", "http/1.1"], vec!["-ciphersuites", "TLS_AES_256_GCM_SHA384"]] {
            let text = s_client(&p, port, &extra);

            assert!(text.contains("Verify return code: 0 (ok)"), "{cert} {extra:?}:\n{text}");
            assert!(text.contains("HTTP/1.1 200 OK"), "{cert}:\n{text}");
            assert!(text.contains("hello /hi from mizan"), "{cert}:\n{text}");
        }
        let o = std::mem::replace(&mut srv.0, Command::new("true").spawn().unwrap()).wait_with_output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&o.stdout), "listening\ndone\n");
    }
}

const TAMPER: &str = r#"import std.tls.{TlsClientConfig}
import std.fs.{Path}

fn main(sys: System) -> Result[Unit, String] {
  let ca = sys.fs.read_text(Path.from("ca.pem")).map_err(fn(e) => e.message())?
  let c = sys.net.tls_connect_with("127.0.0.1:PORT", TlsClientConfig.trusting(ca).with_server_name("localhost")).map_err(fn(e) => e.message())?
  // The proxy in the test tampers with the first bytes from the server after a pause.
  sys.clock.sleep(400.millis)
  c.write_text("GET / HTTP/1.0\r\n\r\n").map_err(fn(e) => e.message())?
  match c.read_rest(1000000) {
    Ok(body) => sys.out.print_line("read ${body.len()} bytes")
    Err(e) => sys.out.print_line("error: " + e.message())
  }
  Ok(())
}
"#;

/// Copy bytes between `a` and `b`. Once the server side has been quiet for 150 ms after the
/// handshake flight, flip one bit in the next chunk from `b` to `a`.
fn proxy(a: TcpStream, b: TcpStream) {
    let (mut a2, mut b2) = (a.try_clone().unwrap(), b.try_clone().unwrap());
    let up = std::thread::spawn(move || {
        let mut a = a;
        let mut b = b;
        let _ = std::io::copy(&mut a, &mut b);
        let _ = b.shutdown(std::net::Shutdown::Write);
    });
    b2.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
    let (mut seen, mut armed) = (0usize, false);
    let mut buf = [0u8; 16384];
    loop {
        let n = match b2.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                armed = seen > 0;
                continue;
            }
            Err(_) => break,
        };
        if armed {
            buf[n - 1] ^= 0x01;
            armed = false;
            seen = 0;
        }
        seen += n;
        if a2.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    let _ = a2.shutdown(std::net::Shutdown::Write);
    let _ = up.join();
}

#[test]
fn mizan_client_detects_a_tampered_record() {
    let Some(p) = Pki::new("tamper") else { return };
    let (_s, sport) = s_server(&p, "ec.pem", "ec.key", &["-num_tickets", "0"]);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let pport = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (a, _) = l.accept().unwrap();
        let b = TcpStream::connect(("127.0.0.1", sport)).unwrap();
        proxy(a, b);
    });
    let (out, err) = output(mizan_run(&p, "tamper", &TAMPER.replace("PORT", &pport.to_string())));
    assert!(out.contains("error: tls: a TLS record failed authentication (bad_record_mac)"), "{out}{err}");
    t.join().unwrap();
}

const DOWNGRADE: &str = r#"import std.http.{Request, Response, HttpError, HttpClient, HttpCall, HttpServer}
import std.tls.{TlsClientConfig, TlsServerConfig, TlsListener}
import std.fs.{Path}

fn redirect(req: Request) -> Response = if req.path == "/here" {
  Response.text(200, body: "arrived " + req.header("authorization").or("-"))
} else {
  let to = if req.path == "/down" { "http://127.0.0.1:1/plain" } else { "/here" }
  Response.empty(302).with_header("location", value: to)
}

fn get(sys: System, client: HttpClient, url: String) -> String {
  let call = HttpCall.get(url).with_header("Authorization", value: "Bearer t")
  match client.send(sys.net, call: call) {
    Ok(r) => match r.body_text() {
      Ok(t) => "${r.status} " + t
      Err(e) => e.message()
    }
    Err(e) => e.code() + ": " + e.message()
  }
}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn run(sys: System, l: TlsListener, ca: String) {
  let base = "https://127.0.0.1:${l.port()}"
  let client = HttpClient.new().follow_redirects(5).with_tls(TlsClientConfig.trusting(ca))
  scope(deadline: 30.seconds) { s =>
    let srv = s.spawn(fn() => HttpServer.new().with_max_requests(3).serve_tls(l, handler: redirect))
    say(sys.out, s: get(sys, client: client, url: base + "/down"))
    say(sys.out, s: get(sys, client: client, url: base + "/up"))
    let _ = srv.join()
  }
}

fn main(sys: System) -> Result[Unit, String] {
  let ca = sys.fs.read_text(Path.from("ca.pem")).map_err(fn(e) => e.message())?
  let cert = sys.fs.read_text(Path.from("ec.pem")).map_err(fn(e) => e.message())?
  let key = sys.fs.read_text(Path.from("ec.key")).map_err(fn(e) => e.message())?
  let l = sys.net.tls_listen("127.0.0.1:0", TlsServerConfig.new(cert, key_pem: key)).map_err(fn(e) => e.message())?
  run(sys, l: l, ca: ca)
  Ok(())
}
"#;

#[test]
fn https_redirect_never_falls_back_to_http() {
    let Some(p) = Pki::new("down") else { return };
    let (out, err) = output(mizan_run(&p, "downgrade", DOWNGRADE));
    assert_eq!(out, "http.redirect: redirect refused: from https to http://127.0.0.1:1\n200 arrived Bearer t\n", "{err}");
}

#[test]
fn https_server_cuts_off_slow_handshakes_without_blocking_others() {
    let Some(p) = Pki::new("slow") else { return };
    let port = free_port();
    let src = SERVER
        .replace("PORT", &port.to_string())
        .replace("CERT", "ec.pem")
        .replace("KEY", "ec.key")
        .replace("with_max_requests(N)", "with_max_requests(2).with_max_connections(3).with_header_timeout(2.seconds).with_idle_timeout(100.millis)");
    let server = Kill(mizan_run(&p, "slow_server", &src).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap());
    wait_port(port);
    // Nothing at all, and a ClientHello that stops halfway and then drips.
    let slow = |first: &'static [u8], piece: &'static [u8]| {
        std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let start = Instant::now();
            s.write_all(first).unwrap();
            s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
            let mut buf = [0u8; 512];
            while start.elapsed() < Duration::from_secs(15) {
                match s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                        let _ = s.write_all(piece);
                    }
                    Err(_) => break,
                }
            }
            start.elapsed()
        })
    };
    let held = [slow(b"", b""), slow(b"\x16\x03\x01\x02\x00\x01", b"\x00")];
    std::thread::sleep(Duration::from_millis(200));
    let start = Instant::now();
    let got = s_client(&p, port, &[]);
    assert!(got.contains("hello /hi from mizan"), "{got}");
    assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
    for h in held {
        let t = h.join().unwrap();
        assert!(t > Duration::from_millis(1500) && t < Duration::from_secs(8), "{t:?}");
    }
    let got = s_client(&p, port, &[]);
    assert!(got.contains("hello /hi from mizan"), "{got}");
    drop(server);
}

// A STARTTLS-like exchange: both sides talk in the clear, then upgrade the same connection.
const STARTTLS: &str = r#"import std.fs.{Path}
import std.net.{Net, NetError, TcpStream}
import std.tls.{TlsError, TlsClientConfig, TlsServerConfig, TlsListener, TlsStream}

// Answer `STARTTLS` with `reply`, then do the server's side and send one line inside TLS.
fn server(l: TlsListener, reply: String) -> String {
  let c = match l.accept_tcp() {
    Ok(c) => c
    Err(e) => return e.code()
  }
  let _ = c.read_line()
  let _ = c.write_text(reply)
  match l.upgrade(c) {
    Ok(t) => {
      let got = match t.read_line() {
        Ok(Some(line)) => line
        Ok(None) => "end"
        Err(e) => e.code()
      }
      let _ = t.write_text("secret\n")
      got
    }
    Err(e) => e.code()
  }
}

fn client(net: Net, port: Int, name: String, config: TlsClientConfig) -> String {
  let c = match net.connect("127.0.0.1:${port}") {
    Ok(c) => c
    Err(e) => return e.code()
  }
  c.set_timeout(20.seconds)
  let _ = c.write_text("STARTTLS\n")
  match c.read_line() {
    Ok(_) => ()
    Err(e) => return e.code()
  }
  let out = match net.tls_upgrade(c, name, config) {
    Ok(t) => {
      let _ = t.write_text("hello\n")
      match t.read_line() {
        Ok(Some(line)) => "${t.version()} for ${t.server_name()}: ${line}"
        Ok(None) => "end"
        Err(e) => e.code()
      }
    }
    Err(e) => match e {
      TlsCertificate(kind: k, detail: _) => "certificate " + k
      TlsConfig(message: m) => m
      _ => e.code()
    }
  }
  // The plain stream is gone, however the upgrade ended.
  match c.read(1) {
    Ok(_) => out + " (still open)"
    Err(e) => out + " (" + e.code() + ")"
  }
}

fn round(
  net: Net,
  l: TlsListener,
  reply: String,
  name: String,
  config: TlsClientConfig,
) -> String {
  scope(deadline: 30.seconds) { s =>
    let srv = s.spawn(fn() => server(l, reply: reply))
    let got = client(net, port: l.port(), name: name, config: config)
    let _ = srv.join()
    got
  }
}

fn pem(sys: System, name: String) -> String = match sys.fs.read_text(Path.from(name)) {
  Ok(t) => t
  Err(e) => e.message()
}

fn main(sys: System) -> Unit {
  let tls = TlsServerConfig.new(pem(sys, name: "ec.pem"), key_pem: pem(sys, name: "ec.key"))
  let ca = TlsClientConfig.trusting(pem(sys, name: "ca.pem"))
  let other = TlsClientConfig.trusting(pem(sys, name: "other.pem"))
  let net = sys.net.only("127.0.0.1")
  match net.tls_listen("127.0.0.1:0", tls) {
    Ok(l) => {
      sys.out.print_line(round(net, l: l, reply: "OK\n", name: "localhost", config: ca))
      sys.out.print_line(round(net, l: l, reply: "OK\n", name: "example.org", config: ca))
      sys.out.print_line(
        round(net, l: l, reply: "OK\n", name: "example.org", config: ca.with_server_name("localhost")),
      )
      sys.out.print_line(round(net, l: l, reply: "OK\n", name: "localhost", config: other))
      sys.out.print_line(round(net, l: l, reply: "OK\ninjected\n", name: "localhost", config: ca))
    }
    Err(e) => sys.out.print_line(e.message())
  }
}
"#;

#[test]
fn a_client_upgrades_an_open_connection() {
    let Some(p) = Pki::new("starttls") else { return };
    let file = p.dir.join("starttls.mz");
    std::fs::write(&file, STARTTLS).unwrap();
    let want = "TLSv1.3 for Some(\"localhost\"): secret (net.closed)\n\
                certificate name_mismatch (net.closed)\n\
                TLSv1.3 for Some(\"localhost\"): secret (net.closed)\n\
                certificate unknown_issuer (net.closed)\n\
                the stream holds bytes that arrived before the handshake (net.closed)";
    for b in loopback::backends() {
        let mut c = loopback::command(b, &file);
        c.current_dir(&p.dir);
        let (code, out, err) = loopback::out(c);
        assert_eq!(out.trim(), want, "{b:?}: exit {code}: {err}");
    }
}

const DUPLEX: &str = r#"import std.net.{Net, TcpStream}
import std.tls.{TlsStream, TlsClientConfig, TlsServerConfig}
import std.fs.{Path}

fn pem(sys: System, name: String) -> String = match sys.fs.read_text(Path.from(name)) {
  Ok(t) => t
  Err(e) => e.message()
}

fn pump(c: TlsStream) -> Bool {
  for _ in 0..<200 {
    if c.write(Bytes.zeros(10000)).is_err() { return false }
  }
  true
}

fn drain(c: TlsStream) -> Int {
  var total = 0
  while total < 2000000 {
    match c.read(65536) {
      Ok(b) => {
        if b.is_empty() { break }
        total += b.len()
      }
      Err(_) => break
    }
  }
  total
}

fn serve(l: TlsListener) -> Int {
  match l.accept() {
    Ok(c) => {
      scope(deadline: 30.seconds) { t =>
        let reader = t.spawn(fn() => drain(c))
        let _sent = pump(c)
        reader.join()
      }
    }
    Err(_) => 0
  }
}

fn main(sys: System) -> Unit {
  let tls = TlsServerConfig.new(pem(sys, name: "ec.pem"), key_pem: pem(sys, name: "ec.key"))
  let config = TlsClientConfig.trusting(pem(sys, name: "ca.pem")).with_server_name("localhost")
  let net = sys.net.only("127.0.0.1")
  let l = match net.tls_listen("127.0.0.1:0", tls) {
    Ok(l) => l
    Err(e) => {
      sys.out.print_line(e.message())
      return
    }
  }
  let port = l.port()
  scope(deadline: 30.seconds) { s =>
    let server = s.spawn(fn() => serve(l))
    match net.tls_connect_with("127.0.0.1:${port}", config) {
      Ok(c) => {
        // The reader is waiting for the server before anything is written.
        let reader = s.spawn(fn() => drain(c))
        let writer = s.spawn(fn() => pump(c))
        let _sent = writer.join()
        sys.out.print_line("client got ${reader.join()}, server got ${server.join()}")
      }
      Err(e) => sys.out.print_line(e.message())
    }
  }
}
"#;

#[test]
fn one_task_reads_a_tls_stream_while_another_writes_it() {
    let Some(p) = Pki::new("duplex") else { return };
    let file = p.dir.join("duplex.mz");
    std::fs::write(&file, DUPLEX).unwrap();
    for b in loopback::backends() {
        let mut c = loopback::command(b, &file);
        c.current_dir(&p.dir);
        let (code, out, err) = loopback::out(c);
        assert_eq!(out.trim(), "client got 2000000, server got 2000000", "{b:?}: exit {code}: {err}");
    }
}

/// TLS streams used by several tasks, with cancels and closes in the middle, and streams used
/// after the task that made their handshake ended: std.tls, HTTPS and HTTP/2, under
/// AddressSanitizer and ThreadSanitizer on the parallel schedule (`tls_tasks/main.mz`).
#[cfg(unix)]
#[test]
fn tls_streams_shared_between_tasks_are_clean_under_sanitizers() {
    use std::os::unix::fs::PermissionsExt;
    let Some(p) = Pki::new("tasks") else {
        eprintln!("openssl not found: skipped");
        return;
    };
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    std::fs::create_dir_all(p.dir.join("src")).unwrap();
    std::fs::write(p.dir.join("src/main.mz"), include_str!("tls_tasks/main.mz")).unwrap();
    let manifest = format!("[package]\nname = \"tls_tasks\"\nversion = \"0.1.0\"\n\n[dependencies]\nhttp2 = {{ path = \"{}\", allow = [\"Net\", \"Clock\"] }}\n", root.join("pkg/http2").display());
    std::fs::write(p.dir.join("mizan.toml"), manifest).unwrap();
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let o = Command::new(mizan).args(["pkg", "lock", "."]).current_dir(&p.dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // Where it can, without the address randomization that ThreadSanitizer cannot live with.
    let run = |exe: &std::path::Path| {
        let setarch = Command::new("setarch").args(["-R", "true"]).output().is_ok_and(|o| o.status.success());
        let mut c = if setarch { Command::new("setarch") } else { Command::new(exe) };
        if setarch {
            c.arg("-R").arg(exe);
        }
        c.current_dir(&p.dir).env("MIZAN_SCHEDULE", "parallel").env("ASAN_OPTIONS", "detect_leaks=0");
        c
    };
    for sanitizer in ["address", "thread"] {
        let probe = p.dir.join("probe");
        std::fs::write(p.dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
        let built = Command::new(&cc).arg(format!("-fsanitize={sanitizer}")).arg("-o").arg(&probe).arg(p.dir.join("probe.c")).output().is_ok_and(|o| o.status.success());
        if !built || !run(&probe).output().is_ok_and(|o| o.status.success()) {
            eprintln!("`{cc} -fsanitize={sanitizer}` is not available: skipped");
            continue;
        }
        let wrapper = p.dir.join(format!("cc-{sanitizer}"));
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec {cc} \"$@\" -fsanitize={sanitizer} -g -fno-omit-frame-pointer -DMZ_REGION_CHECK\n")).unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exe = p.dir.join(format!("tls-{sanitizer}"));
        let o = Command::new(mizan).args(["build", ".", "-o"]).arg(&exe).env("CC", &wrapper).current_dir(&p.dir).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        for threads in ["1", "2", "12"] {
            let o = run(&exe).env("MIZAN_THREADS", threads).output().unwrap();
            let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            assert!(!err.contains("Sanitizer"), "{sanitizer}, {threads} threads:\n{err}");
            assert_eq!(out, "streams: 12 whole, server true\nhttps: 24 whole, served true\nh2: 60 whole, served true\n", "{sanitizer}, {threads} threads:\n{err}");
        }
    }
}
