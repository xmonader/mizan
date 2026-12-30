# bench

Micro-benchmarks: warm-up, a batch size found automatically, median and spread, outliers,
throughput, a table or JSON, and comparison with a saved run.

```toml
[dependencies]
bench = { path = "../bench", allow = ["Clock", "Fs"] }
```

```mizan
module main

import bench.harness.{Bench, black_box, Throughput}
import std.path.{Path}

fn main(sys: System) {
  var b = Bench.new(sys.clock)
  let n = black_box(1000)
  b.run("sum", body: fn() => (0..<n).to_list().sum())
  let text = black_box("x".repeat(4096))
  b.run_per("upper", per: BytesPerCall(bytes: 4096), body: fn() => text.to_upper())
  sys.out.print(b.table())
  match b.compared(sys.fs.read_only(), path: Path.from("base.json")) {
    Ok(t) => sys.out.print(t)
    Err(_) => ()
  }
  match b.save(sys.fs, path: Path.from("base.json")) {
    Ok(_) => ()
    Err(e) => sys.out.print_line(e.message())
  }
}
```

Build it: `mizan build app --release -o app.bin`, or `--backend llvm -O2`. Timing `mizan run`
times the interpreter.

## Mizan's collections

`mizan build pkg/bench/collections --release` on a 12-core x86-64 machine that was in use (gcc 13;
clang 18 `-O2` in brackets). Nanoseconds for one item:

| Operation | 1 000 | 10 000 | 100 000 |
| --- | --- | --- | --- |
| `List.push` of an Int | | 3.4 (3.3) | |
| `xs[i]` in a sum | | 0.5 (0.4) | |
| `Map.insert`, Int keys | 69 (73) | 103 (122) | 150 (155) |
| `Map.contains_key`, Int keys | 51 (47) | 67 (78) | 88 (98) |
| `Map.insert`, 10-character text keys | | 247 (229) | |
| `Map.contains_key`, text keys | | 223 (205) | |
| `s += part` | 32 (30) | 32 (29) | |
| `parts.join("")` | 6.4 (4.9) | 6.0 (4.4) | |

Building a string with `+=` is linear, not quadratic. `join` is five times faster.

## What the numbers are

A batch of calls is timed with `Clock.ticks()`, which counts **milliseconds**. The batch is made
long enough (40 ms) and its size varied a little from batch to batch; 25 batches give 25 times per
call. Reported: their median, the median absolute deviation, a 95% bootstrap interval of the
median, and the batches outside Tukey's fences. A measurement takes about 1.2 s.

`compared` calls a change `faster` or `SLOWER` only when the medians differ by more than
`settings.threshold` (5%) and by more than the clock's error, and the intervals, widened by that
error, do not overlap. The interval sees the noise within one run, not between runs: another load,
processor frequency or memory layout can move a result by more than 5% with no change in the code.
Run twice before believing a small change.

## Keeping the optimizer honest

The harness sends the closure through `black_box` before it calls it, so the compiler cannot know
which function the loop calls: every call is an indirect call, and whatever the closure returns
has to be computed. So **return the result** from the closure; work whose result the closure drops
can still be removed.

A constant written inside the closure is still a constant to the compiler. Make inputs with
`black_box` outside and capture them: the closure then reads them from memory.

`black_box(x)` passes `x` through a channel, which costs about 0.3 µs.

Checked with gcc 13 (`--release`) and clang 18 (`--backend llvm -O2`): the measured loop is a call
through a register (`call *0x8(%rbx)` on x86-64), the closure loads its captured input from its
environment, and summing 10 000 numbers takes ten times as long as summing 1 000 (3.82 µs and
382 ns with gcc, 3.88 µs and 398 ns with clang).

The indirect call and the loop add about a nanosecond to every call.

## Tests

```sh
mizan pkg lock pkg/bench/tests
mizan run pkg/bench/tests            # statistics and the harness on a fake clock
mizan build pkg/bench/tests --release -o t && BENCH=1 ./t
```

`examples/hyper` uses the same statistics to time other programs.
