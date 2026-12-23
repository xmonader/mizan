# Native compilation (`mizan build`)

`mizan build` compiles a checked Mizan program (one file or a project directory) to portable C11 and
builds it with the system C compiler.

```sh
mizan build prog.mz                 # ./prog
mizan build myproject -o app        # a project: its `main` module is the entry point
mizan build prog.mz --release       # -O2 (default -O1)
mizan build prog.mz --emit-c        # write prog.c instead of building
mizan build prog.mz --cc clang      # or CC=clang mizan build prog.mz
```

The C compiler is `cc` unless `--cc` or the `CC` environment variable says otherwise. The generated file
is one translation unit: the runtime (`crates/mizan-codegen-c/src/runtime.c`, embedded with
`include_str!`) followed by the program. It needs only the C standard library, `libm`, and on Unix
`pthread` (the program runs on a thread with a 1 GiB stack, like the interpreter).

## How it works

- **Same value model as the interpreter.** A value is a 16-byte tagged word. Strings, lists, tuples,
  maps, records, variants, ranges and closures are heap objects with a reference count. Every mutation
  goes through a helper that copies a shared object first (copy on write, in place when the count is 1),
  so `var b = a; b.push(1)` never changes `a`. Literals and function values are immortal objects.
- **Generics are monomorphized.** Each function or method is compiled once per distinct substitution of
  its type parameters, so trait-static calls such as `T.empty()` and refinement checks of generic aliases
  are resolved at compile time.
- **Same checks, same messages.** Checked `Int` arithmetic (`__builtin_*_overflow` on GCC/Clang,
  portable checks elsewhere), division by zero, list bounds, missing map keys, `requires` (blaming the
  caller), `ensures`, record invariants (on construction, `with`, field writes, mutating methods and
  `inout` write-back), loop invariants and `decreases`, `assert`, refinement narrowing, exhaustive
  `match`, the call depth limit of 10 000. Panic text, `where x = ...` notes and the source snippet are
  the interpreter's, byte for byte (source locations are rendered at compile time), and the exit status
  is 1. `main` returning `Err(e)` prints `error: main returned Err(e)` and exits 1.
- **Same output.** Value display (including floats as Rust prints them), map order (maps are sorted
  vectors under the interpreter's total order), stable sorting, string splitting/trimming with Unicode
  whitespace, argument parsing (`flag`, `positional`) and `read_text` errors follow the interpreter.
- **Same schedule, when asked.** Native programs run tasks in parallel by default (below). With
  `MIZAN_SCHEDULE=deterministic`, or when built with `--schedule deterministic`, tasks are coroutines
  (`ucontext`) on the program's one thread, driven by a C port of the interpreter's scheduler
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
| `System` capabilities: `out.print`/`print_line`, `fs.read_only().read_text`, `args` | supported |
| projects (`mizan.toml`, modules, imports) | supported |
| `scope`, `spawn`/`join`, `map`/`map_result`, deadlines, cancellation, deadlock reports | supported: in parallel on worker threads, or in the schedule of `mizan run` (`MIZAN_SCHEDULE=deterministic`, see `docs/parallel.md`) |
| bounded channels: `send`, `try_send`, `recv`, `close`, close when the last sender is dropped | supported |
| `select` (fair rotation, `after` and `closed` arms) | supported |
| actors: `start`, `send`, `ask`, run-to-completion handlers, invariants, failures | supported |
| `s.par_map(xs, f)` (on OS threads, see `docs/parallel.md`) | supported |
| a built-in method the runtime lacks (some `std` modules: clock, rng, fs fakes, env, process, log) | `M1004` |
| anything the checker left unresolved for this backend | `M1009` |
| `mizan test` blocks and trait-law property tests | not compiled: use `mizan test` |
| `lowercase` / `uppercase` | supported: full Unicode case mapping, as in the interpreter |

Known differences that cannot change output of a correct program: a temporary that is live when
`return`, `break`, `continue` or `?` leaves an expression early may be freed late or not at all (memory,
not behaviour; reference counts only ever err upward, which can cost an extra copy but never shares a
mutation). On non-Unix systems the program runs on the main thread's default stack.

## Concurrency

`crates/mizan-codegen-c/src/conc.c` is the native side of structured concurrency. It has two
schedules, picked when the program first uses a scope or a channel: parallel (the default) and
deterministic. `docs/parallel.md` describes the parallel one, what it guarantees and how values that
cross threads are shared; this section describes the deterministic one, which both share where not
said otherwise.

- **Scheduler.** Task 0 is `main`; each `s.spawn(f)` gets a coroutine with a 64 MiB stack (allocated
  lazily by the OS) and runs at once, the spawner going to the front of the ready queue. A blocking
  operation (full `send`, empty `recv`, `select`, `join`, the end of a scope) records what it waits
  on (channel ids, or `2^40 + task id`) and hands the baton to the first ready task; a send, receive,
  close or finishing task moves the tasks waiting on it to the back of the queue. `select ... after d`
  waits with a deadline; when nothing can run and only timed waits remain the runtime sleeps until the
  earliest one. When nothing can run at all, every waiting task is woken with
  `deadlock: every task is blocked` and one note per task, as in the interpreter. In the parallel
  schedule the same coroutines run on a pool of worker threads (`MIZAN_THREADS`, else the cores), a
  spawn queues the new task, and a started task stays on its worker.
- **Scopes.** The scope body is compiled inline under a panic catcher; `return` and `?` inside it
  give the scope's value. At the end of the scope the runtime cancels the unfinished tasks if the
  body or any task failed, waits for every task, then reports, in the interpreter's order, the body's
  panic, a deadlock, the first task panic in spawn order, an unobserved actor failure, and an exceeded
  deadline. The call-depth counter, the active catcher and the actor-handler depth are saved and
  restored per task on every switch.
- **Channels** are ring buffers with ids numbered from 1 in creation order. Dropping the last copy
  of a `Sender` closes the channel (reference counting decides, as `Rc` does in the interpreter; the
  counts of channel ends, tasks, scopes and actors are atomic).
- **Actors** compile to one C function per handler that takes the fields as places; a message runs
  on a copy of the fields, which replaces them only when the handler and the invariant succeed. A
  panic marks the actor failed with `message (in handler `h` at file:line:col)`.

## Differential test

`crates/mizan-cli/tests/native.rs` builds every program in `tests/conformance/`, `tests/stdlib/`,
`examples/` and `crates/mizan-codegen-c/tests/programs/`, runs it, and requires stdout, stderr and exit status to equal
`mizan run` exactly; a program the backend rejects must be rejected with an `M1000`-range diagnostic.
It is skipped with a note when no C compiler is found. It prints its counts and every rejected
program; at v0.7:

- **142 programs compiled and matched the interpreter, 0 mismatches**, including every concurrent program: conformance
  46, 47, 48, 50, 51, 53, 81-86, 88, 90, 91 (tasks, `map_result`, task panics, actors and their
  invariants and failures, deadlines, producer/consumer, `select` fan-in and timeouts, `try_send`
  backpressure, the deadlock report, draining a closed channel, sender drop, cancellation of siblings),
  `examples/inventory.mz`, `examples/tour.mz`, `examples/wordfreq.mz`, and
  `tests/programs/concurrency.mz` (channels, `select` with a `closed` arm, an actor, nested scopes).
  Conformance 120 and 123 add `par_map` results and a panic in a worker.
  Before this the backend rejected those 18 programs with `M1000`-`M1003`; no program is rejected for
  concurrency any more.
- **12 rejected as unsupported**, all `M1004` for `std` modules the C runtime lacks:
  `examples/http_hello.mz` (net) and `tests/stdlib` 35-42, 44, 45, 53 (clock, rng, fs fakes, env,
  process, log).
- 50 programs are not run: they expect a compile error or are `mizan test` programs.

## Benchmarks

Measured on the development machine (4 cores, GCC 13.3, `mizan` built with `cargo build --release`,
native binaries with `--release`), wall time of the whole process, three runs each:

| Program | `mizan run` | native | speed-up |
|---|---|---|---|
| `fib(30)` (naive recursion, 1.3 M checked calls) | 0.89 / 1.05 / 1.24 s | 0.012 / 0.012 / 0.013 s | ~80x |
| loop-heavy: 1 M `push`, a `for` over the list with map updates, a `map`/`with` pipeline | 0.94 / 0.97 / 1.00 s | 0.050 / 0.050 / 0.072 s | ~18x |

The loop program keeps every check (overflow, bounds, copy on write); its time is dominated by the
million map updates through the sorted-vector map.

## Not done yet

- Tasks on non-Unix systems (no `ucontext`): spawning panics there.
- In the parallel schedule a started task never moves to another worker, and nothing preempts a
  CPU-bound task (docs/parallel.md, "Not done").
- A task's stack is 64 MiB (the main program's is 1 GiB): recursion close to the 10 000-call limit
  inside a task with very large frames could overflow it.
- Unboxed, per-type layouts: values stay uniformly tagged even where the static type is known (arithmetic
  on known `Int`s skips reference counting but still checks tags).
- A hash map; `Map` is a sorted vector (O(log n) lookup, O(n) insertion).
