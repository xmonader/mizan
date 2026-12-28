# Networking: `Net`, `std.net` and `std.http`

TLS 1.3 (`std.tls`, `net.tls_connect`, `net.tls_listen`) and `https://` are described in
[tls.md](tls.md).

Networking is a capability like `Fs` or `Clock`: `sys.net` is the only source of a `Net`, and a
function that is not handed one (or a socket made from one) cannot open a connection. There is
no static constructor (`Net.connect(...)` does not type-check). Everything here runs in the
interpreter and in native builds from the C and LLVM backends on Unix, with the same results and
error texts ([native.md](native.md), "Networking"); the wasm32-wasi target rejects networking with
`M1205` ([wasm.md](wasm.md#networking)).

```mizan
import std.net.{Net, NetError, TcpStream}

fn fetch_banner(net: Net) -> Result[Option[String], NetError] {
  let c = net.connect("127.0.0.1:7000")?
  c.set_timeout(2.seconds)
  c.read_line()
}
```

## The capability

| Call | Result |
| --- | --- |
| `sys.net` | a `Net` that reaches any host and port |
| `net.only(host)` | a `Net` that reaches only `host` (compared as written, ASCII case-insensitive; not resolved, so `only("localhost")` does not allow `127.0.0.1`) |
| `net.only_port(p)` | a `Net` that reaches only port `p` (1..=65535) |
| `net.connect("host:port")` | `Result[TcpStream, NetError]`, 30 s connect timeout |
| `net.connect_timeout("host:port", d)` | same with timeout `d` |
| `net.listen("addr:port")` | `Result[TcpListener, NetError]` (port 0 picks a free port) |
| `net.udp("addr:port")` | `Result[UdpSocket, NetError]` |
| `net.tls_connect("host:port")`, `net.tls_connect_with(addr, config)` | `Result[TlsStream, TlsError]` ([tls.md](tls.md)) |
| `net.tls_listen("addr:port", config)` | `Result[TlsListener, TlsError]` ([tls.md](tls.md)) |

Narrowing composes: `only("a").only("b")` reaches nothing. The policy applies to the host and
port you connect to, bind (`listen`, `udp`) or send a datagram to. A refused call returns
`Err(NetDenied(target))`, whose `code()` is `net.denied`. `"${net}"` shows the policy, e.g.
`<Net: host api.example.com>`.

## `std.net`

`NetError` = `NetDenied(target)`, `NetRefused(target)`, `NetTimeout(op)`, `NetBadAddress(addr)`,
`NetTooLarge(limit)`, `NetClosed`, `NetOther(message)`; `code()` (`net.denied`, `net.refused`,
`net.timeout`, `net.bad_address`, `net.too_large`, `net.closed`, `net.other`) and `message()`.

| Type | Methods |
| --- | --- |
| `TcpListener` | `accept() -> Result[TcpStream, NetError]`, `port()`, `local_addr()` |
| `TcpStream` | `read(n) -> Result[Bytes, NetError]` (up to `n` bytes, empty at end of stream), `read_exact(n)` (`NetClosed` if the stream ends first), `read_line() -> Result[Option[String], NetError]` (strips `\n` / `\r\n`, `None` at end of stream, 64 KiB limit), `read_line_max(n)` (`NetTooLarge` past `n` bytes including the newline), `read_rest(max) -> Result[Bytes, NetError]` (to end of stream), `write(data: Bytes)`, `write_text(s)` (UTF-8), `shutdown()` (closes the write half), `peer_addr()`, `local_addr()` |
| `UdpSocket` | `send_to(data: Bytes, "host:port") -> Result[Int, NetError]`, `send_text_to(s, addr)`, `recv_from(max) -> Result[Datagram, NetError]` with `Datagram { from, data: Bytes, text }`, `port()`, `local_addr()` |
| all three | `set_timeout(d)`, `clear_timeout()` (each blocking call fails with `NetTimeout` after `d`; default: wait for ever), `close()` |

Sockets are reference-counted resources: the OS socket closes when the last copy of the value is
dropped, or at once on `close()` (later calls return `NetClosed`).

Data on the wire is `Bytes` ([stdlib.md](stdlib.md)): `read`, `read_exact`, `read_rest`, `write`,
`send_to` and `Datagram.data` take or return it, with zero bytes and invalid UTF-8 kept as they are. `b.to_text()`
decodes strictly, `Bytes.from_text(s)` encodes, and `Bytes.from_list` and `to_list` convert to and
from `List[Int]`. `read_line` and `Datagram.text` are text: invalid sequences become U+FFFD, as with
`b.to_text_lossy()`.

## Blocking I/O and the scheduler

Every socket is non-blocking. When an operation would block, its task parks in the deterministic
scheduler (`sched.rs`) with a wake-up time, like `select` with `after`, backing off from 0.2 ms
to about 13 ms between retries; the baton passes to the next ready task meanwhile. A task waiting
on I/O always has a wake-up time, so when every task waits only on I/O the scheduler sleeps
until the earliest one instead of reporting a deadlock. Connecting (name resolution plus the
handshake) runs on a helper OS thread that the task polls the same way. Cancelling a scope
cancels its tasks' I/O waits at their next retry. An actor handler cannot block, so it cannot
do socket I/O. Interleavings that depend on network timing are, of course, not deterministic.

The scope's `deadline` is not passed down to sockets yet: use `set_timeout` or
`connect_timeout`.

## `std.http`

HTTP/1.1 over `std.net` and `std.tls`, written in Mizan (`mizan-check/src/std/http.mz`).
Request and response bodies are `Bytes`.

```mizan
import std.http.{Request, Response, HttpRouter, http_serve}
import std.json.{Json}

fn user(req: Request) -> Response = Response.json(200, body: JsonObj(fields: [("id", JsonStr(s: req.param("id").or("?")))]))

fn main(sys: System) -> Unit {
  let router = HttpRouter.new().get("/users/:id", handler: user)
  let served = http_serve(sys.net.only("127.0.0.1"), addr: "127.0.0.1:8080", handler: fn(req) => router.handle(req), max_requests: Some(10))
}
```

```mizan
import std.http.{Response, HttpError, HttpClient, HttpCall}
import std.net.{Net}

fn search(net: Net, term: String) -> Result[String, HttpError] {
  let client = HttpClient.new().with_timeout(5.seconds).follow_redirects(3)
  let call = HttpCall.get("http://127.0.0.1:8080/search").with_query("q", value: term)
  client.send(net, call: call)?.body_text()
}
```

### Messages

- `Request { method, path, target, query: List[(String, String)], params: Map[String, String],
  headers: HttpHeaders, body: Bytes }` is what a server handler gets. `target` is as sent;
  `path` is percent-decoded; query names and values are decoded (`+` is a space) and repeats are
  kept. `header(name)`, `query_param(name)`, `query_all(name)`, `param(name)`, `body_text()`,
  `body_json()`.
- `Response { status, headers: HttpHeaders, body: Bytes }`, with `Response.text(status, body:)`
  (`text/plain; charset=utf-8`), `Response.json(status, body: Json)` (`application/json`),
  `Response.bytes(status, body: Bytes)` (`application/octet-stream`), `Response.empty(status)`,
  and `header(name)`, `with_header(name, value:)` (replaces), `with_added_header(name, value:)`,
  `body_text()`, `body_json()`.
- `body_text` is strict: a body that is not UTF-8 is `Err(HttpBadText)`, never altered.
- `HttpHeaders` keeps fields in order, repeats included; names compare without regard to ASCII
  case. `empty()`, `get(name)` (first), `get_all(name)`, `has`, `len`, `with_field`,
  `with_added`, `without`, `valid_name`, `valid_value`.
- **Header injection.** `with_field`, `with_added`, `with_header` and `with_added_header` panic
  on a name that is not a token or a value with a control character other than tab (CR, LF and
  NUL included). For names or values that come from outside, such as a query parameter echoed
  into `Location`, use `try_with_field` / `try_with_added`, which return `Result`: a panic in a
  handler stops the program. A header put into the record directly is checked again when the
  message is written: the client returns `HttpBadRequest`, the server answers 500.
- Received header names are lower-cased. A value that is not UTF-8 is read one character per
  byte.

### Client

- `http_get(net, url:)`, `http_post(net, url:, body: Bytes, content_type:)`, or
  `HttpClient.new().send(net, call:)` -> `Result[Response, HttpError]`.
- `HttpCall.new(method, url:)`, `HttpCall.get(url)`, `HttpCall.post(url)`, then `with_query(name,
  value:)` (percent-encoded, added to the URL's own query), `with_header`, `with_added_header`,
  `with_headers`, `with_body(bytes, content_type:)`, `with_text`, `with_json`.
- `HttpClient.new()`: 30 s timeout for connecting and for each read and write, 64 KiB of
  response headers, 64 MiB of body, no redirects, decompression on. Change with `with_timeout`,
  `with_max_header`, `with_max_body`, `follow_redirects(n)`, `without_decompression`,
  `with_tls`. The timeout is per operation, not for the whole exchange.
- URLs are `http://` or `https://host[:port][/path][?query]`, printable ASCII without spaces or
  user info (`HttpBadUrl`); the fragment is dropped.
- One connection per request (`connection: close`). `content-length`, `connection` and
  `transfer-encoding` set by the caller are ignored; `host` may be overridden.
- **Redirects** (301, 302, 303, 307, 308), when asked for: 303, and 301 or 302 after a POST,
  continue as GET without the body; 307 and 308 keep method and body. Another origin (scheme,
  host or port) gets no `Authorization`, `Proxy-Authorization`, `Cookie` or `Host` from the
  call. From `https` to `http` and past the limit is `Err(HttpRedirect)`. The `Net` policy
  applies to every hop.
- **Compression.** The client sends `accept-encoding: gzip, deflate` and decodes such a
  response (`std.compress`), removing `content-encoding` and `content-length`.
  `max_body_bytes` bounds both the received and the decompressed bytes. Other codings are left
  as they are, header included.
- **Streaming a download.** `client.open(net, call:)` returns an `HttpDownload { status,
  headers, .. }` as soon as the headers are in, and `http_read(inout d)` gives the body in pieces
  of at most 64 KiB (`None` at the end), so it is never in memory as a whole. Nothing is
  decompressed; `max_body_bytes` still applies (raise it for large downloads). A body cut short
  is an error, on that call and every later one.
- `HttpError` = `HttpNet(error)`, `HttpTls(error)`, `HttpBadUrl(url)`, `HttpBadRequest`,
  `HttpBadResponse`, `HttpTooLarge(what, limit)`, `HttpRedirect`, `HttpBadEncoding`,
  `HttpBadText`, `HttpBadJson`; `code()` (`http.too_large`, ...) and `message()`.

### Server

- `http_serve(net, addr:, handler: fn(Request) -> Response, max_requests: Option[Int])` binds
  and serves; `http_serve_on(listener, handler:, max_requests:, limits: HttpLimits)` serves on a
  listener you bound (bind port 0 and read `port()` in tests). `https_serve` and
  `https_serve_on` do the same over TLS.
- `HttpLimits.standard()`: 8 KiB for the request line plus headers, 1 MiB of body, 30 s per
  read or write, 5 s idle between requests, 100 requests per connection. `with_max_body`,
  `with_max_header`, `with_timeouts(read, idle:)`.
- Connections are kept alive (HTTP/1.1, or HTTP/1.0 with `connection: keep-alive`); pipelined
  requests are answered in order; `Expect: 100-continue` is honoured. A handler closes the
  connection with a `connection: close` header.
- `content-length` is computed (the handler's own is ignored). `HEAD` gets the headers without
  the body; 204 and 304 get no body (and 204 no `content-length`).
- **One connection at a time per `http_serve_on`.** A slow or idle client makes others wait, up
  to the timeouts. Spawn `http_serve_on` several times on one listener, in a `scope`, to serve
  that many at once; `max_requests` then counts per call. A scope needs a deadline, and there is
  no total time limit per request.
- `HttpRouter.new()`, `.get/.post/.put/.delete(pattern, handler:)`, `.route(method, pattern:,
  handler:)`, `.handle(req)`. A segment `:name` matches one non-empty segment, a last segment
  `*name` the rest; `req.param(name)`. Segments are decoded one by one, so `%2F` does not split
  one: a parameter can therefore hold `/` or be `..`, check it before using it as a file path.
  Routes are tried in order. No match is 404; a path that matches for other methods is 405 with
  `Allow`; `HEAD` falls back to the `GET` route.

### Strict parsing

Both sides refuse whatever two parsers could read differently, and the server closes the
connection after refusing: `Content-Length` together with `Transfer-Encoding`; more than one
`Content-Length`, or one that is not digits; a `Transfer-Encoding` other than one `chunked`
(501), or any in HTTP/1.0; malformed chunk sizes, extensions or chunk ends; whitespace before
the header colon; folded header lines; a line not ended by CRLF; control characters; and for
requests a missing or repeated `Host` and a path or query that does not decode to UTF-8. Over
the limits is 431 or 413, a request that stops half way 408, another HTTP version 505.

`examples/http_hello.mz` serves three requests to a client in the same program.

### Not expressible yet

Streaming a request body (either side) or a server's response body. A handler is a plain
`fn(Request) -> Response`, so a streamed response needs a body source that keeps state between
pieces: a closure captures by value and cannot assign to what it captured, so it needs either a
trait object with an `inout self` method (`next() -> Option[Bytes]`) held in the record, or a
handler that is given a writer. Streaming compression and decompression also need an
incremental interface in `std.compress`, which works on whole `Bytes` values.

## Supported and not yet

| Feature | Status |
| --- | --- |
| `Net` capability on `sys.net`, `only(host)`, `only_port(p)`, coded `NetDenied` | done |
| TCP client and server, timeouts, line reads, close on drop | done |
| UDP `bind`, `send_to`, `recv_from` | done |
| Cooperative blocking in the task scheduler (all tasks on I/O is not a deadlock) | done |
| HTTP/1.1 client: Content-Length, chunked, read-to-close bodies | done |
| HTTP/1.1 server: router, keep-alive, strict parsing, 400 / 408 / 413 / 431 / 501 / 505, `max_requests` | done |
| Tests over real loopback sockets (`crates/mizan-cli/tests/net.rs`) | done |
| `Net.fake()` (in-memory network for tests) | not yet: tests use loopback |
| Scope deadline applied to socket operations | not yet: use `set_timeout` |
| Narrowing by resolved address or CIDR; `client()` / `server()` split | not yet |
| Named-argument form `only(host:)` from DESIGN.md | not yet (positional) |
| TLS 1.3 client and server, HTTPS client and server | done ([tls.md](tls.md)); not TLS 1.2, resumption or client certificates |
| HTTP keep-alive, pipelining, `Expect: 100-continue` | done on the server; the client opens one connection per request |
| Concurrent connections in one `http_serve` call | not yet: spawn several `http_serve_on` on one listener |
| Redirects, `gzip` and `deflate` response decoding, streamed downloads | done in the client |
| Cookie jar, multipart, server-side compression, streamed uploads and responses | not yet |
| `http.get(...)` qualified calls (single files import `http_get` and friends by name) | not yet |
| IPv6 literals | partly: `[::1]:port` is parsed, not tested |
| C and LLVM backends | done on Unix (`src/net.c`, `src/tls.c` in `mizan-codegen-c`); `crates/mizan-cli/tests/net.rs` runs every program in the interpreter and as C and LLVM executables |
| wasm32-wasi | not possible with WASI preview1 (no `connect`, `bind`, name resolution or UDP): `M1205` |
