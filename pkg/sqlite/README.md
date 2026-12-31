# sqlite

SQLite through the system's `libsqlite3` (3.24 or later), with the interfaces of
[`pkg/sql`](../sql), so that a program can move between SQLite and [`pkg/postgres`](../postgres).
Interpreter, C and LLVM backends on Linux and macOS; not wasm.

```toml
[dependencies]
sql = { path = "../sql" }
sqlite = { path = "../sqlite", allow = ["Clock", "Foreign", "Fs"] }
```

```mizan
module main

import sql.db.{Database, transact}
import sql.error.{SqlError}
import sql.value.{Value}
import sqlite.client.{SqliteConnection, SqliteOptions}

fn run(out: Out, inout db: SqliteConnection) -> Result[Unit, SqlError] {
  let _ = db.execute("CREATE TABLE user (id INTEGER PRIMARY KEY, name TEXT NOT NULL)", params: [])?
  let done: Result[Unit, SqlError] = transact(
    inout db,
    work: fn(inout tx) => {
      let _ = tx.execute("INSERT INTO user (name) VALUES ($1)", params: [Value.text("ada")])?
      Ok(())
    },
  )
  done?
  for row in db.query("SELECT id, name FROM user", params: [])?.all() {
    out.print_line("${row.int("id")?} ${row.text("name")?}")
  }
  Ok(())
}

fn main(sys: System) {
  match SqliteConnection.memory(sys.foreign, clock: sys.clock, options: SqliteOptions()) {
    Ok(c) => {
      var db = c
      match run(sys.out, db: inout db) {
        Ok(_) => {}
        Err(e) => sys.out.print_line(e.message_text())
      }
    }
    Err(e) => sys.out.print_line(e.message_text())
  }
}
```

[`examples/notes`](examples/notes) is a small command-line program.

## Interface

| Call | Gives |
| --- | --- |
| `SqliteConnection.open(ffi, clock:, path:, options:)`, `.memory(ffi, clock:, options:)` | a connection; dropping it closes it |
| `SqliteConnection.open_in(ffi, clock:, fs:, path:, options:)` | a connection to a file of `fs`, and nowhere else |
| `SqliteOptions(busy_timeout: 5.seconds, foreign_keys: true, read_only: false, wal: false, attach: false, defensive: true)` | every field has that default |
| `execute`, `query`, `query_one`, `query_opt`, `begin`, `commit`, `rollback` | as `sql.db.Database` |
| `sql.db.transact`, `transaction`, `retrying_transaction`, `migrate` | work with it unchanged |
| `db.prepare(statement)` | a `SqliteStatement`: `parameters`, `execute(inout db, params:)`, `query(inout db, params:)` |
| `db.last_insert_id()`, `db.close()` | |
| `db.create_function(name, args:, run:, deterministic: false)` | a function of SQL written in Mizan |
| `sqlite_code(error)` | SQLite's extended result code, e.g. 2067 |
| `SqlitePool.new(ffi, clock:, path:, options:, size:)`, `.new_in(.., fs:, ..)`, `acquire()`, `share()`, `close()` | connections shared between tasks (`sqlite.pool`) |

## Statements and values

Parameters are `$1`, `$2`, ... (or `?`) and are bound, never written into the text. One call runs
one statement: anything but comments after it is refused, so is a NUL in the text. A connection
keeps the last 64 statements compiled.

| Parameter | Stored as | Read back as (by the column's declared type) |
| --- | --- | --- |
| `SqlNull`, `SqlInt`, `SqlFloat`, `SqlText`, `SqlBytes` | themselves | the same; NaN is refused, SQLite would store NULL |
| `SqlBool` | 0 or 1 | `SqlBool` for `BOOLEAN` |
| `SqlTimestamp` | integer microseconds | `SqlTimestamp` for `TIMESTAMP`, `DATETIME` |
| `SqlJson` | text | `SqlJson` for `JSON TEXT` |
| `SqlDecimal` | text | `SqlDecimal` for `DECIMAL TEXT` |

Write `TEXT` after `JSON` and `DECIMAL`: without it SQLite turns such text into numbers, and
`1.10` comes back as `1.1`. An expression has no declared type and keeps its storage type. Text
that is not UTF-8 is an error; select `CAST(c AS BLOB)` to read it. SQLite itself compares and
changes case only for ASCII.

## Functions written in Mizan

```mizan fragment
db.create_function(
  "slug",
  args: 1,
  run: fn(args) => match args[0] {
    SqlText(s: s) => Ok(Value.text(s.to_lower().replace(" ", "-")))
    _ => Err("slug takes a text")
  },
  deterministic: true,
)?
let rows = db.query("SELECT slug(title) FROM page", params: [])?
```

`run` gets the arguments as SQLite stores them (`SqlNull`, `SqlInt`, `SqlFloat`, `SqlText`,
`SqlBytes`: no column type applies to an argument) and returns a value, or a message that fails
the statement. `args: -1` takes any number. It runs while the statement runs, on the same thread;
it cannot use the connection. A panic in it is raised when the statement's step returns. The
function belongs to the connection: it goes with it, also when the connection returns to its
pool. Say `deterministic: true` only when the result depends on the arguments alone; SQLite then
allows it in indexes, and a database with such an index needs the function on every connection
that writes the table. Aggregates and collations are not supported.

## Errors

`SqlError` of kind `SqlServer`, with an SQLSTATE chosen from SQLite's code: 23505 unique, 23503
foreign key, 23502 not null, 23514 check, 55P03 database locked (`is_retryable`), 25006 read
only, XX001 damaged or not a database, 42000 other errors in a statement.

## Writers, transactions and panics

SQLite lets one connection write at a time. A statement that finds the database locked is tried
again for `busy_timeout`, sleeping on the `Clock` so that other tasks run. `begin` takes the write
lock at once (`BEGIN IMMEDIATE`), so a transaction does not fail half way for that reason. When
SQLite ends a transaction on its own (`ON CONFLICT ROLLBACK`, a full disk) the connection refuses
further statements until `rollback`, so that they are not committed one by one. `transact` rolls
back on `Err`; after a panic the connection closes, or goes back to its pool, rolled back.

A connection has one owner and cannot be shared by tasks: give each task its own, or `acquire` one
from a pool. A pool is for one database file; each `memory` database is separate. A `SqlitePool`
has one owner; give closures and tasks `pool.share()`, which has `acquire` too. Dropping the pool
closes its idle connections at once and the others when they come back; `close` waits for them.

## What SQL text can reach

By default a statement stays inside its database. `ATTACH` and `VACUUM INTO` are refused (the
connection may attach no database; a plain `VACUUM` still works), and so is any statement that
mentions `load_extension`, or a `PRAGMA` with `temp_store_directory`, `data_store_directory`,
`lock_proxy_file` or `writable_schema`, even inside a text literal. A path that starts with
`file:` is refused, since a system SQLite may read it as a URI. `SqliteOptions(attach: true)`
lets `ATTACH` and `VACUUM INTO` open and create any file that the process can.

This limits what SQL can do; it does not make SQL from a stranger safe. It can still read and
destroy everything in the database, fill the disk and run for ever. Every connection is in
SQLite's "defensive" mode, so SQL cannot corrupt the file itself (`defensive: false` turns that
off). Bind values as parameters.

## What `Foreign` gives away

SQLite opens the files itself, so `open` is not limited by an `Fs` capability: it can open any
path the process can. Where a part of a program should reach one directory only, give it that
capability and open with `open_in`:

```mizan fragment
let data = sys.fs.under(Path.from("data"))
var db = SqliteConnection.open_in(sys.foreign, clock: sys.clock, fs: data, path: "notes.db", options: SqliteOptions())?
```

`open_in` refuses an absolute path, `..`, and a symbolic link that leads out, for the database and
for its `-journal`, `-wal` and `-shm` files. It hands SQLite the resolved path and tells it to
follow no link (SQLite 3.31 or later). As with `Fs` itself, another process that swaps a directory
for a link in between is not defended against. SQLite puts its own temporary files, for large
sorts, in the system's temporary directory. `Foreign` still lets the code that holds it call any C
function: `open_in` limits what paths and SQL from outside can reach, not what the program can.
All calls into C are in [`src/native.mz`](src/native.mz); `mizan audit`
lists them.

## Library

The system's `libsqlite3` is linked; nothing is bundled. A machine with only `libsqlite3.so.0` and
no development link works too ([docs/ffi.md](../../docs/ffi.md#which-library-file)).

## Tests

`mizan run pkg/sqlite/tests` checks the package. `tests/compare.py` compares it with Python's
`sqlite3` on the same files: values both ways, concurrent writers, `kill -9` during writes and
damaged files (see the file's first lines).

## Speed

200,000 rows of three columns in a file, `--release` builds against Python 3 `sqlite3` with the
same library (3.45), medians of three runs on a busy machine (load about 10), so only the order of
magnitude means much:

| | C backend | LLVM backend | Python |
| --- | --- | --- | --- |
| inserts in one transaction, per second | 293,000 | 308,000 | 286,000 |
| reads of one row by primary key, per second | 48,000 | 54,000 | 59,000 |
| rows read by a full scan, per second | 734,000 | 658,000 | 629,000 |
