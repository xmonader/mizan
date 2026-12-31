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
| `net.connect_unix(path)`, `net.listen_unix(path)`, `net.under(dir)` | see [Unix domain sockets](#unix-domain-sockets) |
| `net.lookup("host")` | `Result[List[String], NetError]`: the addresses of a name, 30 s at most ([addresses](#addresses)) |
| `net.monotonic()` | a `Duration` since an arbitrary fixed point, for measuring time |
| `net.tls_connect("host:port")`, `net.tls_connect_with(addr, config)` | `Result[TlsStream, TlsError]` ([tls.md](tls.md)) |
| `net.tls_upgrade(stream, server_name, config)` | `Result[TlsStream, TlsError]`: TLS on an open stream ([tls.md](tls.md)) |
| `net.listen_backlog("addr:port", n)` | as `listen`, with room for `n` connections that nothing has accepted yet (`listen` and `tls_listen` have room for 1024; the system may hold fewer, and Windows keeps its own) |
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
| all three | `set_timeout(d)`, `clear_timeout()` (each blocking call fails with `NetTimeout` after `d`; default: wait for ever), `set_deadline(d)`, `clear_deadline()`, `time_left() -> Option[Duration]`, `close()` |

A **timeout** applies to each call by itself, so a peer that sends one byte now and then never
trips it. A **deadline** ends everything done on the socket `d` from now: once it has passed,
reads, writes and accepts fail with `NetTimeout`, even while bytes are waiting. `time_left` is
what remains of it (`None` when there is none).

Sockets are reference-counted resources: the OS socket closes when the last copy of the value is
dropped, or at once on `close()` (later calls return `NetClosed`).

Data on the wire is `Bytes` ([stdlib.md](stdlib.md)): `read`, `read_exact`, `read_rest`, `write`,
`send_to` and `Datagram.data` take or return it, with zero bytes and invalid UTF-8 kept as they are. `b.to_text()`
decodes strictly, `Bytes.from_text(s)` encodes, and `Bytes.from_list` and `to_list` convert to and
from `List[Int]`. `read_line` and `Datagram.text` are text: invalid sequences become U+FFFD, as with
`b.to_text_lossy()`.

## Addresses

`std.net` has `IpAddr` and `IpNetwork`:

```mizan
import std.net.{IpAddr, IpNetwork}

fn main(sys: System) -> Unit {
  match (IpNetwork.parse("10.0.0.0/8"), IpAddr.parse("10.1.2.3")) {
    (Some(network), Some(address)) => sys.out.print_line(
      "${address.to_text()} ${network.contains(address)} ${address.is_private()}",
    )
    _ => sys.out.print_line("not an address")
  }
}
```

`parse` takes the usual forms of IPv4 and IPv6, without a port, brackets or a zone, and refuses
leading zeros in IPv4; `to_text` writes IPv6 as RFC 5952 says. `is_loopback`, `is_private`,
`is_link_local`, `is_unspecified` and `is_multicast` treat `::ffff:a.b.c.d` as the IPv4 address it
holds, and so does `IpNetwork.contains`. `IpNetwork.parse` refuses an address with bits set after
the prefix; `IpNetwork.new(address, prefix:)` clears them.

`net.lookup(name)` gives the addresses of a name as text, and `IpAddr.lookup(net, name:)` as
values. A `Net` narrowed to a host looks up only that name, and one `under` a directory none.
`Net.fake()` knows `localhost` and addresses written out. Checking the addresses of a name and
then connecting by name looks it up twice, and the answers may differ: connect to the checked
address.

## Blocking I/O and the scheduler

Every socket is non-blocking. When an operation would block, its task waits for the socket to
become ready (or for its timeout) and then retries; other tasks run meanwhile. When no task can
run, the program sleeps in `poll` (`epoll` in native programs on Linux) and uses no processor
time until something happens. While other tasks keep running, readiness is checked once those
that were ready have had their turn, so neither side starves the other. A task waiting on I/O is
never reported as a deadlock. Closing a socket wakes the tasks that wait for it, whose calls
return `NetClosed` (a TLS stream in use by another task is not closed, as before), and
cancelling a scope ends its tasks' waits at once. Connecting (name resolution plus the
handshake) runs on a helper OS thread. An actor handler cannot block, so it cannot do socket
I/O. Interleavings that depend on network timing are, of course, not deterministic.

A scope's `deadline` reaches its sockets, as it ends every wait
([parallel.md](parallel.md#what-ends-a-wait)): an operation that is still waiting when it passes (a
connect, an accept, a read, a write, in the scope's body or in its tasks) panics with `scope
deadline of 5s exceeded`, the scope's own panic. The earliest deadline of the scopes around it
counts. A socket's `set_timeout` and `set_deadline`, when earlier, still return `NetTimeout`.

## Multipart forms

`std.multipart` reads and writes `multipart/form-data`. A `MultipartReader` is fed the body as
it arrives and gives events, so that an upload of any size passes through without being held:

```mizan fragment
var reader = MultipartReader.new(exchange.request.header("content-type").or(""), limits: MultipartLimits.new())?
while true {
  match reader.next()? {
    MultipartStart(part: p) => ...   // p.name, p.filename, p.content_type, p.headers
    MultipartData(data: d) => ...    // a piece of the current part
    MultipartEnd => ...
    MultipartMore => match exchange.read()? {
      Some(piece) => reader.feed(piece)?
      None => reader.close()
    }
    MultipartDone => break
  }
}
```

`multipart_parse(content_type, body:, limits:)` does the same for a `Request.body` already in
memory. `MultipartLimits` bounds the number of parts (100), the headers of one part (8 KiB), its
data (10 MiB) and the whole body (64 MiB); passing one is `MultipartTooLarge`. The parser is
strict: a body that ends before its last delimiter, a part without exactly one
`content-disposition: form-data` with a `name`, and a repeated parameter are errors.
`filename*` is not read (RFC 7578). A file name is what the client says: do not use it as a path.

`MultipartForm.new().field("title", value: t).file("upload", filename: "a.png", content_type: "image/png", data: d)`
builds a body: `call.with_body(form.body(), content_type: form.content_type())`. The boundary
comes from a hash of the form, so no part can contain it.

## Cookies

A `CookieJar` keeps what servers set and sends it back where it belongs (RFC 6265). It reads the
time from the `Clock` it is made with, so `Clock.fake` tests expiry.

```mizan fragment
var jar = CookieJar.new(sys.clock)
let client = HttpClient.new().follow_redirects(5)
let r = jar.send(client, net: sys.net, call: HttpCall.get("https://example.com/login"))?
```

`jar.send` is `client.send` with cookies: every request, those of redirects included, carries the
cookies of its own host and path, after any `cookie` header the call names, and every answer's
`Set-Cookie` headers are taken in. `jar.store(url, headers:)` and `jar.header(url)` do the two
halves by hand (for `open` and `upload`), `jar.cookies()` lists them and `jar.clear()` forgets
them. A jar holds 50 cookies per domain and 3000 in all, 4096 bytes each. `Secure` cookies are
set and sent over `https` only, and `__Secure-` and `__Host-` names are held to what they
promise. There is **no list of public suffixes**: a `Domain` without a dot is refused, but a
server below `co.uk` could set a cookie for all of `co.uk`.

## `Net.fake()`

An in-memory network for tests: nothing leaves the process and no port of the machine is used.
`listen`, `connect`, `udp` and everything done with their sockets work as on the real network, TLS
with `tls_upgrade` and `upgrade` and `std.http` included, and `only` and `only_port` narrow it
in the same way. Each `Net.fake()` is a network of its own. A connection is refused when nothing
listens at its port for that host (a listener on `0.0.0.0` takes any host; `localhost` and
`127.0.0.1` are one host) or when 128 connections wait to be accepted. Port 0 picks a free
port.

There is one machine in it, so a stream's addresses use the host that was connected to, with
`127.0.0.1` for `localhost`; the client's port is picked from 32768 up. A datagram that nothing is
bound to receive, or that finds 128 waiting, is lost, and `send_to` succeeds all the same, as with
UDP. There is no `tls_listen`. Native programs need Unix for it, as for all networking.

```mizan fragment
let net = Net.fake()
let listener = net.listen("127.0.0.1:80")?
let client = net.connect("localhost:80")?
```

## Unix domain sockets

Most databases and local services listen on one. `net.connect_unix(path)` gives a `TcpStream` and
`net.listen_unix(path)` a `TcpListener`, so reading, writing, timeouts, `tls_upgrade` and `accept`
are those above. The paths are `Path`s.

```mizan fragment
let db = sys.net.under(Path.from("/var/run/postgresql"))
let conn = db.connect_unix(Path.from(".s.PGSQL.5432"))?
```

`net.under(dir)` is a `Net` that reaches the sockets below `dir` and nothing else: no host. Its
paths are confined as those of [`fs.under`](stdlib.md#file-systems): relative to the directory,
without `..`, and no link may lead out of it (`NetDenied`). A `Net` narrowed with `only` or
`only_port` reaches no Unix socket.

A listener removes its socket file when it closes. A program that was killed leaves the file
behind, and `listen_unix` then says the address is in use: remove it with `Fs.remove_file`. The
system limits the whole path of a socket to about 100 bytes. A socket's `port()` is 0; the client's
`peer_addr` and the listener's `local_addr` are the path as it was written.

On `Net.fake()` they are in memory, and no file is made. Windows and wasm have no Unix domain
sockets in Mizan: a program that uses them is refused when it is built (`M1004`, `M1205`).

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
  handler ends that connection. A header put into the record directly is checked again when the
  message is written: the client returns `HttpBadRequest`, the server answers 500.
- Received header names are lower-cased. A value that is not UTF-8 is read one character per
  byte.

### Client

- `http_get(net, url:)`, `http_post(net, url:, body: Bytes, content_type:)`, or
  `HttpClient.new().send(net, call:)` -> `Result[Response, HttpError]`.
- `HttpCall.new(method, url:)`, `HttpCall.get(url)`, `HttpCall.post(url)`, then `with_query(name,
  value:)` (percent-encoded, added to the URL's own query), `with_header`, `with_added_header`,
  `with_headers`, `with_body(bytes, content_type:)`, `with_text`, `with_json`.
- `HttpClient.new()`: a `timeout` of 30 s for connecting and for each read and write, a
  `deadline` of 5 minutes for the whole call, 64 KiB of response headers, 64 MiB of body, no
  redirects, decompression on. Change with `with_timeout`, `with_deadline`, `with_max_header`,
  `with_max_body`, `follow_redirects(n)`, `without_decompression`, `with_tls`.
- The deadline covers connecting, TLS handshakes, every redirect and the body, however slowly
  the bytes come; past it the call fails with `HttpNet(NetTimeout)`, or `HttpTls` during a
  handshake. It applies to a streamed download or upload too: raise it for large ones.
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
  headers, .. }` as soon as the headers are in, and `d.read()` gives the body in pieces of at
  most 64 KiB (`None` at the end), so it is never in memory as a whole. Nothing is
  decompressed; `max_body_bytes` still applies (raise it for large downloads). A body cut short
  is an error, on that call and every later one. `d.response()` collects the rest. `d.close()` gives the rest up and closes
  the connection.
- **Streaming an upload.** `client.upload(net, call:, length:)` sends the head (the call's own
  `body` is not used); `up.write(bytes)` sends a piece and `up.finish()` ends the body and returns
  the `HttpDownload`. With `length: Some(n)` the request carries `content-length: n` and the
  pieces must add up to `n`: one that goes past it is refused, and `finish` on a shorter body
  fails and closes. Without it the body is chunked, which some servers (S3 among them) refuse. A server that refuses early and closes makes `write` fail; `finish` still
  returns its answer if it arrived. Redirects are not followed. The answer is read only after
  the body is sent, so do not use it for a server that sends a large response while it is still
  reading the request: both sides would block until a timeout.
- `HttpError` = `HttpNet(error)`, `HttpTls(error)`, `HttpBadUrl(url)`, `HttpBadRequest`,
  `HttpBadResponse`, `HttpTooLarge(what, limit)`, `HttpRedirect`, `HttpBadEncoding`,
  `HttpBadText`, `HttpBadJson`; `code()` (`http.too_large`, ...) and `message()`.

### Server

- `http_serve(net, addr:, handler: fn(Request) -> Response, max_requests: Option[Int])` binds
  and serves; `https_serve(net, addr:, tls:, handler:, max_requests:)` does so over TLS.
- `HttpServer.new()` holds the settings and serves a listener you bound (bind port 0 and read
  `port()` in tests): `serve(listener, handler:)`, `serve_tls(tls_listener, handler:)`,
  `serve_stream(listener, handler:)`, `serve_stream_tls(tls_listener, handler:)`. The server
  sets the listener's timeout.
- A program with its own accept loop, such as one that speaks a second protocol on the port, hands
  each connection to `serve_connection(accepted, handler:, closing:, read:)` or
  `serve_stream_connection`: `HttpClear(c)` or `HttpOverTls(t)`, a question asked while it waits for
  a request whether to close, and what was already read. `pkg/http2` serves one port for HTTP/2
  and HTTP/1.1 this way.
- A response is in memory until the client has taken it: at most `max_connections` (64) of them
  are, each for as long as `io_timeout` (30 s) lets one write stall. Clients that ask for large
  answers and do not read can so hold every place for that long, and others wait; keep large
  files in `serve_stream`, or raise `max_connections` and lower `io_timeout`.

| Setting (`with_...`) | Default | Bounds |
| --- | --- | --- |
| `header_timeout` | 10 s | reading a request line and headers, and before that the TLS handshake |
| `body_timeout` | 60 s | the time spent waiting for a request body, all reads together |
| `io_timeout` | 30 s | each write (of at most 1 MiB) |
| `idle_timeout` | 5 s | the wait for the next request on a kept connection |
| `max_header` | 8 KiB | request line plus headers |
| `max_body` | 1 MiB | request body |
| `max_requests_per_connection` | 100 | |
| `max_connections` | 64 | connections served at once |
| `max_requests` | none | the call returns after this many requests |
| `stop(signal, limit:)` | none | see "Stopping" |

A request that does not arrive in time is answered 408 and the connection closed; a connection
that sends nothing is closed without an answer.

**Concurrency.** Each connection is served by a task of its own, `max_connections` at once.

**A full server.** When all slots are taken and another client arrives, the server closes the
connection that has waited longest for a request: one that has sent nothing, or part of a request
line and headers, or is idle between requests. Such a connection is answered 408 if it had sent
part of a head, and otherwise just closed. So half-open connections delay other clients by
fractions of a second, not by `header_timeout`. Up to 32 clients (or `max_connections`, if less)
are accepted while they wait for room; more stay in the OS backlog. What this does not cover:

- A connection whose head has arrived is never closed for another. A client that sends a slow
  body, or reads its response slowly, holds its slot up to `body_timeout` and `io_timeout`.
- Over TLS, a connection in its handshake is not closed: silent ones hold their slots for
  `header_timeout`.
- There is no limit per client address. A client that reconnects as fast as it is closed still
  takes turns with everybody else, and can get a slow client's unfinished head closed. A public
  server should have a proxy in front.
- With `max_requests`, a head that was closed for room counts like a refused request.

Handlers on different connections run at the same
time under the parallel schedule. With `max_requests`, the call returns once that many requests
have been read (refused ones included) and the connections in progress have ended; silent and
idle ones are closed.

**A panic in a handler** (an index out of range, a failed contract) ends that connection and
nothing else: the connection's task is started with `s.spawn_isolated`
([parallel.md](parallel.md#contained-panics-sspawn_isolated)). If no response has begun, the client
gets a 500 with `connection: close` and the body `the handler failed`; if one has, the connection
closes in the middle of it, which a client sees as a cut-short body (an HTTP/1.0 client, whose
streamed body has no end mark, cannot tell). The panic itself, with its location, goes to the
server's stderr and never to the client. This holds for `serve` and `serve_stream` alike, and
handlers may block: sockets, channels, `join`, `ask`. What ends the program all the same is listed
in parallel.md: running out of memory or of stack, and a deadlock of the whole program.

**Stopping.** `with_stop(signal, limit: 10.seconds)` takes a `Receiver[Bool]`; when it receives a
value or its last sender is dropped, the server stops:

```mizan
import std.http.{HttpServer, HttpError, Request, Response}

fn run(l: TcpListener, stop: Receiver[Bool]) -> Result[Unit, HttpError] {
  let server = HttpServer.new().with_stop(stop, limit: 10.seconds)
  server.serve(l, handler: fn(req) => Response.text(200, body: "hello"))
}
```

- It accepts no more connections and closes those waiting for a request (within a quarter of a
  second). The listener stays open: close it yourself.
- Requests in progress get up to `limit` to end; their connections then close.
- After that the remaining handlers are cancelled: the operation a handler is blocked in, or the
  next one that blocks, fails, its resources drop, and a client that has had nothing gets a 500.
  A handler that only computes cannot be interrupted, and the server waits for it.
- Then `serve` returns `Ok(())`.

**Stopping on Ctrl-C and SIGTERM.** `with_signals(sys.signals, limit: 10.seconds)` stops the same way
when the program is asked to stop. From that call on, the first SIGINT and the first SIGTERM no longer
end the program; a second one of the same kind does, so a service that hangs can still be ended. A
program that never uses `sys.signals` is not changed.

```mizan
import std.http.{HttpServer, HttpError, Request, Response}
import std.process.{Signals}

fn run(l: TcpListener, signals: Signals) -> Result[Unit, HttpError] {
  let server = HttpServer.new().with_signals(signals, limit: 10.seconds)
  server.serve(l, handler: fn(req) => Response.text(200, body: "hello"))
}
```

**Streaming.** A streaming handler implements `HttpStreamHandler`:

```mizan
import std.http.{HttpStreamHandler, HttpExchange, HttpHeaders}

record Echo {}

impl HttpStreamHandler for Echo {
  fn handle(self, inout exchange: HttpExchange) {
    if exchange.start(200, headers: HttpHeaders.empty()).is_err() { return }
    while true {
      match exchange.read() {
        Ok(o) => match o {
          Some(piece) => { let _ = exchange.write(piece) }
          None => break
        }
        Err(_) => return
      }
    }
    let _ = exchange.finish()
  }
}
```

- `exchange.request` is the request with an empty body; `read()` gives the body in pieces of at
  most 64 KiB (`None` at the end) and `body()` the rest of it whole. `100 Continue` is sent at
  the first read. `max_body` still applies.
- `respond(response)` answers at once. `start(status, headers:)`, `write(bytes)`, `finish()`
  send a chunked response (to an HTTP/1.0 client, one that ends with the connection).
- A handler that does not answer gives 500, or 408 / 413 / 400 if reading failed. A response
  started and not finished is cut off so that the client sees it is incomplete. A request body
  left unread ends the connection.

**Upgrading.** A streaming handler can take the connection over, for WebSocket
([pkg/websocket](../pkg/websocket/README.md)) and other protocols. `exchange.upgrade(headers)`
answers `101 Switching Protocols` with `headers`, which must name the protocol in `upgrade`, and
returns an `HttpSocket`: `read(n)` (first what arrived together with the request), `write(bytes)`,
`set_timeout`, `set_deadline`, `clear_deadline`, `shutdown`, `peer_addr`. The request must be
HTTP/1.1 with `connection: upgrade` and no unread body; otherwise the result is an error and
`respond` still works. The socket lasts until the handler returns. Until then the connection
counts against `max_connections`, and a stopping server cancels the handler after its limit.

`exchange.peer_addr()` is the client's `host:port` (behind a proxy, the proxy's). A plain
`fn(Request) -> Response` handler does not see it; `HttpRouter.handle` keeps any `params` the
caller put into the request under those of the route, so a streaming handler can pass such things
on, as [pkg/web](../pkg/web/README.md) does.

The same settings and limits apply to both kinds of handler.

- Connections are kept alive (HTTP/1.1, or HTTP/1.0 with `connection: keep-alive`); pipelined
  requests are answered in order; `Expect: 100-continue` is honoured. A handler closes the
  connection with a `connection: close` header.
- `content-length` is computed (the handler's own is ignored). `HEAD` gets the headers without
  the body; 204 and 304 get no body (and 204 no `content-length`).
- `HttpRouter.new()`, `.get/.post/.put/.delete(pattern, handler:)`, `.route(method, pattern:,
  handler:)`, `.handle(req)`. A segment `:name` matches one non-empty segment, a last segment
  `*name` the rest; `req.param(name)`. Segments are decoded one by one, so `%2F` does not split
  one: a parameter can therefore hold `/` or be `..`, check it before using it as a file path.
  Routes are tried in order. No match is 404; a path that matches for other methods is 405 with
  `Allow`; `HEAD` falls back to the `GET` route.

### Server-sent events

`text/event-stream` as the [HTML standard](https://html.spec.whatwg.org/multipage/server-sent-events.html)
defines it.

**Writing**, in a streaming handler:

```mizan fragment
let after = exchange.last_event_id()          // what a reconnecting client has seen
if exchange.start_events().is_err() { return }
let _ = exchange.send_events(events)          // a Receiver[SseEvent], with heartbeats
```

- `SseEvent { data, event: Option[String], id: Option[String], retry: Option[Duration] }`.
  `send_event` writes one, `send_comment` a comment, `send_events(source, heartbeat:)` everything
  from a channel until it closes, then ends the response.
- **No injection.** Every line of `data` (ended by CRLF, CR or LF) gets its own `data:` field. A
  line break in `event` or `id`, or a NUL in `id`, is `Err(HttpBadRequest)` and nothing is sent.
- A client that went away is noticed when a write fails: within about two heartbeats.
  `send_events` then returns `Err`.
- A stream holds its connection's place (`max_connections`), and a stopping server cancels it
  after the limit of `with_stop`.

**Reading** with reconnection:

```mizan
import std.http.{HttpClient, HttpCall, HttpError}
import std.net.{Net}
import std.time.{Clock}

fn follow(net: Net, clock: Clock, out: Out) -> Result[Unit, HttpError] {
  var source = HttpClient.new().event_source(net, call: HttpCall.get("http://127.0.0.1:8080/events"), clock: clock)
  while true {
    match source.next()? {
      Some(event) => out.print_line("${event.name()} ${event.data}")
      None => break
    }
  }
  Ok(())
}
```

- When the connection ends or breaks, `next` waits (3 s, or what the server said with `retry:`;
  longer after failed attempts) and reconnects with `Last-Event-ID`.
- `Ok(None)` after a 204, the standard's way to say "stop", or after `close`. An answer that is not
  200 `text/event-stream` is an `Err` and is not retried. It gives up after 10 failed attempts in a
  row (`with_max_failures`).
- A connection silent for the client's `timeout` (30 s) is taken for broken, so heartbeats must
  come more often.
- An event or a line over 1 MiB (`with_max_event`) is `Err(HttpTooLarge)`.
- `SseParser` reads a stream from any source: `push(bytes)` gives the events completed so far.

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

Compression of a streamed body needs an incremental interface in `std.compress`, which works on
whole `Bytes` values.

## Supported and not yet

| Feature | Status |
| --- | --- |
| `Net` capability on `sys.net`, `only(host)`, `only_port(p)`, coded `NetDenied` | done |
| TCP client and server, timeouts, deadlines, line reads, close on drop | done |
| UDP `bind`, `send_to`, `recv_from` | done |
| Cooperative blocking in the task scheduler (all tasks on I/O is not a deadlock) | done |
| HTTP/1.1 client: Content-Length, chunked, read-to-close bodies | done |
| HTTP/1.1 server: router, keep-alive, strict parsing, 400 / 408 / 413 / 431 / 501 / 505, `max_requests` | done |
| Tests over real loopback sockets (`crates/mizan-cli/tests/net.rs`) | done |
| `Net.fake()` (in-memory network for tests) | done: no `tls_listen` |
| Scope deadline applied to socket operations | done |
| Narrowing by resolved address or CIDR; `client()` / `server()` split | not yet |
| Named-argument form `only(host:)` from DESIGN.md | not yet (positional) |
| TLS 1.3 client and server, HTTPS client and server | done ([tls.md](tls.md)); not TLS 1.2, resumption or client certificates |
| HTTP keep-alive, pipelining, `Expect: 100-continue` | done on the server; the client opens one connection per request |
| Concurrent connections in one server call, with a limit; deadlines against slow clients | done |
| Redirects, `gzip` and `deflate` response decoding, streamed downloads and uploads | done in the client |
| Streamed request and response bodies | done in the server |
| Cookie jar, multipart forms | done |
| Server-side compression | not yet |
| `http.get(...)` qualified calls (single files import `http_get` and friends by name) | not yet |
| IPv6 literals (`[::1]:port`, `http://[::1]:port/`) | done |
| C and LLVM backends | done on Unix (`src/net.c`, `src/tls.c` in `mizan-codegen-c`); `crates/mizan-cli/tests/net.rs` runs every program in the interpreter and as C and LLVM executables |
| wasm32-wasi | not possible with WASI preview1 (no `connect`, `bind`, name resolution or UDP): `M1205` |
