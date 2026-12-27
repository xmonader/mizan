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
| `TcpStream` | `read(n) -> Result[Bytes, NetError]` (up to `n` bytes, empty at end of stream), `read_exact(n)` (`NetClosed` if the stream ends first), `read_line() -> Result[Option[String], NetError]` (strips `\n` / `\r\n`, `None` at end of stream, 64 KiB limit), `read_line_max(n)` (`NetTooLarge` past `n` bytes including the newline), `read_rest(max) -> Result[String, NetError]` (to end of stream), `write(data: Bytes)`, `write_text(s)` (UTF-8), `shutdown()` (closes the write half), `peer_addr()`, `local_addr()` |
| `UdpSocket` | `send_to(data: Bytes, "host:port") -> Result[Int, NetError]`, `send_text_to(s, addr)`, `recv_from(max) -> Result[Datagram, NetError]` with `Datagram { from, data: Bytes, text }`, `port()`, `local_addr()` |
| all three | `set_timeout(d)`, `clear_timeout()` (each blocking call fails with `NetTimeout` after `d`; default: wait for ever), `close()` |

Sockets are reference-counted resources: the OS socket closes when the last copy of the value is
dropped, or at once on `close()` (later calls return `NetClosed`).

Data on the wire is `Bytes` ([stdlib.md](stdlib.md)): `read`, `read_exact`, `write`, `send_to` and
`Datagram.data` take or return it, with zero bytes and invalid UTF-8 kept as they are. `b.to_text()`
decodes strictly, `Bytes.from_text(s)` encodes, and `Bytes.from_list` and `to_list` convert to and
from `List[Int]`. `read_line`, `read_rest` and `Datagram.text` are text: invalid sequences become
U+FFFD.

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

```mizan
import std.http.{Request, Response, HttpError, http_get, http_serve}

fn hello(req: Request) -> Response = Response.text(200, body: "hi " + req.query.get("name").or("you"))

fn main(sys: System) -> Unit {
  let served = http_serve(sys.net.only("127.0.0.1"), addr: "127.0.0.1:8080", handler: hello, max_requests: Some(10))
}
```

- `Request { method, path, query: Map[String, String], headers: Map[String, String], body }`:
  `path` and query keys and values are percent-decoded (`+` is a space in the query); header
  names are stored lower-case and `header(name)` looks one up case-insensitively; repeated
  headers are joined with `, `.
- `Response { status, headers, body }`, `Response.text(status, body:)` (sets
  `content-type: text/plain; charset=utf-8`), `with_header(name, value:)`, `header(name)`.
- `HttpError` = `HttpNet(error: NetError)`, `HttpBadUrl(url)`, `HttpBadResponse(message)`,
  `HttpTls(error: TlsError)`; `message()`.
- Client: `http_get(net, url:)` and `http_request(net, method:, url:, headers: Map, body:)` ->
  `Result[Response, HttpError]`. URLs are `http://host[:port]/path?query` or
  `https://host[:port]/path?query` (checked against the system trust store); `http_get_with` and
  `http_request_with` take a `TlsClientConfig` for `https://` ([tls.md](tls.md)). One connection per
  request with `connection: close`; `content-length` is added when there is a body (or the
  method is POST, PUT or PATCH). Bodies are read by `Content-Length`, `Transfer-Encoding:
  chunked` (extensions and trailers are skipped) or to end of stream, up to 64 MiB. `body` is a
  `String`, so a body that is not UTF-8 is read with U+FFFD in place of the invalid bytes.
- Server: `http_serve(net, addr:, handler: fn(Request) -> Response, max_requests: Option[Int])`
  binds and serves; `http_serve_on(listener, handler:, max_requests:, limits: HttpLimits)`
  serves on a listener you bound (bind port 0 and read `port()` in tests).
  `HttpLimits.standard()` is 8 KiB for the request line plus headers and 1 MiB for the body.
  Requests are handled one at a time, in order, with keep-alive off: each response carries
  `content-length` and `connection: close`, and the connection is closed after it. Violations
  are answered without calling the handler: malformed request line, header line, chunk or
  `Content-Length` -> 400; header section over the limit -> 431; body over the limit -> 413
  (decided from `Content-Length` before reading the body, or while reading chunks).

`https_serve(net, addr:, tls:, handler:, max_requests:)` and `https_serve_on(listener, handler:,
max_requests:, limits:)` serve over TLS; a client whose handshake fails is skipped and not counted.

`examples/http_hello.mz` serves three requests to a client in the same program.

## Supported and not yet

| Feature | Status |
| --- | --- |
| `Net` capability on `sys.net`, `only(host)`, `only_port(p)`, coded `NetDenied` | done |
| TCP client and server, timeouts, line reads, close on drop | done |
| UDP `bind`, `send_to`, `recv_from` | done |
| Cooperative blocking in the task scheduler (all tasks on I/O is not a deadlock) | done |
| HTTP/1.1 client: Content-Length, chunked, read-to-close bodies | done |
| HTTP/1.1 server: query and header parsing, 400 / 413 / 431, `max_requests` | done |
| Tests over real loopback sockets (`crates/mizan-cli/tests/net.rs`) | done |
| `Net.fake()` (in-memory network for tests) | not yet: tests use loopback |
| Scope deadline applied to socket operations | not yet: use `set_timeout` |
| Narrowing by resolved address or CIDR; `client()` / `server()` split | not yet |
| Named-argument form `only(host:)` from DESIGN.md | not yet (positional) |
| TLS 1.3 client and server, HTTPS client and server | done ([tls.md](tls.md)); not TLS 1.2, resumption or client certificates |
| HTTP keep-alive, pipelining, concurrent connections in `http_serve`, `Expect: 100-continue` | not yet |
| Redirects, cookies, compression, multipart, streaming bodies | not yet |
| `http.get(...)` qualified calls (single files import `http_get` and friends by name) | not yet |
| IPv6 literals | partly: `[::1]:port` is parsed, not tested |
| C and LLVM backends | done on Unix (`src/net.c`, `src/tls.c` in `mizan-codegen-c`); `crates/mizan-cli/tests/net.rs` runs every program in the interpreter and as C and LLVM executables |
| wasm32-wasi | not possible with WASI preview1 (no `connect`, `bind`, name resolution or UDP): `M1205` |
