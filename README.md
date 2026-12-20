# Mizan

Mizan is a general-purpose language that aims to be easy to read for people and agents and hard to misuse:
brace syntax with significant newlines, value semantics, Ada-style range and refinement types, contracts,
capabilities instead of ambient effects, and structured concurrency. The full design is in [docs/DESIGN.md](docs/DESIGN.md).

This repository is **v0.1**: a static checker and a reference interpreter written in Rust (std only, no dependencies).

## Build and run

```sh
cargo build --release
./target/release/mizan run examples/wordfreq.mz --top 3 examples/sample.txt
./target/release/mizan check file.mz                # types only
./target/release/mizan check file.mz --format json  # diagnostics as JSON lines on stdout
./target/release/mizan test file.mz                 # `test` blocks + property tests of trait laws
cargo test                                          # unit tests + the conformance suite
```

Exit code is 0 on success and 1 on any diagnostic, panic, failed test, or `main` returning `Err`.

## A tour of what works in v0.1

```mizan
module tour

import std.text.{words, lowercase}

type Percent = Int range 0..=100        // checked at compile time for literals
type Even = Int where it % 2 == 0       // checked by Even.check(x), which returns a Result
type Meters = distinct Float64          // no mixing with Float64: Meters.from(x), m.value

record Account {
  id: Int
  balance: Int
  limit: Int
  invariant balance >= -limit           // checked on construction, `with` and field writes
}

enum Shape {
  Circle(radius: Float64)
  Rect(w: Float64, h: Float64)
}

fn area(s: Shape) -> Float64 = match s {  // exhaustive, no unreachable arms
  Circle(radius: r) => Float64.pi * r * r
  Rect(w: w, h: h) => w * h
}

pub fn clamp(x: Int, lo: Int, hi: Int) -> Int
  requires lo <= hi                     // a failure blames the caller
  ensures lo <= result and result <= hi
{
  if x < lo { lo } else if x > hi { hi } else { x }
}

trait Monoid {
  fn empty() -> Self
  fn combine(self, other: Self) -> Self
  law identity(a: Self) { Self.empty().combine(a) == a }   // property-tested by `mizan test`
}

impl Monoid for Int {
  fn empty() -> Int = 0
  fn combine(self, other: Int) -> Int = self + other
}

fn concat_all[T: Monoid](xs: List[T]) -> T = xs.fold(T.empty(), T.combine)

actor Counter {
  var n: Int = 0
  invariant n >= 0                      // checked after every handler
  on add(k: Int) { n += k }
  on get() -> Int { n }
}

fn count(text: String) -> Map[String, Int] {   // no capability: pure
  var m: Map[String, Int] = Map.empty()
  for w in words(text) {
    m[lowercase(w)] = m.get(lowercase(w)).or(0) + 1
  }
  m
}

pub fn main(sys: System) -> Result[Unit, AskError] {
  let p: Percent = 42
  let c = clamp(250, lo: 0, hi: 100)            // arguments after the first are named
  let evens = [5, 2, 8, 1]
    |> filter(fn(x) => Even.check(x).is_ok())
    |> sort()
  sys.out.print_line("${p} ${c} ${evens} ${area(Circle(radius: 1.0))} ${concat_all([1, 2, 3])}")
  sys.out.print_line("${count("a b A")}")

  scope(deadline: 5.seconds) { s =>
    let counter = s.start(Counter())
    counter.send(add(k: 2))
    let t = s.spawn(fn() => clamp(7, lo: 0, hi: 5))
    let total = counter.ask(get())? + t.join()
    sys.out.print_line("total = ${total}")
    Ok(())
  }
}

test "clamp keeps values in range" {
  assert clamp(-3, lo: 0, hi: 10) == 0
}
```

More programs: [tests/conformance](tests/conformance) (81 programs, each with its expected output or
error code), [examples/wordfreq.mz](examples/wordfreq.mz) and [examples/inventory.mz](examples/inventory.mz).

### Semantics worth knowing

- **Values, not references.** Lists, maps and records are values; `var b = a; b.push(1)` leaves `a`
  unchanged. Copies are cheap: they share storage until one side writes (copy on write).
- **Checked arithmetic.** `Int` is 64-bit; overflow and division by zero panic with the location.
  `+%`, `-%`, `*%` wrap. `Int + Float64` is a compile error; convert with `.to_float()` / `.to_int()`.
- **Refinements.** A refined value widens to its base for free. Narrowing needs `T.check(x)` (or
  `T.parse(s)` for integer refinements); only integer literals assigned to `range` types are checked at
  compile time (M0301). `var` bindings without an annotation take the base type; `let` keeps the refinement.
- **Contracts at run time.** `requires`, `ensures` (with `result`), record and actor invariants, loop
  `invariant`s (checked before every test of the loop condition) and `decreases` (must stay `>= 0` and
  strictly decrease) are checked. A failure prints the contract text and the values of its variables.
  Contracts, invariants, refinement predicates, `assert` and laws may only call pure functions (M0501).
- **Capabilities.** `main(sys: System)` receives `sys.out`, `sys.fs` and `sys.args`; `sys.fs.read_only()`
  gives an `FsRead` with `read_text(path: Path)`. A function is pure iff no parameter holds a capability.
- **Closures capture by value.** Assigning to a captured variable is a compile error (M0207).
- **Concurrency is a deterministic sequential schedule.** `s.spawn(f)` runs `f` to completion immediately;
  `s.map(xs, f)` runs in order (and collects `Result`s, returning the first `Err`); actor messages are
  queued and each handler runs to completion. This is one legal schedule of the design's model, not
  parallel execution. A panicking task panics its scope. A panicking handler marks the actor failed:
  `ask` returns `Err(Failed(message: ...))`, and a failure nobody observed panics the scope at exit.
  Deadlines are checked at scope operations and at scope exit, not preemptively. Calling `ask` inside a
  handler is a compile error (M0601) and, through helper functions, a run-time panic.
- **`mizan test`** runs `test "..." { }` blocks, then checks every trait law against every impl whose
  `Self` is `Int`, `String`, `Bool` or a non-generic record of those: 200 cases from a fixed seed (ints
  mostly in -100..100, some in -1000..1000), reporting the first counterexample. Records that violate their
  invariant are regenerated.

### Diagnostics

Every diagnostic has a stable code, `file:line:col`, a message and a source snippet with a caret.

| Code | Meaning | Code | Meaning |
| --- | --- | --- | --- |
| M0001-3 | lexical errors | M0300 | type mismatch |
| M0010 | syntax error | M0301 | literal outside a range type |
| M0011 | chained comparison | M0302 | implicit narrowing to a refinement |
| M0101 | unknown name | M0303 | distinct type mixed with another type |
| M0102 | unknown type or trait | M0304 | implicit Int/Float64 conversion |
| M0103 | unknown module or import | M0305 | operator/indexing/iteration not defined for the type |
| M0104 | duplicate definition | M0401 | non-exhaustive match (or refutable `let` pattern) |
| M0105 | unknown field or method | M0402 | unreachable match arm |
| M0106 | public function without return type | M0501 | impure call in a contract, invariant, predicate or law |
| M0107 | type cannot be inferred | M0601 | `ask` inside an actor handler |
| M0108 | wrong number of type arguments | M0602 | scope without a deadline |
| M0201 | positional argument after the first | M0603 | scope handle, task or actor escaping its scope |
| M0202 | missing, unknown or duplicate argument/field | M0701 | trait not implemented / impl mismatch |
| M0203 | not callable | M0702 | duplicate impl |
| M0204 | use before initialization | M0704 | impl target not supported in v0.1 |
| M0205 | assignment or mutation of an immutable binding | M0801 | bad or missing `main` |
| M0207 | assignment to a captured variable | M0208 | `inout` misuse or aliasing |
| M0209 | `?` misuse or error type mismatch | M0210 | `break`/`continue`/`return` out of place |

## Status

| Area | Done in v0.1 | Not yet |
| --- | --- | --- |
| Syntax | Lexer with spans, `${}` interpolation, newline rules; recursive-descent parser for every construct in the tour below, error recovery at item boundaries | Syntax extension (`sql! {}`, `@derive`), formatter |
| Modules | `module`, explicit `import` of std items (`std.text`, `std.fs`, `std.cli`, `std.io`, `std.concurrent`) | Multi-file programs and user module imports, packages, `mizan.toml` |
| Types | Int, Float64, Bool, String, Unit, List, Map, Option, Result, tuples, functions, records, enums, generics with local inference and trait bounds, `range`/`where` refinements, `distinct` | Int8..UInt64, Float32, Decimal, BigInt, `Array[T, N]`, saturating ops (`+|`), resource/affine types, associated types, `dyn Trait`, explicit type arguments at call sites, generic impls (`impl Show for List[T]`), trait default methods, `From` conversions for `?` |
| Static checks | Exhaustiveness and reachability (Maranget usefulness), definite initialization, immutability, purity of contracts, named-argument rule, compile-time literal range checks, actor rules | Narrowing from flow facts (`if x >= 0 { let n: Nat = x }`), must-use for `Result` values |
| Verification | Run-time checking of every contract, invariant, refinement, loop invariant and measure; trait laws by property testing | `@total`, `@proved`, SMT discharge (Z3/cvc5), `ghost`, `lemma`, `old()`, `assume`, shrinking of counterexamples, contract-driven input generation, `mizan fuzz`, `mizan mutate`, `mizan audit` |
| Concurrency | `scope(deadline:)` with `spawn`/`join`/`map`, actors with `send`/`ask`, invariants and failure reporting, deterministic sequential execution | Real parallelism (M:N scheduler), cooperative cancellation, preemptive deadlines, channels and `select`, `Supervisor`, bounded mailboxes / `try_send`, schedule exploration (`--schedules`) |
| Capabilities | `System`, `Out`, `Fs`, `FsRead`, `Args` | `Net`, `Clock`, `Rng`, `Spawn`, `Foreign`, narrowing such as `.under(path)` / `.only(host:)`, test fakes |
| Tooling | `mizan run`, `check`, `test`, human and JSON diagnostics | Native backend and Mizan Core IR, LSP, package manager, REPL |
| FFI | none | `extern` declarations, `trusted` packages |
| Top-level items | functions, types, traits, impls, actors, tests | top-level constants |

### Deviations from docs/DESIGN.md

- **Named arguments.** The rule applies to user functions, methods, handlers and constructors. Built-in
  methods take positional arguments (`xs.fold(init, f)`, `s.map(xs, f)`), as the design's own examples do.
  The `Monoid` example's `combine(a, b)` becomes `combine(self, other: Self)` so that calls follow the rule.
- **`inout` at the call site.** The caller writes `normalize(inout p)` (and `b: inout y`); the design does
  not say how calls look.
- **Line continuation** also happens when the next line starts with `|>` or `.` (method chains), which the
  design's pipeline examples need; the design text mentions only trailing operators.
- **Flow-fact narrowing is not implemented**, so tour examples that need it use `Int`: the `RateLimiter`
  token count, the word counters (`Map[String, Int]`), and `Inventory` stock.
- **Library surface.** `sys.args` is an `Args` value (`flag`, `positional`, `all`, `len`, `Args.from`) as
  wordfreq needs; `read_text(path: Path) -> Result[String, IoError]`; `print_line` returns
  `Result[Unit, IoError]` as in the hello-world example. `Fs.Read` is spelled `FsRead`; `Array` is `List`.
  `Path` is `distinct String`; `Nat`, `Positive`, `NonEmpty[T]`, `IoError`, `AskError` and `abs` come from a
  prelude written in Mizan.
- **Names.** Variant names are unique per program (constructors are unqualified; `Shape.Circle` also
  works). In patterns an uppercase name is a variant and a lowercase name is a binding. A variant field
  cannot carry an inline `where` (use a named refinement alias). `x |> f(a)` calls `f(x, a)` when a
  function `f` is in scope and the method `x.f(a)` otherwise.
- **Return types.** An omitted return type means `Unit`; public functions must write it (`-> Unit`).
- **Scope bodies** are closures: `?` and `return` inside them leave the scope body with the scope's value.

## Layout

```
crates/mizan-syntax   lexer, parser, AST, spans, diagnostics
crates/mizan-check    name resolution, type checker, exhaustiveness, prelude
crates/mizan-eval     reference interpreter
crates/mizan-cli      the `mizan` binary and the conformance harness
tests/conformance     81 programs with expected output, error codes or panics
examples              wordfreq.mz, inventory.mz
```

## License

Apache-2.0, see [LICENSE](LICENSE).
