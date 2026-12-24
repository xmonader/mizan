# Tutorial: a small web service

This tutorial builds a to-do list service with a JSON API: `GET /todos` lists items, `POST /todos` with
`{"title": "..."}` adds one, and `GET /health` answers `ok`. It shows how a request handler is a plain
function, how state lives in an actor, how to test routes without opening a socket, and how to serve and
call the service from one program.

It uses `std.http`, the small HTTP/1.1 client and server in the standard library ([net.md](../net.md)).
A web framework, `std.web`, with routing, middleware and path parameters is being written; when it lands
this page will move to it, and the handler and tests below will stay almost the same.

Every Mizan block on this page is checked by `mizan test --doc docs/guide/`; the last one starts a real
server on a loopback port.

## 1. Requests and responses are values

`std.http` gives a `Request` record (`method`, `path`, `query`, `headers` with lower-case names, `body`)
and a `Response` (`status`, `headers`, `body`). A handler is any function from one to the other, so the
first version of the service is a function you can call directly:

```mizan
import std.http.{Request, Response}

fn hello(req: Request) -> Response {
  let name = req.query.get("name").or("world")
  Response.text(200, body: "hello, ${name}\n")
}

fn main(sys: System) -> Result[Unit, IoError] {
  let req = Request(method: "GET", path: "/", query: Map.from([("name", "ada")]), headers: Map.empty(), body: "", target: "/?name=ada", remote: "127.0.0.1:50000")
  let res = hello(req)
  sys.out.print(res.body)
}
```

```output
hello, ada
```

## 2. State in an actor

Handlers cannot share a mutable variable: Mizan has no shared mutable state between tasks. The list of
to-dos lives in an `actor`, which handles one message at a time, and the handler holds a handle to it.
`ask` sends a message and waits for the answer; it returns a `Result` because the actor may have stopped.

```mizan
record Todo {
  id: Int
  title: String
}

actor Store {
  var todos: List[Todo] = []
  var next_id: Int = 1
  invariant next_id == todos.len() + 1
  on add(title: String) -> Todo {
    let t = Todo(id: next_id, title: title)
    todos.push(t)
    next_id += 1
    t
  }
  on all() -> List[Todo] {
    todos
  }
}

fn main(sys: System) -> Result[Unit, IoError] {
  let n = scope(deadline: 5.seconds) { s =>
    let store = s.start(Store())
    let _ = store.ask(add(title: "buy milk"))
    let _ = store.ask(add(title: "write docs"))
    store.ask(all()).map(fn(ts) => ts.len()).or(0)
  }
  sys.out.print_line("${n} todos")
}
```

```output
2 todos
```

The `invariant` is checked after every handler, so a bug that forgets to bump `next_id` fails at once,
with the values involved, instead of handing out duplicate ids later.

## 3. Routing and JSON

Routing is a `match` on the method and the path. JSON goes through `std.json`: `Json.parse` reads a body
and `stringify()` writes one. Everything that can fail in parsing a body is an `Option` here, and `?`
inside a function that returns `Option` stops at the first `None`.

```mizan,test
import std.http.{Request, Response}
import std.json.{Json}

record Todo {
  id: Int
  title: String
}

actor Store {
  var todos: List[Todo] = []
  var next_id: Int = 1
  on add(title: String) -> Todo {
    let t = Todo(id: next_id, title: title)
    todos.push(t)
    next_id += 1
    t
  }
  on all() -> List[Todo] {
    todos
  }
}

fn todo_json(t: Todo) -> Json = JsonObj(fields: [("id", JsonInt(n: t.id)), ("title", JsonStr(s: t.title))])

fn json(status: Int, body: Json) -> Response = Response.text(status, body: body.stringify() + "\n").with_header(
  "content-type",
  value: "application/json",
)

fn title_of(body: String) -> Option[String] {
  let j = Json.parse(body).ok()?
  let t = j.get("title")?.as_str()?
  if t.trim().is_empty() { None } else { Some(t.trim()) }
}

fn route(store: Store, req: Request) -> Response {
  match (req.method, req.path) {
    ("GET", "/health") => Response.text(200, body: "ok\n")
    ("GET", "/todos") => match store.ask(all()) {
      Ok(ts) => json(200, body: JsonArr(items: ts.map(todo_json)))
      Err(_) => Response.text(503, body: "store unavailable\n")
    }
    ("POST", "/todos") => match title_of(req.body) {
      None => Response.text(400, body: "expected {\"title\": \"...\"}\n")
      Some(title) => match store.ask(add(title: title)) {
        Ok(t) => json(201, body: todo_json(t))
        Err(_) => Response.text(503, body: "store unavailable\n")
      }
    }
    (_, "/todos") => Response.text(405, body: "method not allowed\n")
    _ => Response.text(404, body: "not found\n")
  }
}

fn request(method: String, path: String, body: String) -> Request = Request(
  method: method,
  path: path,
  query: Map.empty(),
  headers: Map.empty(),
  body: body,
  target: path,
  remote: "127.0.0.1:50000",
)

test "health" {
  scope(deadline: 5.seconds) { s =>
    let store = s.start(Store())
    assert route(store, req: request("GET", path: "/health", body: "")).status == 200
  }
}

test "add and list" {
  scope(deadline: 5.seconds) { s =>
    let store = s.start(Store())
    let r = route(store, req: request("POST", path: "/todos", body: "{\"title\": \"milk\"}"))
    assert r.status == 201
    assert r.body == "{\"id\":1,\"title\":\"milk\"}\n"
    assert r.header("Content-Type") == Some("application/json")
    let all = route(store, req: request("GET", path: "/todos", body: ""))
    assert all.body == "[{\"id\":1,\"title\":\"milk\"}]\n"
  }
}

test "bad requests" for (method, path, body, want) in [
  ("POST", "/todos", "not json", 400),
  ("POST", "/todos", "{\"title\": \"  \"}", 400),
  ("DELETE", "/todos", "", 405),
  ("GET", "/nope", "", 404),
] {
  scope(deadline: 5.seconds) { s =>
    let store = s.start(Store())
    let got = route(store, req: request(method, path: path, body: body)).status
    assert got == want
  }
}
```

The tests build `Request` values directly and start their own `Store`, so they need no network, run in
milliseconds and cannot interfere with each other. `mizan test --coverage` shows which routes they reach.

## 4. Serving

`http_serve(net, addr:, handler:, max_requests:)` listens and calls the handler for each request.
The handler is a lambda that captures the store's handle. `sys.net.only("127.0.0.1")` narrows the network
capability, so this program cannot connect anywhere else, even by mistake. With `max_requests: None` it
serves until it is stopped:

```mizan,no_run
import std.http.{Request, Response, http_serve}

actor Hits {
  var n: Int = 0
  on hit() -> Int {
    n += 1
    n
  }
}

fn main(sys: System) -> Unit {
  let net = sys.net.only("127.0.0.1")
  let r = scope(deadline: none) { s =>
    let hits = s.start(Hits())
    let handler = fn(req: Request) -> Response {
      let n = hits.ask(hit()).or(0)
      Response.text(200, body: "request ${n}: ${req.method} ${req.path}\n")
    }
    http_serve(net, addr: "127.0.0.1:8080", handler: handler, max_requests: None)
  }
  match r {
    Ok(_) => {}
    Err(e) => {
      let _ = sys.out.print_line("server stopped: " + e.message())
    }
  }
}
```

```sh
mizan run server.mz &           # or: mizan build server.mz -o server && ./server &
curl -s localhost:8080/hello    # request 1: GET /hello
```

## 5. Server and client in one program

The last version of the service binds port 0 (the system picks a free one), serves exactly three requests
in a task, and calls itself with `http_request`. This is also how to write an end-to-end test.

```mizan
import std.http.{Request, Response, HttpError, HttpLimits, http_request, http_serve_on}
import std.json.{Json}
import std.net.{Net, TcpListener}

record Todo {
  id: Int
  title: String
}

actor Store {
  var todos: List[Todo] = []
  var next_id: Int = 1
  on add(title: String) -> Todo {
    let t = Todo(id: next_id, title: title)
    todos.push(t)
    next_id += 1
    t
  }
  on all() -> List[Todo] {
    todos
  }
}

fn todo_json(t: Todo) -> Json = JsonObj(fields: [("id", JsonInt(n: t.id)), ("title", JsonStr(s: t.title))])

fn route(store: Store, req: Request) -> Response {
  match (req.method, req.path) {
    ("GET", "/todos") => match store.ask(all()) {
      Ok(ts) => Response.text(200, body: JsonArr(items: ts.map(todo_json)).stringify())
      Err(_) => Response.text(503, body: "store unavailable")
    }
    ("POST", "/todos") => match store.ask(add(title: req.body.trim())) {
      Ok(t) => Response.text(201, body: todo_json(t).stringify())
      Err(_) => Response.text(503, body: "store unavailable")
    }
    _ => Response.text(404, body: "not found")
  }
}

fn demo(net: Net, l: TcpListener) -> Result[List[String], HttpError] {
  let base = "http://127.0.0.1:${l.port()}/todos"
  scope(deadline: 10.seconds) { s =>
    let store = s.start(Store())
    let server = s.spawn(
      fn() => http_serve_on(l, handler: fn(req) => route(store, req: req), max_requests: Some(3), limits: HttpLimits.standard()),
    )
    var seen: List[String] = []
    for body in ["buy milk", "write docs"] {
      let r = http_request(net, method: "POST", url: base, headers: Map.empty(), body: body)?
      seen.push("${r.status} ${r.body}")
    }
    let r = http_request(net, method: "GET", url: base, headers: Map.empty(), body: "")?
    seen.push("${r.status} ${r.body}")
    server.join()?
    Ok(seen)
  }
}

fn main(sys: System) -> Result[Unit, IoError] {
  let net = sys.net.only("127.0.0.1")
  let lines = match net.listen("127.0.0.1:0") {
    Ok(l) => match demo(net, l: l) {
      Ok(seen) => seen
      Err(e) => ["error: " + e.message()]
    }
    Err(e) => ["listen: " + e.message()]
  }
  sys.out.print_line(lines.join("\n"))
}
```

```output
201 {"id":1,"title":"buy milk"}
201 {"id":2,"title":"write docs"}
200 [{"id":1,"title":"buy milk"},{"id":2,"title":"write docs"}]
```

The same program builds to a native executable with `mizan build`, where the server task and the client
run on separate threads.

## What `std.http` does not do yet

- **Concurrent connections.** `http_serve` answers one request at a time; there is no keep-alive, HTTP/2 or
  streaming body. Put it behind a reverse proxy for anything public.
- **Routing helpers, path parameters, middleware, cookies, sessions, templates.** These are what `std.web`
  adds; until then a `match` on `(method, path)` and `path.split("/")` do the job.
- **A database driver.** There is no SQL client in the standard library yet.
- **Wasm.** Networking is not available in `wasm32-wasi` builds ([wasm.md](../wasm.md)).
- **HTTPS** is there: `https_serve` and `https://` URLs use `std.tls` ([tls.md](../tls.md)).
