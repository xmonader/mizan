# websocket

WebSocket (RFC 6455), server and client, over TCP or TLS.

```toml
[dependencies]
websocket = { git = "https://...", rev = "<commit>", dir = "pkg/websocket", allow = ["Net", "SecureRandom"] }
```

`Net` and `SecureRandom` are for the client (connecting; handshake key and frame masks).

## Server

A `std.http` streaming handler answers the handshake and then owns the connection:

```mizan
module main

import websocket.server.{WsUpgrade, WsOrigins}
import websocket.socket.{WsMessage, WsLimits}
import std.http.{HttpStreamHandler, HttpExchange}

record Echo {
  upgrade: WsUpgrade
}

impl HttpStreamHandler for Echo {
  fn handle(self, inout exchange: HttpExchange) {
    var ws = match self.upgrade.accept(inout exchange) {
      Ok(w) => w
      Err(_) => return
    }
    while true {
      match ws.receive() {
        Ok(m) => match m {
          WsText(text: t) => { let _ = ws.send_text(t) }
          WsBinary(data: d) => { let _ = ws.send_binary(d) }
          WsClose(..) => return
        }
        Err(_) => return
      }
    }
  }
}
```

Serve it with `HttpServer.new().serve_stream(listener, handler: Echo(upgrade: WsUpgrade.new()))`
(or `serve_stream_tls`). `accept` answers 400, 403 or 426 itself when the request will not do.

**Origin.** Browsers let any page open a WebSocket to any server, with the visitor's cookies.
The default, `WsSameOrigin`, refuses an `Origin` that is not the request's `Host`; `WsAllow`
adds others and `WsAnyOrigin` turns the check off. Behind a proxy that rewrites `Host`, list
your public origin in `WsAllow`.

**Limits of the server.** Each open socket holds one of `HttpServer.max_connections` (64 by
default): raise it for many idle clients. A stopping server cancels the handler after its
limit; no close frame is sent then.

## Client

```mizan
module main

import websocket.client.{WsClient}
import websocket.error.{WsError}
import websocket.socket.{WsMessage}
import std.net.{Net}

fn ask(net: Net, random: SecureRandom) -> Result[WsMessage, WsError] {
  var ws = WsClient.new().connect(net, url: "wss://example.org/socket", random: random)?
  ws.send_text("hello")?
  let answer = ws.receive()?
  ws.close(1000, reason: "done")?
  Ok(answer)
}
```

`with_header` adds `authorization`, `cookie` or `origin`; `with_protocols` offers subprotocols;
`tls` in the record takes a `TlsClientConfig`.

## The socket

- `receive() -> Result[WsMessage, WsError]`: a whole message, or `WsClose(code, reason)`.
  Fragments are joined, pings answered, text checked to be UTF-8.
- `receive_within(limit)`: `Ok(None)` when no whole message came in time; nothing is lost.
- `send_text`, `send_binary`, `ping(data)`, `close(code, reason:)`, and the fields `protocol`
  and `pongs`.
- `WsLimits`: `max_message` (1 MiB; over it closes with 1009, before the data is buffered),
  `fragment` (outgoing messages longer than this go in several frames), `idle_timeout` (60 s),
  `close_timeout` (2 s).
- A violation of the protocol closes with 1002, 1007 or 1009 and gives `Err(WsProtocol)`.

A socket belongs to one task, because `receive` also writes. To push messages that come from
elsewhere, alternate `receive_within` with a `select` on a channel.

## Not supported

Compression (`permessage-deflate`) and other extensions. UTF-8 is checked when a text message is
complete, not fragment by fragment.

## Tests

- `mizan pkg lock pkg/websocket/tests && mizan run pkg/websocket/tests` (loopback).
- Example: `mizan run pkg/websocket/examples/echo`; `... echo serve 9001` only serves.
- [Autobahn](https://github.com/crossbario/autobahn-testsuite), cases 12 and 13 (compression)
  left out: 301 cases each for the server and the client, 294 OK, 4 non-strict (6.4.x, the
  late UTF-8 check), 3 informational, none failed. For the client, run
  `wstest -m fuzzingserver` and set `MIZAN_TEST_WS_AUTOBAHN=ws://127.0.0.1:9001` on the tests.
