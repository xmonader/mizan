# webh2

A `pkg/web` App over HTTP/2 and HTTP/1.1 on one port. Routes, middleware, `client_ip` and
server-sent events work on both; browsers choose HTTP/2 over TLS by themselves.

```mizan fragment
import webh2.main.{webh2_serve_tls}

let tls = TlsServerConfig.new(cert_pem, key_pem: key_pem).with_alpn(["h2", "http/1.1"])
let listener = sys.net.tls_listen("0.0.0.0:443", tls)?
webh2_serve_tls(app, l: listener, clock: sys.clock)?
```

`webh2_serve` is the same in clear text. `webh2_serve_tls_with` and `webh2_serve_with` take an
`Http2Server` (limits, connections at once, graceful stop) and an `HttpServer` (the limits of
HTTP/1.1). Both protocols count against the `max_connections` of the first.

Not there: an App's event route over HTTP/2 holds a stream for as long as it lasts, and `web`
has no WebSocket over HTTP/2.
