# mcp

The [Model Context Protocol](https://modelcontextprotocol.io), **specification 2026-07-28**: a
server and a client, over standard input and output and over streamable HTTP. Both also speak
2025-11-25 and 2025-06-18, the versions that begin with `initialize`, so that older clients and
servers work too.

```toml
[dependencies]
jsonrpc = { git = "https://...", rev = "<commit>", dir = "pkg/jsonrpc", allow = ["In", "Out", "Net", "Spawn"] }
mcp = { git = "https://...", rev = "<commit>", dir = "pkg/mcp", allow = ["In", "Out", "Net", "Spawn", "SecureRandom"] }
```

## Server

A tool's input is a record. `@mcp_input` derives its schema, and the arguments are checked against
it before the tool runs.

```mizan
module main

import mcp.schema.{McpInput, McpSchema, McpArgs, mcp_input}
import mcp.types.{McpToolResult}
import mcp.context.{McpContext}
import mcp.server.{McpServer}
import mcp.pipe.{serve_stdio}

@mcp_input(city: "Name of a city", days: "How many days ahead")
record Forecast {
  city: String
  days: Int = 1
}

fn main(sys: System) -> Result[Unit, String] {
  let server = McpServer.new("weather", version: "1.0.0").tool(
    "forecast",
    description: "The weather to come",
    handler: fn(f: Forecast, ctx: McpContext) => McpToolResult.text("${f.city}: rain, ${f.days} day(s)"),
    read_only: true,
  )
  serve_stdio(server, input: sys.stdin, output: sys.out)
}
```

- Fields: `String`, `Int`, `Float64`, `Bool`, lists of them and `Option` of these. An `Option` or a
  field with a default may be left out; others are required, and unknown ones are refused. For
  anything else use `tool_with_schema`, which takes a `McpSchema` (built with `property`, or any
  JSON with `raw`) and gives the arguments as `Json`. `check_schema` knows `type`, `properties`,
  `required`, `additionalProperties: false`, `items`, `enum`, `minimum`, `maximum`, `minLength` and
  `maxLength`.
- `resource(uri, name:, read:)`, `resource_template("note://{name}", name:, read:)` (one variable,
  at the end; check what it receives) and `prompt(name, description:, arguments:, get:)`.
- A tool fails with `McpToolResult.error("why")`, which the model reads. A panic in a handler is
  answered as a failed tool and the server goes on.
- `ctx.progress(done, total:, message:)` and `ctx.log(level, text:)` send something only when the
  caller asked. `ctx.cancelled()` says that the caller has given up: a tool that waits is stopped
  where it waits, and one that only computes should ask.
- Cancelling does not reach a tool that blocks in a system call, such as a read through `sys.fs` of
  a named pipe or of a network file system that has stopped answering: the task is only stopped
  once the call returns, and no scope deadline helps either. It can also stop the whole server
  (`mizan run`, C and LLVM alike): nothing else is answered until the call returns. Give tools a
  capability narrowed with `under`, which refuses pipes and devices instead of waiting for them.
- Requests run at the same time, at most 64 on standard input and output.
- On standard input, a line that is not UTF-8 or is longer than 1 MiB (`max_bytes` of
  `serve_pipe`) is answered with a parse error (`-32700`, `id` null) and the server goes on.
  `serve_stdio` is `Err` only when standard input cannot be read; return it from `main`, so that it
  is written to standard error and the exit status says so.

Capabilities are what you hand to your handlers: a tool that was given
`sys.fs.read_only().under(folder)` can do no more than that. See `examples/files`.

## HTTP

```mizan fragment
let listener = mcp_listen(sys.net, port: 8080)?          // 127.0.0.1 only
serve_http(server, listener: listener, random: sys.random, http: HttpServer.new())?
```

One endpoint, `/mcp`. A request with an `Origin` header is refused with 403 unless the origin is in
`McpHttpOptions(origins: [...])`, so a web page cannot reach a local server. A listener on the
loopback interface also refuses a `Host` other than `localhost`, `127.0.0.1` or `[::1]` with its
port and those in `McpHttpOptions(hosts: [...])`, which stops a name that was pointed at this
machine (DNS rebinding); list the public name of a proxy there. A listener on another interface
takes any `Host` unless `hosts` lists some. For clients of before
2026-07-28 there are sessions (`Mcp-Session-Id`, at most 1000, ended with DELETE). A call is
answered on a stream of events, which the server also writes to every `heartbeat` to find out that
a caller has gone, which cancels the call. `HttpServer.with_stop` and `with_signals` stop it.

## Client

```mizan fragment
var wire = mcp_http_wire(sys.net, url: "http://127.0.0.1:8080/mcp", client: HttpClient.new())
// or a program: child_transport(child, framing: RpcLines), started with `stdin_pipe()`
var client = McpClient.connect(inout wire, name: "mine")?   // finds out which version is spoken
let tools = client.list_tools(inout wire)?
let result = client.call_tool(inout wire, name: "forecast", arguments: args, watch: Some(fn(notice) {
  true   // `false` gives the call up, and the server is told
}))?
wire.hang_up()
```

Also `list_resources`, `list_resource_templates`, `read_resource`, `list_prompts`, `get_prompt` and
`request` for any method. The waiting is bounded by the transport: the timeout of the `HttpClient`,
the command or the connection.

## What is not here

- **Rate limits.** The specification asks a server to limit tool calls; do that in the handler, for
  example with pkg/ratelimit.
- **Authorization.** There is none. Keep the server on standard input or on 127.0.0.1, or put a
  check in front of it.
- Requests from a server to the client (sampling, elicitation, roots; `input_required` results):
  the server never asks, and the client declares no capability for them.
- `subscriptions/listen`, resource subscriptions and list change notifications (the lists of a
  server here do not change), completion, tasks, the HTTP+SSE transport of 2024, resuming a stream.
- `Mcp-Param-*` headers: the client sends them; a server of this package may not ask for them.

Logging (`ctx.log`) is deprecated by 2026-07-28 and kept for clients that use it: write a server's
own log to `sys.err`.

## Tests

`mizan pkg lock pkg/mcp/tests && mizan run pkg/mcp/tests`: both versions over a pipe and over
`Net.fake()`, cancellation, the HTTP rules, and damaged input. It was also run in both directions
against the official Python SDK 2.4.1 (2026-07-28 and 2025-11-25) and 1.30.0 (2025-11-25), over
standard input and HTTP.

## Examples

- `examples/files`: a server with two tools, `list_files` and `search`, a resource and a prompt,
  that can read one folder and nothing else. None of them gives a hidden file (`.env`, anything
  under `.git`), anything reached through a link, or what is not a regular file. `mizan run pkg/mcp/examples/files -- <folder> [port]`.
- `examples/client`: lists what a server offers and calls one tool.
