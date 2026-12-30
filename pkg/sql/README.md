# sql

The part of database access that does not depend on the database: values, rows, errors, the
`Database` trait, transactions and migrations. `postgres` implements it.

```toml
[dependencies]
sql = { path = "../sql" }
```

## Values and rows (`sql.value`)

`Value` is `SqlNull`, `SqlBool(b)`, `SqlInt(n)`, `SqlFloat(x)`, `SqlDecimal(d)`, `SqlText(s)`,
`SqlBytes(data)`, `SqlTimestamp(micros)` (since 1970, UTC) or `SqlJson(text)`. Types without a
variant, such as dates, UUIDs and arrays, are `SqlText` in the database's text form.

Parameters are a `List[Value]`: `[name.to_sql(), age.to_sql()]` (import `ToSql`), or
`Value.int(3)`, `Value.opt_text(nickname)` (`None` is NULL), `Value.timestamp(instant)`,
`Value.json(doc)`.

`Rows` has `columns`, `len()`, `row(i)` and `all()`. A `Row` gives typed access by column name:
`bool`, `int`, `float`, `decimal`, `text`, `bytes`, `timestamp`, `timestamp_micros`, `json`,
each `Result[_, SqlError]`, and `opt_...` for columns that can be NULL. `get(name)` and
`get_at(i)` give the `Value`. A missing or ambiguous column, a NULL or another type is an error
(`sql.usage`), never a panic or a conversion.

## Statements (`sql.db`)

A `Database` has `execute(statement, params:)` (rows changed), `query`, `query_one` and
`query_opt`. Parameters are written `$1`, `$2`, ... Nothing here builds SQL from strings.

```mizan fragment
let row = db.query_one("SELECT name FROM users WHERE id = $1", params: [id.to_sql()])?
let name = row.text("name")?
```

## Transactions

The work of a transaction is a function of the connection:

```mizan fragment
transact(inout db, work: fn(inout c) => c.execute("DELETE FROM sessions", params: []))?
```

`transact_with` takes an `Isolation`. The work can also be a record that implements
`Transaction`, which `retrying_transaction` needs:

```mizan fragment
record Transfer { from: Int, to: Int, amount: Int }

impl Transaction for Transfer {
  type Db = PgConnection
  type Output = Unit

  fn run(self, inout db: PgConnection) -> Result[Unit, SqlError] {
    let _ = db.execute("UPDATE accounts SET balance = balance - $1 WHERE id = $2", params: [self.amount.to_sql(), self.from.to_sql()])?
    let _ = db.execute("UPDATE accounts SET balance = balance + $1 WHERE id = $2", params: [self.amount.to_sql(), self.to.to_sql()])?
    Ok(())
  }
}

transaction(inout db, work: Transfer(from: 1, to: 2, amount: 10))?
```

`Ok` commits, `Err` rolls back, and a panic closes the connection, which rolls back on the
server. A commit of a transaction in which a statement failed is an error, even if `run`
ignored the failure. Transactions do not nest. `transaction_with` takes an `Isolation`;
`retrying_transaction(inout db, work:, isolation:, attempts:)` runs the work again after a
serialization failure or a deadlock.

## Migrations

```mizan fragment
let steps = [Migration(version: 1, name: "users", statements: ["CREATE TABLE users (...)"])]
let ran = migrate(inout db, migrations: steps)?
```

Each step runs once, in a transaction, and is recorded with a checksum in `mizan_migrations`.
Programs that start at the same time do not run a step twice. A step edited after it ran, a new
step older than an applied one, and a database with steps the program does not know are errors.
The database must have transactional `CREATE TABLE` (PostgreSQL and SQLite do).

## Errors (`sql.error`)

`SqlError { kind, sqlstate, message, detail }` with `code()`, `message_text()` and
`is_retryable()`: true for SQLSTATE 40001, 40P01, 55P03, 53300, 57P03 and for a server that
could not be reached. A connection lost with a statement in flight (`SqlLost`, `SqlTimeout`) is
not: the statement may have run.

## Writing a driver

Implement `Database`: `execute`, `query`, `begin`, `commit`, `rollback`, `in_transaction` and
`aborter` (a function that gives the connection up, so that an open transaction cannot commit).
The module with the `impl` must also import `Value`, `Row`, `Rows`, `Isolation` and `SqlError`.

## Tests

`mizan test .` runs them against a database kept in memory.
