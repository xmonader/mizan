# Web: `std.http` servers, `std.web` and `std.template`

The pieces for a web service, all written in Mizan on top of `std.net` ([net.md](net.md)):

- `std.http`: the HTTP/1.1 server (concurrent, keep-alive, graceful shutdown) and a pooled client.
- `std.web`: routes with path parameters, middleware, JSON, cookies, forms and static files.
- `std.template`: HTML templates with escaping on by default.
- Storage through `std.sqlite` or `std.postgres` ([db.md](db.md)).

`examples/web/todo.mz` puts them together: a JSON API on SQLite, an HTML page with a form, and
a stylesheet. Run it from `examples/web` with `mizan run todo.mz -- --port 8080 --db todo.db`.

## The server (`std.http.serve`)

```mizan
import std.http.{Request, Response, ServerConfig, serve}

fn hello(req: Request) -> Response = Response.text(200, body: "Hello, World!")

fn main(sys: System) -> Unit {
  match sys.net.listen("127.0.0.1:8080") {
    Ok(l) => { let _ = serve(l, handler: hello, config: ServerConfig.standard()) }
    Err(e) => { let _ = sys.out.print_line(e.message()) }
  }
}
```

`serve(listener, handler:, config:)` runs until the listener is closed (by another task, or by
`max_requests`), then shuts down gracefully: it accepts no new connections, closes the idle
ones, and lets requests in progress finish with `connection: close`.

- One task per connection. Connections are kept alive (HTTP/1.1 by default, HTTP/1.0 with
  `connection: keep-alive`) and pipelined requests are answered in order. `Expect: 100-continue`
  is answered before the body is read. `HEAD` gets the head of the `GET` response.
- Request bodies: `Content-Length` or `Transfer-Encoding: chunked` (extensions and trailers are
  skipped). A request with both, or with two different lengths, is refused with 400 (request
  smuggling).
- Responses carry `content-length`, unless made with `Response.streaming(status, content_type:,
  write: fn(BodyWriter) -> Result[Unit, NetError])`: the head goes out first, then each
  `w.write(text)` or `w.write_bytes(bytes)` is one chunk on HTTP/1.1 (raw bytes, then close, on
  HTTP/1.0).
- `ServerConfig` (`ServerConfig.standard()` values in brackets): `limits` (8 KiB header section,
  1 MiB body), `keep_alive` (true), `max_connections` (10 000; more are answered 503),
  `idle_timeout` between requests (60 s), `read_timeout` for the rest of a request (30 s),
  `write_timeout` (30 s), `max_requests` (`None`), `max_requests_per_connection` (0, no limit),
  `isolate` (true: each request runs in an isolated task, so a panicking handler answers 500 and
  only that request fails; `on_panic` gets the message). The timeouts apply to each blocking read
  or write, so a client that sends one byte per timeout period is not cut off by them.
- Answered without calling the handler: malformed request line, header, chunk or length -> 400;
  header section over the limit -> 431; body over the limit -> 413 (from `Content-Length`
  before reading, or while reading chunks); unsupported transfer coding -> 501; HTTP/2 or later ->
  505.
- `serve_tls` and `https_serve` do the same over TLS 1.3 ([tls.md](tls.md)).

`http_serve` and `http_serve_on` (from earlier versions) remain as shorthands for
`ServerConfig.standard()` with a given `max_requests` and `limits`.

### The client (`HttpClient`)

`http_client(s, net:)` belongs to scope `s` and keeps up to 16 idle connections per scheme, host
and port in an actor; `get`, `post(url, content_type:, body:)` and `request(method, url:,
headers:, body:)` reuse them, and a GET, HEAD, PUT, DELETE or OPTIONS that meets a connection the
server has closed is sent once more on a new one. `idle_connections()` counts the kept ones.
`with_tls(config)` and `with_timeout(d)` (30 s) change settings. `http_get` and `http_request`
still open one connection per request.

## Routes and middleware (`std.web`)

```mizan
import std.http.{ServerConfig, serve}
import std.web.{App, Ctx, error_response, json_response, logger, recover, body_limit}

fn show(c: Ctx) -> Response = match Int.parse(c.param("id")) {
  Ok(id) => Response.json(200, body: "{\"id\": ${id}}")
  Err(_) => error_response(400, message: "id must be a number")
}

fn app(out: Out) -> App = App.new()
  .wrap(logger(fn(line: String) => { let _ = out.print_line(line) }))
  .wrap(recover(fn(m: String) => {}))
  .wrap(body_limit(16384))
  .get("/items/:id", handler: show)
  .static_files("/static", fs: fs, dir: "static")
```

- `App.new()`, then `get`, `post`, `put`, `patch`, `delete`, `route(method, pattern:, handler:)`.
  Patterns have literal segments, `:name` parameters and a final `*rest`. A path that matches a
  route of another method answers 405 with `allow`; no match answers 404 (`with_not_found` to
  change it). `HEAD` uses the `GET` route.
- `Ctx`: `method()`, `path()`, `body()`, `param(name)`, `query(name)`, `header(name)`,
  `cookie(name)`, `cookies()`, `form()` (urlencoded body), `json() -> Result[Json, Response]`,
  `decode(T.from_json) -> Result[T, Response]` (a 400 response on bad input), and
  `with_value`/`value` for data that middleware passes on.
- Middleware is `fn(Ctx, fn(Ctx) -> Response) -> Response`, added with `wrap`, run in the order
  added. Provided: `logger(sink)` (one line per request: `GET /path 200`), `recover(on_panic)`
  (500 and the server goes on), `cors(origins, methods:, headers:)` (preflight and
  `access-control-allow-origin`), `body_limit(max)` (413).
- Responses: `Response.text`, `Response.html`, `Response.json`, `json_response(status, value:)`,
  `error_response(status, message:)` (`{"error": message}`), `redirect(status, location:)`,
  `set_cookie(resp, cookie:)` with `Cookie.new(name, value:)` (Path=/, HttpOnly, SameSite=Lax;
  fields for Max-Age, Secure, Domain), `clear_cookie`.
- `static_files(prefix, fs: FsRead, dir:)` serves the text files under `dir`, typed by extension;
  paths with `..`, empty or hidden segments answer 404.
- `app.handler()` is the `fn(Request) -> Response` to give `serve`; `app.handle(req)` runs one
  request without sockets, with `test_request(method, target:, headers:, body:)`, which is how
  `tests/stdlib/152_web_routing.mz` tests an app.

## Templates (`std.template`)

```text
{{ user.name }}              the value, HTML-escaped (& < > " ')
{{ note | raw }}             not escaped (only for text you trust)
{{ items | len }}            filters: raw, len, upper, lower, json
{% if user.admin %} .. {% elif x == "a" %} .. {% else %} .. {% endif %}
{% for item in items %} {{ loop.index }}/{{ loop.length }} {{ item.name }} {% else %} none {% endfor %}
{# a comment #}
```

`Template.parse(source)` reports errors with a line number; `render(data: Json)` fills it in. A
path that names nothing is an error at render time (no silent empty output), and `null` renders
as empty text. Records with `@derive(Json)` render through `Json.parse(x.to_json())`.

## The example service (`examples/web/todo.mz`)

| Route | |
| --- | --- |
| `GET /` | HTML list from `templates/index.html`, with a form |
| `POST /todos` | form post (`title=...`), then 303 to `/` |
| `GET /api/todos` | JSON list |
| `POST /api/todos` | `{"title": ...}` -> 201 with `location`; 422 for an empty or long title |
| `GET`, `PATCH`, `DELETE /api/todos/:id` | 200, 404, 400 for a bad id; DELETE answers 204 |
| `GET /static/style.css` | static file |

Each request opens the SQLite file, because a connection is a resource with one owner
([resources.md](resources.md)). The server prints `listening on <port>` and one log line per
request, flushing after each (`Out.flush()`; output is otherwise buffered).

`crates/mizan-cli/tests/web.rs` starts the example in the interpreter and as a native executable
and exercises every route over TCP, including eight concurrent keep-alive clients and a restart
on the same database file. It also drives `crates/mizan-cli/tests/web/http_features.mz` over raw
sockets (keep-alive, pipelining, chunked request bodies, streamed responses on HTTP/1.1 and
HTTP/1.0, 413 and 431 limits, conflicting lengths, a panicking handler, the idle timeout) in the
interpreter and as C and LLVM executables, and runs the pooled client against it.

## Measurements

`bench/web/run.sh` (needs `wrk`, `go`, `python3`; `PIN=1` pins the server to CPUs 0-1 and wrk to
CPUs 2-3). One run on a 4-vCPU Xeon at 2.3 GHz (Linux 6.18, a cloud VM), Mizan native builds from
the C backend with `--release`, Go 1.27, Python 3.13, wrk 4.1 with 2 threads and 64 keep-alive
connections for 10 s, plain-text `Hello, World!`:

| Server | req/s, unpinned | req/s, `PIN=1` |
| --- | --- | --- |
| Mizan `std.http`, handler isolated per request (the default) | 71 000 | 37 600 |
| Mizan `std.http`, `isolate: false` | 98 500 | 43 300 |
| Go `net/http` | 57 300 | 36 500 |
| Python asyncio, a minimal protocol class that parses nothing but the blank line (one thread) | 128 700 | 70 100 |
| Mizan `examples/web` to-do, `GET /api/todos/1` (routing, three middleware, a log line flushed per request, SQLite open and read) | | 8 500 |

The Python server is not a framework: it skips header parsing, routing and any per-request
object, so it is a floor for what asyncio costs, not a comparison with a Python web framework.
Unpinned, the one-thread Python server leaves more CPUs to wrk than the multi-threaded servers
do, which is why `PIN=1` exists. The to-do number is dominated by opening the SQLite file on every
request: the same server answers its static file at about 60 000 req/s.

10 000 idle keep-alive connections (`bench/web/idle_conns.py`: open them, send one request on
each, hold them for 5 s, send one more request on each):

| Server | all 10 000 still served | memory with them open | per connection | threads | CPU while idle |
| --- | --- | --- | --- | --- | --- |
| Mizan `std.http` | yes | 208 MiB (from 4 MiB) | 20.9 KiB | 5 | 0.00 s |
| Go `net/http` | yes | 197 MiB (from 14 MiB) | 18.7 KiB | 12 | 0.00 s |
| Python asyncio (minimal) | yes | 49 MiB (from 22 MiB) | 2.8 KiB | 1 | 0.00 s |

A Mizan connection is a task with its own stack (pooled; it is freed when the connection
closes) plus its buffers, which is why it costs about what a goroutine does. These numbers are
from one machine and one run each; expect a few percent of noise between runs.

## Not yet

- HTTP/2 and HTTP/3, WebSockets, compression, multipart form bodies, byte (non-text) request
  bodies and static files (bodies are `String`).
- Streaming request bodies: a body is read whole (up to `max_body_bytes`) before the handler runs.
- A total deadline per request (the timeouts are per read or write), per-client rate limits.
- Sessions and CSRF tokens (cookies are there), a router that serves different hosts.
- Reloading templates while the server runs; template inheritance or includes.
- `Out.flush()` aside, there is no separate unbuffered log stream; the interpreter is much slower
  than a native build for a server (use `mizan build --release`).
- wasm32-wasi: `std.web` and `std.template` compile and run (with `App.handle`), but there are no
  sockets on WASI preview 1, so no server.
