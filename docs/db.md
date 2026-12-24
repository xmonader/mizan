# Databases: `std.sql`, `std.sqlite` and `std.postgres`

Two clients that share one set of values, rows and errors. Both take query parameters as a
separate list: there is no function that splices a value into SQL text, so a value cannot change
the meaning of a statement. SQL text with no values in it (schemas, migrations) goes through
`exec_script`.

| Module | What | Needs |
| --- | --- | --- |
| `std.sql` | `SqlValue`, `Row`, `DbError`, `ExecResult`, `decode_rows` | nothing |
| `std.sqlite` | SQLite through the system `libsqlite3` (FFI) | `Foreign` |
| `std.postgres` | PostgreSQL frontend/backend protocol 3.0, written in Mizan over `std.net` | `Net`, and `Foreign` for the SCRAM nonce |
| `std.scram` | SHA-256, HMAC-SHA-256, PBKDF2, base64, the SCRAM-SHA-256 client step (RFC 7677) | nothing |

## Values, rows, errors (`std.sql`)

```mizan
pub enum SqlValue { SqlNull, SqlInt(n: Int), SqlFloat(x: Float64), SqlText(s: String), SqlBool(b: Bool) }
pub record Row { columns: List[String], values: List[SqlValue] }
pub record DbError { code: String, message: String }      // to_string() = "code: message"
pub record ExecResult { rows_affected: Int, last_insert_id: Int }
```

- `Row`: `get(column) -> Option[SqlValue]`, `at(i)`, `value(column)`, and typed reads that fail
  with code `type` on a mismatch: `int`, `float` (also from an integer), `text`, `bool` (SQLite's
  0 and 1 count), `opt_int`, `opt_text` (NULL is `None`). `to_json()` gives an object of the
  columns; `decode(T.from_json)` and `decode_rows(rows, parse: T.from_json)` turn rows into
  `@derive(Json)` records (field names are column names, so alias columns with `AS`).
- `DbError.code` is the database's own code (`SQLITE_CONSTRAINT_UNIQUE`, a PostgreSQL SQLSTATE
  such as `23505` or `28P01`), or one of `usage` (wrong call, wrong number of parameters),
  `type`, `connection`, `protocol`, `auth`.

Both clients have the same methods for the common work, so code moves between them by changing
the placeholders (`?` in SQLite, `$1` in PostgreSQL) and the open call:

| | `Sqlite` | `PgConn` |
| --- | --- | --- |
| open | `Sqlite.open(ffi, path:)`, `open_read_only`, `memory(ffi)` | `pg_connect(net, ffi:, config:)` |
| run SQL text, no values | `exec_script(sql)` | `exec_script(sql)` (simple query protocol) |
| rows | `query(sql, params:)`, `query_one` | `query(sql, params:)`, `query_one` (extended protocol) |
| effect | `exec(sql, params:)` | `exec(sql, params:)` |
| prepared statement | `prepare(sql)` -> `Statement` (a resource) | `prepare(name, sql:)` -> `PgStatement` |
| transactions | `begin` (`BEGIN IMMEDIATE`), `commit`, `rollback`, `in_transaction` | `begin`, `commit`, `rollback`, `transaction(fn(PgConn) -> Result[T, DbError])` |
| inserted id | `last_insert_id` / `ExecResult.last_insert_id` | `RETURNING id` (`last_insert_id` is 0) |
| sharing | one owner (resource); open one per task or request | a plain value; `PgPool` shares connections between tasks |

There is no common trait yet: the two are separate types with matching method names.

## SQLite (`std.sqlite`)

```mizan
import std.sql.{SqlValue, DbError}
import std.sqlite.{Sqlite}

fn add(ffi: Foreign, title: String) -> Result[Int, DbError] {
  let db = Sqlite.open(ffi, path: "todo.db")?
  db.exec_script("CREATE TABLE IF NOT EXISTS todo (id INTEGER PRIMARY KEY, title TEXT NOT NULL)")?
  let r = db.exec("INSERT INTO todo (title) VALUES (?)", params: [SqlText(s: title)])?
  Ok(r.last_insert_id)
}
```

A connection (`Sqlite`) and a prepared statement (`Statement`) are resource types
([resources.md](resources.md)): each has one owner and is closed or finalized exactly once, when
its owner goes away, including on a panic. A busy database is retried for 5 s
(`sqlite3_busy_timeout`). Because a resource cannot be captured by an ordinary closure or kept in
an actor, a web handler opens the file per request (as `examples/web/todo.mz` does; WAL mode lets
readers run while a writer works). That costs about 0.1 ms per request (see [web.md](web.md));
a connection pool for SQLite is not there yet.

Paths given to `Sqlite.open` are not confined by an `Fs` capability; the `Foreign` capability is
what allows the call. `mizan audit` lists the module as trusted with its foreign functions.

## PostgreSQL (`std.postgres`)

```mizan
import std.sql.{SqlValue, DbError}
import std.postgres.{PgConfig, PgConn, pg_connect, pg_pool}

fn names(net: Net, ffi: Foreign) -> Result[List[String], DbError] {
  let cfg = PgConfig.parse_url("postgres://app:secret@127.0.0.1:5432/shop")?
  let c = pg_connect(net, ffi: ffi, config: cfg)?
  let rows = c.query("SELECT name FROM item WHERE price > $1 ORDER BY name", params: [SqlFloat(x: 2.0)])?
  c.close()
  var out: List[String] = []
  for r in rows {
    out.push(r.text("name")?)
  }
  Ok(out)
}
```

- `PgConfig.new(host, user:, password:, database:)` (port 5432, 30 s timeout for connecting and
  for each read or write), `with_port`, `with_timeout`, `parse_url("postgres://user:pass@host:port/db")`
  (user and password percent-decoded).
- Authentication: SCRAM-SHA-256 (the server's signature is checked, so a server that does not
  know the password is refused), cleartext password, or none (`trust`). MD5 is refused with code
  `auth`. The SCRAM client nonce comes from the C library's `arc4random` (glibc 2.36 or later,
  macOS, the BSDs).
- `query` and `exec` use the extended protocol (Parse, Bind, Execute, Sync) with the unnamed
  statement; parameters go in Bind, in text format, with their types declared (`int8` for
  `SqlInt`, `float8`, `bool`; text and NULL are left for the server to infer). Results come back in
  text format and are typed by column OID: `int2`, `int4`, `int8`, `oid` -> `SqlInt`; `float4`,
  `float8` -> `SqlFloat`; `bool` -> `SqlBool`; everything else (including `numeric`, dates, JSON,
  arrays) -> `SqlText`. `rows_affected` comes from the command tag.
- `prepare(name, sql:)` makes a named prepared statement; `PgStatement.query(params)` and
  `exec(params)` check the parameter count before sending.
- `transaction(work)` runs `work` between BEGIN and COMMIT and rolls back when it returns an
  error. A panic inside `work` leaves the transaction open on that connection: close it.
- An error from the server (`ErrorResponse`) becomes `DbError(code: SQLSTATE, message: message
  (detail))`; the connection reads on to `ReadyForQuery`, so it stays usable. Codes `connection`
  and `protocol` mean the connection is broken.
- `pg_pool(s, net:, ffi:, config:)` belongs to scope `s` and keeps up to 8 idle connections in an
  actor. `query`, `exec` and `transaction` take a connection, run and give it back (or close it
  after a `connection` or `protocol` error); `get` and `put` do it by hand; `close` closes the
  idle ones. Tasks of the scope can call the pool concurrently.

Not yet: TLS to the server (`sslmode`), binary result format, `COPY`, `LISTEN`/`NOTIFY`,
cancelling a running query, a limit on the number of connections a pool opens (it opens one per
concurrent caller), SQLSTATE-specific retry, `numeric` as a decimal type.

## Backends

| | interpreter | C | LLVM | wasm32-wasi |
| --- | --- | --- | --- | --- |
| `std.sql`, `std.scram` | yes | yes | yes | yes |
| `std.sqlite` | yes (system `libsqlite3`) | yes (links `-lsqlite3`) | yes | no: `M1203`, foreign functions with `Ptr`/`CStr` cannot cross a wasm import |
| `std.postgres` | yes | yes | yes | no: no sockets on WASI preview 1 (`M1205`) |

## Tests

- `tests/stdlib/153_sqlite_basic.mz`, `154_sqlite_file.mz`: schema, typed parameters, prepared
  statements, rows to records, transactions, constraint errors, a file database.
- `tests/stdlib/155_scram_vectors.mz`: SHA-256, HMAC, PBKDF2 and the RFC 7677 SCRAM exchange.
- `tests/stdlib/156_postgres_config.mz`: connection URLs.
- `crates/mizan-cli/tests/db.rs`: makes a throw-away PostgreSQL cluster with `initdb` in a
  temporary directory (SCRAM-SHA-256 only, 127.0.0.1, a free port; as the `postgres` user when the
  tests run as root), then runs `crates/mizan-cli/tests/db/postgres_live.mz` in the interpreter and
  as C and LLVM executables: inserts with an injection attempt as a value, a duplicate key
  (`23505`), updates, typed reads, a rolled-back transaction, a bad query followed by a good one on
  the same connection, a wrong password (`28P01`), and eight tasks sharing a pool. It returns with
  a note when no `initdb` is installed (tested with PostgreSQL 16).
