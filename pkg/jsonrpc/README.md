# jsonrpc

[JSON-RPC 2.0](https://www.jsonrpc.org/specification): a server and a client over standard input
and output, TCP, a child program or HTTP, with limits on what is read.

```toml
[dependencies]
jsonrpc = { git = "https://...", rev = "<commit>", dir = "pkg/jsonrpc", allow = ["In", "Out", "Net", "Spawn"] }
```

## Server

```mizan
module main

import jsonrpc.message.{RpcError}
import jsonrpc.framing.{RpcFraming}
import jsonrpc.server.{RpcServer, param}
import jsonrpc.transport.{RpcTransport, stdio_transport}
import std.json.{Json}

fn greet(params: Option[Json]) -> Result[Json, RpcError] {
  match param(params, name: "name", at: 0).and_then(fn(v) => v.as_string()) {
    Some(name) => Ok(JsonStr(s: "hello ${name}"))
    None => Err(RpcError.invalid_params("`name` must be text"))
  }
}

fn main(sys: System) {
  let server = RpcServer.new().method("greet", handler: greet)
  sys.err.print_line("${server.handle("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"greet\",\"params\":[\"ann\"]}")}")
  var wire = stdio_transport(sys.stdin, output: sys.out, framing: RpcLines)
  let _ = server.serve(inout wire)
}
```

- `handle(text) -> Option[String]` is the whole protocol, for any transport of your own: single
  messages and batches, `None` when nothing is to be sent.
- `serve(inout transport)` answers one message at a time until the other side ends.
  `http_handler()` is a `fn(Request) -> Response` for `std.http` or pkg/web: POST of
  `application/json` only.
- A method gets `params` as sent; `param(params, name:, at:)` reads one by name or position. It
  returns `Result[Json, RpcError]`. A method that panics answers -32603 and the server goes on; the
  panic goes to stderr only.
- Ids come back as they were: text, numbers, `null`.

## Client

```mizan fragment
var client = RpcClient.new()
var wire = stream_transport(connection, framing: RpcHeaders)
let sum = client.call(inout wire, method: "add", params: Some(JsonArr(items: [JsonInt(n: 2), JsonInt(n: 3)])))
client.notify(inout wire, method: "log", params: None)
let both = client.batch(inout wire, calls: [("a", None), ("b", None)])   // in the order asked
```

Transports: `stdio_transport`, `stream_transport` (a `TcpStream`), `child_transport` (a
`std.process` program started with `stdin_pipe()`), `http_transport`. Or implement `RpcTransport`
(`send`, `receive`). The client waits as long as the transport does: set the stream's timeout, or the
command's. Notifications from the other side are kept in `client.notices`; requests from it are
refused.

## Framing and limits

- `RpcLines` (one message a line) or `RpcHeaders` (`Content-Length`, as LSP). `RpcDecoder` and
  `frame` are usable on their own.
- `RpcLimits(max_bytes: 1 MiB, max_depth: 64, max_batch: 100)`; the depth is checked before the text
  is parsed. A transport has its own `max_bytes` for framing.
- A line that is too long or not UTF-8 is one `RpcFrameError`, and the decoder goes on with the next
  line, in memory bounded by `max_bytes`; `serve` answers it with a parse error. After a broken or
  oversized `Content-Length` message the next one cannot be found: the error is `fatal` and `serve`
  returns it.

## Tests

`mizan pkg lock pkg/jsonrpc/tests && mizan run pkg/jsonrpc/tests`: the examples of the
specification, both framings in pieces and damaged input, and calls over an in-memory network,
HTTP and a shell's pipes (so the last needs a Unix).
