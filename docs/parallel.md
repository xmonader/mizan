# Real parallelism: `s.par_map`

Structured concurrency (`scope`, `spawn`, channels, `select`, actors) is deterministic by design: tasks
take turns on one baton, so a program prints the same thing on every run. That gives concurrency, not
speed. `s.par_map(xs, f)` is the one construct that runs Mizan code on several cores at once, and it
stays deterministic because the checker only lets it run code that cannot observe the interleaving.

```mizan
fn mix(x: Int) -> Int { ... }   // pure CPU work

let ys = scope(deadline: 5.seconds) { s =>
  s.par_map(xs, mix)            // List[Int], in the order of xs
}
```

`s.par_map(xs, f)` has the type of `s.map(xs, f)` for a non-`Result` function: `List[T]` and
`fn(T) -> U` give `List[U]`. It runs in both backends (`mizan run` and `mizan build`).

## Safe by construction (`M0470`)

The checker accepts `s.par_map(xs, f)` only when it can see that `f` is pure and that everything
crossing threads is plain data:

- `f` is a `fn` literal, or the name of a top-level function. A top-level function can reach the
  outside world only through its arguments, and its argument here is an element of `xs`.
- Every name a `fn` literal captures from the enclosing code has a plain type.
- The element type and the result type are plain.

A type is plain unless it is (or contains) a capability (`System`, `Out`, `Fs`, `FsRead`, `Clock`,
`Rng`, `Env`, `Process`, `Args`), a `Scope`, a `Task`, a channel end (`Sender`, `Receiver`), an actor,
or a function value (whose captures the checker cannot see). Anything else is rejected with `M0470`:

```
error[M0470]: `par_map` runs its function on other threads, so it must be pure: it captures `tx` of type `Sender[Int]`
```

So a `par_map` function cannot print, read files, send on a channel, talk to an actor or spawn
tasks; there is nothing it could do whose order another worker could see.

## Determinism

- Results come back in the order of `xs`, whatever the thread count.
- If `f` panics for some elements, the panic raised is the one of the lowest failing index, which is
  the panic a sequential `s.map` would raise; it fails the scope like any panic in a scope body.
- The thread count is `MIZAN_THREADS` when set to a positive number, else the number of available
  cores. `xs` is cut into that many contiguous chunks, one per thread.
- The call-depth limit (10 000) counts from 0 inside each worker.

`crates/mizan-cli/tests/parallel.rs` runs a 10 000-element `par_map` (tuples with strings) 20 times in
the interpreter with 2, 3, 4, 8 and 16 threads and 20 times natively with 1 to 8 threads, and requires
every output to equal the single-threaded interpreter's. Conformance programs 120 (results), 121 and
122 (`M0470` for a captured capability and a captured `Sender`) and 123 (a panic in a worker fails the
scope) run in both backends through the differential test.

## Design

**Interpreter.** Interpreter values are `Rc`-based and not thread-safe, so values are never shared
between threads. Before any worker starts, the calling thread builds, for each worker, a fresh
interpreter (no shared output, its own scheduler, its own copies of the variant-name strings) and a
deep copy of `f` (including its captured environment) and of that worker's slice of `xs`: every `Rc`
a worker can reach was allocated for that worker alone. Workers run on scoped OS threads with the
same 256 MiB stacks as tasks; the caller takes their results only after joining all of them, so the
results' reference counts are never touched by two threads. This is simpler than converting values
to an `Arc` representation and costs one copy of the input.

**Native.** The C runtime does the same: the calling thread deep-copies `f` and each chunk for its
worker (immortal objects such as literals and function values are never counted or written, so they
stay shared), workers are `pthread`s with 256 MiB stacks writing into disjoint parts of one output
array, and the caller frees the copies and builds the result list after `pthread_join`. Reference
counts stay non-atomic: no counted object is ever reachable from two threads. The call-depth counter
and the panic catcher are `_Thread_local`; a panic in a worker is caught there and re-raised by the
caller. Making them thread-local did not change `fib(30)` (0.008 s before and after).

## Benchmark

`bench/par_map.mz`: `s.par_map` over `(0..=999999).to_list()` with a pure function doing 200 rounds
of `h = (h * 31 + 7) % 1000003`, then a sum of the results. Measured on the development machine
(4 cores, GCC 13, `cargo build --release`, native with `--release`), wall time of the whole process:

| Backend | 1 thread | 2 threads | 4 threads | speed-up (4 threads) |
|---|---|---|---|---|
| native | 0.871 / 0.818 / 0.817 s | 0.439 / 0.438 / 0.446 s | 0.251 / 0.258 / 0.251 s | 3.3x |
| `mizan run` | 48.4 s | | 12.8 s | 3.8x |

The native single-thread time includes building the million-element input list and copying it once
for the workers. Reproduce with
`cargo test -p mizan-cli --release --test parallel -- --ignored --nocapture`.

## Not done

- `scope(deadline: d, parallel: true)` with parallel `spawn`ed tasks: tasks keep the deterministic
  baton schedule; only `par_map` runs in parallel.
- A `par_map` over a `Result`-returning function does not short-circuit like `s.map` does (it returns
  the list of `Result`s).
- The purity check does not look inside user record and enum declarations: a record with a field of
  type `Sender` would pass as plain. Captured function values and the listed opaque types are
  rejected.
- No work stealing: chunks are contiguous and equal in length, so very uneven per-element costs
  balance poorly.
- The deadline is checked before and after `par_map`, not between elements.
