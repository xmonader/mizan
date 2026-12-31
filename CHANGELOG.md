# Changelog

What each version added. The current state of every area is the [Status](README.md#status) table in
the README.

## Unreleased

- Native programs on Windows (C backend) have tasks, networking and TLS, files, processes, standard
  input and the other capabilities of the system; only Unix sockets are refused.
- **Behaviour change:** on Windows, `Command` and `process.run` refuse batch files (`.bat`, `.cmd`),
  which only `cmd.exe` runs; `mizan run`'s `process.run` started them before.
- `pkg/image`: reads PNG, JPEG and GIF, writes PNG and baseline JPEG, resizes, and applies the
  orientation of Exif.
- `pkg/tui`: full-screen terminal programs, with a screen buffer that writes only differences,
  layout, keys, mouse, lists, tables and text fields, and a log viewer as its example.
- `pkg/http2`: HTTP/2 servers and clients, over TLS by ALPN or in clear text, with streams that run
  at once, flow control, trailers, graceful stop and limits against the known attacks.
- One port serves HTTP/2 and HTTP/1.1 (`serve_tls_with_http1`), and `pkg/webh2` does so for a
  `pkg/web` App. For programs with their own accept loop, `HttpServer.serve_connection` serves one
  accepted connection.
- For full-screen terminal programs: `In.ready(within)`, `Out.height()`, and `Out.set_screen`, which
  restores the terminal at exit, panic, signals and stop. Raw mode is now also undone when a signal
  ends the program.
- `pkg/brotli`: Brotli decompression with a limit, and compression. `pkg/web`: `compress` sends Brotli to
  clients that take it, else gzip; it replaces `gzip`.
- `mizan build` leaves no temporary files behind when it is interrupted.
- Fixed: one task can read a TLS stream while another writes it; before, the second got "the TLS
  stream is in use by another task".
- In a native program a call that blocks its thread (a file on a slow disk, a FIFO, a full standard
  output, a name lookup, `Process.run`) stops only its own task; before, timers and other tasks could
  wait for it. The same for a foreign function marked `@blocking`, and for `sleep` in an actor handler.
- `pkg/brotli`: Brotli decompression with a limit, and compression. `pkg/web`: `compress` sends Brotli to
  clients that take it, else gzip; it replaces `gzip`.
- `mizan build` leaves no temporary files behind when it is interrupted.
- `pkg/proto`: Protocol Buffers: the wire format, a parser of `.proto` files, a generator of Mizan
  records and codecs, the JSON mapping and the well-known types.
- `pkg/fuzzy`: `fuzzy_search` is about twenty times as fast on large lists, with the same results.
- Base64 encodes a long input about twice as fast again.
- `std.csv` writes nearly twice as fast.
- Fixed: in `std.regex` a repeated part that prefers to match nothing, such as `(a*?)+`, no longer
  lets a longer way win.
- `Bytes.slice_text` and `Bytes.append_text`.
- `std.json` is two to three times as fast again in both directions; a float with few digits is
  turned into text much faster in compiled programs.
- The deadline of a scope ends every wait inside it at once: `sleep`, `select`, channels, `join`,
  `ask`, child processes, file locks, watchers. So does a task that fails, for its siblings and the
  body of the scope. A fake clock counts deadlines in its own time.
- `std.csv` parses two and a half times as fast.
- `std.json` parses twice and writes two and a half times as fast.
- Base64 encoding and decoding are three to four times as fast.
- `std.regex` has Unicode classes: `\p{L}`, `\p{Greek}`, `\P{..}`.
- `std.regex` has the word boundaries `\b` and `\B`.
- `std.regex` searches with a DFA: twenty times as fast on searches through long texts and many
  lines, about as fast as CPython or faster. `compile` does more work, 0.1 to 1 ms.
- `Bytes.from_latin1`. The bytes of a literal (`from_text`, `from_latin1`, `embed_bytes!`) are static
  data, made once and shared.
- `pkg/jsonrpc`: JSON-RPC 2.0 server and client with batches, limits, two framings and HTTP.
- `pkg/mcp`: Model Context Protocol 2026-07-28 server and client, also speaking 2025-11-25, over standard input and streamable HTTP.
- `pkg/cbor`: CBOR (RFC 8949): every form of the wire, preferred and deterministic encoding, limits, JSON conversion.
- `pkg/msgpack`: MessagePack with the timestamp extension, limits and JSON conversion.
- `pkg/config`: settings from defaults, `.env` files and the environment.
- `pkg/graph`: traversals, shortest paths, topological order and components.
- `pkg/walk`: walks a directory tree as `.gitignore` files say, checked against git.
- `pkg/fuzzy`: scored fuzzy search with the positions of the matches.
- Server-sent events: `std.http` writes them (`start_events`, `send_events` with heartbeats) and
  reads them with reconnection (`HttpClient.event_source`); `pkg/web` has `App.with_events`.
- `Bytes` has `append_slice`, `append_back` and `match_length`; reading `u32_le` and its like is one
  machine load natively. `std.compress` decompresses two to four times as fast.
- `pkg/schedule`: retry policies, five-field cron with time zones and a stated rule for daylight
  saving, and a runner of periodic jobs.
- `pkg/cache`: a bounded cache with LRU and frequency-based admission, expiry, costs and
  single-flight loading shared between tasks.
- `embed_text!("path")` and `embed_bytes!("path")` put a file of the project into the program.
- `std.compress` has Zstandard: `Zstd.compress` and `Zstd.decompress` with a size limit.
- `pkg/html`: an HTML5 parser, CSS selectors, writing and an allow-list sanitiser.
- A type that lacks a trait gives one error, with the reason down to the innermost type: "`List[T]`
  implements `Show` only when `T` does, and `Opaque` does not".
- A static function can be called on a type with its arguments: `List[Int].decode(text)`,
  `Tree[Int].Empty`, `Map[String, Int].empty()`; arguments left out are inferred, or M0109.
- `std.binary` and `@derive(Binary)`: a compact binary form of values that can gain fields later.
- `Float64.to_bits` and `Float64.from_bits`.
- `pkg/readline` edits lines on a terminal, with history, completion and multi-line input.
- `sys.stdin` has `read_some` and `set_raw` (raw mode of a terminal), and `sys.out` has `width`.
- `std.watch` tells when files change: inotify on Linux, looking at intervals elsewhere.
- `mizan run --watch` and `mizan test --watch` run again when a source file changes.
- `std.ini` reads and writes INI files.
- `std.unicode` normalizes text (NFC, NFD, NFKC, NFKD), splits it into grapheme clusters and folds case.
- `std.net` has `IpAddr` and `IpNetwork`, and `net.lookup` gives the addresses of a name.
- `std.encoding` has `Base32`.
- FFI: C structs in `foreign` blocks (checked against the header, also passed by value), callbacks
  into Mizan, `mizan bind` to draft a block from a header, functions of SQL in `pkg/sqlite`, and
  `pkg/zlib` ([docs/ffi.md](docs/ffi.md)).
- `std.stats`: exact sums, mean, median, variance, standard deviation and quantiles.
- `List` has `group_by`, `partition`, `min_by`, `max_by`, `permutations` and `combinations`; `Map`
  has `first`, `last` and `range`.
- `Float64` has `log2`, `log1p` and `expm1`.
- `std.crypto` encrypts (AES-256-GCM, ChaCha20-Poly1305, XChaCha20-Poly1305, nonces made by
  `seal`), agrees on keys (X25519), makes, reads and writes RSA, ECDSA P-256 and Ed25519 keys and
  signs with them, and has `InsecureMd5` ([docs/crypto.md](docs/crypto.md)). Not audited.
- Foreign declarations of variadic C functions (`...`), one fixed argument list each; `pkg/sqlite`
  opens in SQLite's defensive mode.
- Built-in methods and static functions accept argument names, each in its place.
- A resource still buffered in a channel drops when the channel's last end goes away.
- `HttpClient.upload(net, call:, length:)` sends a streamed body with `content-length`, and
  `pkg/s3` streams files with it.
- `std.process` has `Command` ([docs/process.md](docs/process.md)): environment, directory, input,
  captured or line-by-line output, time and size limits, pipelines, and process groups that end with
  the child. `process.only` narrows to named programs and `Process.fake` stands in for tests.
- New packages: `pkg/smtp` (sending mail), `pkg/oauth` (OAuth 2 and OpenID Connect client) and
  `pkg/s3` (S3 objects with Signature V4).
- `pkg/sqlite` refuses SQL that would open other files or load code unless `attach` is set, opens a
  database inside the directory of an `Fs` capability (`open_in`), and a dropped pool closes its
  connections (tasks borrow from it through `share()`).
- `fs.real_path(path)` gives the resolved absolute path of a file.
- `mizan fmt` formats `@trusted` modules, `foreign` blocks and `@export`; `mizan build --lib` prints
  link arguments that work.
- Traits can have type parameters (`trait Convert[T]`), so that a type can implement a trait once for
  each argument, with bounds (`T: Convert[U]`), `dyn Convert[Int]`, contracts and laws; `dyn` also takes
  traits with associated types (`dyn Source[Item = Int]`) ([docs/traits.md](docs/traits.md)). `From` is
  now an ordinary trait, also for generic impls. **Breaking:** an impl gives the parameters of a method
  the names that the trait gives them, unless there is only one (`M0701`): a call that named an argument
  got the wrong one before. An impl for `List[Int]` no longer applies to a `List[String]`.
- `for` loops run over types of your own that implement `Iter` of the new `std.iter`, which also has lazy
  `map`, `filter`, `take`, `zip`, `enumerate`, `chain` and others. `file.lines()`, `file.chunks(size)` and
  `sys.stdin.lines()` read input of any size in constant memory ([docs/iteration.md](docs/iteration.md)).
- A chain of lazy iterators written in one expression (`xs.iter().filter(f).map(g).fold(0, f: h)`) runs as
  the loop one would write by hand, at the same cost, and the prover accepts it
  ([docs/iteration.md](docs/iteration.md#what-a-chain-costs)).
- A method may be named like a keyword (`fn or(self, other: Self)`). `mizan fmt` keeps comments inside
  method chains and import lists in their places. The prover accepts a call that changes two fields of
  one list or map element, and checks its invariant when both are written.
- The interpreter (`mizan run`, `mizan test`, the REPL and macros) runs a lowered form of the program
  and is several times faster ([docs/interpreter.md](docs/interpreter.md)). A closure in it keeps only
  the variables it uses, as in compiled programs: a `Sender` that is merely in scope where a closure
  is made no longer keeps its channel open.
- The command line ([docs/cli.md](docs/cli.md)): options may stand before or after the path, a command
  without a path uses the project around the current directory, `mizan help <command>` explains each
  one, unknown commands and options come with a suggestion, and there are `--version` and
  `mizan completion bash|zsh|fish`. For `run` and `profile`, `--` ends mizan's options and is not
  passed to the program.
- `mizan build` makes a fast development build unless `--release` or `-O1` to `-O3` is given: the runtime
  is compiled once and cached, the program on several cores, a small one with `-O1` unless `-g` is given.
  On a terminal it says that `--release` makes a fast program. A change to one function of a large program
  that keeps its number of lines recompiles only a part of it. `-O0` now has an
  effect with the C backend ([docs/native.md](docs/native.md)).
- `mizan debug` builds a program and starts gdb or lldb on it with Mizan values, names and frames only
  (the lldb printer is untested).
- Compiled programs can be debugged: lines and variables point at the Mizan source, `tools/mizan_gdb.py`
  prints values in gdb, and `MIZAN_BACKTRACE=1` adds the Mizan calls to a panic
  ([docs/debugging.md](docs/debugging.md)).
- Compiled programs search long needles in linear time, and `r.field = r.field + x` appends in place.
- `mizan doc`: documentation of a project, its packages and the standard library as searchable HTML,
  JSON or terminal text, made from the `//` comments above declarations; `--check` compiles and runs the
  samples in them ([docs/doc.md](docs/doc.md)). Hover in the language server shows the comments.
- The built-in types (`String`, `List`, `Map`, the capabilities, ...) have documentation pages, one
  line of text for every method and a checked sample per type.
- `mizan test --coverage`: the lines and branches that ran (`if`, `match`, `select`, `while`, `and`, `or`, `?`), as a table, marked source and lcov
  (interpreter only, [docs/coverage.md](docs/coverage.md)).
- `mizan profile`: the time spent in each Mizan function, with folded stacks for flame graphs
  ([docs/profile.md](docs/profile.md)).
- Unix domain sockets: `net.connect_unix` and `net.listen_unix`, confined to a directory with
  `net.under(dir)` ([docs/net.md](docs/net.md#unix-domain-sockets)).
- `Net.fake()` has UDP, and its streams have a `local_addr` and a `peer_addr` ([docs/net.md](docs/net.md#netfake)).
- `Float64.pow` gives the same bits on every system and backend.
- FFI: `out` parameters are returned as results, `CBytes`/`CText` with `n: CInt = len(data)`,
  `Option[CStr]`, `Ptr.copy_bytes` and `copy_cstr`, `CFloat`, `CUInt`, `CChar`, up to twelve integer
  arguments, constants checked against a C header, and a library without a development link is
  linked by its versioned file. One C symbol declared with two signatures is an error (M0129).
  `mizan audit` lists the C parameters and the constants ([docs/ffi.md](docs/ffi.md), with a tutorial).
- `pkg/sqlite`: SQLite through the system's library, with the interfaces of `pkg/sql`.
- Messages name what to write for the syntax and names of other languages (`&&`, `x => ...`, `c ? a : b`,
  `P { x: 1 }`, `int`, `println`, `.length()`, `null`, ...), and say when a name is a reserved word.
- `fn(inout n) => n += 1`: the body of a function value may be one assignment or `assert`, like an arm.
- `mizan fmt` keeps a comment between the elements of a list or tuple, the arguments of a call, parameters,
  `with` updates and `|>` stages where it was written; such a list has one element per line.
- Two `inout` places of one call may be different fields of one variable: `swap(inout p.a, b: inout p.b)`,
  `self.log.add(inout self.next)`. Invariants are checked when both are written, also by the prover.
- `import std.url.{Url as WebUrl}` gives an imported type, trait, function, constant, macro or variant
  another name, so a module can use its own `Url` next to the one of the library. A variant can be
  imported by itself. `mizan pkg diff-api` shows imported types with their module
  ([docs/DESIGN.md](docs/DESIGN.md#modules)).
- `@derive` works on generic records and enums, and in std modules. `@derive(Json)` accepts `Float64`,
  `Map[String, V]`, `Secret[T]` and refinement and distinct types, uses the default values of fields
  for missing keys, takes other names (`Json(user_id: "userId")`) and says where an error is. It
  implements the new trait `std.json.JsonData`. **Breaking:** `JsonValue` and `json_parse` are gone,
  use `std.json.Json` ([docs/macros.md](docs/macros.md#built-in-macros)).
- A refinement type no longer has a trait through its base type when the trait makes values of `Self`:
  `T.make(500)` could give a `Percent` of 500 (M0701, write an `impl` for the refinement).
- Several `impl` blocks of one generic type each keep their own bounds.
- Two modules may declare the same name: a type, variant, function, constant or trait is visible only
  where it is declared or imported. A program can have its own `TempDir`, `Url` or `Path` next to those
  of the library, and private helpers of one name in several modules (M0104 before). Importing two
  equal names is M0123 ([docs/DESIGN.md](docs/DESIGN.md#modules)).
- `sys.err` writes to standard error; an `Out` has `write_bytes` and `is_terminal`.
- `Fs` creates and removes directories and reads and sets permissions and modification times;
  `std.file` copies files and makes temporary files and directories.
- `sys.signals` reports Ctrl-C and SIGTERM, and `HttpServer.with_signals` shuts a server down on them.
- `clock.sleep` in a task lets the other tasks run, and `clock.yield_now` gives up the turn.
- `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `sinh`, `cosh`, `tanh`, `cbrt`, `hypot` and
  `Float64.e`, with the same bits in every backend.
- `net.listen` holds 1024 connections and `net.listen_backlog` sets the number. A scope's deadline
  ends waits on sockets inside it. `Net.fake()` is an in-memory network for tests.
- `std.http` has a cookie jar for the client, and `std.multipart` reads `multipart/form-data` as it
  arrives and writes it.
- M0208 for an argument that changes what the call changes names the call to bind with `let`.
- `old(x.len())` and other scalar `old(...)`s that cannot panic are computed at entry, without
  copying `x`: such a postcondition no longer makes a loop of calls quadratic.
- Default values: `fn f(a: Int, sep: String = ",")` and `record R { n: Int = 3 }`. A default value is a
  constant, never a capability; in a trait the declaration gives it (M0132,
  [docs/DESIGN.md](docs/DESIGN.md#default-values)). `mizan pkg diff-api` counts a new parameter or field with
  a default value as compatible.
- Strings of several lines between `"""` and `"""`, without the indentation of the closing one, and raw
  strings `r"\d+"` and `r"""`, without escapes and interpolation ([docs/DESIGN.md](docs/DESIGN.md#strings)).
- Or-patterns: `1 | 2 =>`, `Some("a" | "b")`, `Moved(by: n) | Scrolled(lines: n, ..) =>`. Every
  alternative binds the same names with the same types (M0403) and must be reachable. A name bound twice
  in one pattern is an error (M0104).
- `s.len()` on a long `String` no longer scans it each time, and `slice` no longer scans from the
  start: loops over a string by position are linear in every backend, and so is appending to a
  `String` in the interpreter.
- A method result passed to a generic `sink` parameter no longer moves the receiver.
- `std.http`: a full server closes the connection that has waited longest for a request to make
  room for a new client. 300 half-open connections against a limit of 256 delayed an ordinary
  request by 10 s before and 0.2 s now.
- `std.secret`: `Secret[T]` displays as `***`, also in panic and contract messages and in derived
  JSON. **Breaking:** `RedisConfig.password` is an `Option[Secret[String]]` (use
  `with_password`); the Postgres password, web session keys, jwt HMAC keys and the TLS server key
  are secrets too.
- `std.crypto` verifies RSA, ECDSA P-256/P-384 and Ed25519 signatures with `PublicKey` (PEM, DER
  or JWK; weak keys refused; not independently audited).
- `std.password`: Argon2id password hashing in PHC format, written in Mizan (not independently
  audited).
- `pkg/kv`, an embedded, transactional, ordered key-value store in one file (a copy-on-write
  B+tree, one writer and many readers, checksums throughout), and `examples/kvtool` over it.
- A trait's default method is checked with the imports of the trait's module. `unwrap_or` on an
  Option or a Result suggests `.or(x)`.
- A library package needs no `src/main.mz`.
- `/=` and `%=`; a `match` or `select` arm body can be one assignment without braces; a `match`
  on several lines inside `"${...}"`; `\u{...}` in string literals.
- `ln`, `exp` and `log10` on Float64, bit-identical in the interpreter, C, LLVM and wasm.
- **Breaking:** record fields are private to their package unless marked `pub` (M0140). The packages
  under `pkg/` mark the fields their users need. `mizan pkg diff-api` compares only `pub` fields.
- `inout` in function types: `fn(inout Conn) -> R`, for lambdas and for functions used as values,
  with the same exclusivity rules as other calls. `pkg/sql` has `transact(inout db, work: fn(inout
  c) => ...)`.
- The LLVM backend compiles generic impls as the other backends do: methods of a bounded type
  parameter inside one, and impls for `List`, `Map`, `Option` and `Result`, no longer give M1300.
- A type parameter is now inferred from associated-type bounds (`T: Transaction[Db = D]`), also
  through a generic impl. One with a bound that nothing infers is an error (M0109); before, it
  silently became `Unit` and the program could panic when run.
- Open files: `std.file` has `File`, a resource closed when its owner drops it, with `read_at`,
  `write_at`, `len`, `set_len`, `sync`, `sync_data` and advisory shared and exclusive locks;
  `Fs.sync_dir` makes new and renamed files durable, `Fs.fake()` has the same and `crash()` loses
  what was not synced ([docs/stdlib.md](docs/stdlib.md#stdfile-open-files-all-backends-but-wasm)).
  `FileInfo` has a new field `is_link`.
- `net.tls_upgrade(stream, server_name, config)` starts TLS on an open `TcpStream`, for protocols
  that negotiate it (PostgreSQL, SMTP). It verifies the certificate and name and refuses a stream
  holding unread bytes ([docs/tls.md](docs/tls.md)).
- A task that waits for a socket or for standard input now wakes as soon as it is ready, instead of
  trying again after 0.2 to 13 ms. A request and reply over loopback went from about 2,400 to over
  20,000 round trips a second, and idle connections use no processor time. `close()` wakes the tasks
  waiting on the socket.
- Standard input: `sys.stdin` (`In`) with `read_line`, `read_text` and `read_bytes`, in the interpreter and
  in C and LLVM builds on Unix ([docs/stdlib.md](docs/stdlib.md#input)). `In` is a new capability kind for
  packages. Breaking: `In` is now a built-in type name.
- Much of the built-in library is written in Mizan instead of twice, in C and in Rust: the `Int`, `String`,
  `List`, `Map`, `Set` and `Bytes` helpers, the draws of `Rng` and `SecureRandom.int_in`. Results, panic
  messages and reported locations are unchanged, and a seed gives the same draws. Native programs run some
  of these helpers up to about 1.3x slower. `mizan run` interprets them, which makes a program that spends
  its time in them much slower there: often 5x to 50x, and more for a loop such as `checked_sum`.
- A larger standard library ([docs/stdlib.md](docs/stdlib.md)):
  - `Bytes`, a compact byte string in every backend, with slicing, searching and fixed-width integers.
  - `std.toml` (TOML 1.0), `std.csv` (RFC 4180), `std.cli` (declarative arguments with help and suggestions),
    `std.path` (lexical paths), `std.heap`, `std.deque`, `std.compress` (DEFLATE, zlib and gzip, with a
    bound on the output size) and `std.encoding` (hex, base64, base64url, percent-encoding).
  - `std.crypto`: SHA-256, SHA-512, SHA-1 (old formats only), HMAC, HKDF-SHA-256, CRC-32 and constant-time
    equality. Not independently audited.
  - `SecureRandom` (`sys.random`): random bytes from the operating system, separate from `Rng`.
  - `Clock`, `Rng`, `Env`, `Fs`, `Process`, their fakes and `std.log` in C and LLVM builds on Unix (was
    `M1004`/`M1304`), and `write_bytes` and `append_bytes` on `Fs`.
  - Parts of `std.bigint`, `std.time` and `std.decimal` are proved; docs/stdlib.md lists what is and is not.
- Breaking: `Fs.read_bytes` and the sockets of `std.net` and `std.tls` carry `Bytes` instead of `List[Int]`
  (`to_list()` and `Bytes.from_list` convert).
- Breaking: methods can take `inout self` and change their receiver, called without a marker (`d.push_back(1)`).
  One call cannot reach the same value twice (`M0208`). `Heap` and `Deque` work this way.
- Breaking: verbs of the library change a `var` in place (`sort`, `reverse`, `dedup`, `append`, `merge`) and
  participles return a new value (`sorted`, `reversed`, `deduped`, `concat`, `merged`). Second names are gone:
  `Duration` has `add` and `sub`, `String.find` is `index_of`, `read_rest` gives `Bytes`, `sum` returns a number and
  `checked_sum` an `Option`. The rules are in [docs/stdlib.md](docs/stdlib.md).
- Breaking: `Eq`, `Ord` and `Hash` are built-in traits, needed as bounds on type parameters that are compared,
  sorted, hashed or used as `Map` keys. `impl Ord` can give an `order_key`; `Heap` follows `Ord` and takes no function.
- Breaking: an unused value is an error (`M0211`, was the warning `W0101`). `print` and `print_line` return `Unit`; a
  failed write ends the program with exit code 1, and `sys.out.flush()` returns the error.
- Breaking: `std.http` is rewritten over `Bytes`: a router, a header type, keep-alive, redirects, gzip, concurrent
  connections, deadlines for whole requests and calls, streamed bodies and strict parsing. A handler that
  panics ends only its connection, and `HttpServer.with_stop` stops a running server.
- `s.spawn_isolated(f)` contains a panic: `join` gives `Result[T, TaskPanic]` and the siblings go on. `s.cancel()`
  cancels a scope's tasks.
- A refinement or invariant is checked again after every change in place, so `pop` can no longer empty a `NonEmpty`.
- A constant can hold any plain value or function and is evaluated once. `r.f(x)` calls a function stored in a field.
- Native programs are faster: numbers are unboxed, strings, records and maps change in place, and maps and sets
  no longer copy everything on an insertion ([docs/native.md](docs/native.md) has the measurements).
- Printed output is seen before a program waits, and line by line on a terminal.
- Fixed: a `Unit` block that ended in a call such as `m.remove(k)` gave that call's value instead of `()`; the
  predicate quoted in a refinement message could lose a parenthesis.
- Fixed: native programs leaked the values an expression had computed when `?`, `return` or `break` left it.
- The interpreter no longer copies an `inout` argument on each call (except for a function with `ensures`, a
  variable holding a resource, and actor state).
- Fixed: in C and LLVM builds a `while` with `decreases` inside another loop could panic with "measure did
  not decrease" on correct programs; in LLVM builds a `for` over a list inside another loop could do nothing
  after its first run.
- Fixed: a constant could share its internal id with the last expression parsed, so a correct program could
  fail to run or build.
- Fixed: tasks can use fake, seeded and narrowed capabilities made outside them under `mizan run`;
  `DateTime.from_unix_millis` no longer overflows near the smallest `Int`; tasks of the parallel schedule
  no longer race when they number sockets.
- Resource types are finished ([docs/resources.md](docs/resources.md)). Storing into a field or element
  (`p.h = r`, `xs[i] = r`, `t.0 = r`) moves the value in and drops the old one first (was M0487). A generic
  function may take a resource type for `T` when its body, checked with `T` affine, moves, borrows and drops
  `T` values without copying one; otherwise the call is M0486 with the reason. A panic now unwinds: every
  scope and call it leaves drops what it still owns, innermost first, up to the task, scope, test or `main`
  that ends it; a `drop` block that panics during unwinding becomes a note on the first panic. A cancelled
  task drops its resources at its next blocking point, and a blocked `send` drops the value it was handing
  over. The LLVM backend supports resource types (was M1300), with the same order as the C backend; the
  native runtimes keep a per-task stack of owners that a panic unwinds. New conformance programs 250-259.
- Breaking: `188_resource_panic.mz` and programs like it now run the `drop` blocks of the resources a
  panic leaves (they used to be skipped).
- Platforms ([docs/platforms.md](docs/platforms.md)). The whole test suite now also runs for AArch64 Linux,
  cross-compiled and run under qemu-user by `tools/test-aarch64-qemu.sh`, with the native and LLVM
  differential tests building real AArch64 executables (`AARCH64_TEST_CC` picks another C compiler for them;
  build scripts link with the host's `cc`). GitHub Actions CI (`.github/workflows/ci.yml`) builds,
  runs clippy and runs the tests on Linux x86-64, Linux AArch64, macOS arm64 and Windows x86-64 (macOS and
  Windows are allowed to fail until they have passed once), plus the site checks and the Lean proof and link
  tests. `.github/workflows/pages.yml` deploys `site/` to GitHub Pages, replacing the `gh-pages` branch once
  Pages is set to "GitHub Actions".
- Native task switches use a small assembly routine on x86-64 and AArch64 instead of `ucontext` (deprecated
  on macOS, and a signal-mask system call per switch), in both schedules (also for the parallel workers'
  scheduler contexts); other Unix systems keep `ucontext`, and `-DMZ_UCONTEXT` forces it.
- The LLVM backend's module (for executables and `--lib` archives) carries clang's `target datalayout` and
  `target triple`, and the backend refuses hosts whose C convention does not match its by-value lowering of
  runtime values (Windows, architectures other than x86-64 and AArch64).
- Windows and macOS: the workspace compiles and passes clippy for `x86_64-pc-windows-msvc`,
  `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`, and `mizan.exe` links with MinGW-w64. Random bytes come
  from `BCryptGenRandom` on Windows; interpreter FFI opens `lib<name>.dylib` on macOS and is refused on
  Windows; native builds skip `-lm` on Windows hosts. The C runtime defines `_DARWIN_C_SOURCE` on macOS.
- The TLS system trust store is also looked for at FreeBSD's and Homebrew OpenSSL's bundle paths.
- Tests: the native, FFI and parallel tests skip on Windows; the wasm differential test skips when
  `clang --target=wasm32-wasi` cannot link (no `wasm-ld`); `tests/stdlib/91_tls_loopback.mz` no longer
  depends on whether the CPU has AES instructions.

- Sized integers are machine types ([docs/integers.md](docs/integers.md)). `Int8` .. `UInt64` are no longer
  prelude refinements of `Int`: each has its own width and signedness, `UInt64` covers 0..=2^64-1, and
  arithmetic is checked at the type's width (`integer overflow: 127 + 1 (Int8)`). The C and wasm backends give
  each type a run-time tag and compute on the C fixed-width types; the LLVM backend keeps them unboxed as
  `i8`..`i64`. Integer types never mix implicitly (M0304, which used to cover only `Int`/`Float64`); a literal
  takes its expected type and is range-checked (M0301).
- Saturating operators `+|`, `-|`, `*|` on `Int` and the sized types; the wrapping operators `+%`, `-%`, `*%`
  and `wrapping_add`/`sub`/`mul` now work on the sized types too.
- Conversions `T.from` (only when every value fits, M0302), `T.narrow` (panics), `T.try_from` (a `Result`),
  `T.wrapping_from`, `T.saturating_from`; `T.parse`, `T.MIN`, `T.MAX` for every integer type; `bit_not`; bit
  operations and shifts at the type's width, with an out-of-range shift amount panicking.
- Hexadecimal, binary and octal integer literals (`0xFF`, `0b1010`, `0o17`).
- `mizan prove` models the sized types with their bounds: overflow obligations at the type's width, exact
  saturating and wrapping arithmetic and conversions, bit operations through bit vectors
  (`tests/verify/ints_*`).
- FFI: the sized types are the C fixed-width types in `foreign` signatures and `@export("C")` functions.
- `@derive(Ord, Json)` support sized fields. Trait law tests generate sized values.
- Breaking: sized arithmetic no longer runs in `Int` (`Int8.try_from(a + b)` with `a, b: Int8` now panics when
  the sum overflows `Int8`; convert first with `Int.from`), and assigning across integer types
  (`let c: Int32 = n * 1000` with `n: Int16`) needs an explicit conversion. `Int64` now reaches
  `-9223372036854775808`.
- TLS 1.3 clients and servers in the interpreter: `std.tls` with `net.tls_connect`,
  `net.tls_connect_with` and `net.tls_listen`, `TlsStream`, `TlsListener`, `TlsError`, certificate
  chain and host name verification against the system trust store or a given CA bundle; and
  `https://` in `std.http` (`http_request_with`, `http_get_with`, `https_serve`, `https_serve_on`,
  `HttpError.HttpTls`). The new crate `mizan-tls` implements TLS 1.3 and its cryptography (X25519,
  P-256/P-384, AES-GCM, ChaCha20-Poly1305, SHA-2, HKDF, RSA and ECDSA, X.509) with the standard
  library only. It is checked against published test vectors and OpenSSL but has not been
  independently audited. TLS 1.2 is not supported ([docs/tls.md](docs/tls.md)).
- `std.http` URLs that are neither `http://` nor `https://` are reported as
  ``bad URL `...` (expected http:// or https://host[:port]/path)``.
- Macro repetition in `quote`: `$( ... )*` and `$( ... )+` with an optional one-token separator,
  over `List[Code]` values walked in lockstep, nested; errors M1110 (lengths differ), M1111
  (nothing to repeat) and M1112 (`+` over empty lists) ([docs/macros.md](docs/macros.md)).
- Macros returning `Type` and `Pattern`, used as `name!(...)` in type and pattern position;
  binders a pattern macro's own quote writes are hygienic.
- `pub macro fn` exports a macro to other modules of a project and to depending packages,
  imported with `import m.{name}`; private macros are M0110.
- The language server's hover on a macro use shows its expansion, and go-to-definition jumps to
  the `macro fn`.
- `mizan fmt` no longer prints `pub` twice on `pub macro fn`.
- A mechanized link between the Lean model and the Rust implementation (proof/README.md, "The link to
  the Rust implementation"): `MizanCore/Exec.lean` (`step?`, fuel-bounded `eval`, proved sound and
  complete against `Step`) and `MizanCore/Check.lean` (`typeOf?`, `checkProgram`, proved sound against
  `HasType`), built as the program `mizan-core-ref`; `mizan core FILE [ENTRY]` translates the Core subset
  of a Mizan program to its input; the differential tests `lean_link_programs` (every repository program
  in the subset, plus `tests/core/*.mz`) and `lean_link_random` (3000 generated programs, a third with a
  planted type error) compare it with the Rust checker and interpreter, and skip without `lake`.
- Core now traps on `Int.min % -1`, as the interpreter and the backends do (it used to give `0`).
- `Interp::call_fn` runs a function with no parameters and returns its value.
- The LLVM backend's rejection codes are now `M1300`-`M1306` (they were `M1100`-`M1106`, which
  clashed with the macro codes `M1101`-`M1109`).
- REPL notes that name a location of the generated session program show `<session>`, or `<input>:L:C`
  inside the current input, instead of `<repl>:L:C`.
- `mizan --help` lists `--trust-proofs` and the `build` flags `--backend`, `--target`, `-O<n>`,
  `--emit-llvm` and `--lib`.
- `mizan prove` accepts `Float64`: IEEE binary64 in SMT (`FloatingPoint 11 53`, round to nearest-even), with the
  run-time comparison order (false with a NaN, else the total order of the bits, so `-0.0 < 0.0`) and IEEE `==`;
  obligations for `to_int`, `clamp` and `format`. `==` on structures that hold floats, and generic instantiations
  with them, are rejected (M0910) ([docs/verify.md](docs/verify.md#floats)).
- Closures in verified code: a lambda that becomes a value is proved safe for every argument of its parameter
  types; `let`-bound lambdas are read at their calls; calls through other function values are opaque
  ([docs/verify.md](docs/verify.md#closures-and-function-values)).
- Trait method signatures may carry `requires`/`ensures`, now type-checked; `mizan prove` proves every impl against
  them and uses them at static, `dyn` and generic calls. They are not checked at run time.
- `@proved(laws)` on a trait impl or a module line proves the trait's laws for the impl (M0914 with a
  counterexample when one fails).
- `--elide-proved-checks` for `run`, `test` and `build`: omits the overflow (`+ - *`), list-read bounds, refinement,
  `assert`, loop invariant and measure, `requires`/`ensures` and record-invariant checks of functions whose every
  obligation (and everything they rely on) is proved in the proof cache for exactly that source. Proof cache
  entries now also record the SHA-256 of their query, which this option requires. Benchmark:
  [bench/proved_checks.mz](bench/proved_checks.mz) ([docs/verify.md](docs/verify.md#running-proved-code-without-its-checks---elide-proved-checks)).
- Parallel spawned tasks in native builds ([docs/parallel.md](docs/parallel.md)). Programs built with
  `mizan build` (C and LLVM backends) run tasks and actor handlers on a pool of worker threads
  (`MIZAN_THREADS`, else the available cores): an M:N scheduler with a shared queue for new tasks and
  one queue per worker for tasks it started, which never move. Channels, `select` with timeouts,
  deadlines, cancellation, actor mailboxes and `ask`, failure reporting and deadlock detection work as
  before. Values that cross between tasks (spawned closures, sent values, actor messages and replies,
  task results) are marked shared, which makes their reference counts atomic; other objects keep plain
  counts. ThreadSanitizer reports no race (the runtime annotates its coroutine switches). On a 4-core
  machine shared with other builds, `bench/tasks.mz` (16 CPU-bound tasks) ran 1.6x to 2.8x faster
  with 4 threads than with 1.
- The deterministic schedule is kept: `MIZAN_SCHEDULE=deterministic` at run time, or
  `mizan build --schedule deterministic`, runs tasks in the interpreter's order. `mizan run` and
  `mizan test` always use it, and the differential tests run native programs with it. In the parallel
  schedule the results of `join`, `map` and `par_map` are the same; the order of output between tasks
  is not. A spawn no longer runs the new task first, a failed task cancels its siblings at once
  (tasks not yet started do not run), and a scope whose body failed only because of that reports the
  task's panic. `--lib` builds and wasm stay single-threaded.
- `print_line` output of one task is never split by another's.
- The interpreter runs `s.par_map` on OS threads again (2.2x on `bench/par_map.mz` with 4 threads).
  The race that made it sequential was on the scope value held by the closure's environment; copies
  for workers now leave out scopes, tasks, channel ends, actors and sockets.
- Conformance programs 260-269 (parallel schedule), `bench/tasks.mz`, and tests in
  `crates/mizan-cli/tests/parallel.rs` that run them on 1 to 16 threads in both backends, a stress
  program, and ThreadSanitizer builds.
- Each task keeps its own resource owner stack in the parallel schedule too: a task that parked
  used to leave its owners on its worker thread, where the next task started there pushed onto
  them, so drops on panic and cancellation could run for the wrong task. `parallel.rs` now runs
  the resource programs 250-259 in the parallel schedule (C and LLVM, 1 to 16 threads).
- Networking in native builds (C and LLVM backends, on Unix): `sys.net`, `only`/`only_port`, TCP
  listeners and streams, UDP sockets, timeouts, `String.from_utf8`/`to_utf8` and all of `std.http`,
  with the interpreter's results, error texts and cooperative blocking in the task scheduler
  (`crates/mizan-codegen-c/src/net.c`; [docs/native.md](docs/native.md#networking)).
- TLS in native builds: the interpreter's TLS engine (`mizan-tls`) behind a C interface
  (`crates/mizan-codegen-c/tls/capi.rs`), compiled by the build script of `mizan-codegen-c` into a
  static library that the `mizan` binary embeds (about 14 MB) and links into programs that use
  `std.tls` or `https://`. `tests/stdlib/90`-`92` and `examples/http_hello.mz` now run as C and LLVM
  executables ([docs/tls.md](docs/tls.md#backends)). `--lib` builds reject TLS.
- The LLVM backend compiles `foreign "C"` functions (one C bridge per function, shared with the C
  backend through `mizan_codegen_c::foreign_call`) and `mizan build --backend llvm --lib` (exports
  defined in the IR, other symbols internalized above `-O0`). `M1303` and `M1306` now reject only
  what cannot be built.
- wasm32-wasi: scopes, tasks, `map_result`, deadlines, channels, `select`, actors and `par_map`
  (sequential) through the WebAssembly stack-switching proposal. A post-link rewrite
  (`crates/mizan-codegen-c/src/wasm_ss.rs`) gives the placeholder functions of `src/wasm/switch.c`
  `cont.new`/`resume`/`suspend` bodies; tasks run on continuations with their own shadow stacks,
  and panics in tasks, scope bodies and actor handlers are handled without unwinding. Such
  modules need `wasmtime run -W stack-switching=y`; modules without tasks are unchanged
  ([docs/wasm.md](docs/wasm.md#tasks-channels-and-actors-stack-switching)).
- wasm32-wasi: `fs.read_only().read_text` through the directories the host preopens (`wasmtime
  run --dir`), with Linux error numbers in messages; `nanosleep` through `poll_oneoff`.
- wasm32-wasi: foreign functions over numeric types are imports from the wasm module named by
  `lib` (`wasmtime run --preload`); `CStr`/`Ptr` are rejected with `M1203`
  ([docs/wasm.md](docs/wasm.md#ffi-imports-from-another-module)).
- New code `M1205`: networking on wasm32-wasi (WASI preview1 cannot open sockets). `M1200`-`M1202`
  and `M1204` are retired.
- `crates/mizan-cli/tests/net.rs` runs every program in the interpreter and as C and LLVM
  executables and requires the same output; `ffi.rs` covers the LLVM backend and wasm imports.
  New programs: `tests/stdlib/100`-`102` (TCP between tasks, network errors, UTF-8),
  `tests/conformance/240`-`241` (panics in tasks, nested scopes and actor handlers; deep recursion
  in tasks), `tests/ffi/wasm_import`.

## v0.7

- `dyn Trait` values with object-safety checks (M0720-M0724) and dynamic dispatch in the interpreter and the
  C, wasm and LLVM backends ([docs/dyn.md](docs/dyn.md)).
- Affine `resource record` types with `sink` parameters and deterministic `drop` at every scope exit, checked by
  an ownership pass (M0480-M0488), in the interpreter, C and wasm; the LLVM backend rejects them
  ([docs/resources.md](docs/resources.md)).
- A machine-checked type-safety proof of Mizan Core in Lean 4, with no `sorry` or custom axioms: progress,
  preservation, range and contract checks, determinism and no aliasing of mutable state
  ([proof/README.md](proof/README.md)).
- The website under [site/](site/README.md).

## v0.6

- An LLVM backend: `mizan build --backend llvm`, sharing the C backend's runtime ([docs/llvm.md](docs/llvm.md)).
- A WebAssembly target: `mizan build --target wasm32-wasi`, with its own freestanding C library
  ([docs/wasm.md](docs/wasm.md)).
- A signed package registry with an append-only Merkle log and version ranges: `mizan registry serve`,
  `mizan pkg publish`, `yank`, `transfer` ([docs/registry.md](docs/registry.md)).
- Associated types, generic impls with coherence checks, `From` in `?`, explicit type arguments, sized integer
  types and LSP code actions ([docs/types-v05.md](docs/types-v05.md)).

## v0.5

- Networking: `sys.net`, TCP, UDP, an HTTP/1.1 client and server, in the interpreter ([docs/net.md](docs/net.md)).
- Native concurrency with the interpreter's schedule, and `s.par_map` on real threads in native builds
  ([docs/native.md](docs/native.md), [docs/parallel.md](docs/parallel.md)).
- `mizan prove` over strings, maps, generics, list lambdas, `for`/`break`/`continue` and `?`, and
  `--trust-proofs` ([docs/verify.md](docs/verify.md)).
- C FFI: `@trusted` modules, `foreign "C"`, `@export("C")`, `mizan build --lib`, `mizan audit`
  ([docs/ffi.md](docs/ffi.md)).
- Trait default methods, `const`, the must-use warning for `Result`, LSP signature help, workspace symbols and
  semantic tokens, and a REPL that runs each statement once, with line editing, history and completion
  ([docs/types-v05.md](docs/types-v05.md), [docs/repl.md](docs/repl.md)).

## v0.1 to v0.4

- The checker, the reference interpreter and the `mizan` CLI (`run`, `check`, `test`), with the conformance suite.
- `mizan prove` with Z3 for `@total`/`@proved` code; projects and modules with `mizan.toml`; `mizan fmt`;
  channels and `select` on a deterministic scheduler.
- The language server (`mizan lsp`) and editor setups.
- The C backend (`mizan build`), macros and `@derive`, the package manager with path and git dependencies and
  `mizan.lock`, the standard library (strings, collections, time, JSON, regex, log, fakes), `std.bigint`,
  `std.decimal`, and the first REPL.
