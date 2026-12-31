# Native compilation (`mizan build`)

`mizan build` compiles a checked Mizan program (one file or a project directory) to portable C11 and
builds it with the system C compiler.

```sh
mizan build prog.mz                 # ./prog, a development build
mizan build myproject -o app        # a project: its `main` module is the entry point
mizan build prog.mz --release       # optimized (-O2); -O1, -O2 and -O3 choose the level
mizan build prog.mz --emit-c        # write prog.c instead of building
mizan build prog.mz --release -g    # optimized, with line numbers for a debugger (docs/debugging.md)
mizan build prog.mz --cc clang      # or CC=clang mizan build prog.mz
```

The C compiler is the one `--cc` or the `CC` environment variable names. Without them a development
build takes `clang` when there is one and `cc` otherwise, and an optimized build takes `cc`. The generated C
(`--emit-c`, and what an optimized build compiles) is one translation unit: the runtime (`crates/mizan-codegen-c/src/runtime.c`, embedded with
`include_str!`) followed by the program. It needs only the C standard library, `libm`, and on Unix
`pthread` (the program runs on a thread with a 1 GiB stack, like the interpreter). A program that
uses TLS (`std.tls`, or `https://` in `std.http`) is also linked with the TLS library described in
"Networking" below.

## Development builds and `--release`

Without `--release` or `-O1` to `-O3` (and with `-O0`), `mizan build` makes a development build, on both
backends:

- A program whose generated code is under 384 KiB (about a few thousand lines of Mizan) is compiled with
  `-O1`, keeping every call a frame of its own; a larger one, or any with `-g` or `-O0`, without
  optimization. The C is compiled in up to 16 units at the same time.
- The runtime is compiled apart and cached: the functions that programs spend their time in (memory,
  lists, maps, ordering, records, calls) with `-O1`, the rest without optimization, so that the first
  build does not wait for them.
- Every object is cached, so a build of an unchanged program only links, and the runtime stays cached.
  A function goes into the unit its name says, and the names in its code depend on it alone, so after a
  change to a function of a large program only its unit is compiled again. Changes that reach further:
  adding or removing lines (a development build records the line numbers, so the functions below in the
  same file change too), and a new declaration, text literal, record or field name (part of what every
  unit sees).
- The benchmarks in `bench/` run within about 1.5 times their `--release` time (`fib`, 30 times faster
  than the same program without optimization). An optimized program shows fewer variables in a
  debugger: `mizan debug`, or `mizan build -g`, shows all of them.
- On a terminal, `mizan build` says that it made a development build.

Both builds behave the same: the differential tests run every program as both. Tasks get 256 MiB of
address space for their stack instead of 64 MiB, because unoptimized frames are larger.

The cache is the folder `MIZAN_CACHE` names, else `$XDG_CACHE_HOME/mizan`, else `~/.cache/mizan`
(macOS: `~/Library/Caches/mizan`, Windows: `%LOCALAPPDATA%\mizan\cache`). `MIZAN_CACHE=off` turns it off.
An entry is found by the hash of the text compiled, the compiler (its path, size, time and version), the flags
and the variables that change what it reads (`CPATH`, `SDKROOT` and the like), and is used only while
the system headers it was made from are unchanged and its own hash still matches. A folder that another
user owns or can write to is not used. The folder is kept below 256 MiB (`MIZAN_CACHE_MAX_MB`); it can be
deleted at any time. The same input gives the same executable with and without the cache.

## How it works

- **Same value model as the interpreter.** A value is a 16-byte tagged word. Strings, lists, tuples,
  maps, records, variants, ranges and closures are heap objects with a reference count. Every mutation
  goes through a helper that copies a shared object first (copy on write, in place when the count is 1),
  so `var b = a; b.push(1)` never changes `a`. Literals, function values and variants without fields
  are immortal objects.
- **Variants with one field need no object.** The 16-byte word has room for it: the low byte of the
  tag word is the tag of the field's value, the 8-byte half is that value's payload, and the bits
  above name the variant. `Some(x)`, `Ok(x)`, `Err(e)` and variants such as `VInt(n: Int)` or
  `Name(text: String)` are built without allocating, and the reference of such a value is the
  reference of its field. Two of them nest without an object (`Ok(VInt(1))`); a third level and
  variants with two or more fields are objects; every reader takes both forms, and no program can tell them
  apart.
- **Small objects.** Records, variants, tuples, lists, strings, closures and `dyn` boxes of up to
  256 bytes are taken from, and returned to, per-thread lists of free blocks by size. Each block is
  an ordinary `malloc` block, so another thread may free it. Under AddressSanitizer, in libraries
  and on wasm every object is `malloc`ed and freed, so that use after free stays visible;
  `-DMZ_NO_POOL` does the same elsewhere.
- **Borrowing.** A parameter that is not `sink` or `inout` borrows the caller's value: the call
  counts no reference. So do the variables of a `for` loop, and of a `match` arm whose value cannot
  change under them (a temporary, or an arm that assigns nothing and passes nothing `inout`).
  Function values and `dyn` entries take over their arguments and release the borrowed ones after
  the call.
- **Scalars of known type are unboxed.** Where the static type (after monomorphization, and with
  refinement and `distinct` types resolved) is `Int`, `Float64`, `Bool`, a sized integer or `Duration`,
  the generated C reads and writes the payload of the value only and never counts references; the C
  compiler then keeps such variables in registers. Parameters and results of those types are passed as
  `int64_t` and `double`. List and `Bytes` indexing, pushes, record fields and tuple items use the static type too: one bounds
  check, one uniqueness test, a constant offset. No check is dropped. Elements stay 16-byte tagged
  words in memory, and values cross function values and `dyn` calls tagged.
- **Updates in place.** Besides `inout`, field and index updates and `push`: `s = s + a + b` and
  `place += text` grow a string nothing else refers to (with spare room, so a loop that appends is
  linear), and `x = x with { ... }` changes a record without invariants, or a map, once every new value
  is computed.
- **Maps and sets** are sorted sequences of entries under the interpreter's total order, cut into
  leaves of at most 128: a lookup is two binary searches, an insertion or removal moves part of one leaf (and, when a leaf
  splits or empties, part of the list of leaves). A `for (k, v) in m` loop reads the entries in place.
- **Generics are monomorphized.** Each function or method is compiled once per distinct substitution of
  its type parameters, so trait-static calls such as `T.empty()` and refinement checks of generic aliases
  are resolved at compile time.
- **Same checks, same messages.** Checked `Int` arithmetic (`__builtin_*_overflow` on GCC/Clang,
  portable checks elsewhere), division by zero, list bounds, missing map keys, `requires` (blaming the
  caller), `ensures`, record invariants (on construction, `with`, field writes, mutating methods and
  `inout` write-back), loop invariants and `decreases`, `assert`, refinement narrowing
  and the refinements around an in-place change, exhaustive `match`, the call depth limit of 10 000. Panic text, `where x = ...` notes and the source snippet are
  the interpreter's, byte for byte (source locations are rendered at compile time), and the exit status
  is 1. `main` returning `Err(e)` prints `error: main returned Err(e)` and exits 1.
- **Same output.** Value display (including floats as Rust prints them), map order (the interpreter's total order), stable sorting, string splitting/trimming with Unicode
  whitespace, argument parsing (`flag`, `positional`) and `read_text` errors follow the interpreter.
- **Same schedule, when asked.** Native programs run tasks in parallel by default (below). With
  `MIZAN_SCHEDULE=deterministic`, or when built with `--schedule deterministic`, tasks are coroutines
  (switched by the assembly routine or `ucontext`, below) on the program's one thread, driven by a C port of the interpreter's scheduler
  (`mizan-eval/src/sched.rs`): the same baton-passing points, the same FIFO ready queue, the same wake
  order, per-task `select` rotation, the same cancellation and the same deadlock report, so a
  concurrent program prints exactly what `mizan run` prints; the differential tests use this mode.
  Panics in tasks, scope bodies and actor handlers are caught with `setjmp`/`longjmp` and re-raised
  where the interpreter re-raises them. See "Concurrency" below.
- **Never wrong code.** A construct the backend does not handle is rejected with a coded diagnostic that
  names it, and nothing is built.

## Supported / not yet

| Area | Status |
|---|---|
| `Int`, `Float64`, `Bool`, `String`, `Unit`, tuples, `List`, `Map`, `Option`, `Result`, ranges | supported |
| records, enums (with named fields), `with`, field and index assignment, compound assignment | supported |
| refinement (`range`/`where`), `distinct` types, `T.check`, `T.parse`, `T.from`, `.value` | supported |
| functions, named arguments, `inout`, recursion, generics (monomorphized), traits and impls, `Self` | supported |
| `dyn Trait` values: vtables and dynamic dispatch (docs/dyn.md) | supported |
| closures (captured by value), functions and methods as values, `|>` pipelines | supported |
| `if`, `match` (guards, nested, literal, range and tuple patterns), `while`, `for`, `loop`/`break` value, `return`, `?` | supported |
| contracts: `requires`, `ensures`, `old`, invariants, loop invariants, `decreases`, `assert`, `forall`/`exists` | supported |
| built-in methods on strings, numbers, lists, maps, options, results, ranges, `Args` | supported (all the interpreter has) |
| `System` capabilities: `out`, `fs`, `args`, `clock`, `rng`, `random`, `env`, `process`, and the fakes `Clock.fake`, `Rng.seeded`, `SecureRandom.fake`, `Env.fake`, `Fs.fake` (docs/stdlib.md, "Capabilities") | supported on Unix (`os.c`: same results and error texts as `mizan run`) |
| projects (`mizan.toml`, modules, imports) | supported |
| `scope`, `spawn`/`join`, `map`/`map_result`, deadlines, cancellation, deadlock reports | supported: in parallel on worker threads, or in the schedule of `mizan run` (`MIZAN_SCHEDULE=deterministic`, see `docs/parallel.md`) |
| bounded channels: `send`, `try_send`, `recv`, `close`, close when the last sender is dropped | supported |
| `select` (fair rotation, `after` and `closed` arms) | supported |
| actors: `start`, `send`, `ask`, run-to-completion handlers, invariants, failures | supported |
| `s.par_map(xs, f)` (real parallelism on OS threads, see `docs/parallel.md`) | supported |
| networking: `sys.net`, `only`/`only_port`, TCP and UDP sockets, `std.http` (docs/net.md) | supported on Unix (same results and error texts as `mizan run`) |
| TLS 1.3 and `https://` (`std.tls`, docs/tls.md) | supported on Unix: the interpreter's TLS engine, linked as a static library |
| `foreign "C"` functions and `mizan build --lib` (docs/ffi.md) | supported |
| a built-in method the runtime lacks | `M1004` |
| anything the checker left unresolved for this backend | `M1009` |
| `mizan test` blocks and trait-law property tests | `mizan test --backend c` (or `llvm`, `wasm`, `all`): one build, one process per test |
| `lowercase` / `uppercase` | supported: full Unicode case mapping, as in the interpreter |

Known differences that cannot change output of a correct program: when `return`, `break`, `continue`
or `?` leaves an expression, the values it had computed are released, but a panic caught by a scope
releases only resources (memory, not behaviour; reference counts only ever err upward, which can cost
an extra copy but never shares a mutation). On non-Unix systems the program runs on the main thread's default stack.

## Concurrency

`crates/mizan-codegen-c/src/conc.c` is the native side of structured concurrency. It has two
schedules, picked when the program first uses a scope or a channel: parallel (the default) and
deterministic. `docs/parallel.md` describes the parallel one, what it guarantees and how values that
cross threads are shared; this section describes the deterministic one, which both share where not
said otherwise.

- **Scheduler.** Task 0 is `main`; each `s.spawn(f)` gets a coroutine with a 64 MiB stack (allocated
  lazily by the OS) and runs at once, the spawner going to the front of the ready queue. A switch between
  coroutines is a short assembly routine on x86-64 and AArch64 and `ucontext` on other Unix systems
  ([platforms.md](platforms.md#task-switching-in-native-builds)). A blocking
  operation (full `send`, empty `recv`, `select`, `join`, the end of a scope) records what it waits
  on (channel ids, or `2^40 + task id`) and hands the baton to the first ready task; a send, receive,
  close or finishing task moves the tasks waiting on it to the back of the queue. `select ... after d`
  waits with a deadline; when nothing can run and only timed waits remain the runtime sleeps until the
  earliest one. The deadline of the scopes around a task wakes it from any wait
  ([parallel.md](parallel.md#what-ends-a-wait)). When nothing can run at all, every waiting task is woken with
  `deadlock: every task is blocked` and one note per task, as in the interpreter. In the parallel
  schedule the same coroutines run on a pool of worker threads (`MIZAN_THREADS`, else the cores), a
  spawn queues the new task, and a started task stays on its worker. A call that blocks its thread is
  made on a helper thread there ([parallel.md](parallel.md#calls-that-block)).
- **Scopes.** The scope body is compiled inline under a panic catcher; `return` and `?` inside it
  give the scope's value. A task that fails cancels its siblings and ends what the body waits for. At
  the end of the scope the runtime cancels the unfinished tasks if the body failed, waits for every task, then reports, in the interpreter's order, the body's
  panic, a deadlock, the first task panic in spawn order, an unobserved actor failure, and an exceeded
  deadline. The call-depth counter, the active catcher and the actor-handler depth are saved and
  restored per task on every switch.
- **Channels** are ring buffers with ids numbered from 1 in creation order. Dropping the last copy
  of a `Sender` closes the channel (reference counting decides, as `Rc` does in the interpreter; the
  counts of channel ends, tasks, scopes and actors are atomic).
- **Actors** compile to one C function per handler that takes the fields as places; a message runs
  on the fields in place; a handler or an invariant that panics fails the actor, whose fields are then
  never read again. A
  panic marks the actor failed with `message (in handler `h` at file:line:col)`.

## Networking

`crates/mizan-codegen-c/src/net.c` is a port of the interpreter's `netcall.rs`: the `Net`
capability and its policy, TCP listeners and streams (with the read-ahead buffer that
`read_line` uses), UDP sockets, timeouts, and the same error values. Error texts follow Rust's
`std::io::Error` display (`Address already in use (os error 98)`) and addresses Rust's
`SocketAddr` display, so a native program prints what `mizan run` prints. Every socket is
non-blocking; an operation that would block parks its task until the descriptor is ready, as the
interpreter does, so tasks that wait on I/O are never reported as a deadlock. The waiting itself
is in `src/conc.c`: `epoll` on Linux, `poll` elsewhere (and on Linux with `-DMZ_NO_EPOLL`). In
the parallel schedule a parked task frees its worker thread for other tasks, as any blocked task
does, and one idle worker waits for all descriptors. `connect` (name resolution plus the
handshake) runs on a helper thread that closes a pipe the task waits on. `std.http` is Mizan code
and needs nothing more.

TLS (`src/tls.c`) uses the interpreter's TLS engine, `crates/mizan-tls`, through a small C
interface (`crates/mizan-codegen-c/tls/capi.rs`). The build script of `mizan-codegen-c` compiles
`mizan-tls` and that interface with the same `rustc` into a static library, which is embedded in
the `mizan` binary (about 14 MB, which is most of the binary's size) and linked only into programs
that use a TLS built-in. The engine runs over the program's non-blocking socket: its reads and
writes call back into the runtime, which parks the task while the socket would block. A
cancellation, a deadlock report or an actor handler's attempt to block is never raised inside the
engine (that would jump over its frames): the callback fails, the engine returns, and the panic is
raised by the runtime. See docs/tls.md, "Backends".

Networking and TLS need a Unix system; elsewhere the TLS library is not built (TLS is rejected
with `M1004`) and the socket functions panic.

## OS capabilities

`crates/mizan-codegen-c/src/os.c` is a port of the capability half of the interpreter's `stdlib.rs`.
`Rng` is the same PCG32 with the same rejection sampling, so a seed gives the same numbers;
`SecureRandom` is not `Rng`: `sys.random` calls `getrandom` / `getentropy` and panics without it. Fakes,
generators and narrowed file systems are counted objects shared by their copies and freed with the
last one; changing state has its own mutex, for tasks of the parallel schedule. `Process.run` spawns
with `posix_spawnp` (no shell), reads both pipes with `poll`, and every descriptor the runtime opens is
close-on-exec. Two differences from `mizan run`: `env.vars()` on an environment that is not valid
UTF-8 panics with a message (the interpreter aborts), and in the parallel schedule the numbers that
printing a capability shows (`<Rng(1)>`) follow the order in which tasks created them.

## Differential test

`crates/mizan-cli/tests/native.rs` builds every program in `tests/conformance/`, `tests/stdlib/`,
`examples/` and `crates/mizan-codegen-c/tests/programs/`, runs it, and requires stdout, stderr and exit status to equal
`mizan run` exactly; a program the backend rejects must be rejected with an `M1000`-range diagnostic.
It is skipped with a note when no C compiler is found. It prints its counts and every rejected
program. The binaries run with `MIZAN_SCHEDULE=deterministic`. Now:

- **359 programs compiled and matched the interpreter, 0 mismatches**, including every concurrent
  program (tasks, `map_result`, task panics, actors and their invariants and failures, deadlines,
  `select`, the deadlock report, cancellation, `par_map`), every resource program (drops on panic
  and cancellation among them), the networking programs
  (`examples/http_hello.mz`, `tests/stdlib/100`-`102`, TCP and UDP between tasks, errors and
  UTF-8), the capability programs (`tests/stdlib/35`-`45`, `53`, `103`-`114`) and the TLS programs (`tests/stdlib/90`-`92`, a TLS 1.3 server and client and HTTPS in
  one program, `tests/conformance/201`).
- none is rejected as unsupported.
- 77 programs are not run: they expect a compile error or are `mizan test` programs.

`crates/mizan-cli/tests/net.rs` runs each of its programs (TCP echo between tasks, UDP, HTTP
client and server in one program, chunked bodies from a Rust server, 400/413/431 from a Mizan
server, the `Net` policy) in the interpreter and as C and LLVM executables, and requires the same
output from all three.

## Benchmarks

The programs in `bench/`, built and timed by `bench/run.sh`: user CPU time of the whole process, the
smallest of five runs on a shared 12-core x86-64 machine (GCC 13.3, LLVM 18.1.3). `mizan run`
takes 2.0 s for `fib` and 1.8 s for `loops`.

| Program | C backend `--release` | LLVM `-O2` |
|---|---|---|
| `ints`: Collatz chains, primes by trial division, xorshift on `UInt32` | 137 ms | 133 ms |
| `lists`: a sieve of 2 000 000, a 120 x 120 matrix product, an insertion sort | 40 ms | 36 ms |
| `bytes`: reading, writing and pushing `Bytes` | 125 ms | 136 ms |
| `records`: fields of records in a list, `with` | 139 ms | 121 ms |
| `strings`: interpolation, 60 000 appends, `split`, `join` | 69 ms | 70 ms |
| `maps`: insert, look up, update, remove, iterate, 30 000 keys | 161 ms | 168 ms |
| `closures`: pipelines over 200 000 elements, `Option` chains | 66 ms | 69 ms |
| `compress`: `std.compress` over 4 MB | 767 ms | 763 ms |
| `loops`: 1 M `push`, `for` with map updates, a `map`/`with` pipeline | 70 ms | 94 ms |
| `fib`: `fib(30)`, 1.3 M checked calls | 4 ms | 5 ms |

Every check stays on: overflow, bounds, contracts, copy on write.

## Not done yet

- Unix sockets on Windows: a program that needs one is refused
  with `M1004` when it is built ([platforms.md](platforms.md), "Windows"). Native builds are tested on Linux (x86-64, and AArch64 under qemu); macOS is
  expected to work but has not been run ([platforms.md](platforms.md)).
- In the parallel schedule a started task never moves to another worker, and nothing preempts a
  CPU-bound task (docs/parallel.md, "Not done").
- A task's stack is 64 MiB (the main program's is 1 GiB): recursion close to the 10 000-call limit
  inside a task with very large frames could overflow it.
- Per-type layouts in memory: list elements, record fields and captured values stay 16-byte tagged words,
  also where the static type is a scalar.
- A pattern variable counts a reference in a `match` on a variable whose arm changes something,
  and `let` and field reads count one even where a borrow would do; building a tuple, a record or a variant of two or more fields allocates.
