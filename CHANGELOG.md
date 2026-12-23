# Changelog

What each version added. The current state of every area is the [Status](README.md#status) table in
the README.

## Unreleased

- Server and database stack ([docs/web.md](docs/web.md), [docs/db.md](docs/db.md), [docs/net.md](docs/net.md)).
  Native runtimes wait on sockets through one epoll (Linux), kqueue (macOS, BSDs) or poll set instead of
  polling, with a timer heap and reuse of finished tasks' slots and stacks. `std.http.serve(listener,
  handler:, config: ServerConfig)`: one task per connection, keep-alive and pipelining, HTTP/1.0,
  `Expect: 100-continue`, chunked request bodies, `Response.streaming`, idle/read/write timeouts,
  `max_connections` (503), refusal of conflicting framings (400) and other transfer codings (501),
  each request in an isolated task (a panic answers 500), graceful shutdown when the listener closes.
  `http_client(s, net:)` keeps connections alive per host and retries idempotent requests once on a
  stale one. New modules: `std.web` (routes with `:param` and `*rest`, 404/405, middleware `logger`,
  `recover`, `cors`, `body_limit`, JSON, cookies, forms, static files, `App.handle` for tests),
  `std.template` (escaped HTML templates with `if`/`elif`/`for`/filters), `std.sql` (shared values, rows,
  errors), `std.sqlite` (the system `libsqlite3`; connections and statements are resources),
  `std.postgres` (protocol 3.0 over `std.net`: SCRAM-SHA-256, extended queries with typed parameters,
  prepared statements, transactions, a pool), `std.scram` (SHA-256, HMAC, PBKDF2, base64; built-ins on
  byte lists). `scope.spawn_isolated` and `join_result`; socket `tag`, `cas_tag`, `is_closed`;
  `Out.flush()` in every backend. FFI: `inout Ptr[T]` and `CLong` out-arguments. `examples/web/todo.mz`
  is a JSON API on SQLite with an HTML page; `crates/mizan-cli/tests/web.rs` drives it and the server
  features over TCP in the interpreter and native builds, and `tests/db.rs` runs the PostgreSQL client
  against a throw-away `initdb` cluster (skipped without one). `bench/web/run.sh` measures hello-world
  requests per second and 10 000 idle connections against Go `net/http` and a minimal Python asyncio
  server; one run's numbers are in docs/web.md. Reason phrases for 303, 307, 308, 401 and 410.
  Limits: no HTTP/2, WebSockets, compression or multipart; request bodies are read whole; no PostgreSQL
  TLS or binary format; no SQLite pool; servers do not run in wasm. New tests: stdlib 150-156,
  conformance 290.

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
