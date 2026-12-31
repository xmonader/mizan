# web

What `std.http`'s server and router leave to a service: middleware, cookies and sessions, CSRF,
forms, typed parameters, static files and JSON errors.

```toml
[dependencies]
web = { git = "https://...", rev = "<commit>", dir = "pkg/web", allow = ["Out", "Clock", "SecureRandom", "Fs"] }
```

```mizan
module main

import web.app.{App, Handler, wrap}
import web.middleware.{request_id, logging, recover, security_headers, SecurityHeaders, compress}
import web.params.{path_int, query_int}
import web.reply.{WebError, reply}
import web.session.{Sessions}
import std.http.{Request, Response, HttpRouter, HttpServer, HttpError}
import std.net.{TcpListener}
import std.time.{Clock}

fn item(req: Request) -> Result[Response, WebError] {
  let id = path_int(req, name: "id")?
  let limit = query_int(req, name: "limit", default: 10, min: 1, max: 100)?
  Ok(Response.text(200, body: "item ${id}, ${limit}"))
}

fn service(out: Out, clock: Clock, random: SecureRandom, sessions: Sessions) -> Handler {
  let router = HttpRouter.new().get("/items/:id", handler: fn(req) => reply(item(req)))
  wrap(
    fn(req) => router.handle(req),
    layers: [
      request_id(random),
      logging(out, clock: clock),
      recover(),
      security_headers(SecurityHeaders.new()),
      compress(1024),
      sessions.csrf(),
    ],
  )
}

fn run(l: TcpListener, handler: Handler, stop: Receiver[Bool]) -> Result[Unit, HttpError] {
  HttpServer.new().with_stop(stop, limit: 10.seconds).serve_stream(l, handler: App(handler: handler))
}
```

A `Handler` is `fn(Request) -> Response` and a `Middleware` is `fn(Handler) -> Handler`;
`wrap(handler, layers:)` applies them, the first outermost. Serving through `App` is the same as
`HttpServer.serve`, plus `client_ip(req)` works. The server's own limits and `with_stop` (graceful
stop) apply; see [net.md](../../docs/net.md). `std` has no signal handling, so what sends on the
stop channel is up to the program.

## Server-sent events

```mizan fragment
let app = App(handler: routes).with_events("/events", open: fn(req) => hub.subscribe(), layers: [require_login])
```

`with_events(path, open:, layers:, heartbeat:)` answers `GET path` with a `text/event-stream`: what
`open(req)` sends on its channel, until the senders are gone or the client leaves, with a comment
every `heartbeat` (15 s) so that a client that left is noticed. `layers` run first on the request;
any status but 200 is sent instead of the stream, and headers they add to a 200 go with it. A
client's `Last-Event-ID` is in `req.header("last-event-id")`. Producers should `try_send`: after a
client left nobody receives, and `send` on a full channel would wait for ever. Each stream holds one
of the server's `max_connections`. See [server-sent events](../../docs/net.md#server-sent-events)
and `examples/ticker`.

## Middleware (`web.middleware`)

| | |
| --- | --- |
| `request_id(random)` | `x-request-id` on request and response; a sane one from the client is kept |
| `logging(out, clock:)` | one line per request, without the query string |
| `recover()` | a panicking handler gives a 500 that the outer layers see (the server alone already answers 500). One task per request: about 40% fewer requests per second on a trivial route |
| `security_headers(SecurityHeaders.new())` | `nosniff`, CSP `default-src 'self'`, `x-frame-options`, referrer and opener policy; HSTS when `hsts_seconds` is set |
| `cors(Cors.new([origin, ...]))` | preflights and response headers; `credentials` with `*` is refused |
| `compress(min_size)` | Brotli, else gzip, for text-like answers; see the BREACH note in the source |
| `body_limit(max)` | 413 for a route that takes less than the server's `max_body` |

## Cookies and sessions

- `web.cookie`: `Cookie.new(name, value:)` is `Path=/; Secure; HttpOnly; SameSite=Lax`;
  `set_cookie(resp, cookie:)`, `cookie_value(req, name:)`. `CookieSigner` signs with
  HMAC-SHA-256 over name and value, checks in constant time and accepts old keys.
- `web.session`: `Sessions.new(key, clock:, random:)` (a key of 32 bytes or more), then
  `start()`, `session.with_value(...)`, `save(resp, session:)`, `load(req)`, `clear(resp)`.
  The cookie is `__Host-session`; `.insecure()` makes it `session` without `Secure` for plain
  HTTP tests. Twelve hours by default (`with_ttl`).
- **Signed, not encrypted**: the client can read a session. **Not revocable**: logging out
  removes the browser's cookie; a stolen copy lasts until it expires.
- At login call `start()` again rather than reusing a session.
- `sessions.csrf()` refuses unsafe requests that are cross-site (`Origin`, `Sec-Fetch-Site`), and
  those with a session but no token. The page sends `sessions.csrf_token(session)` as the header
  `x-csrf-token` or the form field `_csrf`.

## Input

- `web.params`: `path_int`, `path_string`, `query_string`, `query_optional`, `query_int` (with
  bounds), `query_flag`, `bearer_token`. Each returns `Result[_, WebError]` naming what is wrong;
  `reply(result)` turns that into `{"error": ...}` with the status.
- `web.reply`: `read_json` (415 unless declared as JSON), `json_string`, `json_int`,
  `see_other` (no header injection), `is_local_path` (for `?next=`).
- `web.form`: `parse_form(req, limits:)` for urlencoded and multipart bodies; `FormLimits`
  bounds the parts and the size of a field and a file. `safe_file_name` for uploads. The body is
  whole in memory: the server's `max_body` (1 MiB by default) must allow it.

## Static files (`web.static`)

```mizan
module main

import web.static.{StaticFiles}
import std.http.{HttpRouter}
import std.path.{Path}

fn routes(fs: Fs) -> HttpRouter {
  let site = StaticFiles.new(fs.under(Path.from("public")).read_only())
  HttpRouter.new().get("/static/*path", handler: fn(req) => site.serve(req, path: req.param("path").or("")))
}
```

ETag with `If-None-Match`, single byte ranges with `If-Range`, content types by extension,
`index.html` for directories. `..`, hidden files, backslashes and control characters are 404, and
the file capability itself refuses paths and links that leave the directory. Each request reads and
hashes the whole file (`max_bytes`, 16 MiB): for large files put a proxy or CDN in front.

## Tests

`mizan pkg lock pkg/web/tests && mizan run pkg/web/tests`. Example:
[examples/notes](examples/notes), a service with login, sessions, a JWT API, metrics and rate
limits.

In a C build of the example, a 12-core machine shared with other work (load about 10), two server
threads and 32 kept connections: `/api/ping` through request id, metrics, security headers, compression,
body limit and CSRF, about 12,000 requests a second, against about 40,000 for the bare
`std.http` server with the same answer. Most of the difference is the middleware copying headers
and the four messages per request to the metrics actor.

**Slow clients.** Timeouts end each slow request (408), but `max_connections` clients that send
nothing can hold every slot for `header_timeout` at a time. Put a proxy in front of a public
service.
