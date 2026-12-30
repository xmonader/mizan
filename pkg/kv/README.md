# kv

An embedded, transactional, ordered key-value store in one file, written in Mizan. Its design
follows BoltDB (a copy-on-write B+tree, one writer, many readers); the file format is its own.

```toml
[dependencies]
kv = { git = "https://...", rev = "<commit>", dir = "pkg/kv", allow = ["Fs"] }
```

```mizan
module main

import kv.db.{Kv}
import kv.tx.{Tx, KvOptions, Bucket}
import kv.cursor.{Cursor, KvRange}
import kv.error.{KvError}
import std.path.{Path}

fn run(fs: Fs, out: Out) -> Result[Unit, KvError] {
  let db = Kv.open(fs, path: Path.from("app.db"), options: KvOptions.default())?
  let users = Bucket.named("users")

  var tx = db.begin_write()?
  tx.create_bucket(users)?
  tx.put(users, key: Bytes.from_text("ann"), value: Bytes.from_text("admin"))?
  tx.commit()?                        // durable when this returns `Ok`

  // Or a closure: committed on `Ok`, rolled back on `Err`.
  db.update(fn(inout t) => t.put(users, key: Bytes.from_text("bob"), value: Bytes.from_text("dev")))?

  var read = db.begin()?              // a snapshot
  var c = Cursor.within(users, bounds: KvRange.prefix(Bytes.from_text("a")))
  while true {
    match c.next(inout read)? {
      Some(e) => out.print_line("${e.key.to_text_lossy()}")
      None => break
    }
  }
  Ok(())
}
```

[`examples/kvtool`](../../examples/kvtool) is a command-line tool over it.

## Interface

| | |
| --- | --- |
| `kv.db.Kv` | `open(fs, path:, options:)`, `open_read(fs_read, path:, options:)`, `begin`, `begin_write`, `update`, `view`, `share`, `check`, `stats`, `backup(fs, to:)`, `compact(fs, to:)` |
| `kv.tx.Tx` | `get`, `put`, `delete`, `create_bucket`, `delete_bucket`, `has_bucket`, `next_sequence`, `sequence`, `set_sequence`, `commit`, `rollback`, `writable`, `id` |
| `kv.tx.Bucket` | `root()`, `named(name)`, `child(name)` |
| `kv.cursor.Cursor` | `over(bucket)`, `within(bucket, bounds:)`; `first`, `last`, `next`, `prev`, `seek(key)`, `seek_back(key)` |
| `kv.cursor.KvRange` | `all()`, `between(from, to:)` (`to` excluded), `prefix(p)` |
| `kv.error.KvError` | every failure, with `message()` |

A transaction is a resource: a write transaction that is dropped without `commit`, by an early `?`
or a panic too, is rolled back. A bucket is a path of names, a plain value; `create_bucket` makes
the buckets on the way. A cursor is a value too, and is handed the transaction at each step; it
goes on from the key it was on when the bucket is changed under it. A nested bucket comes out of a
cursor as an entry whose `value` is `None`.

Keys are 1 to `page_size / 4 - 32` bytes (992 with 4096-byte pages), values up to 256 MiB,
buckets nested up to 64 deep.

`KvOptions`: `page_size` (4096; used when the file is made), `lock_timeout` (1 s),
`writer_timeout` (30 s), `cache_pages` (4096 per transaction), `unsafe_no_sync` (false) and
`trace` (records and fails writes, for tests).

## Tasks and processes

There is one write transaction at a time. `db.share()` gives a `KvHandle`, a plain value that
other tasks can have; its `begin_write` waits for the writer before it (`KvBusy` after
`writer_timeout`, also when a task asks for a second one while it holds the first), and its
`begin` gives a snapshot that stays the same while others commit. Pages a live snapshot can see
are not written again, so a long read transaction makes the file grow.

`Kv.open` holds an exclusive lock on the file and `Kv.open_read` a shared one: either one process
reads and writes, or any number only read. When the `Kv` goes away no more transactions begin. A
read transaction that outlives it is not protected against another process writing; it then fails
with `KvCorrupt` and does not return other data.

## Durability and damage

`commit` writes the changed pages to unused places, syncs, then writes the older of the two meta
pages and syncs again. A new file is written beside its path, synced, renamed and its folder
synced, and so are `backup` and `compact`.

After a failed write or sync the store takes no more writes (`KvBroken`) until it is reopened; the
commit that failed may or may not be found then.

`unsafe_no_sync` skips every sync. A killed process loses nothing with it, but a crash of the
system or a power cut can lose commits or destroy the store.

Every page is referred to by its number and the CRC-32 of its contents, up to the meta page, which
has its own; large values have one too. A flipped, stale, misplaced or missing page gives
`KvCorrupt`, never a panic or other data. `check()` reads everything and also finds keys out of
order and pages that are neither used nor free. CRC-32 guards against accidents, not against
someone who makes a file on purpose.

One case needs `check`: when the newest meta page is damaged, the store opens at the commit before
it, because that is what a commit cut off by a crash looks like. `check()` reports the damaged meta
page. The pages of that earlier commit are kept for this.

## Speed

C build (`--release`), a 12-core x86-64 Linux machine under other load (load average 6 to 17), ext4.
Keys of 16 bytes, values of 100 bytes. bbolt 1.4.3 (Go 1.26) ran the same steps on the same machine.

A range is what several runs gave; the load moved some figures by a factor of three.

| Per second | kv, 100 000 keys | bbolt, 100 000 | kv, 1 000 000 | bbolt, 1 000 000 |
| --- | --- | --- | --- | --- |
| Insert in order, 1000 per commit | 87 000 - 113 000 | 89 000 - 118 000 | 126 000 | 77 000 - 80 000 |
| Insert at random, 1000 per commit | 18 000 - 21 000 | 20 000 - 32 000 | 16 000 | 15 000 - 25 000 |
| Put in order, one synced commit each | 317 - 374 | 332 - 370 | 196 | 139 - 168 |
| Put at random, one synced commit each | 286 - 368 | 364 - 372 | 170 | 135 - 157 |
| Random get, one transaction | 180 000 - 200 000 | 280 000 - 840 000 | 123 000 | 245 000 - 860 000 |
| Range scan, entries | 1.1 - 1.5 million | 11 - 64 million | 1.5 million | 19 - 64 million |
| Begin, one get, end | 20 - 64 us | 1.6 - 5.3 us | 37 us | 1.7 - 4.3 us |

| File size | kv | bbolt |
| --- | --- | --- |
| 100 000 in order / then at random | 12 MB / 25 MB | 33 MB / 33 MB |
| 1 000 000 in order / then at random | 125 MB / 195 MB | 287 MB / 219 MB |

"Then at random" is a new file loaded with the same keys in random order. bbolt ran with its
default fill factor of one half, which is why its file for keys in order is larger.

Where the time goes (`perf`, 100 000 keys): about 45% in the program, 32% in libc (`malloc`,
`free`, `memmove`) and 23% in the kernel. Every page read is a `pread` into a new `Bytes`, a
CRC-32 and a check of its entries, and every key compared is a copy; bbolt reads the mapped file
in place. Single commits are bound by the two syncs.

## Differences from bbolt

No memory mapping; no `ForEach`; no fill factor (keys that come in order fill pages, others split
them in halves); a transaction keeps its changes in memory until `commit`, so load large data in
batches; the whole free list is written at every commit; other file format.

## Tests

```sh
mizan pkg lock pkg/kv/tests
mizan run pkg/kv/tests                  # a few minutes; a native build takes seconds
mizan build pkg/kv/tests --release -o kv_tests
KV_TEST_SCALE=15 ./kv_tests             # more random cases

mizan build pkg/kv/killtest --release -o killtest
mkdir -p /tmp/kv && ./killtest drive ./killtest /tmp/kv 250
```

- Random operations against a map, with reopening and held snapshots.
- On `Fs.fake()`: a failure at every write, sync and rename, followed by a power cut (`crash()`) or
  not; for every operation, images in which each 512-byte sector written since the last sync has
  landed, is lost or is torn; one store through hundreds of crashes; a damaged meta page after a
  cut-off commit; `backup` and `compact` cut off at every step.
- 3000 copies with flipped bytes, truncations, zeroed and misplaced pages, and 5000 changed pages
  with a matching checksum.
- `killtest`, on a real file: a writer killed with `kill -9` at random times and the store compared
  with what its commits make. It tests a process that dies, not a power cut.

## Benchmarks

```sh
mizan build pkg/kv/bench --release -o kvbench && ./kvbench DIR 100000
```
