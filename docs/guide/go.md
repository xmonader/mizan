# Mizan for Go programmers

Go and Mizan agree on a lot: a small language, one formatter, tests next to the code, a single binary
toolchain, errors as values, and concurrency built on tasks and channels. Mizan differs in three ways that
matter day to day. Values are immutable or copied, never shared through pointers. Errors are `Result`
values checked by the compiler rather than `if err != nil` by convention. And concurrency is structured:
every task belongs to a `scope` that waits for it, so there are no leaked goroutines.

Every Mizan program on this page is checked and run by `mizan test --doc docs/guide/`.

## Hello, world

```go
package main

import "fmt"

func main() {
	fmt.Println("hello, world")
}
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("hello, world")
}
```

```output
hello, world
```

A file without a `module` line is the module `main`. There are no package-level effects: `os.Args`,
`os.Stdout`, the file system, the network and the clock all arrive as fields of `sys`. A function that is
not passed one cannot use it, so `func parse(s string)` in Mizan is guaranteed not to touch the disk.

## Structs, methods and interfaces

```go
type Shape interface {
	Area() float64
	Name() string
}

type Square struct{ Side float64 }

func (s Square) Area() float64 { return s.Side * s.Side }
func (s Square) Name() string  { return "square" }
```

```mizan
trait Shape {
  fn area(self) -> Float64
  fn name(self) -> String
}

record Square {
  side: Float64
}

record Circle {
  r: Float64
}

impl Shape for Square {
  fn area(self) -> Float64 = self.side * self.side
  fn name(self) -> String = "square"
}

impl Shape for Circle {
  fn area(self) -> Float64 = Float64.pi * self.r * self.r
  fn name(self) -> String = "circle"
}

fn largest(shapes: List[dyn Shape]) -> Option[String] {
  let best = shapes.sort_by(fn(s) => -s.area()).first()?
  Some(best.name())
}

fn main(sys: System) -> Result[Unit, IoError] {
  let shapes: List[dyn Shape] = [Square(side: 2.0), Circle(r: 1.0)]
  sys.out.print_line("${largest(shapes)} ${largest([])}")
}
```

```output
Some("square") None
```

- `record` is a struct, `trait` an interface, `impl Trait for Type` the method set. Implementations are
  explicit, not structural: a type implements a trait only where an `impl` says so.
- `dyn Shape` is an interface value. Generic code (`fn f[T: Shape](x: T)`) is checked once and
  specialized, like Go generics with constraints.
- Methods take `self` by value. There are no pointer receivers because there are no pointers: to change a
  value, return a new one (`self with { side: 3.0 }`) or take an `inout` parameter.
- Fields are always initialized: no zero values, and no `nil` maps, slices or interfaces.

## Errors

```go
func parsePort(s string) (int, error) {
	n, err := strconv.Atoi(s)
	if err != nil {
		return 0, err
	}
	if n < 1 || n > 65535 {
		return 0, fmt.Errorf("port out of range: %d", n)
	}
	return n, nil
}
```

```mizan
enum ConfigError {
  BadPort(text: String)
  PortRange(port: Int)
}

fn parse_port(s: String) -> Result[Int, ConfigError] {
  let n = Int.parse(s).map_err(fn(_) => BadPort(text: s))?
  if n < 1 or n > 65535 {
    return Err(PortRange(port: n))
  }
  Ok(n)
}

fn main(sys: System) -> Result[Unit, IoError] {
  for s in ["8080", "x", "70000"] {
    let line = match parse_port(s) {
      Ok(p) => "ok ${p}"
      Err(BadPort(text: t)) => "not a number: ${t}"
      Err(PortRange(port: p)) => "out of range: ${p}"
    }
    sys.out.print_line(line)?
  }
  Ok(())
}
```

```output
ok 8080
not a number: x
out of range: 70000
```

`Result[T, E]` is the `(T, error)` pair as one value, so you cannot use `n` without checking the error. `?`
is `if err != nil { return err }`. Error types are ordinary enums, so `match` replaces `errors.Is` and
`errors.As`, and the checker tells you when a case is not handled. Ignoring a `Result` is warning
[W0101](../reference/errors.md#w0101). A panic is for bugs, as in Go. There is no `recover`: a panic in a task
panics the scope that started it, which cancels the sibling tasks and reports the first panic.

## Goroutines, channels and select

```go
jobs := make(chan int, 10)
results := make(chan int, 10)
var wg sync.WaitGroup
for w := 1; w <= 3; w++ {
	wg.Add(1)
	go func() { defer wg.Done(); for j := range jobs { results <- j * j } }()
}
for j := 1; j <= 5; j++ { jobs <- j }
close(jobs)
wg.Wait()
```

```mizan
fn worker(jobs: Receiver[Int], results: Sender[Int]) {
  var next = jobs.recv()
  while next.is_some() {
    results.send(next.or(0) * next.or(0))
    next = jobs.recv()
  }
}

fn main(sys: System) -> Result[Unit, IoError] {
  let (jtx, jrx) = channel[Int](capacity: 10)
  let (rtx, rrx) = channel[Int](capacity: 10)
  let total = scope(deadline: 5.seconds) { s =>
    for _ in 1..=3 {
      let _ = s.spawn(fn() => worker(jrx, results: rtx))
    }
    for j in 1..=5 {
      jtx.send(j)
    }
    jtx.close()
    var sum = 0
    for _ in 1..=5 {
      sum += rrx.recv().or(0)
    }
    sum
  }
  sys.out.print_line("${total}")
}
```

```output
55
```

- `scope { s => ... }` is a `sync.WaitGroup` plus `errgroup` plus `context.WithTimeout`: it waits for every
  task it spawned, cancels the others when one panics, and enforces `deadline:` (every scope states one,
  `none` included). A task cannot escape its
  scope, so goroutine leaks and "send on closed channel after main returned" do not happen.
- `s.spawn(f)` returns a task; `t.join()` gets its result.
- Channels are bounded (`capacity:` at least 1). `rx.recv()` returns `None` once the channel is closed and
  drained. `select { x from rx => ... after 1.seconds => ... closed => ... }` must have a timeout or a
  `closed` arm, so it cannot block forever by accident.
- Tasks share nothing mutable. Instead of a `sync.Mutex` around shared state, keep the state in an
  `actor` and send it messages ([concurrency](../reference/concurrency.md#actors)).
- In native builds tasks run in parallel on a thread pool sized to the machine; `mizan run` runs them
  one at a time in a deterministic order, and so does a native build with `MIZAN_SCHEDULE=deterministic`,
  which makes concurrency bugs reproducible. When every task is blocked, the program panics with a report
  of what each one waits for, instead of Go's "all goroutines are asleep".

## defer and Close

```go
f, err := os.Open(path)
if err != nil { return err }
defer f.Close()
```

There is no `defer`. Values that need cleanup are `resource record`s with a `drop` block, which runs exactly
once when the owner's scope ends: on return, on a panic, and when a task is cancelled. The checker rejects
a use after the value was moved or closed. Sockets and TLS streams in `std.net` and `std.tls` are
resources ([memory model](../reference/memory.md#resources)).

## Slices and maps

```go
xs := []int{3, 1, 4}
ys := xs          // shares the backing array
ys[0] = 99        // xs[0] is 99 too
m := map[string]int{}
m["a"]++
for k, v := range m { ... } // random order
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let xs = [3, 1, 4]
  var ys = xs
  ys[0] = 99
  var m: Map[String, Int] = Map.empty()
  m["b"] = m.get("b").or(0) + 1
  m["a"] = m.get("a").or(0) + 1
  for (k, v) in m {
    sys.out.print_line("${k}=${v}")?
  }
  sys.out.print_line("${xs} ${ys} ${xs.slice(1, 3)} ${xs.sort()}")
}
```

```output
a=1
b=1
[3, 1, 4] [99, 1, 4] [1, 4] [1, 3, 4]
```

Assignment copies (storage is shared until one side writes, so copies are cheap), so aliasing bugs through
slices are impossible. Maps iterate in key order, which makes output stable. Indexing out of range panics
with the index and the length, like Go.

## Tests, benchmarks, fuzzing

```mizan,test
fn reverse(s: String) -> String = s.chars().reverse().join("")

test "reverse" {
  assert reverse("abc") == "cba"
}

test "reverse rows" for (input, want) in [("", ""), ("a", "a"), ("añb", "bña")] {
  assert reverse(input) == want
}

bench "reverse 100 chars" {
  let _ = reverse("x".repeat(100))
}
```

`mizan test` is `go test`: table tests are built in (`test "name" for row in rows`, each row reported on its
own), `-k` is `-run`, `--jobs` is `-parallel`, `--coverage` and `--lcov` are `-cover` and `-coverprofile`,
and `mizan bench` runs `bench` blocks like `go test -bench`. Instead of fuzzing, trait laws are
property-tested with generated inputs, and functions marked `@proved` are checked for all inputs by an SMT
solver ([contracts](../reference/contracts.md)). Snapshot tests are built in too ([tooling](../tooling.md)).

## Tools

| Go | Mizan |
| --- | --- |
| `go run`, `go build` | `mizan run` (interpreter), `mizan build` (native, through C or LLVM) |
| `GOOS=wasip1 go build` | `mizan build --target wasm32-wasi` |
| `go vet`, `staticcheck` | `mizan check`, `mizan prove` |
| `gofmt` | `mizan fmt` |
| `go test`, `-cover`, `-bench` | `mizan test`, `--coverage`, `mizan bench` |
| `go mod`, `go.sum` | `mizan pkg`, `mizan.toml`, `mizan.lock` (signed registry, [packages](../packages.md)) |
| `go doc`, pkg.go.dev | `mizan doc`, `mizan test --doc` |
| `dlv`, `pprof` | `mizan debug`, `mizan dap`, `mizan run --profile`, `mizan build --profile` |
| `gopls` | `mizan lsp` |
| cgo | `foreign` blocks in trusted modules ([ffi](../ffi.md)) |

## What Mizan does not have (yet)

- **Go's standard library and ecosystem.** `std.http` is a small HTTP/1.1 client and server without
  keep-alive or HTTP/2; there is no `database/sql`, no `encoding/*` beyond JSON, no `html/template`, and
  the package registry is new. Several standard modules run only in the interpreter so far
  ([stdlib](../stdlib.md)).
- **Pointers and shared mutable state.** By design. Code that relies on two goroutines writing one struct
  must be restructured around an actor or channels.
- **Unstructured goroutines.** A task cannot outlive its scope. A long-lived background worker is a task in
  a scope near the top of `main`.
- **Build speed and maturity.** Native builds go through a C compiler or LLVM and take seconds, not
  milliseconds; the optimizer and runtime are young, and only Linux is tested (macOS and Windows compile,
  [platforms](../platforms.md)).
- **Mutexes, atomics, `sync.Pool`, `unsafe`, reflection, struct tags, `go:generate`.** Macros cover some
  code generation.
- **Garbage-collected cycles.** Values are reference counted with copy on write; since values cannot point
  back at themselves, there are no cycles to collect.
