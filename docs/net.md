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
| `TcpStream` | `read(n) -> Result[List[Int], NetError]` (up to `n` bytes, `[]` at end of stream), `read_exact(n)` (`NetClosed` if the stream ends first), `read_line() -> Result[Option[String], NetError]` (strips `\n` / `\r\n`, `None` at end of stream, 64 KiB limit), `read_line_max(n)` (`NetTooLarge` past `n` bytes including the newline), `read_rest(max) -> Result[String, NetError]` (to end of stream), `write(bytes)`, `write_text(s)` (UTF-8), `shutdown()` (closes the write half), `peer_addr()`, `local_addr()` |
| `UdpSocket` | `send_to(bytes, "host:port") -> Result[Int, NetError]`, `send_text_to(s, addr)`, `recv_from(max) -> Result[Datagram, NetError]` with `Datagram { from, data: List[Int], text }`, `port()`, `local_addr()` |
| all three | `set_timeout(d)`, `clear_timeout()` (each blocking call fails with `NetTimeout` after `d`; default: wait for ever), `close()` |

Sockets are reference-counted resources: the OS socket closes when the last copy of the value is
dropped, or at once on `close()` (later calls return `NetClosed`). Bytes are `List[Int]` in
0..=255 (out of range panics); `String.from_utf8(bytes)` decodes (invalid sequences become
U+FFFD) and `s.to_utf8()` encodes.

## Blocking I/O and the scheduler

Every socket is non-blocking. When an operation would block, its task parks and the next ready
task runs; how it is woken depends on where the program runs:

- Native executables (C and LLVM backends, `src/conc.c` and `src/net.c` in `mizan-codegen-c`):
  each socket is registered once, edge-triggered, in one process-wide epoll set (Linux) or
  kqueue (macOS, the BSDs), or watched with `poll` elsewhere. A parked task has no timer unless
  its socket has a timeout (timed waits sit in a min-heap); one idle worker at a time waits on the
  set, and busy workers look at it every 32 task switches. Closing a socket wakes its waiters.
  Finished tasks whose handle was dropped give back their slot and stack (stacks are pooled), so a
  server that spawns a task per connection does not grow. 10 000 idle connections cost no CPU
  ([web.md](web.md) has the numbers).
- The interpreter: the task parks in the deterministic scheduler (`sched.rs`) with a wake-up
  time, like `select` with `after`, backing off from 0.2 ms to about 13 ms between retries. When
  every task waits only on I/O the scheduler sleeps until the earliest one instead of reporting a
  deadlock.

Connecting (name resolution plus the handshake) runs on a helper OS thread that the task polls.
Cancelling a scope cancels its tasks' I/O waits. An actor handler cannot block, so it cannot do
socket I/O. Interleavings that depend on network timing are, of course, not deterministic.

Sockets have `tag()` and `cas_tag(from, to:)`: a number shared by every copy of the socket, for
tasks that coordinate over one connection (`std.http` keeps connection states in it), and
`is_closed()`.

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
  request with `connection: close` (`HttpClient` reuses connections); `content-length` is added when there is a body (or the
  method is POST, PUT or PATCH). Bodies are read by `Content-Length`, `Transfer-Encoding:
  chunked` (extensions and trailers are skipped) or to end of stream, up to 64 MiB.
- Server: `serve(listener, handler:, config: ServerConfig)` serves until the listener is
  closed, one task per connection, with keep-alive, pipelining, chunked request bodies, streamed
  responses, per-phase timeouts, a connection limit and graceful shutdown; [web.md](web.md)
  describes it, `std.web` and `std.template`. `http_serve(net, addr:, handler:, max_requests:)` and
  `http_serve_on(listener, handler:, max_requests:, limits: HttpLimits)` are shorthands for it.
  `HttpLimits.standard()` is 8 KiB for the request line plus headers and 1 MiB for the body.
  Violations are answered without calling the handler: malformed request line, header line,
  chunk or `Content-Length`, or both framings at once -> 400; header section over the limit ->
  431; body over the limit -> 413 (decided from `Content-Length` before reading the body, or while
  reading chunks); another transfer coding -> 501.
- Pooled client: `http_client(s, net:)` keeps connections alive between requests to the same
  host ([web.md](web.md)).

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
| HTTP/1.1 server: query and header parsing, 400 / 413 / 431 / 501, `max_requests` | done |
| Event-driven socket waits (epoll, kqueue, poll) in native executables | done; the interpreter polls with back-off |
| HTTP keep-alive, pipelining, concurrent connections, `Expect: 100-continue`, graceful shutdown | done ([web.md](web.md)) |
| Chunked request bodies, streamed responses, idle/read/write timeouts, `max_connections` | done |
| Pooled keep-alive client (`HttpClient`) | done |
| Cookies, forms, routing, middleware, static files, templates | done in `std.web` and `std.template` ([web.md](web.md)) |
| PostgreSQL client over `std.net` | done ([db.md](db.md)) |
| Tests over real loopback sockets (`crates/mizan-cli/tests/net.rs`) | done |
| `Net.fake()` (in-memory network for tests) | not yet: tests use loopback |
| Scope deadline applied to socket operations | not yet: use `set_timeout` |
| Narrowing by resolved address or CIDR; `client()` / `server()` split | not yet |
| Named-argument form `only(host:)` from DESIGN.md | not yet (positional) |
| TLS 1.3 client and server, HTTPS client and server | done ([tls.md](tls.md)); not TLS 1.2, resumption or client certificates |
| Client redirects, compression, multipart, streamed request bodies, HTTP/2 | not yet |
| `http.get(...)` qualified calls (single files import `http_get` and friends by name) | not yet |
| IPv6 literals | partly: `[::1]:port` is parsed, not tested |
| C and LLVM backends | done on Unix (`src/net.c`, `src/tls.c` in `mizan-codegen-c`); `crates/mizan-cli/tests/net.rs` runs every program in the interpreter and as C and LLVM executables |
| wasm32-wasi | not possible with WASI preview1 (no `connect`, `bind`, name resolution or UDP): `M1205` |
