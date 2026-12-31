# http2

HTTP/2 (RFC 9113, HPACK of RFC 7541) for servers and clients: over TLS chosen by ALPN, or in clear
text with prior knowledge. Handlers take the `Request` and give the `Response` of `std.http`, so an
`HttpRouter`, or anything else that is a `fn(Request) -> Response`, serves over HTTP/2 unchanged.

```mizan
module main

import std.http.{Request, Response}
import http2.server.{http2_server}
import http2.client.{http2_client}

fn hello(req: Request) -> Response = Response.text(200, body: "hello " + req.path)

fn main(sys: System) -> Result[Unit, String] {
  let net = sys.net.only("127.0.0.1")
  let clock = sys.clock
  let listener = net.listen("127.0.0.1:0").map_err(fn(e) => e.message())?
  let (stop, stopped) = channel[Bool](capacity: 1)
  scope(deadline: 30.seconds) { s =>
    let server = http2_server().with_stop(stopped, grace: 2.seconds)
    let serving = s.spawn(fn() => server.serve(listener, clock: clock, handler: hello).is_ok())
    let url = "http://127.0.0.1:${listener.port()}"
    match http2_client().connect(s, net: net, url: url, clock: clock) {
      Ok(conn) => {
        match conn.get("/world") {
          Ok(r) => sys.out.print_line(r.body.to_text().or("?"))
          Err(e) => sys.out.print_line(e.message())
        }
        conn.close()
      }
      Err(e) => sys.out.print_line(e.message())
    }
    stop.send(true)
    let _ = serving.join()
  }
  Ok(())
}
```

`Net` and `Clock` are passed in; everything works over `Net.fake()`. The manifest of a program
that uses the package approves both: `http2 = { path = "...", allow = ["Net", "Clock"] }`.

## One port for HTTP/2 and HTTP/1.1

```mizan fragment
let server = http2_server()
let tls = TlsServerConfig.new(cert_pem, key_pem: key_pem).with_alpn(["h2", "http/1.1"])
let listener = net.tls_listen("0.0.0.0:443", tls)?
server.serve_tls_with_http1(listener, clock: clock, handler: hello, http1: HttpServer.new())?
```

A client that chooses `h2` by ALPN, or in clear text (`serve_with_http1`) begins with the preface
of HTTP/2, is served here; any other by `std.http`, with the limits of the `HttpServer` given.
`serve_stream_with_http1` and `serve_stream_tls_with_http1` take a streaming handler for each.
Connections of both count against `max_connections`, and `with_stop` of this server stops both.
When the server is full, a connection with nothing in progress is closed for one that arrives.
For a `pkg/web` App there is `pkg/webh2`. `HttpClient` of `std.http` speaks HTTP/1.1 only:
use `http2_client()` for HTTP/2.

## Server

| Call | Serves |
| --- | --- |
| `server.serve(listener, clock: c, handler: f)` | clear text, for clients that know (`curl --http2-prior-knowledge`) |
| `server.serve_tls(tls_listener, clock: c, handler: f)` | TLS; the configuration offers `h2`: `TlsServerConfig.new(..).with_alpn(["h2"])` |
| `serve_stream`, `serve_stream_tls` | the same with an `Http2Handler`, which streams |
| `serve_connection(io, clock: c, handler: h)` | one connection that is open |

Every request runs in a task of its own. When the client resets its stream or the connection ends,
the task is cancelled; a panic in it is contained and answered with 500 (or a reset, when the
response had begun). `with_stop(signal, grace: d)` stops gracefully: GOAWAY, then the requests in
progress have `d` to end.

A streaming handler reads and writes as it likes, at the same time, with trailers. Flow control
reaches it: `write` returns when the client can be given more, and the client may send more only
as `read` takes what came.

```mizan fragment
record Upper {}

impl Http2Handler for Upper {
  fn handle(self, inout exchange: Http2Exchange) {
    if exchange.start(200, headers: HttpHeaders.empty()).is_err() { return }
    loop {
      match exchange.read() {
        Ok(Some(chunk)) => {
          let up = Bytes.from_text(chunk.to_text().or("?").to_upper())
          if exchange.write(up).is_err() { return }
        }
        Ok(None) => break
        Err(_) => return
      }
    }
    let _end = exchange.finish(HttpHeaders(items: [("x-done", "yes")]))
  }
}
```

## Client

One connection carries many requests at once; `Http2Connection` is a value that tasks share.
`connect` starts the connection's task in the scope it is given, and the scope waits for it: end
it with `close()`.

```mizan fragment
let conn = http2_client().connect(s, net: net, url: "https://example.org", clock: clock)?
let page = conn.get("/")?
let made = conn.post("/items", content_type: "application/json", body: body)?
var call = conn.open("POST", path: "/upload", headers: HttpHeaders.empty())?
call.write(piece)?
call.finish(HttpHeaders.empty())?
let head = call.response()?
while true {
  match call.read()? {
    Some(chunk) => take(chunk)
    None => break
  }
}
conn.ping()?
conn.close()
```

`send(HttpCall)` takes the request type of `std.http`. A request that the server did not look at
fails with `H2Refused` and may be sent again. A deadline is the deadline of the scope around the
call. `with_tls(config)` trusts other certificates than the system's.

## Limits

`Http2Limits` (`with_limits`) bounds what a peer can cost. Each attack has a test in `tests`.

| Attack | Answer |
| --- | --- |
| Rapid reset (CVE-2023-44487), and resets the server has to send itself | a reset stream keeps its place until its handler has ended (`max_streams`, 100); more than `max_resets` (100) faster than two a second: GOAWAY `ENHANCE_YOUR_CALM` |
| CONTINUATION flood (CVE-2024-27316) | `max_continuations` (16), `max_header_block` (64 KiB) |
| HPACK bomb | `max_header_list` (64 KiB): 431, and the connection goes on |
| PING, SETTINGS, PRIORITY, unknown and empty DATA floods, windows opened byte by byte | `max_control_frames` (500), which fades with time and traffic |
| A peer that does not read, or gives no window | nothing is queued for it beyond fixed bounds; `io_timeout` (30 s) resets the stream or ends the connection |
| Slow preface, headers, body | `header_timeout` (10 s), `body_timeout` (60 s; `None` for long streams) |
| Request smuggling behind a proxy | a header with CR, LF, NUL or blanks at an end, capital letters in a name, `transfer-encoding`, `connection`, `upgrade`, a second `content-length` or one that does not match, `host` against `:authority`, a path or method with spaces: the stream is reset |

## Why a package

The protocol needs nothing that `std.net`, `std.tls` and `std.http` do not make public. As a
package it costs a program that speaks HTTP/1.1 nothing, can change without a new compiler, and
shares the request and response types with `std.http`.

## Tested with

`h2spec` 2.6.0: all 146 cases, in clear text and over TLS. `curl --http2`. The `net/http` of Go
1.26 as client and as server, both ways. HPACK blocks written by the Python library `hpack`.

`mizan pkg lock pkg/http2/tests && mizan run pkg/http2/tests`; `tests/vectors.py` writes the HPACK
blocks again.

## Not there

- `HttpClient` of `std.http` does not choose HTTP/2 by itself.
- Server push, `CONNECT` and extended `CONNECT`, the `h2c` upgrade from HTTP/1.1, priorities.
- Header values that are not UTF-8 end the connection.
- The encoder keeps no dynamic table, so headers that repeat are sent again each time.
