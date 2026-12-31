//! std.http over real loopback sockets (docs/net.md). Every program runs in the interpreter
//! and, when the tools are installed, as a native executable from the C and LLVM backends; all
//! of them must print the same thing. The peers are Mizan itself, hand-written bytes from this
//! file, and Python and curl when they are installed.
#[path = "support/tmp.rs"]
mod tmp;

#[path = "support/loopback.rs"]
mod loopback;

use loopback::{backends, command, connect, exchange, finish, free_port, out, run, spawn, write_prog};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn installed(tool: &str) -> bool {
    let ok = Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipping the {tool} peer: {tool} is not installed");
    }
    ok
}

/// Read one request (head, and the body its Content-Length gives) off `s`.
fn read_request(s: &mut TcpStream) -> Vec<u8> {
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
            let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |v| v.parse().unwrap());
            if got.len() >= end + 4 + len {
                return got;
            }
        }
        let n = s.read(&mut buf).unwrap();
        if n == 0 {
            return got;
        }
        got.extend_from_slice(&buf[..n]);
    }
}

/// `accept`, but a client that never comes fails the test instead of hanging it.
fn accept(l: &TcpListener) -> TcpStream {
    l.set_nonblocking(true).unwrap();
    let start = std::time::Instant::now();
    loop {
        match l.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).unwrap();
                s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
                return s;
            }
            Err(e) if start.elapsed().as_secs() > 60 => panic!("accept: {e}"),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
}

/// Answer one connection per element of `replies`, then hand back the requests.
fn canned(l: TcpListener, replies: Vec<Vec<u8>>) -> std::thread::JoinHandle<Vec<String>> {
    std::thread::spawn(move || {
        replies
            .into_iter()
            .map(|reply| {
                let mut s = accept(&l);
                let req = read_request(&mut s);
                let _ = s.write_all(&reply);
                let _ = s.shutdown(std::net::Shutdown::Write);
                let mut rest = Vec::new();
                let _ = s.read_to_end(&mut rest);
                String::from_utf8_lossy(&req).into_owned()
            })
            .collect()
    })
}

fn listener() -> (TcpListener, u16) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

// ---- a server and a client in one program ----

const HTTP_PAIR: &str = r#"import std.http.{Request, Response, HttpError, HttpServer, HttpHeaders, HttpRouter, HttpClient, HttpCall, HttpDownload, http_get, http_post}
import std.json.{Json}
import std.net.{Net, TcpListener}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn user(req: Request) -> Response = Response.text(200, body: "user " + req.param("id").or("?") + " q=" + req.query_all("q").join(",") + " " + req.path)

fn files(req: Request) -> Response = Response.text(200, body: "file " + req.param("path").or("?"))

fn echo(req: Request) -> Response = Response.bytes(200, body: req.body).with_header("X-Type", value: req.header("content-TYPE").or("-"))

fn json(req: Request) -> Response = match req.body_json() {
  Ok(v) => Response.json(201, body: JsonObj(fields: [("got", v)]))
  Err(e) => Response.text(400, body: e.code())
}

fn cookies(req: Request) -> Response = Response.empty(204).with_added_header("Set-Cookie", value: "a=1").with_added_header("Set-Cookie", value: "b=2")

fn router() -> HttpRouter = HttpRouter.new().get("/users/:id", handler: user).get("/files/*path", handler: files).post("/echo", handler: echo).post("/json", handler: json).route("BREW", pattern: "/cookies", handler: cookies)

fn show(r: Result[Response, HttpError]) -> String = match r {
  Ok(x) => "${x.status} " + match x.body_text() {
    Ok(t) => t
    Err(e) => e.message()
  }
  Err(e) => e.message()
}

fn all_bytes() -> Bytes {
  var b = Bytes.empty()
  for i in 0..<256 {
    b.push(i)
  }
  b
}

fn streamed(net: Net, url: String, data: Bytes) -> Result[String, HttpError] {
  var d = HttpClient.new().open(net, call: HttpCall.post(url).with_body(data, content_type: "x/y"))?
  var got = Bytes.empty()
  var pieces = 0
  while true {
    match d.read()? {
      Some(p) => {
        pieces += 1
        got.append(p)
      }
      None => break
    }
  }
  let after = d.read()?
  Ok("${d.status} ${got == data} ${got.len()} ${pieces > 1} ${after == None}")
}

fn run(out: Out, net: Net, l: TcpListener) -> Result[Unit, HttpError] {
  let base = "http://127.0.0.1:${l.port()}"
  let r = router()
  var big = all_bytes()
  for i in 0..<10 {
    big.append(big)
  }
  scope(deadline: 120.seconds) { s =>
    let srv = s.spawn(fn() => HttpServer.new().with_max_requests(11).serve(l, handler: fn(req) => r.handle(req)))
    say(out, s: show(http_get(net, url: base + "/users/a%2Fb%20c?q=x+y&q=%26%3D#frag")))
    say(out, s: show(HttpClient.new().send(net, call: HttpCall.get(base + "/users/7?q=1").with_query("q", value: "a b&c=d/é"))))
    say(out, s: show(http_get(net, url: base + "/files/a/b%20c/")))
    let e = http_post(net, url: base + "/echo", body: all_bytes(), content_type: "application/x-test")?
    say(out, s: "${e.status} ${e.body == all_bytes()} ${e.body.len()} ${e.header("content-type")} ${e.header("x-type")} " + show(Ok(e)))
    say(out, s: show(HttpClient.new().send(net, call: HttpCall.post(base + "/json").with_json(JsonArr(items: [JsonInt(n: 1), JsonStr(s: "é")])))))
    say(out, s: show(http_post(net, url: base + "/json", body: Bytes.from_text("{"), content_type: "application/json")))
    let c = HttpClient.new().send(net, call: HttpCall.new("BREW", url: base + "/cookies"))?
    say(out, s: "${c.status} ${c.headers.get_all("set-cookie")} ${c.header("content-length")} ${c.body.len()}")
    say(out, s: show(http_get(net, url: base + "/nope")))
    let m = HttpClient.new().send(net, call: HttpCall.new("DELETE", url: base + "/users/1"))?
    say(out, s: "${m.status} ${m.header("Allow")}")
    let h = HttpClient.new().send(net, call: HttpCall.new("HEAD", url: base + "/users/1"))?
    say(out, s: "${h.status} ${h.header("content-length")} ${h.body.len()}")
    say(out, s: match streamed(net, url: base + "/echo", data: big) {
      Ok(t) => t
      Err(e) => e.message()
    })
    srv.join()?
    Ok(())
  }
}

fn main(sys: System) -> Unit {
  let out = sys.out
  match sys.net.listen("127.0.0.1:0") {
    Ok(l) => match run(sys.out, net: sys.net, l: l) {
      Ok(_) => say(out, s: "done")
      Err(e) => say(out, s: "error: " + e.message())
    }
    Err(e) => say(out, s: "listen: " + e.message())
  }
}
"#;

#[test]
fn server_router_and_client_in_one_program() {
    let (code, got, err) = run("http_pair", HTTP_PAIR);
    let want = "200 user a/b c q=x y,&= /users/a/b c\n\
                200 user 7 q=1,a b&c=d/é /users/7\n\
                200 file a/b c/\n\
                200 true 256 Some(\"application/octet-stream\") Some(\"application/x-test\") 200 the body is not text: invalid UTF-8 at byte offset 128\n\
                201 {\"got\":[1,\"é\"]}\n\
                400 http.bad_json\n\
                204 [\"a=1\", \"b=2\"] None 0\n\
                404 not found\n\n\
                405 Some(\"GET, HEAD\")\n\
                200 Some(\"18\") 0\n\
                200 true 262144 true true\n\
                done\n";
    assert_eq!(got, want, "exit {code}: {err}");
}

// ---- the client against hand-written responses ----

const CLIENT: &str = r#"import std.http.{Response, HttpError, HttpHeaders, HttpClient, HttpCall, http_get}
import std.net.{Net}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn show(r: Result[Response, HttpError]) -> String = match r {
  Ok(x) => "${x.status} ${x.body} ${x.header("x-trailer")} ${x.headers.get_all("set-cookie")}"
  Err(e) => e.code() + ": " + e.message()
}

fn stream(net: Net, url: String) -> String {
  var d = match HttpClient.new().open(net, call: HttpCall.get(url)) {
    Ok(d) => d
    Err(e) => return e.code()
  }
  var out = ""
  var errors = 0
  while errors < 2 {
    match d.read() {
      Ok(o) => match o {
        Some(p) => { out = out + "${p} " }
        None => break
      }
      Err(e) => {
        out = out + e.code() + " "
        errors += 1
      }
    }
  }
  out
}

fn main(sys: System) -> Unit {
  let out = sys.out
  let url = "http://127.0.0.1:PORT/x"
  let small = HttpClient.new().with_max_header(100).with_max_body(8)
  for i in 0..<SMALL {
    say(out, s: show(small.send(sys.net, call: HttpCall.get(url))))
  }
  for i in 0..<PLAIN {
    say(out, s: show(http_get(sys.net, url: url)))
  }
  say(out, s: stream(sys.net, url: url))
}
"#;

#[test]
fn client_parses_responses_strictly() {
    // What the server sends, and what the client makes of it.
    let small: &[(&[u8], &str)] = &[
        (b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n123456789", "http.too_large: body larger than 8 bytes"),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nabcde\r\n4\r\nfghi\r\n0\r\n\r\n", "http.too_large: body larger than 8 bytes"),
        (b"HTTP/1.1 200 OK\r\n\r\n123456789", "http.too_large: body larger than 8 bytes"),
        (b"HTTP/1.1 200 OK\r\nX-Big: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n\r\n", "http.too_large: header section larger than 100 bytes"),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n12345678", "200 Bytes(31 32 33 34 35 36 37 38) None []"),
    ];
    let bad = "http.bad_response: bad response: ";
    let plain: Vec<(&[u8], String)> = vec![
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nh\xc3\r\n4;ext=1\r\n\xa9llo\r\n0\r\nX-Trailer: t\r\n\r\n", "200 Bytes(68 c3 a9 6c 6c 6f) None []".into()),
        (b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: x\r\n\r\nHTTP/1.1 201 Created\r\nSet-Cookie: a=1; Path=/\r\nset-cookie: b=2\r\nContent-Length: 0\r\n\r\n", "201 Bytes() None [\"a=1; Path=/\", \"b=2\"]".into()),
        (b"HTTP/1.0 200 OK\r\n\r\n\x00\xffuntil close", "200 Bytes(00 ff 75 6e 74 69 6c 20 63 6c 6f 73 65) None []".into()),
        (b"HTTP/1.1 204 No Content\r\nContent-Length: 9\r\n\r\n", "204 Bytes() None []".into()),
        (b"HTTP/1.1 304 Not Modified\r\nContent-Length: 9\r\n\r\n", "304 Bytes() None []".into()),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", format!("{bad}both Content-Length and Transfer-Encoding")),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\nabcd", format!("{bad}more than one Content-Length")),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 3, 3\r\n\r\nabc", format!("{bad}bad Content-Length `3, 3`")),
        (b"HTTP/1.1 200 OK\r\nContent-Length : 3\r\n\r\nabc", format!("{bad}malformed header name")),
        (b"HTTP/1.1 200 OK\r\nX-A: 1\r\n folded\r\n\r\n", format!("{bad}folded header line")),
        (b"HTTP/1.1 200 OK\nContent-Length: 0\n\n", format!("{bad}line not ended by CRLF")),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n", format!("{bad}bad chunk size `zz`")),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabc\r\n0\r\n\r\n", format!("{bad}chunk line too long")),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n", format!("{bad}connection closed in the middle of the body")),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort", format!("{bad}connection closed in the middle of the body")),
        (b"HTTP/1.1 20 OK\r\n\r\n", format!("{bad}malformed status line `HTTP/1.1 20 OK`")),
        (b"HTTP/1.1 200 OK\r\nContent-Le", format!("{bad}connection closed in the middle of a line")),
        (b"", format!("{bad}connection closed before the response")),
    ];
    // A body cut short, read piece by piece: the error stays.
    let cut: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nab";
    for b in backends() {
        let (l, port) = listener();
        let replies = small.iter().map(|c| c.0.to_vec()).chain(plain.iter().map(|c| c.0.to_vec())).chain([cut.to_vec()]).collect();
        let server = canned(l, replies);
        let src = CLIENT.replace("PORT", &port.to_string()).replace("SMALL", &small.len().to_string()).replace("PLAIN", &plain.len().to_string());
        let (code, got, err) = out(command(b, &write_prog(&format!("strict_{b:?}"), &src)));
        let requests = server.join().unwrap();
        let mut want: Vec<String> = small.iter().map(|c| c.1.to_string()).chain(plain.iter().map(|c| c.1.clone())).collect();
        want.push("Bytes(61 62) http.bad_response http.bad_response ".into());
        assert_eq!(got.lines().collect::<Vec<_>>(), want, "{b:?} exit {code}: {err}");
        assert!(requests[0].starts_with("GET /x HTTP/1.1\r\nhost: 127.0.0.1:"), "{}", requests[0]);
        assert!(requests[0].contains("\r\nconnection: close\r\n"), "{}", requests[0]);
        assert!(requests[0].contains("\r\naccept-encoding: gzip, deflate\r\n"), "{}", requests[0]);
    }
}

// ---- header injection ----

const INJECT: &str = r#"import std.http.{Request, Response, HttpError, HttpHeaders, HttpClient, HttpCall, HttpServer, http_get}
import std.net.{Net, TcpListener}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn hello(req: Request) -> Response {
  let next = req.query_param("next").or("")
  if req.path == "/try" {
    match HttpHeaders.empty().try_with_field("location", value: next) {
      Ok(h) => Response(status: 302, headers: h, body: Bytes.empty())
      Err(e) => Response.text(400, body: e.message())
    }
  } else if req.path == "/status" {
    Response.empty(42)
  } else {
    // Built without the checking methods: the server must still not send it.
    Response(status: 200, headers: HttpHeaders(items: [("x-next", next)]), body: Bytes.empty())
  }
}

fn show(r: Result[Response, HttpError]) -> String = match r {
  Ok(x) => "${x.status} ${x.header("x-next")} ${x.header("x-evil")}"
  Err(e) => e.code() + ": " + e.message()
}

fn kind(r: Result[Response, HttpError]) -> String = match r {
  Ok(x) => "sent"
  Err(e) => e.code()
}

fn tried(name: String, value: String) -> String = match HttpHeaders.empty().try_with_added(name, value: value) {
  Ok(h) => "accepted"
  Err(e) => e.message()
}

fn run(out: Out, net: Net, l: TcpListener) {
  let base = "http://127.0.0.1:${l.port()}"
  scope(deadline: 20.seconds) { s =>
    let srv = s.spawn(fn() => HttpServer.new().with_max_requests(3).serve(l, handler: hello))
    say(out, s: show(http_get(net, url: base + "/?next=a%0D%0Ax-evil:%201")))
    say(out, s: show(http_get(net, url: base + "/try?next=a%0D%0Ax-evil:%201")))
    say(out, s: show(http_get(net, url: base + "/status")))
    let client = HttpClient.new()
    let forged = HttpCall.get(base).with_headers(HttpHeaders(items: [("x-a", "1\r\nx-evil: 1")]))
    say(out, s: show(client.send(net, call: forged)))
    let named = HttpCall.get(base).with_headers(HttpHeaders(items: [("x-a: 1\r\nx-evil", "1")]))
    say(out, s: show(client.send(net, call: named)))
    say(out, s: show(client.send(net, call: HttpCall.new("GET / HTTP/1.1\r\n\r\nGET", url: base))))
    say(out, s: kind(client.send(net, call: HttpCall.get(base + "/a b"))))
    say(out, s: kind(client.send(net, call: HttpCall.get(base + "/\r\nx-evil: 1"))))
    say(out, s: kind(client.send(net, call: HttpCall.get("http://a@127.0.0.1/"))))
    say(out, s: tried("x", value: "a\nb"))
    say(out, s: tried("x", value: "a\rb"))
    say(out, s: tried("x", value: String.from_codes([97, 0])))
    say(out, s: tried("x:y", value: "1"))
    say(out, s: tried("", value: "1"))
    say(out, s: tried("x", value: "tab\there é"))
    match srv.join() {
      Ok(_) => say(out, s: "served")
      Err(e) => say(out, s: e.message())
    }
  }
}

fn main(sys: System) -> Unit {
  let out = sys.out
  match sys.net.listen("127.0.0.1:0") {
    Ok(l) => run(out, net: sys.net, l: l)
    Err(e) => say(out, s: e.message())
  }
}
"#;

#[test]
fn headers_cannot_be_injected() {
    let (code, got, err) = run("inject", INJECT);
    let want = [
        "500 None None",
        "400 None None",
        "500 None None",
        "http.bad_request: bad request: invalid header",
        "http.bad_request: bad request: invalid header",
        "http.bad_request: bad request: invalid method",
        "http.bad_url",
        "http.bad_url",
        "http.bad_url",
        "bad request: invalid value for header x",
        "bad request: invalid value for header x",
        "bad request: invalid value for header x",
        "bad request: invalid header name",
        "bad request: invalid header name",
        "accepted",
        "served",
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want, "exit {code}: {err}");
    // `with_header` panics on a bad value.
    let (code, _, err) = run(
        "inject_panic",
        r#"import std.http.{Response}

fn main(sys: System) -> Unit {
  let r = Response.empty(200).with_header("x", value: "a\r\nb")
}
"#,
    );
    assert!(code != 0 && err.contains("valid_value"), "{code}: {err}");
}

// ---- the server against hand-written requests ----

fn server_src(port: u16, n: usize) -> String {
    format!(
        r#"import std.http.{{Request, Response, HttpServer}}
import std.net.{{Net}}

fn echo(req: Request) -> Response = Response.text(200, body: req.method + " " + req.path + " ${{req.body.len()}}")

fn say(out: Out, s: String) {{
  out.print_line(s)
}}

fn main(sys: System) -> Unit {{
  let out = sys.out
  match sys.net.listen("127.0.0.1:{port}") {{
    Ok(l) => match HttpServer.new().with_max_requests({n}).with_max_body(1000).serve(l, handler: echo) {{
      Ok(u) => say(out, s: "served")
      Err(e) => say(out, s: "error: " + e.message())
    }}
    Err(e) => say(out, s: e.message())
  }}
}}
"#
    )
}

/// Request smuggling: whatever two parsers could read differently is refused, and nothing
/// after it on the connection is taken for a request.
#[test]
fn server_refuses_ambiguous_requests() {
    let post = |headers: &str, body: &str| format!("POST / HTTP/1.1\r\nHost: x\r\n{headers}\r\n{body}");
    let chunked = |body: &str| post("Transfer-Encoding: chunked\r\n", body);
    let cases: Vec<(&str, String)> = vec![
        // Content-Length with Transfer-Encoding, in either order.
        ("400", post("Content-Length: 4\r\nTransfer-Encoding: chunked\r\n", "0\r\n\r\n")),
        ("400", post("Transfer-Encoding: chunked\r\nContent-Length: 4\r\n", "0\r\n\r\n")),
        // Conflicting or malformed Content-Length.
        ("400", post("Content-Length: 4\r\nContent-Length: 5\r\n", "abcde")),
        ("400", post("Content-Length: 4\r\ncontent-length: 4\r\n", "abcd")),
        ("400", post("Content-Length: 4, 4\r\n", "abcd")),
        ("400", post("Content-Length: +4\r\n", "abcd")),
        ("400", post("Content-Length: -1\r\n", "abcd")),
        ("400", post("Content-Length: 0x4\r\n", "abcd")),
        ("400", post("Content-Length: 4 4\r\n", "abcd")),
        ("400", post("Content-Length:\r\n", "abcd")),
        ("400", post("Content-Length: 99999999999999999999\r\n", "")),
        // Transfer codings other than a single `chunked`.
        ("501", post("Transfer-Encoding: gzip, chunked\r\n", "0\r\n\r\n")),
        ("501", post("Transfer-Encoding: chunked, chunked\r\n", "0\r\n\r\n")),
        ("501", post("Transfer-Encoding: xchunked\r\n", "0\r\n\r\n")),
        ("501", post("Transfer-Encoding: identity\r\n", "0\r\n\r\n")),
        ("400", post("Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n", "0\r\n\r\n")),
        ("400", "POST / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".into()),
        // Bad chunks.
        ("400", chunked("g\r\nabcd\r\n0\r\n\r\n")),
        ("400", chunked("-1\r\n\r\n")),
        ("400", chunked("0x4\r\nabcd\r\n0\r\n\r\n")),
        ("400", chunked(" 4\r\nabcd\r\n0\r\n\r\n")),
        ("400", chunked("4 \r\nabcd\r\n0\r\n\r\n")),
        ("400", chunked("\r\nabcd\r\n0\r\n\r\n")),
        ("400", chunked("fffffffffffffffffff\r\n")),
        ("400", chunked("3\r\nabcd\r\n0\r\n\r\n")),
        ("400", chunked("4\r\nabcd0\r\n\r\n")),
        ("400", chunked("4\nabcd\r\n0\r\n\r\n")),
        ("400", chunked("4;a=\u{1}\r\nabcd\r\n0\r\n\r\n")),
        ("400", chunked("0\r\nbad trailer\r\n\r\n")),
        ("413", chunked("3e9\r\n")),
        ("413", post("Content-Length: 1001\r\n", "")),
        // Header syntax.
        ("400", post("Content-Length : 4\r\n", "abcd")),
        ("400", post("Transfer-Encoding\t: chunked\r\n", "0\r\n\r\n")),
        ("400", post(" Content-Length: 4\r\n", "abcd")),
        ("400", post("X-A: 1\r\n\tfolded\r\n", "")),
        ("400", post("X-A: a\rb\r\n", "")),
        ("400", post("X-A: a\u{0}b\r\n", "")),
        ("400", post(": x\r\n", "")),
        ("400", post("X A: x\r\n", "")),
        ("400", "GET / HTTP/1.1\nHost: x\n\n".into()),
        ("400", "GET / HTTP/1.1\r\n\r\n".into()),
        ("400", "GET / HTTP/1.1\r\nHost: x\r\nHost: y\r\n\r\n".into()),
        // The request line.
        ("400", "GET  / HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("400", "GET /a b HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("400", "GET /\t HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("400", "GET x HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("400", "G(T / HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("505", "GET / HTTP/2.0\r\nHost: x\r\n\r\n".into()),
        ("400", "GET /%zz HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("400", "GET /%ff HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("400", "GET /?a=%2 HTTP/1.1\r\nHost: x\r\n\r\n".into()),
        ("400", "GARBAGE\r\n\r\n".into()),
        ("431", format!("GET / HTTP/1.1\r\nHost: x\r\nX-Big: {}\r\n\r\n", "a".repeat(9000))),
        ("431", format!("GET /{} HTTP/1.1\r\nHost: x\r\n\r\n", "a".repeat(9000))),
    ];
    // Well-formed ones, so that the cases above fail for their own reason.
    let good = [
        (chunked("4;name=\"v\"\r\nab\r\n\r\n0\r\nX-T: 1\r\n\r\n"), "POST / 4"),
        (chunked("A ;x\r\n0123456789\r\n000\r\n\r\n"), "POST / 10"),
        (post("Content-Length:   4  \r\n", "abcd"), "POST / 4"),
        ("GET / HTTP/1.0\r\n\r\n".to_string(), "GET / 0"),
    ];
    for b in backends() {
        let port = free_port();
        let n = cases.len() + good.len();
        let (child, _program) = spawn(b, &format!("smuggle_{b:?}"), &server_src(port, n));
        for (status, raw) in &cases {
            // A second request on the same connection, which must not be served.
            let got = exchange(port, format!("{raw}GET /smuggled HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes());
            assert!(got.starts_with(&format!("HTTP/1.1 {status} ")), "{b:?} {raw:?}: {got}");
            assert_eq!(got.matches("HTTP/1.1 ").count(), 1, "{b:?} {raw:?}: {got}");
            assert!(got.contains("\r\nconnection: close\r\n"), "{b:?} {raw:?}: {got}");
        }
        for (raw, body) in &good {
            let mut s = connect(port);
            s.write_all(raw.as_bytes()).unwrap();
            s.shutdown(std::net::Shutdown::Write).unwrap();
            let mut got = String::new();
            s.read_to_string(&mut got).unwrap();
            assert!(got.starts_with("HTTP/1.1 200 OK\r\n") && got.ends_with(&format!("\r\n\r\n{body}")), "{b:?} {raw:?}: {got}");
        }
        assert_eq!(finish(child).trim(), "served");
    }
}

// ---- keep-alive, HEAD, 204 and 304, held connections ----

const KEEP: &str = r#"import std.http.{Request, Response, HttpError, HttpServer}
import std.net.{Net, TcpListener}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn handle(req: Request) -> Response = if req.path == "/204" {
  Response.text(204, body: "not sent")
} else if req.path == "/304" {
  Response.text(304, body: "not sent").with_header("etag", value: "\"v\"")
} else if req.path == "/bye" {
  Response.text(200, body: "bye").with_header("Connection", value: "close")
} else {
  Response.text(200, body: "at " + req.path).with_header("content-length", value: "999")
}

fn serve(l: TcpListener, n: Int) -> Result[Unit, HttpError] = HttpServer.new().with_max_requests(n).with_max_body(100).with_header_timeout(2.seconds).with_io_timeout(2.seconds).with_idle_timeout(300.millis).with_max_requests_per_connection(8).serve(l, handler: handle)

fn run(out: Out, l: TcpListener) {
  scope(deadline: 60.seconds) { s =>
    let first = s.spawn(fn() => serve(l, n: COUNT))
    match first.join() {
      Ok(_) => say(out, s: "served")
      Err(e) => say(out, s: e.message())
    }
  }
}

fn main(sys: System) -> Unit {
  let out = sys.out
  match sys.net.listen("127.0.0.1:PORT") {
    Ok(l) => run(out, l: l)
    Err(e) => say(out, s: e.message())
  }
}
"#;

/// Everything the server sends on one connection for `raw`, until it closes it.
fn talk(port: u16, raw: &str) -> String {
    exchange(port, raw.as_bytes())
}

#[test]
fn server_keeps_connections_and_sends_no_body_where_none_belongs() {
    let get = |path: &str, extra: &str| format!("GET {path} HTTP/1.1\r\nHost: x\r\n{extra}\r\n");
    let ok = |body: &str, conn: &str| format!("HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\n{conn}\r\n{body}", body.len());
    for b in backends() {
        let port = free_port();
        let src = KEEP.replace("PORT", &port.to_string()).replace("COUNT", "19");
        let (child, _program) = spawn(b, &format!("keep_{b:?}"), &src);
        // Five requests written at once on one connection, answered in order.
        let all = [
            get("/a", ""),
            "HEAD /head HTTP/1.1\r\nHost: x\r\n\r\n".to_string(),
            get("/204", ""),
            get("/304", ""),
            get("/b", "Connection: close\r\n"),
        ]
        .concat();
        let want = [
            ok("at /a", ""),
            "HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: 8\r\n\r\n".into(),
            "HTTP/1.1 204 No Content\r\ncontent-type: text/plain; charset=utf-8\r\n\r\n".into(),
            "HTTP/1.1 304 Not Modified\r\ncontent-type: text/plain; charset=utf-8\r\netag: \"v\"\r\n\r\n".into(),
            ok("at /b", "connection: close\r\n"),
        ]
        .concat();
        assert_eq!(talk(port, &all), want, "{b:?}");
        // HTTP/1.0 closes unless it asks to stay.
        assert_eq!(talk(port, "GET /old HTTP/1.0\r\n\r\n"), ok("at /old", "connection: close\r\n"), "{b:?}");
        let two = "GET /k HTTP/1.0\r\nConnection: keep-alive\r\n\r\nGET /l HTTP/1.0\r\n\r\n";
        assert_eq!(talk(port, two), [ok("at /k", "connection: keep-alive\r\n"), ok("at /l", "connection: close\r\n")].concat(), "{b:?}");
        // The handler can close; what follows is not served.
        let bye = talk(port, &[get("/bye", ""), get("/c", "")].concat());
        assert_eq!(bye, ok("bye", "connection: close\r\n"), "{b:?}");
        // Eight requests to a connection at most.
        let many = talk(port, &get("/m", "").repeat(9));
        assert_eq!(many.matches("HTTP/1.1 200 OK").count(), 8, "{b:?} {many}");
        assert!(many.ends_with("connection: close\r\n\r\nat /m"), "{b:?} {many}");
        // An idle connection is closed without a word; a request that stops half way gets 408.
        let start = std::time::Instant::now();
        assert_eq!(talk(port, &get("/i", "")), ok("at /i", ""), "{b:?}");
        assert!(start.elapsed().as_secs() < 10);
        let silent = connect(port);
        drop(silent);
        let half = talk(port, "GET / HTTP/1.1\r\nHo");
        assert!(half.starts_with("HTTP/1.1 408 Request Timeout\r\n"), "{b:?} {half}");
        assert_eq!(finish(child).trim(), "served", "{b:?}");
    }
}

/// The same listener served by two tasks: an idle connection held by one does not stop the
/// other.
#[test]
fn a_held_connection_does_not_block_another() {
    for b in backends() {
        let port = free_port();
        let src = KEEP.replace("PORT", &port.to_string()).replace("COUNT", "2").replace("idle_timeout(300.millis)", "idle_timeout(20.seconds)");
        let (child, _program) = spawn(b, &format!("held_{b:?}"), &src);
        // The first connection sends half a request and waits while the second is answered.
        let mut held = connect(port);
        held.write_all(b"GET /held HTTP/1.1\r\n").unwrap();
        let other = talk(port, "GET /other HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        assert!(other.ends_with("at /other"), "{b:?} {other}");
        held.write_all(b"Host: x\r\n\r\n").unwrap();
        let mut got = String::new();
        held.read_to_string(&mut got).unwrap();
        assert!(got.ends_with("at /held"), "{b:?} {got}");
        assert_eq!(finish(child).trim(), "served", "{b:?}");
    }
}

// ---- redirects ----

const REDIRECT: &str = r#"import std.http.{Response, HttpError, HttpClient, HttpCall}
import std.net.{Net}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn show(r: Result[Response, HttpError]) -> String = match r {
  Ok(x) => "${x.status} ${x.body_text()}"
  Err(e) => e.code() + ": " + e.message()
}

fn call(method: String) -> HttpCall = HttpCall.new(method, url: "http://127.0.0.1:PORT/a/start").with_header("Authorization", value: "Bearer s").with_header("Cookie", value: "c=1").with_header("X-Keep", value: "k")

fn main(sys: System) -> Unit {
  let out = sys.out
  let follow = HttpClient.new().follow_redirects(3)
  say(out, s: show(HttpClient.new().send(sys.net, call: call("GET"))))
  say(out, s: show(follow.send(sys.net, call: call("POST").with_text("payload"))))
  say(out, s: show(follow.send(sys.net, call: call("PUT").with_text("payload"))))
  say(out, s: show(follow.send(sys.net, call: call("DELETE").with_text("payload"))))
  say(out, s: show(follow.send(sys.net, call: call("GET"))))
  say(out, s: show(follow.send(sys.net, call: call("GET"))))
  say(out, s: show(follow.send(sys.net, call: call("GET"))))
  say(out, s: show(follow.send(sys.net.only("127.0.0.1").only_port(PORT), call: call("GET"))))
}
"#;

#[test]
fn client_follows_redirects_with_care() {
    let to = |status: u16, location: &str| format!("HTTP/1.1 {status} Moved\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n").into_bytes();
    let done = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec();
    for b in backends() {
        let (l, port) = listener();
        let (l2, other) = listener();
        let away = format!("http://127.0.0.1:{other}/away");
        let first = canned(
            l,
            vec![
                // Not following.
                to(302, "/next"),
                // POST after 302 becomes a GET without the body; a relative Location.
                to(302, "../b/./next?x=1"),
                done.clone(),
                // PUT keeps method and body through a 307.
                to(307, "next"),
                done.clone(),
                // DELETE becomes a GET after a 303.
                to(303, "?only=query"),
                done.clone(),
                // To another origin.
                to(308, &away),
                // More redirects than allowed.
                to(302, "/1"),
                to(302, "/2"),
                to(302, "/3"),
                to(302, "/4"),
                // Schemes other than http and https.
                to(302, "ftp://127.0.0.1/x"),
                // The capability still decides where a redirect may go.
                to(302, &away),
            ],
        );
        let second = canned(l2, vec![done.clone()]);
        let src = REDIRECT.replace("PORT", &port.to_string());
        let (code, got, err) = out(command(b, &write_prog(&format!("redirect_{b:?}"), &src)));
        let reqs = first.join().unwrap();
        let away_reqs = second.join().unwrap();
        let want = [
            "302 Ok(\"\")".to_string(),
            "200 Ok(\"ok\")".into(),
            "200 Ok(\"ok\")".into(),
            "200 Ok(\"ok\")".into(),
            "200 Ok(\"ok\")".into(),
            "http.redirect: redirect refused: more than 3 redirects".into(),
            "http.bad_url: bad URL `ftp://127.0.0.1/x` (expected http:// or https://host[:port]/path)".into(),
            format!("http.net: connection to 127.0.0.1:{other} (this Net allows 127.0.0.1:{port}) denied by the capability"),
        ];
        assert_eq!(got.lines().collect::<Vec<_>>(), want, "{b:?} exit {code}: {err}");
        let line = |r: &str| r.lines().next().unwrap().to_string();
        assert_eq!(line(&reqs[2]), "GET /b/next?x=1 HTTP/1.1");
        assert!(!reqs[2].contains("payload") && !reqs[2].contains("content-length") && !reqs[2].contains("content-type"), "{}", reqs[2]);
        // The same origin keeps the credentials.
        assert!(reqs[2].contains("Authorization: Bearer s\r\n") && reqs[2].contains("Cookie: c=1\r\n"), "{}", reqs[2]);
        assert_eq!(line(&reqs[4]), "PUT /a/next HTTP/1.1");
        assert!(reqs[4].ends_with("\r\n\r\npayload"), "{}", reqs[4]);
        assert_eq!(line(&reqs[6]), "GET /a/start?only=query HTTP/1.1");
        assert!(!reqs[6].contains("payload"), "{}", reqs[6]);
        // Another origin (here another port) gets no credentials.
        assert_eq!(line(&away_reqs[0]), "GET /away HTTP/1.1");
        let a = away_reqs[0].to_ascii_lowercase();
        assert!(!a.contains("authorization") && !a.contains("cookie") && a.contains("x-keep: k\r\n"), "{a}");
        assert!(a.contains(&format!("host: 127.0.0.1:{other}\r\n")), "{a}");
    }
}

// ---- compressed responses, timeouts ----

const GZIP: &str = r#"import std.http.{Response, HttpError, HttpClient, HttpCall}
import std.net.{Net}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn show(r: Result[Response, HttpError]) -> String = match r {
  Ok(x) => "${x.status} ${x.body.len()} " + x.body.take(5).to_text().or("-") + " ${x.header("content-encoding")}"
  Err(e) => e.code() + ": " + e.message()
}

fn main(sys: System) -> Unit {
  let out = sys.out
  let url = HttpCall.get("http://127.0.0.1:PORT/")
  let c = HttpClient.new()
  say(out, s: show(c.send(sys.net, call: url)))
  say(out, s: show(c.send(sys.net, call: url)))
  say(out, s: show(c.send(sys.net, call: url)))
  say(out, s: show(c.with_max_body(20000).send(sys.net, call: url)))
  say(out, s: show(c.with_max_body(19999).send(sys.net, call: url)))
  say(out, s: show(c.send(sys.net, call: url)))
  say(out, s: show(c.send(sys.net, call: url)))
  say(out, s: show(c.without_decompression().send(sys.net, call: url)))
  say(out, s: show(c.with_timeout(300.millis).send(sys.net, call: url)))
}
"#;

#[test]
fn client_decompresses_within_the_body_limit() {
    if !installed("python3") {
        return;
    }
    // 20000 bytes of text compressed by Python's zlib: gzip, zlib ("deflate") and raw DEFLATE.
    let script = "import sys,zlib,gzip\nd=b'hello'*4000\nc=zlib.compressobj(9,zlib.DEFLATED,-15)\nfor x in (gzip.compress(d), zlib.compress(d), c.compress(d)+c.flush()):\n print(x.hex())";
    let o = Command::new("python3").args(["-I", "-c", script]).output().unwrap();
    assert!(o.status.success());
    let packed: Vec<Vec<u8>> = String::from_utf8(o.stdout)
        .unwrap()
        .lines()
        .map(|l| (0..l.len()).step_by(2).map(|i| u8::from_str_radix(&l[i..i + 2], 16).unwrap()).collect())
        .collect();
    let reply = |coding: &str, body: &[u8]| {
        let mut r = format!("HTTP/1.1 200 OK\r\nContent-Encoding: {coding}\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        r.extend_from_slice(body);
        r
    };
    let n = packed[0].len();
    for b in backends() {
        let (l, port) = listener();
        let mut replies = vec![
            reply("gzip", &packed[0]),
            reply("deflate", &packed[1]),
            reply("Deflate", &packed[2]),
            reply("x-gzip", &packed[0]),
            reply("gzip", &packed[0]),
            reply("gzip", &packed[0][..n - 4]),
            reply("br", b"opaque"),
            reply("gzip", &packed[0]),
        ];
        let answered = replies.len();
        let server = std::thread::spawn(move || {
            for r in replies.drain(..) {
                let mut s = accept(&l);
                read_request(&mut s);
                s.write_all(&r).unwrap();
            }
            // The last request gets no answer.
            let mut s = accept(&l);
            let mut rest = Vec::new();
            let _ = s.read_to_end(&mut rest);
        });
        assert_eq!(answered, 8);
        let src = GZIP.replace("PORT", &port.to_string());
        let (code, got, err) = out(command(b, &write_prog(&format!("gzip_{b:?}"), &src)));
        server.join().unwrap();
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines.len(), 9, "{b:?} exit {code}: {got}{err}");
        for l in &lines[..4] {
            assert_eq!(*l, "200 20000 hello None", "{b:?} {got}");
        }
        assert_eq!(lines[4], "http.too_large: decompressed body larger than 19999 bytes", "{b:?}");
        assert!(lines[5].starts_with("http.bad_encoding: bad content encoding: "), "{b:?} {got}");
        assert_eq!(lines[6], "200 6 opaqu Some(\"br\")", "{b:?}");
        assert_eq!(lines[7], format!("200 {n} - Some(\"gzip\")"), "{b:?}");
        assert!(lines[8].starts_with("http.net: ") && lines[8].ends_with("timed out"), "{b:?} {got}");
    }
}

// ---- binary bodies against Python and curl ----

/// 4 MiB holding every byte value: `0..=255` over and over.
const BIG: usize = 4 * 1024 * 1024;

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 256) as u8).collect()
}

const BINARY_CLIENT: &str = r#"import std.http.{Response, HttpError, HttpClient, HttpCall, http_get, http_post}
import std.net.{Net}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn pattern() -> Bytes {
  var b = Bytes.empty()
  for i in 0..<256 {
    b.push(i)
  }
  for i in 0..<14 {
    b.append(b)
  }
  b
}

fn trip(net: Net, data: Bytes) -> Result[String, HttpError] {
  let url = "http://127.0.0.1:PORT/echo"
  let small = http_post(net, url: url, body: data.take(256), content_type: "application/octet-stream")?
  let big = http_post(net, url: url, body: data, content_type: "application/octet-stream")?
  let chunked = http_get(net, url: "http://127.0.0.1:PORT/chunked")?
  Ok("${small.body == data.take(256)} ${big.body == data} ${big.body.len()} ${chunked.body == data}")
}

fn main(sys: System) -> Unit {
  let out = sys.out
  match trip(sys.net, data: pattern()) {
    Ok(s) => say(out, s: s)
    Err(e) => say(out, s: e.message())
  }
}
"#;

const PY_SERVER: &str = r#"
import sys, http.server
data = bytes(range(256)) * 16384
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_POST(self):
        body = self.rfile.read(int(self.headers["content-length"]))
        assert body == data[:len(body)] and len(body) in (256, len(data))
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        self.send_response(200)
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        i, n = 0, 1
        while i < len(data):
            part = data[i:i + n]
            self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
            i, n = i + len(part), n * 3
        self.wfile.write(b"0\r\n\r\n")
s = http.server.HTTPServer(("127.0.0.1", 0), H)
print(s.server_port, flush=True)
for _ in range(3):
    s.handle_request()
"#;

#[test]
fn binary_bodies_against_a_python_server() {
    if !installed("python3") {
        return;
    }
    for b in backends() {
        let mut py = Command::new("python3").args(["-I", "-c", PY_SERVER]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(py.stdout.take().unwrap()), &mut line).unwrap();
        let src = BINARY_CLIENT.replace("PORT", line.trim());
        let (code, got, err) = out(command(b, &write_prog(&format!("binary_client_{b:?}"), &src)));
        assert_eq!(got, format!("true true {BIG} true\n"), "{b:?} exit {code}: {err}");
        let o = py.wait_with_output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

const BINARY_SERVER: &str = r#"import std.http.{Request, Response, HttpServer}
import std.net.{Net}

fn say(out: Out, s: String) {
  out.print_line(s)
}

fn echo(req: Request) -> Response = Response.bytes(200, body: req.body)

fn main(sys: System) -> Unit {
  let out = sys.out
  match sys.net.listen("127.0.0.1:PORT") {
    Ok(l) => match HttpServer.new().with_max_requests(COUNT).with_max_body(8388608).serve(l, handler: echo) {
      Ok(u) => say(out, s: "served")
      Err(e) => say(out, s: e.message())
    }
    Err(e) => say(out, s: e.message())
  }
}
"#;

const PY_CLIENT: &str = r#"
import sys, http.client
data = bytes(range(256)) * 16384
c = http.client.HTTPConnection("127.0.0.1", int(sys.argv[1]), timeout=60)
c.connect()
sock = c.sock
for body in (data[:256], data, b""):
    c.request("POST", "/", body=body)
    r = c.getresponse()
    assert r.status == 200 and r.read() == body, r.status
    assert c.sock is sock, "the connection was not kept"
c.request("POST", "/", body=iter([data[:1000], data[1000:5000]]), encode_chunked=True, headers={"Transfer-Encoding": "chunked"})
assert c.getresponse().read() == data[:5000]
print("ok")
"#;

#[test]
fn binary_bodies_from_python_and_curl_clients() {
    let python = installed("python3");
    let curl = installed("curl");
    let requests = if python { 4 } else { 0 } + if curl { 1 } else { 0 };
    if requests == 0 {
        return;
    }
    for b in backends() {
        let port = free_port();
        let src = BINARY_SERVER.replace("PORT", &port.to_string()).replace("COUNT", &requests.to_string());
        let (child, _program) = spawn(b, &format!("binary_server_{b:?}"), &src);
        drop(connect(port));
        if python {
            let o = Command::new("python3").args(["-I", "-c", PY_CLIENT, &port.to_string()]).output().unwrap();
            // Python on Windows ends the line with CRLF
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim_end(), "ok", "{b:?} {}", String::from_utf8_lossy(&o.stderr));
        }
        if curl {
            let data = pattern(BIG);
            let heads = tmp::dir_in(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")), "curl").file("heads");
            let mut c = Command::new("curl")
                .args(["-sS", "--noproxy", "*", "--max-time", "60", "--data-binary", "@-", "-D"])
                .arg(&heads)
                .arg(format!("http://127.0.0.1:{port}/"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = c.stdin.take().unwrap();
            let sent = data.clone();
            let writer = std::thread::spawn(move || stdin.write_all(&sent).unwrap());
            let o = c.wait_with_output().unwrap();
            writer.join().unwrap();
            assert!(o.status.success(), "{b:?} {}", String::from_utf8_lossy(&o.stderr));
            assert!(o.stdout == data, "{b:?}: curl got {} bytes back", o.stdout.len());
            // curl asks before it sends a large body.
            let head = std::fs::read_to_string(&heads).unwrap();
            let _ = std::fs::remove_file(&heads);
            assert!(head.starts_with("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\n"), "{b:?} {head}");
        }
        assert_eq!(finish(child).trim(), "served", "{b:?}");
    }
}

// ---- deadlines, concurrency, panics, streaming, IPv6 ----

/// Send `pre`, then `piece` again and again, until the server closes. Returns what it sent back
/// and how long the connection lasted.
fn drip(port: u16, pre: &[u8], piece: &[u8]) -> (String, Duration) {
    let mut s = connect(port);
    let start = Instant::now();
    s.write_all(pre).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while start.elapsed() < Duration::from_secs(20) {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                let _ = s.write_all(piece);
            }
            Err(_) => break,
        }
    }
    (String::from_utf8_lossy(&got).into_owned(), start.elapsed())
}

const PLAIN: &str = "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";

const SLOW: &str = r#"import std.http.{Request, Response, HttpServer}

fn say(out: Out, s: String) {
  let _ = out.print_line(s)
}

fn hello(req: Request) -> Response = Response.text(200, body: "got ${req.body.len()}")

fn main(sys: System) -> Unit {
  let server = HttpServer.new().with_header_timeout(1.seconds).with_body_timeout(1.seconds).with_max_connections(4).with_max_requests(COUNT)
  match sys.net.listen("127.0.0.1:PORT") {
    Ok(l) => match server.serve(l, handler: hello) {
      Ok(_) => say(sys.out, s: "served")
      Err(e) => say(sys.out, s: e.message())
    }
    Err(e) => say(sys.out, s: e.message())
  }
}
"#;

#[test]
fn slow_clients_are_cut_off_and_do_not_block_others() {
    for (b, schedule) in backends().into_iter().flat_map(|b| [(b, "parallel"), (b, "deterministic")]) {
        let port = free_port();
        let p = write_prog(&format!("slow_{b:?}_{schedule}"), &SLOW.replace("PORT", &port.to_string()).replace("COUNT", "17"));
        let mut c = command(b, &p);
        let child = c.env("MIZAN_SCHEDULE", schedule).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let bounded = |t: Duration| t >= Duration::from_millis(900) && t < Duration::from_secs(8);
        // A request line and headers that never end, then bodies that never end.
        for (pre, piece) in [
            ("GET / HTTP/1.1\r\nHost: x\r\nX: ", "a"),
            ("G", "a"),
            ("POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 1000\r\n\r\n", "a"),
            ("POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nffff\r\n", "a"),
        ] {
            let (got, t) = drip(port, pre.as_bytes(), piece.as_bytes());
            assert!(got.starts_with("HTTP/1.1 408 ") && bounded(t), "{b:?} {schedule} {pre:?}: {t:?} {got}");
        }
        // Nothing at all: closed without an answer, and not counted against the budget.
        let (got, t) = drip(port, b"", b"");
        assert!(got.is_empty() && bounded(t), "{b:?} {schedule}: {t:?} {got}");
        // Three of the four slots held: the fourth is served at once.
        let slow = |n: usize| (0..n).map(|_| std::thread::spawn(move || drip(port, b"GET / HTTP/1.1\r\nX: ", b"a"))).collect::<Vec<_>>();
        let held = slow(3);
        std::thread::sleep(Duration::from_millis(200));
        let start = Instant::now();
        assert!(exchange(port, PLAIN.as_bytes()).ends_with("got 0"), "{b:?} {schedule}");
        assert!(start.elapsed() < Duration::from_millis(600), "{b:?} {schedule}: {:?}", start.elapsed());
        for h in held {
            assert!(h.join().unwrap().0.starts_with("HTTP/1.1 408 "), "{b:?} {schedule}");
        }
        // All four held and four more behind: the oldest is closed to make room for the next.
        let held = slow(8);
        std::thread::sleep(Duration::from_millis(200));
        let start = Instant::now();
        assert!(exchange(port, PLAIN.as_bytes()).ends_with("got 0"), "{b:?} {schedule}");
        let waited = start.elapsed();
        assert!(waited < Duration::from_millis(900), "{b:?} {schedule}: {waited:?}");
        for h in held {
            assert!(h.join().unwrap().0.starts_with("HTTP/1.1 408 "), "{b:?} {schedule}");
        }
        assert_eq!(finish(child).trim(), "served", "{b:?} {schedule}");
    }
}

/// Read one response with a `got N` body from a connection that stays open.
fn one_response(s: &mut std::net::TcpStream, wait: Duration) -> String {
    s.set_read_timeout(Some(wait)).unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&got).contains("\r\n\r\ngot ") {
        match s.read(&mut buf) {
            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

#[test]
fn a_full_server_makes_room_for_new_clients() {
    let server = SLOW.replace("seconds).with_body_timeout(1.seconds)", "seconds).with_body_timeout(30.seconds).with_idle_timeout(30.seconds)");
    let server = server.replace("with_header_timeout(1.seconds)", "with_header_timeout(30.seconds)").replace(".with_max_requests(COUNT)", "");
    for (b, schedule) in backends().into_iter().flat_map(|b| [(b, "parallel"), (b, "deterministic")]) {
        let port = free_port();
        let p = write_prog(&format!("full_{b:?}_{schedule}"), &server.replace("PORT", &port.to_string()));
        let mut c = command(b, &p);
        let mut child = c.env("MIZAN_SCHEDULE", schedule).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let ordinary = |what: &str| {
            let start = Instant::now();
            assert!(exchange(port, PLAIN.as_bytes()).ends_with("got 0"), "{b:?} {schedule} {what}");
            assert!(start.elapsed() < Duration::from_secs(3), "{b:?} {schedule} {what}: {:?}", start.elapsed());
        };
        ordinary("start");
        // Far more half-open connections than slots, silent ones and unfinished heads.
        let held: Vec<_> = (0..24)
            .map(|i| {
                let mut s = connect(port);
                if i % 2 == 0 {
                    s.write_all(b"GET / HTTP/1.1\r\nX: ").unwrap();
                }
                s
            })
            .collect();
        ordinary("half-open");
        drop(held);
        // Every slot held by a kept connection that is idle.
        let keep = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
        let idle: Vec<_> = (0..4)
            .map(|_| {
                let mut s = connect(port);
                s.write_all(keep).unwrap();
                assert!(one_response(&mut s, Duration::from_secs(10)).ends_with("got 0"), "{b:?} {schedule}");
                s
            })
            .collect();
        ordinary("idle");
        drop(idle);
        // Requests whose heads have arrived are never closed: the next client waits for one.
        let mut busy: Vec<_> = (0..4)
            .map(|_| {
                let mut s = connect(port);
                s.write_all(b"POST / HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 2\r\n\r\na").unwrap();
                s
            })
            .collect();
        std::thread::sleep(Duration::from_millis(500));
        let mut next = connect(port);
        next.write_all(PLAIN.as_bytes()).unwrap();
        assert_eq!(one_response(&mut next, Duration::from_millis(700)), "", "{b:?} {schedule}");
        busy[0].write_all(b"b").unwrap();
        assert!(one_response(&mut next, Duration::from_secs(10)).ends_with("got 0"), "{b:?} {schedule}");
        for (i, mut s) in busy.into_iter().enumerate() {
            if i > 0 {
                s.write_all(b"b").unwrap();
            }
            assert!(one_response(&mut s, Duration::from_secs(10)).ends_with("got 2"), "{b:?} {schedule}");
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

const PANIC: &str = r#"import std.http.{Request, Response, HttpServer, HttpHeaders, HttpExchange, HttpStreamHandler}

fn say(out: Out, s: String) {
  let _ = out.print_line(s)
}

fn pick(xs: List[Int], i: Int) -> Int = xs[i]

record Pieces {}

impl HttpStreamHandler for Pieces {
  fn handle(self, inout exchange: HttpExchange) {
    let path = exchange.request.path
    if path == "/before" {
      let v = pick([1], i: 3)
    }
    let _ = exchange.start(200, headers: HttpHeaders.empty())
    let _ = exchange.write(Bytes.from_text("first"))
    if path == "/after" {
      let v = pick([1], i: 3)
    }
    let _ = exchange.finish()
  }
}

fn plain(req: Request) -> Response {
  let (tx, rx) = channel[Int](capacity: 1)
  if req.path == "/boom" {
    let v = pick([1], i: 3)
  }
  if req.path == "/block" {
    let n = scope(deadline: none) { s =>
      let t = s.spawn(fn() {
        select {
          after 30.millis => {}
        }
        tx.send(7)
      })
      rx.recv().or(0)
    }
    return Response.text(200, body: "waited for ${n}")
  }
  Response.text(200, body: "fine")
}

fn main(sys: System) -> Unit {
  let server = HttpServer.new().with_max_connections(2).with_max_requests(6)
  match sys.net.listen("127.0.0.1:PORT") {
    Ok(l) => match server.SERVE {
      Ok(_) => say(sys.out, s: "served")
      Err(e) => say(sys.out, s: e.message())
    }
    Err(e) => say(sys.out, s: e.message())
  }
}
"#;

#[test]
fn a_panic_in_a_handler_ends_only_its_connection() {
    let get = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
    for (b, schedule) in backends().into_iter().flat_map(|b| [(b, "parallel"), (b, "deterministic")]) {
        for serve in ["serve(l, handler: plain)", "serve_stream(l, handler: Pieces())"] {
            let port = free_port();
            let streams = serve.contains("stream");
            let p = write_prog(&format!("panic_{b:?}_{schedule}_{streams}"), &PANIC.replace("PORT", &port.to_string()).replace("SERVE", serve));
            let mut c = command(b, &p);
            let child = c.env("MIZAN_SCHEDULE", schedule).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            let end = "Connection: close\r\n";
            let ask = |path: &str| exchange(port, get(path).replacen("Host: x\r\n", &format!("Host: x\r\n{end}"), 1).as_bytes());
            let paths = if streams { ["/", "/before", "/after", "/before", "/after", "/"] } else { ["/", "/boom", "/block", "/boom", "/boom", "/"] };
            for path in paths {
                // A failing call ends a connection the client would keep.
                let got = if path == "/" || path == "/block" { ask(path) } else { exchange(port, get(path).as_bytes()) };
                let what = format!("{b:?} {schedule} {path}: {got}");
                assert!(!got.contains("out of bounds"), "{what}");
                match path {
                    "/boom" | "/before" => assert!(got.starts_with("HTTP/1.1 500 ") && got.contains("\r\nconnection: close\r\n") && got.ends_with("\r\n\r\nthe handler failed\n"), "{what}"),
                    "/after" => assert!(got.starts_with("HTTP/1.1 200 ") && got.ends_with("\r\n5\r\nfirst\r\n"), "{what}"),
                    "/block" => assert!(got.ends_with("waited for 7"), "{what}"),
                    _ if streams => assert!(got.ends_with("\r\n5\r\nfirst\r\n0\r\n\r\n"), "{what}"),
                    _ => assert!(got.ends_with("fine"), "{what}"),
                }
            }
            let o = child.wait_with_output().unwrap();
            let err = String::from_utf8_lossy(&o.stderr);
            assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "served", "{b:?} {schedule}: {err}");
            let panics = if streams { 4 } else { 3 };
            assert_eq!(err.matches("panic: index 3 is out of bounds for a list of length 1\n").count(), panics, "{b:?} {schedule}: {err}");
            assert_eq!(err.matches("  = contained in task #").count(), panics, "{b:?} {schedule}: {err}");
        }
    }
}

const STOP: &str = r#"import std.http.{Request, Response, HttpServer}

fn say(out: Out, s: String) {
  let _ = out.print_line(s)
}

fn main(sys: System) -> Unit {
  let (stop, stopped) = channel[Bool](capacity: 1)
  let (never, silent) = channel[Bool](capacity: 1)
  let handler: fn(Request) -> Response = fn(req) => {
    match req.path {
      "/stop" => stop.send(true)
      "/slow" => {
        select {
          after 700.millis => {}
        }
      }
      "/stuck" => {
        let _ = silent.recv()
      }
      _ => ()
    }
    Response.text(200, body: "done " + req.path)
  }
  let server = HttpServer.new().with_idle_timeout(20.seconds).with_stop(stopped, limit: LIMIT)
  match sys.net.listen("127.0.0.1:PORT") {
    Ok(l) => match server.serve(l, handler: handler) {
      Ok(_) => say(sys.out, s: "stopped")
      Err(e) => say(sys.out, s: e.message())
    }
    Err(e) => say(sys.out, s: e.message())
  }
}
"#;

/// A stopped server closes idle connections, lets requests in progress end within the limit,
/// cancels the others and returns.
#[test]
fn a_running_server_stops_cleanly() {
    let get = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
    for (b, schedule) in backends().into_iter().flat_map(|b| [(b, "parallel"), (b, "deterministic")]) {
        for (path, limit) in [("/slow", "15.seconds"), ("/stuck", "500.millis")] {
            let port = free_port();
            let p = write_prog(&format!("stop_{b:?}_{schedule}_{}", &path[1..]), &STOP.replace("PORT", &port.to_string()).replace("LIMIT", limit));
            let mut c = command(b, &p);
            let child = c.env("MIZAN_SCHEDULE", schedule).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            assert!(exchange(port, PLAIN.as_bytes()).ends_with("done /"), "{b:?} {schedule}");
            // One connection kept idle after a request, one that never sent any.
            let idle = {
                let req = get("/first");
                std::thread::spawn(move || exchange(port, req.as_bytes()))
            };
            let silent = std::thread::spawn(move || exchange(port, b""));
            let busy = {
                let req = get(path);
                std::thread::spawn(move || exchange(port, req.as_bytes()))
            };
            std::thread::sleep(Duration::from_millis(300));
            let start = Instant::now();
            let last = exchange(port, get("/stop").as_bytes());
            assert!(last.ends_with("done /stop"), "{b:?} {schedule}: {last}");
            let (idle, silent, busy) = (idle.join().unwrap(), silent.join().unwrap(), busy.join().unwrap());
            let what = format!("{b:?} {schedule} {path}: {busy}");
            assert!(idle.ends_with("done /first") && silent.is_empty(), "{what} {idle} {silent}");
            if path == "/slow" {
                assert!(busy.ends_with("done /slow"), "{what}");
            } else {
                assert!(busy.starts_with("HTTP/1.1 500 "), "{what}");
            }
            let o = child.wait_with_output().unwrap();
            let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            assert!(o.status.success() && out.trim() == "stopped" && err.is_empty(), "{what}: {out}{err}");
            assert!(start.elapsed() < Duration::from_secs(8), "{what}: {:?}", start.elapsed());
        }
    }
}

const CLIENT_DEADLINE: &str = r#"import std.http.{Response, HttpError, HttpClient, HttpCall}

fn say(out: Out, s: String) {
  let _ = out.print_line(s)
}

fn show(out: Out, net: Net, client: HttpClient, url: String) {
  let start = net.monotonic()
  let what = match client.send(net, call: HttpCall.get(url)) {
    Ok(r) => "ok ${r.status}"
    Err(e) => match e {
      HttpNet(error: x) => x.code()
      HttpTls(error: x) => x.code()
      _ => e.code()
    }
  }
  let ms = net.monotonic().sub(start).to_millis()
  say(out, s: what + (if ms >= 900 and ms < 6000 { " in time" } else { " after ${ms} ms" }))
}

fn main(sys: System) -> Unit {
  let c = HttpClient.new().with_deadline(1.seconds).with_timeout(10.seconds).follow_redirects(1000)
  show(sys.out, net: sys.net, client: c, url: "http://127.0.0.1:HEADERS/")
  show(sys.out, net: sys.net, client: c, url: "http://127.0.0.1:BODY/")
  show(sys.out, net: sys.net, client: c, url: "http://127.0.0.1:CHUNKS/")
  show(sys.out, net: sys.net, client: c, url: "http://127.0.0.1:CLOSE/")
  show(sys.out, net: sys.net, client: c, url: "http://127.0.0.1:LOOP/")
  show(sys.out, net: sys.net, client: c, url: "https://127.0.0.1:SILENT/")
  show(sys.out, net: sys.net, client: c, url: "https://127.0.0.1:HELLO/")
}
"#;

#[test]
fn a_client_call_ends_at_its_deadline() {
    // Each server answers every connection with `head`, then `piece` every 100 ms.
    fn server(head: &'static str, piece: &'static str, end: bool) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf);
                    if end {
                        // Slow enough that only a deadline over all the hops stops the client.
                        std::thread::sleep(Duration::from_millis(100));
                        let _ = s.write_all(head.as_bytes());
                        return;
                    }
                    let _ = s.write_all(head.as_bytes());
                    for _ in 0..200 {
                        std::thread::sleep(Duration::from_millis(100));
                        if s.write_all(piece.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        port
    }
    let src = CLIENT_DEADLINE
        .replace("HEADERS", &server("HTTP/1.1 200 OK\r\nX: ", "a", false).to_string())
        .replace("BODY", &server("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n", "a", false).to_string())
        .replace("CHUNKS", &server("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", "1\r\na\r\n", false).to_string())
        .replace("CLOSE", &server("HTTP/1.1 200 OK\r\n\r\n", "a", false).to_string())
        .replace("LOOP", &server("HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\n\r\n", "", true).to_string())
        .replace("SILENT", &server("", "", false).to_string())
        .replace("HELLO", &server("\u{16}\u{3}\u{3}\u{2}\u{0}", "\u{0}", false).to_string());
    let (code, out, err) = run("client_deadline", &src);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "net.timeout in time\n".repeat(5) + &"tls.net in time\n".repeat(2));
}

const STREAM: &str = r#"import std.http.{Request, Response, HttpError, HttpServer, HttpHeaders, HttpExchange, HttpStreamHandler, HttpClient, HttpCall, HttpDownload, HttpUpload}

fn say(out: Out, s: String) {
  let _ = out.print_line(s)
}

record Streams {}

impl HttpStreamHandler for Streams {
  fn handle(self, inout exchange: HttpExchange) {
    let path = exchange.request.path
    if path == "/echo" {
      match exchange.start(200, headers: HttpHeaders.empty().with_field("x-kind", value: "echo")) {
        Ok(_) => ()
        Err(_) => return
      }
      while true {
        match exchange.read() {
          Ok(o) => match o {
            Some(p) => { let _ = exchange.write(p) }
            None => break
          }
          Err(_) => return
        }
      }
      let _ = exchange.finish()
    } else if path == "/count" {
      var n = 0
      var sum = 0
      while true {
        match exchange.read() {
          Ok(o) => match o {
            Some(p) => {
              n += p.len()
              for i in 0..<p.len() {
                sum += p[i]
              }
            }
            None => break
          }
          Err(_) => return
        }
      }
      let _ = exchange.respond(Response.text(200, body: "${n} ${sum}"))
    } else if path == "/cut" {
      let _ = exchange.start(200, headers: HttpHeaders.empty())
      let _ = exchange.write(Bytes.from_text("part"))
    } else if path == "/early" {
      let _ = exchange.respond(Response.text(403, body: "no"))
    }
  }
}

fn show(out: Out, r: Result[Response, HttpError]) {
  match r {
    Ok(x) => say(out, s: "${x.status} ${x.body.len()} ${x.header("x-kind").or("-")}")
    Err(e) => say(out, s: e.code())
  }
}

// Upload `count` copies of all byte values, then read the answer.
fn upload(out: Out, net: Net, url: String, count: Int) -> Result[Unit, HttpError] {
  var all: List[Int] = []
  for i in 0..<256 {
    all.push(i)
  }
  let piece = match Bytes.from_list(all) {
    Ok(b) => b
    Err(_) => Bytes.empty()
  }
  var up = HttpClient.new().upload(net, call: HttpCall.new("PUT", url: url))?
  for i in 0..<count {
    match up.write(piece) {
      Ok(_) => ()
      Err(_) => break
    }
  }
  var d = up.finish()?
  let r = d.response()?
  say(out, s: "upload ${r.status} " + r.body_text()?)
  say(out, s: "again ${up.finish().is_err()} ${up.write(piece).is_err()}")
  Ok(())
}

fn client(out: Out, net: Net, base: String) {
  show(out, r: HttpClient.new().send(net, call: HttpCall.post(base + "/echo").with_text("whole")))
  show(out, r: HttpClient.new().send(net, call: HttpCall.get(base + "/echo")))
  match upload(out, net: net, url: base + "/count", count: 8000) {
    Ok(_) => ()
    Err(e) => say(out, s: e.message())
  }
  show(out, r: HttpClient.new().send(net, call: HttpCall.get(base + "/cut")))
  show(out, r: HttpClient.new().send(net, call: HttpCall.get(base + "/early")))
  show(out, r: HttpClient.new().send(net, call: HttpCall.get(base + "/nothing")))
  match upload(out, net: net, url: base + "/early", count: 4) {
    Ok(_) => ()
    Err(e) => say(out, s: e.message())
  }
}

fn main(sys: System) -> Unit {
  match sys.net.listen("ADDR") {
    Ok(l) => scope(deadline: 60.seconds) { s =>
      let server = HttpServer.new().with_max_body(8388608).with_max_requests(COUNT)
      let srv = s.spawn(fn() => server.serve_stream(l, handler: Streams()))
      CLIENT
      match srv.join() {
        Ok(_) => say(sys.out, s: "served")
        Err(e) => say(sys.out, s: e.message())
      }
    }
    Err(e) => say(sys.out, s: e.message())
  }
}
"#;

const STREAM_WANT: &str = "200 5 echo
200 0 echo
upload 200 2048000 261120000
again true true
http.bad_response
403 2 -
500 29 -
upload 403 no
again true true
";

#[test]
fn bodies_stream_both_ways() {
    let src = STREAM.replace("ADDR", "127.0.0.1:0").replace("COUNT", "7").replace("CLIENT", "client(sys.out, net: sys.net, base: \"http://127.0.0.1:${l.port()}\")");
    let (code, out, err) = run("stream", &src);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, format!("{STREAM_WANT}served\n"));
}

#[test]
fn streamed_bodies_work_with_python_and_curl_and_http10() {
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8 ^ (i >> 13) as u8).collect();
    for b in backends() {
        let port = free_port();
        let src = STREAM.replace("ADDR", &format!("127.0.0.1:{port}")).replace("COUNT", "6").replace("      CLIENT\n", "");
        let src = if installed("curl") { src } else { src.replace("with_max_requests(6)", "with_max_requests(4)") };
        let (child, _program) = spawn(b, &format!("stream_peers_{b:?}"), &src);
        // HEAD has the head of the streamed answer and no body.
        let head = exchange(port, b"HEAD /echo HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        assert!(head.contains("transfer-encoding: chunked\r\n") && head.ends_with("\r\n\r\n"), "{b:?}: {head}");
        // HTTP/1.0 gets no chunks: the body ends where the connection does.
        let old = exchange(port, b"POST /echo HTTP/1.0\r\nContent-Length: 4\r\n\r\nabcd");
        assert!(!old.contains("chunked") && old.ends_with("\r\n\r\nabcd"), "{b:?}: {old}");
        // A response the handler never finished has no last chunk.
        let cut = exchange(port, b"GET /cut HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(cut.ends_with("\r\n\r\n4\r\npart\r\n"), "{b:?}: {cut}");
        // `100 Continue` comes when the handler first reads.
        let mut s = connect(port);
        s.write_all(b"POST /echo HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 2\r\nConnection: close\r\n\r\n").unwrap();
        let mut first = [0u8; 25];
        s.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"HTTP/1.1 100 Continue\r\n\r\n", "{b:?}");
        s.write_all(b"ok").unwrap();
        let mut rest = String::new();
        s.read_to_string(&mut rest).unwrap();
        assert!(rest.ends_with("\r\n\r\n2\r\nok\r\n0\r\n\r\n"), "{b:?}: {rest}");
        if installed("curl") {
            // curl reads while it sends, so it can take an echo of any size.
            let dir = tmp::dir_in(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")), &format!("stream-{b:?}"));
            std::fs::write(dir.join("data"), &data).unwrap();
            for chunked in [true, false] {
                let mut c = Command::new("curl");
                c.args(["-sS", "--max-time", "60", "--data-binary", &format!("@{}", dir.join("data").display())]);
                if chunked {
                    c.args(["-H", "Transfer-Encoding: chunked"]);
                }
                let o = c.arg(format!("http://127.0.0.1:{port}/echo")).output().unwrap();
                assert!(o.status.success(), "{b:?}: {}", String::from_utf8_lossy(&o.stderr));
                assert!(o.stdout == data, "{b:?} chunked={chunked}: {} bytes came back", o.stdout.len());
            }
        }
        assert_eq!(finish(child).trim(), "served", "{b:?}");
    }
}

#[test]
fn ipv6_loopback_urls_and_host_headers() {
    if TcpListener::bind("[::1]:0").is_err() {
        eprintln!("skipped: no IPv6 loopback");
        return;
    }
    let src = r#"import std.http.{Request, Response, HttpError, HttpServer, HttpClient, HttpCall, http_get}

fn say(out: Out, s: String) {
  let _ = out.print_line(s)
}

fn hello(req: Request) -> Response {
  let host = req.header("host").or("")
  let port = host.index_of("]:").or(-1)
  Response.text(200, body: (if port > 0 { host.slice(0, port + 1) } else { host }) + " " + req.path)
}

fn show(out: Out, r: Result[Response, HttpError]) {
  match r {
    Ok(x) => say(out, s: "${x.status} ${x.body_text()}")
    Err(e) => say(out, s: e.code())
  }
}

fn main(sys: System) -> Unit {
  let net = sys.net.only("::1")
  match net.listen("[::1]:0") {
    Ok(l) => scope(deadline: 30.seconds) { s =>
      let srv = s.spawn(fn() => HttpServer.new().with_max_requests(1).serve(l, handler: hello))
      show(sys.out, r: http_get(net, url: "http://[::1]:${l.port()}/six"))
      let _ = srv.join()
      for bad in ["http://[::1]x:80/", "http://[::1]80/", "http://[::1/", "http://::1/"] {
        show(sys.out, r: http_get(net, url: bad))
      }
    }
    Err(e) => say(sys.out, s: e.message())
  }
}
"#;
    let (code, out, err) = run("ipv6", src);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "200 Ok(\"[::1] /six\")\n".to_string() + &"http.bad_url\n".repeat(4));
}
