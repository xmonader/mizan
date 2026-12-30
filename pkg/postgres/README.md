# postgres

A PostgreSQL client in Mizan: protocol 3.0, SCRAM-SHA-256, the `sql.db.Database` trait and a
connection pool.

```toml
[dependencies]
postgres = { path = "../postgres", allow = ["Net", "SecureRandom"] }
sql = { path = "../sql" }
```

Connections to another machine use TLS 1.3 with the server's certificate and host name
verified. There is no mode that encrypts without verifying.

## Connecting

```mizan fragment
let config = PgConfig.parse("postgres://app:secret@127.0.0.1:5432/shop")?
var db = PgConnection.open(sys.net, random: sys.random, config: config)?
let rows = db.query("SELECT id, name FROM items WHERE price < $1", params: [100.to_sql()])?
db.close()
```

Or `PgConfig.new(host, user: u).with_password(p).with_database(d)`, with `with_port`,
`with_connect_timeout` (10 s), `with_io_timeout` (30 s), `with_statement_timeout`,
`with_application_name`, `with_tls` and `with_ca_pem`.

URL parameters: `sslmode` (`disable`, `require`, `verify-full`), `application_name`, `connect_timeout` (seconds), `user`, `password`, `dbname`.

- Only SCRAM-SHA-256 passwords. Clear text and MD5 requests are refused, and so is a server
  that asks for no password when one is configured, or does not prove that it knows it.
  Passwords are sent as UTF-8 without SASLprep normalization.
- `query`, `query_one`, `query_opt`, `execute` and transactions: see [../sql](../sql/README.md).
  Up to 128 `query` and `execute` statements stay prepared.
- After an error from the server the connection goes on. After a timeout, a broken or
  nonsensical answer, or a fatal error it is closed and refuses further use. A connection is
  one conversation: pass it `inout`, do not copy it.
- Limits: one message 64 MiB, one collected result 256 MiB (fields of `PgConfig`).
- `COPY`, `LISTEN` notifications and cancel requests are not supported.

## TLS

`PgRequireTls` (`sslmode=require` or `verify-full`, and the default for any host but this
machine) sends PostgreSQL's `SSLRequest` and verifies the server as `verify-full` does in libpq:
the certificate must chain to a trusted CA and name the host of the configuration. For a private
CA, give its certificate:

```mizan fragment
let ca = files.read_text(Path.from("/etc/myapp/db-ca.pem"))?
let config = PgConfig.parse(url)?.with_ca_pem(ca)
```

A server that does not offer TLS is refused, as is one that sends anything along with its answer
to `SSLRequest`. `sslmode=prefer` and `allow` are not supported, because they would fall back to
no encryption. `sslmode=disable` (or `with_tls(PgNoTls)`) is the only way to connect in the
clear to another machine. TLS 1.3 is the only version: the server needs PostgreSQL 12 or later
built with OpenSSL 1.1.1 or later. SCRAM channel binding is not used.

## Large results

```mizan fragment
db.start_stream("SELECT * FROM events", params: [], batch: 1000)?
while true {
  match db.next_batch()? {
    Some(rows) => handle(rows)
    None => break
  }
}
```

`end_stream()` gives up the rest. Meanwhile the connection does nothing else.

## Pool (`postgres.pool`)

```mizan fragment
let pool = PgPool.new(sys.net, random: sys.random, config: config, size: 8)

var lease = pool.acquire()?
let rows = lease.conn.query("SELECT 1", params: [])?
```

A `PgPool` can be captured by closures and tasks. The lease returns the connection when it goes
out of scope, also by `?` or a panic; a connection left broken, streaming or in a transaction is
closed and replaced. `acquire` waits up to 30 s (`with_wait`). Connections are not checked when
handed out: after a server restart each old one fails once. Settings made with `SET` stay on the
connection.

## Example

[examples/todo_api](examples/todo_api/src/main.mz) is a JSON API over one table with `std.http`,
the pool and migrations.

## Tests

`mizan test .` needs no server (protocol bytes recorded from PostgreSQL 17, the SCRAM exchange
of RFC 7677, parsing). `mizan run tests/integration` plays a hostile server on the loopback
interface and, with `MIZAN_TEST_POSTGRES=postgres://...`, runs against a real one.

## Speed

C build, PostgreSQL 17 in a container on the same machine: about 3,000 small queries per second
on one connection, and 100,000 rows of four columns in 0.4 to 0.5 s. The query rate is bounded
by `std.net`, whose blocked reads wake no sooner than 0.2 ms; a Python client with blocking
sockets does about 15,000 per second with the same messages. Several connections add up.
