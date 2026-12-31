# Parallelism: the parallel schedule and `s.par_map`

Structured concurrency (`scope`, `spawn`, channels, `select`, actors) has two schedules in native
builds:

- **Parallel** (the default of `mizan build`): spawned tasks and actor handlers run on a pool of
  worker threads, several at once.
- **Deterministic**: tasks take turns on one baton, on one thread, in a fixed order, so a program
  prints the same thing on every run. This is the schedule of `mizan run` and `mizan test`, and of
  native programs started with `MIZAN_SCHEDULE=deterministic`.

Data races are impossible in both: values have value semantics, there is no shared mutable state,
and tasks talk only through channels, actors and `join`. What the parallel schedule gives up is a
fixed interleaving: lines printed by different tasks can come out in a different order on each run.
Results that do not depend on the interleaving (below) are the same in both schedules.

`s.par_map(xs, f)` is the other source of parallelism: it runs a pure function over a list on
several threads, in both schedules and in the interpreter.

## Choosing the schedule

| Where | Schedule |
|---|---|
| `mizan run`, `mizan test`, the REPL | deterministic (the interpreter; `par_map` is parallel) |
| a program built with `mizan build` (C or LLVM backend) | parallel, unless `MIZAN_SCHEDULE=deterministic` |
| a program built with `mizan build --schedule deterministic` | deterministic, unless `MIZAN_SCHEDULE=parallel` |
| `mizan build --lib` (C static library) | deterministic |
| `--target wasm32-wasi` | single-threaded (docs/wasm.md) |

`MIZAN_SCHEDULE` must be `parallel` or `deterministic`; any other value stops the program with exit
code 2 when it first uses a scope or a channel. `MIZAN_THREADS` (a positive number) sets the number
of worker threads; the default is the number of available cores. `MIZAN_THREADS=1` keeps the
parallel schedule's rules (a spawn does not run the new task first) on one thread.

The differential tests (`crates/mizan-cli/tests/native.rs`, `llvm.rs`, `macros.rs`) run native
programs with `MIZAN_SCHEDULE=deterministic` and compare them with the interpreter byte for byte.

## What the parallel schedule guarantees

Deterministic, whatever the thread count and timing:

- The value of `t.join()`, of `s.map(xs, f)`, `s.map_result(xs, f)` and `s.par_map(xs, f)`, and of a
  scope, given that the tasks themselves compute deterministic results.
- Values from one sender arrive in the order it sent them; a bounded channel never holds more than
  its capacity.
- An actor runs one handler at a time, to completion, in the order its messages were queued; an
  `ask` gets the reply to its own message. Totals kept by an actor are exact (conformance 262, 269).
- A scope waits for all its tasks. A panicking task fails its scope: its unfinished siblings are
  cancelled at once (a task waiting in a blocking operation fails with
  `task cancelled: another task of its scope failed`; a task no worker has started yet does not run;
  a task spawned into the scope afterwards is cancelled too), and the scope reports the first real
  panic in spawn order (conformance 264).
- Deadlock is reported, with one note per blocked task in task order, when no task can run and none
  waits for a timeout (conformance 265).
- A line printed with `print_line` is never split by another task's output.

Not deterministic:

- The order in which lines printed by different tasks appear.
- Which arm of a `select` fires when several channels are ready, the order of values from
  different senders on one channel, and the order of messages from different tasks to one actor.
- Where a task notices cancellation: CPU-bound code is not interrupted, only blocking operations
  fail ([What ends a wait](#what-ends-a-wait)).
- Whether a program that deadlocks only under some interleavings deadlocks on a given run.

Differences from the deterministic schedule that a program can observe:

- `s.spawn(f)` queues the task and returns at once. In the deterministic schedule the new task runs
  first until it blocks or finishes, and a panic it raises before blocking is raised by `spawn`; in
  the parallel schedule that panic is reported by `join` or at the end of the scope.
- An `ask` may have to wait for an actor that is busy on another worker. In the deterministic
  schedule it never waits: the asking task runs the handler itself.

Every conformance program that uses tasks, channels or actors ends the same way (exit code and
panic message) in both schedules; `concurrent_programs_end_alike` in
`crates/mizan-cli/tests/parallel.rs` checks this for all of them.

## How it works (native)

`crates/mizan-codegen-c/src/conc.c`; the LLVM backend links the same runtime.

- **M:N threads.** Tasks are coroutines with 64 MiB stacks (committed lazily by the OS), switched by
  the same routine as in the deterministic schedule (assembly on x86-64 and AArch64, `ucontext`
  elsewhere; [platforms.md](platforms.md#task-switching-in-native-builds)).
  The program's thread is worker 0 and runs `main`; the other workers start with the first scope or
  channel. A new task waits in a shared queue until an idle worker starts it. From then on the task
  stays on that worker: when it blocks it parks in its worker's scheduler, and a wake puts it on that
  worker's own queue. Tasks never move between threads because C compilers may keep the address of
  a thread-local variable (the call depth, the panic catcher) in a register across a call, which
  would be wrong after a move. The cost is balance: a ready task waits for its own worker even when
  another one is idle. There is no work stealing and no preemption: a task runs until it blocks or
  ends.
- **One lock** guards the scheduler, channels, scopes and actor queues. Mizan code runs without it.
  A task parks by releasing the lock and switching to its worker's scheduler; since only that worker
  can resume it, a wake that comes in between cannot resume it twice.
- **Deadlock** is detected by the last worker to go idle: no worker runs a task, no task is ready
  and none waits for a timeout, but some task waits. Every waiting task is then woken with the
  report, as in the deterministic schedule. A task in a call that blocks counts as running.
- **Calls that block** are made on a helper thread when other tasks need the worker; see
  [below](#calls-that-block).
- **Timeouts** (`select ... after`) and deadlines: idle workers sleep until the earliest one.
- **Actors.** A message is queued under the lock; if no handler of that actor is running, the
  sender runs the queued handlers itself, without the lock, one at a time. An `ask` whose actor is
  busy on another worker waits for its reply slot to be filled.
- **Panics** use `setjmp`/`longjmp` as before; a panic raised while the lock is held releases it
  before jumping, since catchers are only set where the lock is not held.

### Values that cross threads

A value can reach another task only through a spawned closure, a channel, an actor message or
reply, or a task's result. In the parallel schedule each of these marks the value and everything it
reaches as **shared** (`mz_share`): its reference count gets a high flag bit and from then on is
changed with atomic operations. Every other object belongs to one task and keeps a plain count, so
code that shares nothing runs as before. Copy on write stays correct: an object is changed in place
only when its count (without the flag) is 1, read with acquire ordering, which is the rule of Rust's
`Arc::get_mut`. Channel ends, tasks, scopes, actors and
sockets are shared from birth. An object that is down to one reference is plain again before it is
changed in place, so a shared object never holds an unshared one. The deterministic schedule marks
values too, because regions (above) need to know.

The alternatives were measured on the development machine (4 cores, GCC 13; other builds were
running, so wall times are noisy):

| Choice | Measured |
|---|---|
| plain counts for unshared objects, atomic for shared ones (chosen) | `bench/loops.mz`: +0.4% instructions (C), -0.04% (LLVM) against the runtime before this change; `bench/fib.mz`: unchanged (valgrind) |
| every count atomic | `bench/loops.mz`: 1% to 10% slower than the chosen scheme |
| a deep copy at every crossing instead of sharing | `bench/tasks.mz` (16 tasks capture one 1 000 000-element list): 261 MiB peak memory instead of 17 MiB, about 20% slower |

### ThreadSanitizer

The runtime tells ThreadSanitizer about its coroutine switches (`__tsan_switch_to_fiber`), so a C
build with `-fsanitize=thread` checks the parallel schedule. `thread_sanitizer_finds_no_race` in
`crates/mizan-cli/tests/parallel.rs` builds the stress program and six of the 26x conformance
programs that way and runs each with 2, 4 and 8 threads; it reports nothing. As a check that the
tool sees the runtime, a build with sharing turned off reports 17 races in the stress program. The
annotations do not depend on how a switch is made: the test passes with the assembly routine and
with `-DMZ_UCONTEXT`, and with the assembly routine a build with sharing turned off still reports
races (7 in one run of the stress program with 4 threads).
ThreadSanitizer found one real race while this was written (an unlocked first-use check of the
scheduler), now fixed.

### Tests

- `parallel_conformance_programs`: conformance programs 260-269 (join results, a channel fed by four
  producers, an actor counter, `select` timeouts, cancellation on panic, deadlock, nested scopes, a
  large list read by four tasks while main changes its own copy, close on the last sender drop,
  concurrent `ask`s) meet their `expect-*` lines on 12 runs each with 1 to 16 threads, in the C and
  LLVM backends. They also run deterministically in the interpreter and the differential tests.
- `parallel_stress` (`crates/mizan-cli/tests/parallel/stress.mz`): 16 producers, 4 workers selecting
  with `closed` and `after` arms, an actor whose total is checked against main's, and 20 tasks
  cancelled by a sibling's panic; 30 runs per backend give the interpreter's output.
- `isolated_tasks_on_both_schedules`: programs 330-337 (contained panics, `s.cancel()`, joining a
  cancelled task, deadlock) and `isolated.mz` (400 isolated tasks, half of which panic while they
  change values shared through a channel and an actor), in both backends and schedules; the C build
  runs under AddressSanitizer. Several of them run under ThreadSanitizer too.
- `contained_panics_leak_nothing`: see "Memory" above.
- `blocking_calls_stop_one_task` (`blocking.mz`, `full_pipe.mz`): tasks in FIFOs that nobody opens and
  tasks that print to a pipe that nobody reads, more of them than threads, while timers go on; with 1,
  2 and 8 threads, in both backends, under a time limit. `tests/ffi/blocking` does it for `@blocking`.
- `schedule_flag_and_variable`: `--schedule deterministic` and `MIZAN_SCHEDULE`.

## What ends a wait

Every wait ends at the earliest deadline of the scopes around it: `sleep`, `yield_now`, `select` (also
before its own `after`), `recv`, `send` to a full channel, `join`, `ask`, standard input, sockets,
`net.lookup`, `Child.wait` and `Command.output`, `File.lock`, `Watcher.wait` and `Signals.wait`. The
waiting task wakes at once and panics with `scope deadline of 5s exceeded`, at the place where it
waited; what it holds drops. Tasks that wait under the same deadline wake in the order of their
creation. An operation that can finish without waiting does so, also after the deadline.

```mizan
fn main(sys: System) -> Unit {
  let (tx, rx) = channel[Int](capacity: 1)
  scope(deadline: 200.millis) { _ =>
    select {
      n from rx => sys.out.print_line("${n}")
      after 1.minutes => sys.out.print_line("nothing came")
    }
  }
  tx.close()
}
```

This ends after 200 ms with the panic of the scope.

A task that panics ends the waits of its siblings in the same way, and what the scope's body waits for,
also in scopes that the body has opened inside: they fail with `task cancelled: another task of its
scope failed`, and the scope reports the panic of the task, the cause.

- **Code that computes is not interrupted.** A task that never waits runs on past the deadline. It is
  stopped at its next wait; the scope's body also at the next `s.spawn` or other operation of the
  scope, and the scope reports the deadline when it ends. A long loop that calls `clock.yield_now()`
  now and then can be stopped there.
- **Actor handlers run to completion.** An `ask` that waits for a busy actor ends with the deadline of
  the task that asks, and the message is handled all the same. Once the asking task runs the handler
  itself, it does so to the end: stopping it halfway would break the actor for everyone. A handler
  that sleeps is bounded by the deadline of the scope that started the actor, which fails the actor.
- **An isolated task** whose surrounding scope has reached its deadline is cancelled, not contained;
  the scope reports the deadline.
- **A deadlock is reported at once**, not when the deadline passes: if every task is blocked and none
  has a timeout of its own, waiting longer changes nothing.
- **A fake clock** counts the deadline in its own time, from the start of the scope: `sleep` moves the
  clock at most to the deadline, and panics there if it was asked for more. `advance` is not a wait
  and moves the clock as far as it is told.

## Sleeping and yielding

`clock.sleep(d)` on the real clock stops only the task that calls it: the others run meanwhile, so
twenty tasks that sleep 100 ms take about 100 ms. `clock.yield_now()` lets the tasks that are ready
run and then goes on. A cancelled task fails at both, as at any operation that waits. In an actor
handler `yield_now` does nothing, and `sleep` keeps the actor busy: in the parallel schedule only the
task that runs the handler waits, in the deterministic one and the interpreter the whole program
does. A fake clock's `sleep` moves its time and does not switch tasks; `yield_now` on it does.

In the deterministic schedule sleeping tasks wake one at a time in the order of logical times: a sleep
of `d` ends at the time of the sleeper woken last plus `d`, so which of two sleepers runs first follows
from the durations asked for, not from the speed of the machine. How they interleave with tasks that
never wait (a loop around `yield_now`) does depend on real time, as with `select ... after`.

There is no preemption, and the compiler inserts no yields into loops or calls: a task that computes
for long must call `yield_now` itself if others are to run. Automatic yields would have to count the
same way in every backend to keep the deterministic schedule, and a check in every loop gets in the way
of the C compiler's optimisations.

## Calls that block

Some calls stop the thread that makes them, and the system has no other way to make them: reading,
writing and `sync` of files (a slow disk, a network disk, a FIFO that nobody has opened at the other
end), `Process.run`, a write to a standard output that is a full pipe, a name lookup, and a foreign
function that waits.

**In the parallel schedule such a call stops its own task and nothing else.** Timers, sockets and the
other tasks go on, also those that were started on the same worker:

- If other tasks belong to the worker, the task leaves it for the time of the call: a helper thread
  takes over the task's stack, makes the call, and gives the task back to its worker. Only the call
  moves, never Mizan code, for the reason given under "M:N threads".
- If the worker has no other task, it makes the call itself, as long as at most half of the workers
  are in such calls. New tasks always find a worker.
- Helper threads are started when they are needed and end after ten idle seconds. There are at most
  512. With 512 calls blocked, the next one waits until one of them returns; everything that does not
  block still goes on. If the system refuses another thread, the call waits for a helper that is
  there; if there is none at all, the worker makes the call, and its tasks wait for it.

A change of threads costs about 20 microseconds. It shows only when many tasks make many calls that
return at once: 32 tasks that read a tiny file 5000 times each took 4 s instead of 0.25 s. One task
that does the same pays nothing. Programs that compute, use channels or sockets, or print, do not
change threads (a line is only stored for later unless it is time to write).

What to know:

- **A deadline does not end such a call.** Nothing can stop a thread inside `open` or `fsync`. The
  task notices the deadline or the cancellation at its next wait, and its scope waits for it. A read
  from a FIFO that never gets a writer keeps its scope from ending. Sockets, `Child.wait`,
  `net.lookup`, `File.lock` and standard input do end at the deadline.
- **Foreign functions** run on the worker, because most are short and some must stay on one thread.
  Mark one that waits with [`@blocking`](ffi.md#functions-that-wait-blocking).
- **A file that is dropped** without `close` is closed on the worker.
- `sys.err` first writes what `sys.out` has stored, so that lines come in order. If standard output is
  a full pipe, a task that writes to `sys.err` waits too.
- **In the deterministic schedule, in the interpreter, in a library (`--lib`) and on wasm** there is
  one thread for all tasks, and a call that blocks stops all of them, timers included. A program in
  which one task waits for another through a FIFO never ends there.

## Contained panics: `s.spawn_isolated`

A panic in a task cancels its siblings and ends the scope. That is the right default, but a server
must not end because one request had a bad index. `s.spawn_isolated(f)` starts a task whose panic
stays in it:

```mizan
fn total(xs: List[Int]) -> Int = xs[0] + xs[1]

fn report(out: Out, xs: List[Int]) {
  scope(deadline: 5.seconds) { s =>
    let t = s.spawn_isolated(fn() => total(xs))
    match t.join() {
      Ok(n) => { let _ = out.print_line("total ${n}") }
      Err(p) => { let _ = out.print_line("failed: ${p.message} at ${p.location}") }
    }
  }
}
```

`f` returns `T`, and the task is a `Task[Result[T, TaskPanic]]`. The prelude has
`record TaskPanic { message: String, location: String, notes: List[String] }`: the panic's
message, its `file:line:col`, and its `=` notes.

- **Never lost.** A contained panic is written to stderr when it happens, whether or not anyone
  joins the task: the usual text and the line
  `= contained in task #1 (spawned at f.mz:9:13)`, which is not in `notes`. The program's exit
  status is not affected. The scope goes on, and so do the siblings.
- **What is inside is contained too.** Scopes the task opens cancel their tasks and raise the panic
  in it, as always; the deadline of such a scope, and a panic of a `par_map` worker, end the
  isolated task and no more. A `drop` block that panics while it unwinds is a note on the first panic.
- **Cancellation is not a panic.** The task is cancelled with its scope like any other. A task that
  ends because it was cancelled is not reported, and `join` on it raises the cancellation instead of
  giving `Err`. The end of a scope passes the cancellation of its own task on to the tasks it waits
  for.
- **A deadlock is not contained**, because it concerns every task: it ends the program as before.
- **Values.** A task works on its own values, so a panic can leave none of them half changed for
  someone else. What is shared stays usable: a value sent to a channel before the panic is there,
  the channel is closed if the task held its last sender, and a socket is open as long as someone
  else holds it. A panic in an actor's handler belongs to the actor, not to the task that sent the
  message, also when the actor was started by an isolated task (docs/DESIGN.md).
- **Still fatal**: running out of memory (exit status 1) and running out of the C stack in native
  programs (the call-depth limit of 10 000 is an ordinary panic and is contained).

`s.cancel()` cancels the unfinished tasks of a scope from its body: their blocked and later blocking
operations fail with `task cancelled: its scope was cancelled`. A task spawned afterwards never
starts, and the resources given to it drop. The scope itself has not failed: it waits for its tasks
and gives its value, unless a task panicked for another reason.

### Memory

A native panic jumps out of C frames with `longjmp`, so the references those frames held are not
dropped one by one. That does not matter when the program ends. A server may see millions of
contained panics, so an isolated task, and every task and `par_map` worker below one, has a
**region** (`runtime.c`): a list of the memory blocks only this task owns, and a count of the
references it holds to values shared with other tasks. When the task ends, by a panic or not, the
region drops those references and frees those blocks. A value that crosses to another task leaves
the region. The bookkeeping costs 24 bytes for each block and a hash table update for each change of a
shared value's reference count, in these tasks only; elsewhere an allocation pays for one test.
Finished tasks are forgotten once nobody can join them, in both kinds of task.

`contained_panics_leak_nothing` runs `crates/mizan-cli/tests/parallel/contained.mz`, whose tasks
hold a resource, records with shared strings, an actor with state, a channel, a blocked task and an
isolated task that panics as well. Peak memory of an earlier program of this kind (20 map entries,
40 records and an inner task for each panic), 4 threads:

| Backend, schedule | 1 000 panics | 1 000 000 panics |
|---|---|---|
| C, deterministic | 2.1 MiB | 2.3 MiB |
| C, parallel | 2.1 MiB | 2.9 MiB |
| LLVM, deterministic | 2.1 MiB | 2.3 MiB |
| LLVM, parallel | 2.1 MiB | 3.1 MiB |

What still leaks: a handler that panics in an actor that was *not* started by an isolated task loses
the values that handler and the actor's state held, once for each actor, since a failed actor runs
nothing more.

## `s.par_map(xs, f)`

```mizan fragment
fn mix(x: Int) -> Int { ... }   // pure CPU work

let ys = scope(deadline: 5.seconds) { s =>
  s.par_map(xs, mix)            // List[Int], in the order of xs
}
```

`s.par_map(xs, f)` has the type of `s.map(xs, f)` for a non-`Result` function: `List[T]` and
`fn(T) -> U` give `List[U]`. It runs on several threads in native builds (both schedules) and in the
interpreter.

### Safe by construction (`M0470`)

The checker accepts `s.par_map(xs, f)` only when it can see that `f` is pure and that everything
crossing threads is plain data:

- `f` is a `fn` literal, or the name of a top-level function. A top-level function can reach the
  outside world only through its arguments, and its argument here is an element of `xs`.
- Every name a `fn` literal captures from the enclosing code has a plain type.
- The element type and the result type are plain.

A type is plain unless it is (or contains) a capability (`System`, `Out`, `In`, `Fs`, `FsRead`, `Clock`,
`Rng`, `Env`, `Process`, `Args`), a `Scope`, a `Task`, a channel end (`Sender`, `Receiver`), an actor,
or a function value (whose captures the checker cannot see). Anything else is rejected with `M0470`:

```
error[M0470]: `par_map` runs its function on other threads, so it must be pure: it captures `tx` of type `Sender[Int]`
```

So a `par_map` function cannot print, read files, send on a channel, talk to an actor or spawn
tasks; there is nothing it could do whose order another worker could see.

### Determinism

- Results come back in the order of `xs`, whatever the thread count.
- If `f` panics for some elements, the panic raised is the one of the lowest failing index, which is
  the panic a sequential `s.map` would raise; it fails the scope like any panic in a scope body.
- The thread count is `MIZAN_THREADS` when set to a positive number, else the number of available
  cores. `xs` is cut into that many contiguous chunks, one per thread.
- The call-depth limit (10 000) counts from 0 inside each worker.

`par_map_is_deterministic` runs a 10 000-element `par_map` (tuples with strings) 20 times in the
interpreter with 2, 3, 4, 8 and 16 threads and 20 times natively with 1 to 8 threads, and requires
every output to equal the single-threaded interpreter's. Conformance programs 120 (results), 121 and
122 (`M0470` for a captured capability and a captured `Sender`) and 123 (a panic in a worker fails the
scope) run in both backends through the differential test.

### Design

**Interpreter.** Each worker gets a fresh interpreter and its own deep copies of `f` and of its
chunk, made before any worker starts, so no `Rc` a worker can reach is reachable from another
thread; results move back after the workers are joined. An earlier version raced on one `Rc`: a
closure's environment holds every visible name, including the scope `s` itself, which `f` cannot
use but whose `Rc` the copy shared. Deep copies now replace scopes, tasks, channel ends, actors and
sockets with `Unit`. A ThreadSanitizer build of the interpreter (`RUSTC_BOOTSTRAP=1
RUSTFLAGS="-Zsanitizer=thread -Cunsafe-allow-abi-mismatch=sanitizer"`) found that race and reports
none for `par_map` programs without tasks. (Programs with interpreter tasks report false races
there: the task baton is handed over through the standard library's mutex, which that build does not
instrument.)

**Native.** The calling thread deep-copies `f` and each chunk for its worker (immortal objects such
as literals and function values are never counted or written, so they stay shared), workers are
`pthread`s with 256 MiB stacks writing into disjoint parts of one output array, and the caller frees
the copies and builds the result list after `pthread_join`. The call-depth counter and the panic
catcher are `_Thread_local`; a panic in a worker is caught there and re-raised by the caller.

## Benchmarks

Measured on the development machine (4 cores, GCC 13, `cargo build --release`, native with
`--release`), wall time of the whole process. Other builds were running at the same time (load
average 4 to 8 on 4 cores), so these speed-ups are lower than on an idle machine.

`bench/tasks.mz`: 16 spawned tasks share one 1 000 000-element list; each runs 200 rounds of
`h = (h * 31 + 7) % 1000003` per element over its sixteenth, and `main` joins them.

| Backend | deterministic | parallel, 1 thread | 2 threads | 4 threads | speed-up (4 threads) |
|---|---|---|---|---|---|
| C | 2.795 s | 2.554 s | 1.469 s | 0.951 s | 2.7x |
| LLVM | 0.888 s | 0.915 s | 0.466 s | 0.330 s | 2.8x |

These are the runs with the least interference; repeated runs under the same load gave speed-ups
from 1.6x to 2.8x with 4 threads.

`bench/par_map.mz`: `s.par_map` over `(0..=999999).to_list()` with the same function, then a sum.

| Backend | 1 thread | 2 threads | 4 threads | speed-up (4 threads) |
|---|---|---|---|---|
| native (C) | 0.871 / 0.818 / 0.817 s | 0.439 / 0.438 / 0.446 s | 0.251 / 0.258 / 0.251 s | 3.3x |
| `mizan run` | 63.6 s | 32.7 s | 28.4 s | 2.2x |

The interpreter's single-threaded speed is unchanged: only `par_map` changed there. Reproduce with
`cargo test -p mizan-cli --release --test parallel -- --ignored --nocapture`.

## Not done

- Tasks do not move between workers once started (see "M:N threads"), and there is no work
  stealing or preemption: a CPU-bound task keeps its worker until it blocks, yields or ends.
- Spawned tasks in the interpreter keep the deterministic schedule. Running them in parallel would
  need thread-safe values throughout the interpreter (`Arc` and locks instead of `Rc` and `RefCell`
  for scopes, channels, actors and the shared output, and a copy or a share of every closure
  environment at a spawn); only `par_map` runs in parallel there.
- One lock guards all scheduler, channel and actor state; programs dominated by channel traffic
  between many workers contend on it.
- `par_map` over a `Result`-returning function does not short-circuit like `s.map` does (it returns
  the list of `Result`s).
- The purity check does not look inside user record and enum declarations: a record with a field of
  type `Sender` would pass as plain. Captured function values and the listed opaque types are
  rejected.
- `par_map` chunks are contiguous and equal in length, so very uneven per-element costs balance
  poorly. The deadline is checked before and after `par_map`, not between elements.
- Foreign functions called from tasks run on whichever worker runs the task, so in the parallel
  schedule they must be thread-safe.
- wasm has no threads; `--lib` builds use the deterministic schedule.
- Sharing a deeply nested value (a long chain of enum values) marks it recursively and can use a lot
  of C stack, as `par_map`'s deep copy already does.
