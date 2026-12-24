# Concurrency

Concurrency is structured: tasks and actors live inside a `scope`, and the scope does not return until all of
them have finished. Values crossing between tasks are immutable or copied on write, so there are no data
races to guard against. Programs run on one of two schedules ([parallel](../parallel.md)):

- **Deterministic**: `mizan run`, `mizan test`, and native programs with `MIZAN_SCHEDULE=deterministic`. A
  spawned task runs at once until it blocks or finishes; tasks switch only at blocking points, always in the
  same order, so a program prints the same thing on every run.
- **Parallel**: the default of native builds. Tasks and actor handlers run on a pool of worker threads; the
  results of `join` and `map` are the same as in the deterministic schedule, only the order of output between
  tasks can differ.

## Scopes

`scope(deadline: d) { s => body }` runs `body` with a scope handle `s`. Every scope states a deadline
(`5.seconds`, `250.millis`, or `none` written out); a scope without one is [M0602](errors.md#m0602). The
scope's value is its body's value. Deadlines are checked at scope operations and at the scope's end.

- `s.spawn(f)` starts a task and returns a handle; `t.join()` waits for its result.
- `s.map(xs, f)` runs `f` over a list in order in the calling task and collects `Result`s, returning the first
  `Err`.
- A panicking task panics its scope: siblings still running are cancelled (their next blocking operation
  fails) and the first panic is reported.
- A scope handle, a task or an actor may not escape the scope ([M0603](errors.md#m0603)), so nothing outlives
  the scope that owns it.

```mizan
fn fib(n: Int) -> Int = if n < 2 { n } else { fib(n - 1) + fib(n - 2) }

fn main(sys: System) -> Result[Unit, IoError] {
  let total = scope(deadline: 5.seconds) { s =>
    let a = s.spawn(fn() => fib(20))
    let b = s.spawn(fn() => fib(21))
    a.join() + b.join()
  }
  sys.out.print_line("${total}")
}
```

```output
17711
```

```mizan,error=M0602
fn f() -> Int = scope() { s =>
  1
}

fn main(sys: System) -> Unit {}
```

```mizan,error=M0603
fn f() -> Int {
  let t = scope(deadline: none) { s =>
    s.spawn(fn() => 1)
  }
  t.join()
}

fn main(sys: System) -> Unit {}
```

## Parallel map

`s.par_map(xs, f)` runs a pure function over a list on several threads in every mode (`MIZAN_THREADS` sets
how many). `f` must be plain data: no capability, scope, task, channel or actor in what it uses
([M0470](errors.md#m0470)).

```mizan
fn mix(x: Int) -> Int {
  var h = x
  for _ in 1..=100 {
    h = (h * h + 7) % 1_000_003
  }
  h
}

fn main(sys: System) -> Result[Unit, IoError] {
  let ys = scope(deadline: 5.seconds) { s =>
    s.par_map([1, 2, 3, 4], mix)
  }
  sys.out.print_line("${ys}")
}
```

```output
[820648, 116759, 864797, 581845]
```

```mizan,error=M0470
fn main(sys: System) -> Result[Unit, IoError] {
  let ys = scope(deadline: 5.seconds) { s =>
    s.par_map([1, 2, 3], fn(x) {
      let _ = sys.out.print_line("${x}")
      x * 2
    })
  }
  sys.out.print_line("${ys}")
}
```

## Channels

`channel[T](capacity: n)` returns a bounded `(Sender[T], Receiver[T])`; the capacity must be at least 1
([M0605](errors.md#m0605)). `tx.send(v)` waits while the channel is full and panics if it is closed;
`tx.try_send(v)` returns `Err(Full(capacity: n))` instead of waiting; `rx.recv()` returns `Some(v)`, or `None`
once the channel is closed and drained; `tx.close()` closes it, and so does dropping the last copy of the
sender. Senders and receivers are capabilities, so pure code and contracts cannot use them.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let (tx, rx) = channel[Int](capacity: 2)
  let total = scope(deadline: 5.seconds) { s =>
    let _ = s.spawn(fn() {
      for i in 1..=5 {
        tx.send(i)
      }
      tx.close()
    })
    var sum = 0
    var next = rx.recv()
    while next.is_some() {
      sum += next.or(0)
      next = rx.recv()
    }
    sum
  }
  sys.out.print_line("${total}")
}
```

```output
15
```

```mizan,error=M0605
fn main(sys: System) -> Unit {
  let (tx, rx) = channel[Int](capacity: 0)
}
```

When every task is blocked and none waits for a timeout, the program panics with a report that names what
each task waits for.

## Select

`select { x from rx => ... after d => ... closed => ... }` waits for the first arm that can fire: a value from
a receiver, a timeout, or every channel closed and drained. It needs an `after` or a `closed` arm, and at most
one of each ([M0604](errors.md#m0604)), so it cannot wait forever by accident. It is fair: the arm tried first
rotates on every evaluation.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let (atx, arx) = channel[String](capacity: 1)
  let (btx, brx) = channel[String](capacity: 1)
  scope(deadline: 5.seconds) { s =>
    let _ = s.spawn(fn() {
      atx.send("a1")
      atx.close()
    })
    let _ = s.spawn(fn() {
      btx.send("b1")
      btx.close()
    })
    var got: List[String] = []
    var open = true
    while open {
      select {
        x from arx => got.push(x)
        y from brx => got.push(y)
        closed => { open = false }
      }
    }
    sys.out.print_line("${got.sort()}")
  }
}
```

```output
["a1", "b1"]
```

```mizan,error=M0604
fn main(sys: System) -> Unit {
  let (tx, rx) = channel[Int](capacity: 1)
  select {
    x from rx => {}
  }
}
```

## Actors

An actor holds state that only its handlers change, one message at a time. `s.start(A())` starts one in a
scope; `a.send(h(args))` queues a message and returns at once; `a.ask(h(args))` waits for the handler's result
and returns a `Result`: `Err(Failed(message: ...))` when the handler panicked, which marks the actor failed.
A failure nobody observed panics the scope at its end. The actor's invariant is checked after every handler.
Calling `ask` inside a handler is [M0601](errors.md#m0601) (it could deadlock the actor); through helper
functions it is a run-time panic, and so is a blocking channel operation in a handler.

```mizan
actor Counter {
  var n: Int = 0
  invariant n >= 0
  on add(k: Int) {
    n += k
  }
  on get() -> Int {
    n
  }
}

fn main(sys: System) -> Result[Unit, AskError] {
  let total = scope(deadline: 5.seconds) { s =>
    let c = s.start(Counter())
    for i in 1..=4 {
      c.send(add(k: i))
    }
    c.ask(get())
  }?
  let _ = sys.out.print_line("${total}")
  Ok(())
}
```

```output
10
```

```mizan,error=M0601
actor A {
  var n: Int = 0
  on get() -> Int {
    n
  }
}

actor B {
  var n: Int = 0
  on poke(a: A) -> Int {
    a.ask(get()).or(0)
  }
}

fn main(sys: System) -> Unit {}
```
