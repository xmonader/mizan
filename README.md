# Mizan

Mizan is a general-purpose programming language meant to be easy to read, for people and for tools,
and hard to misuse. It has brace syntax with significant newlines, value semantics (no references;
copies share storage until one side writes), Ada-style range and refinement types, contracts that are
checked at run time, capabilities instead of ambient effects, and structured concurrency with a
deterministic schedule and, in native builds, a parallel one. Code marked `@total` or `@proved` is verified statically with an SMT solver,
and the type safety of a core calculus is proved in Lean 4. This repository holds the whole toolchain,
written in Rust with no crate dependencies: checker, reference interpreter, verifier, C, LLVM and
WebAssembly backends, formatter, language server, REPL, macros, and a package manager with a signed
registry.

- Website: [xmonader.github.io/mizan](https://xmonader.github.io/mizan/) (overview, a tour, getting
  started, the Lean proof).
- Design: [docs/DESIGN.md](docs/DESIGN.md). Where the implementation differs from it, see
  [Deviations](#deviations-from-docsdesignmd).
- Status: v0.7, an experimental language. [Status](#status) lists what works and what does not yet;
  [CHANGELOG.md](CHANGELOG.md) lists what each version added.

## Build

You need a Rust toolchain with `cargo` (edition 2021; tested with Rust 1.97). Other tools are needed
only for the features that use them:

| Tool | Used by |
| --- | --- |
| Z3 (tested) or cvc5, on `PATH` or named by `$MIZAN_Z3` | `mizan prove`, and verification on save in `mizan lsp` |
| a C compiler (`cc`, or `--cc` / `CC`) | `mizan build` (C backend, [docs/native.md](docs/native.md)) |
| `clang`, `opt` and `llvm-link` (LLVM 18 tested) | `mizan build --backend llvm` ([docs/llvm.md](docs/llvm.md)) |
| `clang` with the wasm32 target and `wasm-ld`; `wasmtime` to run the modules | `mizan build --target wasm32-wasi` ([docs/wasm.md](docs/wasm.md)) |
| Lean 4 with `lake` | checking the proof in [proof/](proof/README.md) and the differential tests against it (skipped without it) |
| `git` | git dependencies in `mizan.toml` |

```sh
cargo build --release                 # the `mizan` binary is target/release/mizan
cargo install --path crates/mizan-cli # or put it on PATH
cargo test --workspace                # every suite; tests whose tool is missing say so and skip
```

Linux on x86-64 and AArch64 is tested; macOS and Windows build but have not had a test run yet. On
Windows the toolchain and interpreter build and native builds through C have all but Unix sockets; the LLVM backend and interpreter FFI are Linux and macOS only. [docs/platforms.md](docs/platforms.md) has the details and what each claim
rests on. `tools/test-aarch64-qemu.sh` runs the whole suite for AArch64 under qemu-user on an x86-64
Linux machine, and `.github/workflows/ci.yml` runs it on Linux (x86-64 and AArch64), macOS and
Windows.

## First program

Follow these steps in an empty folder. They use the `mizan` built above; `mizan new` makes the
project, and every later command takes the project directory.

```sh
mizan new shop
```

Replace the content of `shop/src/main.mz` with this program:

```mizan run
module main

// Adds 10 percent of the amount, rounded down.
@proved pub fn with_tax(cents: Int) -> Int
  requires 0 <= cents and cents <= 1000000000000
  ensures result >= cents
{
  cents + cents / 10
}

test "tax never lowers the amount" {
  assert with_tax(100) == 110
  assert with_tax(0) == 0
}

pub fn main(sys: System) -> Unit {
  sys.out.print_line("total with tax: ${with_tax(1250)}")
}
```

```output
total with tax: 1375
```

Then, from the folder that holds `shop`:

```sh
mizan run shop                        # total with tax: 1375
mizan test shop                       # 1 passed, 0 failed, 0 skipped
mizan prove shop                      # 4 obligations, 4 proved (needs z3 or cvc5 on PATH, or $MIZAN_Z3)
mizan build shop -o shop/shop_bin     # native executable through C (needs a C compiler: cc, or --cc)
./shop/shop_bin                       # total with tax: 1375
```

`requires` and `ensures` are checked at run time by `run`, `test` and the built program. `@proved` asks
`mizan prove` to show that no run-time check can fail. Without the `requires` line, `prove` reports that
`cents + cents / 10` may overflow `Int` (M0901), with a counterexample. `mizan fmt shop --check` lists
files that are not in the canonical layout.

## Use

```sh
mizan run examples/wordfreq.mz --top 3 examples/sample.txt
mizan check file.mz                   # types only
mizan check file.mz --format json     # diagnostics as JSON lines on stdout
mizan test file.mz                    # `test` blocks + property tests of trait laws
mizan prove examples/proved_bank.mz   # prove @total/@proved code (needs z3 or cvc5)
mizan new hello && mizan run hello    # a multi-file project
mizan fmt src/ --check                # canonical formatting; lists files that differ
mizan build prog.mz                   # native executable through C
mizan build prog.mz --backend llvm    # native executable through LLVM
MIZAN_SCHEDULE=deterministic ./prog   # tasks in `mizan run`'s order instead of in parallel (docs/parallel.md)
mizan build prog.mz --target wasm32-wasi -o prog.wasm
mizan repl                            # interactive session (docs/repl.md)
mizan lsp                             # language server on stdin/stdout (see editors/)
mizan pkg lock                        # resolve dependencies, write mizan.lock (docs/packages.md)
mizan doc --std                       # API documentation as HTML, or in the terminal (docs/doc.md)
mizan test --coverage shop            # which lines and branches the tests ran (docs/coverage.md)
mizan profile prog.mz                 # where the time goes, per function (docs/profile.md)
mizan help build                      # every command and its options (docs/cli.md)
mizan audit                           # trusted modules, foreign functions, capabilities per dependency
mizan --help                          # every command and flag
```

Every command that takes a file also takes a project directory.

Exit code is 0 on success and 1 on any diagnostic, panic, failed test, failed or undecided proof obligation, or `main`
returning `Err`.

## A tour

```mizan run
module tour

type Percent = Int range 0..=100 // checked at compile time for literals

type Even = Int where it % 2 == 0 // checked by Even.check(x), which returns a Result

type Meters = distinct Float64 // no mixing with Float64: Meters.from(x), m.value

record Account {
  id: Int
  balance: Int
  limit: Int
  invariant balance >= -limit // checked on construction, `with` and field writes
}

enum Shape {
  Circle(radius: Float64)
  Rect(w: Float64, h: Float64)
}

fn area(s: Shape) -> Float64 = match s { // exhaustive, no unreachable arms
  Circle(radius: r) => Float64.pi * r * r
  Rect(w: w, h: h) => w * h
}

pub fn clamp(x: Int, lo: Int, hi: Int) -> Int
  requires lo <= hi // a failure blames the caller
  ensures lo <= result and result <= hi
{
  if x < lo { lo } else if x > hi { hi } else { x }
}

trait Monoid {
  fn empty() -> Self
  fn combine(self, other: Self) -> Self
  law identity(a: Self) { Self.empty().combine(a) == a } // property-tested by `mizan test`
}

impl Monoid for Int {
  fn empty() -> Int = 0
  fn combine(self, other: Int) -> Int = self + other
}

fn concat_all[T: Monoid](xs: List[T]) -> T = xs.fold(T.empty(), T.combine)

actor Counter {
  var n: Int = 0
  invariant n >= 0 // checked after every handler
  on add(k: Int) {
    n += k
  }
  on get() -> Int {
    n
  }
}

fn count(text: String) -> Map[String, Int] { // no capability: pure
  var m: Map[String, Int] = Map.empty()
  for w in text.words() {
    m[w.to_lower()] = m.get(w.to_lower()).or(0) + 1
  }
  m
}

pub fn main(sys: System) -> Result[Unit, AskError] {
  let p: Percent = 42
  let c = clamp(250, lo: 0, hi: 100) // arguments after the first are named
  let evens = [5, 2, 8, 1] |> filter(fn(x) => Even.check(x).is_ok()) |> sorted()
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

This program is [examples/tour.mz](examples/tour.mz). More programs: [examples/ledger](examples/ledger), a payments
service whose money rules are proved with `mizan prove examples/ledger`; [tests/conformance](tests/conformance) (each
with its expected output, error code or panic), [tests/stdlib](tests/stdlib), and the other files in
[examples/](examples).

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
- **Capabilities.** `main(sys: System)` receives `sys.out`, `sys.stdin`, `sys.fs`, `sys.args`, `sys.net`, `sys.clock` and the
  other capabilities; `sys.fs.read_only()` gives an `FsRead` with `read_text(path: Path)`. A function is pure iff
  no parameter holds a capability.
- **Closures capture by value.** Assigning to a captured variable is a compile error (M0207).
- **Concurrency has a deterministic schedule and a parallel one.** In the deterministic schedule (`mizan run`,
  `mizan test`, and native programs with `MIZAN_SCHEDULE=deterministic`) `s.spawn(f)` starts a task and runs it
  at once until it blocks or finishes; then the spawner continues. Tasks switch only at blocking points (a full or
  empty channel, `select`, `join`, the end of a scope), always to the next task of a FIFO ready queue, so a program
  prints the same thing on every run (see Channels below). Native programs use the parallel schedule by default:
  tasks and actor handlers run on a pool of worker threads, results of `join` and `map` are the same, and only the
  order of output between tasks can differ ([docs/parallel.md](docs/parallel.md)). `s.par_map` runs a pure function
  on several threads in every mode. `s.map(xs, f)` runs
  in order in the calling task (and collects `Result`s, returning the first `Err`); actor messages are
  queued and each handler runs to completion. A scope waits for all its tasks before it returns. A panicking
  task panics its scope: siblings still running are cancelled (their next blocking operation fails) and the
  first panic is reported. A panicking handler marks the actor failed:
  `ask` returns `Err(Failed(message: ...))`, and a failure nobody observed panics the scope at exit.
  Deadlines are checked at scope operations and at scope exit, not preemptively. Calling `ask` inside a
  handler is a compile error (M0601) and, through helper functions, a run-time panic.
- **`mizan test`** runs `test "..." { }` blocks, then checks every trait law against every impl whose
  `Self` is `Int`, `String`, `Bool` or a non-generic record of those: 200 cases from a fixed seed (ints
  mostly in -100..100, some in -1000..1000), reporting the first counterexample. Records that violate their
  invariant are regenerated. `--backend c|llvm|wasm` compiles them and runs each one in its own
  process, with the same values and the same report; `--backend all` runs the interpreter and all
  three.

### Diagnostics

Every diagnostic has a stable code, `file:line:col`, a message and a source snippet with a caret.

| Code | Meaning | Code | Meaning |
| --- | --- | --- | --- |
| M0001-4 | lexical errors (M0004: the layout of a `"""` string) | M0300 | type mismatch |
| M0010 | syntax error | M0301 | literal outside a range type |
| M0011 | chained comparison | M0302 | implicit narrowing to a refinement |
| M0101 | unknown name | M0303 | distinct type mixed with another type |
| M0102 | unknown type or trait | M0304 | implicit numeric conversion (Int/Float64, or between integer types) |
| M0103 | unknown module or import | M0305 | operator/indexing/iteration not defined for the type |
| M0104 | duplicate definition, or a name bound twice in one pattern | M0401 | non-exhaustive match (or refutable `let` pattern) |
| M0105 | unknown field or method | M0402 | unreachable match arm or alternative of `\|` |
| M0106 | public function without return type | M0501 | impure call in a contract, invariant, predicate or law |
| M0107 | type cannot be inferred | M0601 | `ask` inside an actor handler |
| M0108 | wrong number of type arguments | M0602 | scope without a deadline |
| M0109 | type parameter with a bound that nothing infers |  |  |
| M0201 | positional argument after the first | M0603 | scope handle, task or actor escaping its scope |
| M0202 | missing, unknown or duplicate argument/field | M0701 | trait not implemented / impl mismatch |
| M0203 | not callable | M0702 | duplicate impl |
| M0204 | use before initialization | M0704 | methods for a type that cannot have impls |
| M0205 | assignment or mutation of an immutable binding | M0801 | bad or missing `main` |
| M0110 | importing or calling an item that is private to another module | M0604 | `select` that could wait forever (no `after`/`closed` arm), or more than one of either |
| M0111 | import cycle (the cycle is printed) | M0605 | channel capacity below 1 |
| M0112 | `module` line does not match the file's path under `src/` | M0113 | another module's item used without importing it |
| M0114 | bad project: `mizan.toml` missing or invalid, nothing under `src/` | M0140 | a field without `pub` of another package's record is used or given |
| M0207 | assignment to a captured variable | M0208 | `inout` misuse: a value reached twice in one call, a missing or extra `inout` marker, or `inout` where changes would be lost |
| M0720-M0723 | trait not usable as `dyn` (object safety, docs/dyn.md) | M0724 | `dyn` value holding a capability |
| M0209 | `?` misuse or error type mismatch | M0210 | `break`/`continue`/`return` out of place |
| M0130 | constant refers to itself | M0131 | constant initializer or default value that loops, spawns or returns |
| M0132 | default value that is not a constant, or where there can be none | | |
| M0470 | `par_map` function that is not plain data (docs/parallel.md) | M0480-M0488 | resource ownership (docs/resources.md) |
| M0706 | overlapping impls | M0707 | orphan impl |
| M0708-M0710 | associated type missing, unknown or mismatched | M0711 | wrong type arguments of a trait, or an impl parameter that nothing fixes |
| M0211 | value of a statement not used (`let _ = ...` drops it) | M0403 | alternatives of `\|` that bind different names or types |

## Projects and modules

```
$ mizan new shop
$ tree shop
shop/mizan.toml        [package] name = "shop", version = "0.1.0", authors = [...], license = "Apache-2.0"
shop/src/main.mz       module main
```

A project is a directory with `mizan.toml` and `src/`. Module `a.b.c` is the file `src/a/b/c.mz`, which must start
with `module a.b.c` (M0112). The entry point is `src/main.mz` (`module main`, with `main`). `mizan run`, `check`,
`test` and `prove` load `src/main.mz`, follow its imports, and also load every other `.mz` file under `src/`, so
every module of a project is checked. A library has no `src/main.mz`: it is checked, tested and proved like any
project and used as a dependency, but not run or built.

```mizan fragment
module shop.store

import shop.model.{Item, Order}       // explicit names, no globs; only `pub` items (M0110)

pub record Store {
  items: List[Item]
}

impl Store {
  pub fn qty_of(self, name: String) -> Int { ... }   // methods are private unless `pub`
}
```

- Imports name items (`fn`, `record`, `enum`, `type`, `trait`, `actor`); importing an enum makes its variants
  usable. `import shop.model.{Item as ShopItem}` gives an item another name in this module. Using another module's item without importing it is M0113; a private item or method is M0110. A record field
  without `pub` can be used only inside the package that declares the record (M0140, docs/packages.md).
- Import cycles are rejected with the cycle, e.g. `import cycle: a -> b -> a` (M0111).
- `mizan.toml` has a `[package]` table with `name`, `version` (`MAJOR.MINOR.PATCH`), `authors` and `license`, and
  optionally `[dependencies]` and `[capabilities]` ([docs/packages.md](docs/packages.md)); any other key or table
  is an error (M0114).
- Modules are checked, run and proved together: contracts of a function in another module are used modularly by
  `mizan prove`, as within one file. See [tests/projects](tests/projects) for projects with expected results.

## Formatter (`mizan fmt`)

`mizan fmt <file|dir>...` rewrites files in the one canonical style; `--check` changes nothing, lists the files
that are not formatted and exits 1 if there are any (or if a file does not parse). The style has no options:
2-space indentation, K&R braces, one blank line between top-level items and none between imports (elsewhere runs
of blank lines become one), normalised spaces around operators, `,` and `:`, parentheses only where precedence
needs them, `requires`/`ensures`/`invariant`/`decreases` each on their own line indented 2, single-line lists
without trailing commas, and calls, lists, tuples, parameter lists and `with` that do not fit in 100 columns
broken one item per line (a trailing lambda with a block body hugs the call: `s.spawn(fn() {`). Pipelines that
do not fit put each `|>` stage on its own line. A block with one statement stays on one line as an `if` branch,
a match or select arm, a lambda, law or quantifier body when it fits; function, loop, scope and test bodies are
always broken.

Comments are kept: a comment after code on the same line stays there; any other comment goes on its own line
before the nearest following statement, item, member, arm, contract clause, argument, element, parameter or
`|>` stage. A comment between elements, arguments or parameters breaks the list one item per line. An or-pattern that does not
fit has one alternative per line. Integer and string literals are printed as written; a `"""` text moves with its
closing `"""`, so its value stays the same. `cargo test` checks, over every `.mz` file in `tests/` and `examples/`, that
formatting is idempotent, leaves the syntax tree unchanged (spans and node ids aside) and keeps every comment, and
that the repository's own files are formatted.

## Channels and `select`

```mizan run
module main

fn main(sys: System) -> Unit {
  let (tx, rx) = channel[Int](capacity: 2)     // bounded; capacity >= 1 (M0605); no unbounded variant
  let total = scope(deadline: 5.seconds) { s =>
    let _ = s.spawn(fn() {
      for i in 1..=5 {
        tx.send(i)                             // waits while the channel is full
      }
      tx.close()                               // dropping the last copy of `tx` also closes
    })
    var sum = 0
    var open = true
    while open {
      select {
        x from rx => { sum += x }              // fires when rx has a value
        after 1.seconds => { open = false }    // or when nothing arrives in time
        closed => { open = false }             // or when every channel is closed and drained
      }
    }
    sum
  }
  sys.out.print_line("total = ${total}")      // total = 15
}
```

- `channel[T](capacity: n)` returns `(Sender[T], Receiver[T])`. `tx.send(v)` waits while the channel is full and
  panics if it is closed; `tx.try_send(v)` returns `Err(Full(capacity: n))` instead of waiting; `rx.recv()`
  returns `Some(v)`, or `None` once the channel is closed and drained; `tx.close()` closes it, and so does dropping
  the last copy of the sender.
- `select` must have an `after d` arm or a `closed` arm (M0604). It is fair: the arm tried first rotates on every
  evaluation of the same `select`. Its value is the value of the arm that fired.
- In the interpreter (and in the deterministic schedule of native programs), tasks run as cooperative threads: each task has its own OS thread (and stack) in the interpreter, but only the task holding the
  scheduler's baton runs, and the baton moves only at blocking points, to the next task of a FIFO queue. A
  producer and a consumer over a bounded channel therefore interleave, and always in the same order. Values are
  shared between tasks without copying: they are immutable or copy-on-write, and no two threads ever touch them at
  once. The design and its soundness argument are in [crates/mizan-eval/src/sched.rs](crates/mizan-eval/src/sched.rs).
- When every task is blocked and none waits for a timeout, the program panics with a deadlock report:

```
panic: deadlock: every task is blocked
  --> 85_deadlock_detected.mz:11:5
  = main waits to join task #1 (spawned at 85_deadlock_detected.mz:10:13)
  = task #1 (spawned at 85_deadlock_detected.mz:10:13) waits to receive from channel #1 (created at 85_deadlock_detected.mz:8:18)
```

- `Sender` and `Receiver` are capabilities: a function that takes one is not pure, so contracts cannot use
  channels. A scope handle or a task cannot be sent over a channel (M0603). A blocking channel operation inside an
  actor handler panics (handlers run to completion).

## Verification (`mizan prove`)

A module or a single function opts into static verification with an annotation; the source is otherwise
unchanged, and `mizan run` executes it as before.

```mizan
module bank @proved          // every function in the module

@total fn fib(n: Int) -> Int // or one function
  requires n >= 0
  decreases n
= if n < 2 { n } else { fib(n - 1) +% fib(n - 2) }
```

| Level | What `mizan prove` proves |
| --- | --- |
| `@total` | termination (every loop and recursive call has a `decreases` measure that is non-negative and shrinks) and that no run-time check can fail: overflow, division by zero, bounds, refinements, callee preconditions, record and loop invariants, `assert` |
| `@proved` | everything `@total` proves, plus the function's own `ensures` |
| `@proved(laws)` | on a trait impl or a module line: `@proved` for the impl's methods, plus every law of the trait for that impl (M0914) |

`ghost fn` and `lemma` are always verified at the `@proved` level. Functions that take a capability (`main(sys:
System)`) in a verified module are reported with a note and not proved; trait-impl methods are reported the same
way, unless the trait method has a contract (then every impl of it is proved against that contract) or the impl is
`@proved(laws)`. `mizan prove` prints `N obligations, M proved, K cached, F failed, U unknown` and exits 1 unless every
obligation is proved. "Unknown" (the solver hit its resource limit) is never counted as proved.

```
$ mizan prove tests/verify/08_factorial_overflow.mz
error[M0901]: `n * fact(n - 1)` may overflow Int
  --> tests/verify/08_factorial_overflow.mz:10:26
   |
10 |   if n == 0 { 1 } else { n * fact(n - 1) }
   |                          ^^^^^^^^^^^^^^^
   = note: counterexample: n = 4611686018427387904
   = note: in `fact`
tests/verify/08_factorial_overflow.mz: 5 obligations, 4 proved, 0 cached, 1 failed, 0 unknown (z3)
```

Options: `--rlimit N` sets the solver's resource limit per obligation (deterministic solver steps, not time; default
20,000,000), `--no-cache` ignores and does not write the proof cache, `--format json` prints one JSON line per
obligation, then diagnostics, then a summary. The solver is `$MIZAN_Z3` when set (a path to `z3` or `cvc5`),
otherwise `z3`, then `cvc5`, from `PATH`; without one, `mizan prove` fails with M0900. Z3 is what is tested; the
cvc5 code path exists (`--rlimit-per`, `set-logic ALL`) but has not been run.

### Obligations

| Obligation | Generated at | Code |
| --- | --- | --- |
| No i64 overflow | `+ - *`, unary `-`, `/` and `%` (minimum divided by -1), compound assignment | M0901 |
| No division by zero | `/`, `%` | M0902 |
| Index in bounds | `xs[i]` reads, `xs[i] = v` writes | M0903 |
| Refinement holds | every implicit narrowing the checker accepted in verified code (argument, return, `let`, field, assignment, literal) | M0904 |
| Callee `requires` | every call (modular: the callee's body is not looked at) | M0905 |
| Own `ensures` | every `return` and the end of the body (`@proved` only); `result` and `old(x)` for `inout` parameters | M0906 |
| Record invariant | record construction, `with`, field assignment | M0907 |
| Loop invariant | on entry and preserved by every iteration | M0908 |
| Termination | loop `decreases`: `>= 0` at each iteration start and strictly smaller at its end; recursive calls (direct or mutual): `0 <= measure` and the callee's measure at the call `<` the caller's measure at entry | M0909 |
| `assert e` | proved, then assumed for the rest of the path | M0911 |
| Float conversions and bounds | `x.to_int()` (finite and in Int range, M0901), `clamp` and `format` arguments (M0905) | M0901, M0905 |
| Trait method contract | every impl proved against the trait's `ensures` (M0906); the trait's `requires` at every call (M0905) | M0905, M0906 |
| Trait law | each law of the trait, for an impl marked `@proved(laws)` | M0914 |

Assumed without proof at each point: the parameters' types (i64 range, refinements, record invariants, list
element types), the function's `requires`, the callee's `ensures` and result type after a call, loop invariants
at the loop head, and a lemma's `ensures` after `lemma_name(args)` is called as a statement.

### What verified code may use

`Int`, `Bool`, `Unit`, `String`, `Float64` (IEEE binary64, with the run-time comparison order and NaN rules),
`List[T]`, `Map[K, V]`, `Option[T]`, `Result[T, E]`, records and enums (generic ones too), refinement and plain
aliases, generic functions, `let`/`var`, assignment, `if`/`else`, `match`, `while` with `invariant` and `decreases`,
`for` over ranges and lists, `break`/`continue`, `return`, `?`, lambdas (passed to list methods, stored, passed to
user functions: an escaping lambda is proved safe for every argument of its parameter types), function-typed
parameters (calls through them are opaque), `dyn Trait` values and trait method calls (reasoned about through the
trait method's contract), wrapping operators, `assert`, calls to user functions, methods and lemmas (with `inout`
arguments that are variables), `forall`/`exists` over ranges, indices and a list's elements, and `old(e)` in
`ensures`. The full table, with the SMT encoding of each construct, is in
[docs/verify.md](docs/verify.md).

Rejected with M0910, naming the construct (never skipped): `==` on structures that hold floats (IEEE equality is
not identity) and on function or `dyn` values, generic functions instantiated with float-holding types, closures
that call their own recursion group, tuples, `distinct` types, `loop` (use `while true` with `decreases` and
`break`), `T.check(...)` (narrow with `if` instead), scopes, tasks, actors, channels and `select`, destructuring
`let`. `@total`/`@proved` loops
without `decreases` are M0931; recursion without `decreases` is M0930; a contract that calls back into its own
recursion group is M0932.

Contracts and ghost code are read over mathematical integers (no overflow obligations inside them). Ghost functions
may be called only from contracts, `assert`, other ghost functions and lemmas (M0920), and only in contracts of
`@proved` code (M0921). `mizan run` and `mizan test` erase ghost functions, lemmas, lemma calls and every contract
clause that mentions a ghost function; everything else, including deferred narrowings, is still checked at run time.

### Encoding

- Integers are SMT `Int`; i64 bounds are explicit obligations and assumptions. `/` and `%` truncate toward zero
  as at run time (`tdiv`/`trem` in the preamble).
- Records and enums are SMT datatypes, `List[T]` is `(Seq T)`, `Option` and `Result` are parametric datatypes;
  `xs[i] = v` produces a fresh sequence with the same length, `v` at `i` and the old elements elsewhere.
- Every function with supported types has an SMT function symbol. A non-recursive function whose body is a pure
  expression is defined with `define-fun`, so contracts can unfold it (ghost functions such as `is_sorted` work
  this way). A recursive function stays uninterpreted; when it is `@proved`, its contract becomes a quantified
  axiom triggered by applications of the symbol. A function never sees the axiom of its own recursion group: its
  recursive calls use the callee contract at the call site, guarded by the termination obligation. Only axioms
  and definitions that a query mentions are sent with it.
- Verification conditions come from symbolic execution of the IR in passive SSA form (equivalent to weakest
  preconditions on the passified program); every obligation is its own query, so every failure has its own
  location and counterexample. Distinct queries run in parallel.
- Counterexamples are the solver's model for the parameters (at entry), the locals visible at the failure,
  `inout` parameters' current values and `result`, printed as Mizan values (`Account(balance: 0, limit: 0)`,
  `[1, 2]`, `Some(3)`).
- Proved queries are cached in `.mizan-cache/proofs` (current directory), one file per FNV-1a 64-bit hash of the
  solver name, resource limit and query text, so an unchanged function is not re-proved.

### Trust base

The verifier is sound only relative to: the SMT solver; this crate's VC generation and encoding (checked by the
programs in `tests/verify`, including programs that must fail, but not mechanically verified); the type checker
and its exhaustiveness check (a `match` is assumed to cover every value); the reference interpreter for the
behaviour that the encoding models. Calls from verified code to unverified (checked) functions assume those
functions' `ensures`, which are checked at run time. Trait method contracts are not checked at run time; calls
through `dyn` values and type parameters assume them only when every impl is proved against them. By default
run-time checks are not removed from proved code: the interpreter checks every contract whether or not it was
proved, except clauses that mention ghost functions, which are erased and are established only by `mizan prove`.
The opt-in `--elide-proved-checks` option of `run`, `test` and `build` omits the overflow, list-bounds, refinement,
`assert`, loop, `requires`/`ensures` and record-invariant checks of functions whose obligations are all proved in
the proof cache for exactly that source (SHA-256 of each query); then the backends' memory safety for those list
reads rests on the proofs, and so on this trust base. The older `--trust-proofs` drops only `ensures` checks
([docs/verify.md](docs/verify.md)).

### Verification diagnostics

| Code | Meaning | Code | Meaning |
| --- | --- | --- | --- |
| M0900 | no SMT solver found | M0909 | measure not bounded or not decreasing (loops, recursion) |
| M0901 | possible overflow | M0910 | construct not supported in verified code |
| M0902 | possible division by zero | M0911 | `assert` may fail |
| M0903 | possible index out of bounds | M0912 | undecided: solver resource limit reached |
| M0904 | refinement may not hold | M0913 | solver error |
| M0905 | callee precondition may not hold | M0920 | ghost function or lemma used outside proofs |
| M0906 | postcondition may not hold | M0921 | ghost function in a contract of unverified code |
| M0907 | record invariant may not hold | M0930 | recursion without `decreases` |
| M0908 | loop invariant may not hold on entry or be preserved | M0931 | verified `while` loop without `decreases` |
| M0914 | trait law may not hold for an `@proved(laws)` impl | M0932 | contract depends on its own recursion group |

## Language server (`mizan lsp`)

`mizan lsp` speaks LSP 3.17 over stdin/stdout (Content-Length framing, std only). Positions are UTF-16 code
units, or UTF-8 bytes when the client offers `utf-8` in `general.positionEncodings`. Setups for Neovim, Helix,
Emacs (eglot) and a minimal VS Code extension are in [editors/](editors/README.md).

| Method | What it does |
| --- | --- |
| `initialize`, `initialized`, `shutdown`, `exit` | lifecycle; exit code 0 only after `shutdown` |
| `textDocument/didOpen`, `didChange` (full or incremental), `didSave`, `didClose` | open buffers override files on disk |
| `textDocument/publishDiagnostics` | parse and type errors with their `Mxxxx` code and range, notes appended to the message; for a file in a project (`mizan.toml` above it, file under `src/`) the whole project is checked and every module gets its diagnostics. On save, if the file or project has `@total`/`@proved` code and checks cleanly, the verifier runs (with the proof cache in `.mizan-cache/proofs`) and failed obligations appear as M09xx diagnostics with the counterexample |
| `textDocument/hover` | type of the name or expression under the cursor; for functions, methods and handlers the signature with `requires`/`ensures`/`decreases`; for types their definition (fields, variants, range or `where` refinement, `distinct`) |
| `textDocument/definition`, `textDocument/references` | functions, methods, handlers, records, enums, variants, fields, aliases, traits, actors, locals and parameters, across the modules of a project (import lists included) |
| `textDocument/documentSymbol` | outline: items with record fields, enum variants (and their fields), trait and impl methods, actor fields and handlers nested |
| `textDocument/completion` | locals and parameters in scope, the module's and imported items, prelude items, keywords; after `.` the fields, methods, variants or handlers of the receiver's type |
| `textDocument/formatting` | the `mizan fmt` result as one edit; no edits when the file does not parse |
| `textDocument/prepareRename`, `textDocument/rename` | locals, parameters and your own top-level functions and types, across the project; keywords, prelude and built-in names are refused |
| `textDocument/signatureHelp` | the callee's signature with the active parameter, for functions, methods, handlers and constructors |
| `textDocument/semanticTokens/full` | functions, methods, records, enums, variants, fields, aliases, traits, actors, locals and parameters |
| `textDocument/codeAction` | quick fixes: import a missing name, add missing match arms, name an argument, add missing arguments |
| `workspace/symbol` | substring search over the symbols of open documents |

Unknown notifications are ignored, unknown requests get MethodNotFound, and malformed JSON or framing gets a
ParseError response while the server keeps serving. While a buffer does not parse, hover, definition,
references and rename answer from the last analysis that type-checked. Not yet: incremental re-checking (every
change re-checks the file or project),
and fields or methods of built-in types in completion.

## Packages in pkg/

Each folder of [pkg/](pkg) is a package (a project with `mizan.toml`) that a program can depend on
(see [docs/packages.md](docs/packages.md)). The first line of each is from its README.

| Package | What it is |
| --- | --- |
| [bench](pkg/bench) | Micro-benchmarks: warm-up, a batch size found automatically, median and spread, outliers, throughput, a table or JSON, and comparison with a saved run |
| [brotli](pkg/brotli) | Brotli (RFC 7932): decompression with a limit, and compression about as small as `brotli -q 5` on text |
| [cache](pkg/cache) | A bounded cache with W-TinyLFU eviction, time to live and idle, and a form shared by tasks that loads a missing key once |
| [html](pkg/html) | HTML as browsers read it, CSS selectors and a sanitiser for HTML from strangers |
| [jsonrpc](pkg/jsonrpc) | JSON-RPC 2.0 server and client over standard input, TCP, a child program or HTTP, with line and `Content-Length` framing |
| [mcp](pkg/mcp) | Model Context Protocol (2026-07-28 and 2025-11-25): servers with tools whose schema comes from a record, and clients, over standard input and streamable HTTP |
| [jwt](pkg/jwt) | JSON Web Tokens (RFC 7519, RFC 7515 compact form): HS256 and HS512 are signed and verified; RS256, ES256 and EdDSA are verified only |
| [kv](pkg/kv) | An embedded, transactional, ordered key-value store in one file, written in Mizan |
| [magic](pkg/magic) | File type detection with libmagic, the library behind the `file` command (Linux only) |
| [markdown](pkg/markdown) | CommonMark to HTML, with tables, strikethrough and task lists |
| [metrics](pkg/metrics) | Counters, gauges and histograms with labels, in the Prometheus text format |
| [oauth](pkg/oauth) | An OAuth 2.0 and OpenID Connect client: authorization code with PKCE, client credentials, refresh and ID tokens |
| [postgres](pkg/postgres) | A PostgreSQL client: protocol 3.0, SCRAM-SHA-256, the `sql.db.Database` trait and a connection pool |
| [ratelimit](pkg/ratelimit) | Token buckets and sliding windows per key, in bounded memory, shared by the tasks of a program |
| [redis](pkg/redis) | A Redis client: RESP2 and RESP3 over TCP or TLS |
| [s3](pkg/s3) | Amazon S3 and services that speak its protocol: objects, listing, multipart upload, streaming and presigned URLs |
| [smtp](pkg/smtp) | Sending mail: SMTP with STARTTLS or TLS, AUTH PLAIN, LOGIN and XOAUTH2, and MIME messages with attachments |
| [sqlite](pkg/sqlite) | SQLite through the system's `libsqlite3`, with the `sql.db.Database` trait, prepared statements, transactions and a connection pool |
| [schedule](pkg/schedule) | Retry policies with backoff and jitter, cron lines with time zones, and periodic jobs without overlaps |
| [sql](pkg/sql) | The part of database access that does not depend on the database: values, rows, errors, the `Database` trait, transactions and migrations |
| [tar](pkg/tar) | Tar archives in memory: reading ustar, pax and GNU long names, writing, `.tar.gz` through `std.compress`, and safe extraction |
| [image](pkg/image) | PNG, JPEG and GIF, resizing and Exif orientation, with limits for untrusted files |
| [readline](pkg/readline) | Line editing with history, completion and multi-line input |
| [terminal](pkg/terminal) | Colours, tables, progress bars and spinners, and the cleaning of untrusted text |
| [tui](pkg/tui) | Full-screen terminal programs: a screen that writes only differences, layout, mouse, lists, tables and text fields |
| [testing](pkg/testing) | What `mizan test` does not do: properties over generated values with shrinking, named table cases, readable differences, snapshot files, test directories and state-machine tests |
| [web](pkg/web) | What `std.http`'s server and router leave to a service: middleware, cookies and sessions, CSRF, forms, typed parameters, static files and JSON errors |
| [websocket](pkg/websocket) | WebSocket (RFC 6455), server and client, over TCP or TLS |
| [xml](pkg/xml) | XML 1.0 with namespaces: a pull parser, a tree and a writer |
| [yaml](pkg/yaml) | YAML 1.2 with the core schema: a value type, a parser for document streams and an emitter |
| [zip](pkg/zip) | Zip archives in memory: reading (stored and deflate, ZIP64), writing and safe extraction |

## Status

| Area | Done (v0.7) | Not yet |
| --- | --- | --- |
| Syntax | Lexer with spans, `${}` interpolation, multi-line `"""` and raw `r"..."` strings, newline rules; or-patterns; default values of parameters and fields; recursive-descent parser with error recovery at item boundaries; `mizan fmt`; hygienic macros (`name!()`, `name! {}`, `@attr`) in expression, item, type and pattern position, `quote` repetition `$(...)*`/`$(...)+`, `pub macro fn` shared across modules and packages, `@derive(Eq, Show, Hash, Ord, Json)`, also for generic types, `embed_text!` and `embed_bytes!` for files of the project, `mizan expand`, LSP hover with the expansion ([docs/macros.md](docs/macros.md)) | `$(...)?`, definition-site resolution of an exported macro's free names, a step limit for macro bodies ([docs/macros.md](docs/macros.md)) |
| Modules and packages | `module`, explicit `import` of std and user items; projects with `mizan.toml` and `src/`, `pub` visibility (record fields too: a field of another package's record needs `pub`), cycle detection, `mizan new`; path, git and registry dependencies with version ranges, `mizan.lock` with SHA-256 hashes, vendoring, capability manifests and approvals, API diff and semver gate ([docs/packages.md](docs/packages.md)); a registry with Ed25519-signed packages and an append-only Merkle log, `mizan pkg publish`/`yank`/`transfer` ([docs/registry.md](docs/registry.md)) | Separate compilation, private names repeated across modules (see deviations), re-exports, qualified references (`util.f()`), several versions of one package in a build, HTTPS registries and mirrors |
| Types | `Int`, `Float64`, `Bool`, `String`, `Unit`, `List`, `Map`, `Set`, `Option`, `Result`, tuples, functions, records, enums, generics with local inference and trait bounds, explicit type arguments (`f[Int](x)`), `range`/`where` refinements, `distinct`; traits with type parameters ([docs/traits.md](docs/traits.md)), default methods and associated types, generic impls with coherence checks, `From` conversions in `?`, `const`; machine integers `Int8`..`UInt64` at their own width in every backend (full `UInt64`), with checked, saturating (`+|`) and wrapping (`+%`) arithmetic, explicit conversions and hex/binary/octal literals ([docs/integers.md](docs/integers.md)); a variant with one field is built without an allocation ([docs/native.md](docs/native.md)); `dyn Trait` with object-safety checks ([docs/dyn.md](docs/dyn.md)); affine `resource record` types with `sink` parameters and deterministic `drop`, stores into fields and elements, generic functions over resources, drops on panic and task cancellation ([docs/resources.md](docs/resources.md)) ([docs/types-v05.md](docs/types-v05.md)) | `Float32`, `Array[T, N]`, range refinements of sized integers, downcasting a `dyn` value, resources in generic user types, `Map` or `Set`, specialization |
| Static checks | Exhaustiveness and reachability (Maranget usefulness), definite initialization, immutability, purity of contracts, named-argument rule, compile-time literal range checks, actor rules, the ownership pass for resources (M0480-M0488), an unused value is an error (M0211), exclusive access for `inout` and `inout self` (M0208), `Eq`, `Ord` and `Hash` bounds; in `@total`/`@proved` code, implicit narrowing from flow facts (`if x >= 0 { let n: Nat = x }`) becomes a proof obligation | Flow narrowing in unverified code (it still needs `T.check`) |
| Verification | Run-time checking of every contract, invariant, refinement, loop invariant and measure; trait laws by property testing; `@total`/`@proved` modules and functions, `ghost fn`, `lemma`, `old()`, `decreases`; `mizan prove` with Z3 over integers (sized ones at their width), `Float64` (IEEE binary64), lists, strings, maps, generics, lambdas and function values, `dyn Trait` and trait calls through trait method contracts, `for`/`break`/`continue` and `?`, `@proved(laws)` ([docs/verify.md](docs/verify.md)); counterexamples, proof cache with SHA-256-checked entries; `--elide-proved-checks` omits the run-time checks of fully proved functions in the interpreter, C, LLVM and wasm (`--trust-proofs` drops only `ensures`); a Lean 4 type-safety proof of Mizan Core with no `sorry` ([proof/README.md](proof/README.md)), with an executable Core checker and evaluator proved sound in Lean (`mizan-core-ref`) that the Rust checker and interpreter are differentially tested against (`mizan core`, every repository program in the Core subset and 3000 generated programs)  | Omitting division, negation, a verified Rust checker or interpreter (the Lean link tests them, it does not prove them), a Core subset beyond `Int`/ranges/`Bool`/records/enums, testing with cvc5, differential testing of the VC generator, counterexample shrinking, `mizan fuzz`, `mizan mutate` |
| Concurrency | `scope(deadline:)` with `spawn`/`join`/`map`, actors with `send`/`ask`, invariants and failure reporting; bounded channels with `send`/`try_send`/`recv`/`close`, close on drop, fair `select` with `after` and `closed` arms; a deterministic schedule in the interpreter, in native builds and in wasm (through WebAssembly stack switching), and a parallel M:N schedule (the native default, C and LLVM: tasks and actors on a pool of worker threads, atomic counts for values that cross threads, checked with ThreadSanitizer), deadlock reports naming every blocked task, cancellation of a failed scope's tasks, `s.cancel()`; `s.spawn_isolated(f)`, whose panic `join` returns as a value while the siblings go on; `s.par_map` on threads in native builds and in the interpreter ([docs/parallel.md](docs/parallel.md)) | Threads in wasm (tasks run in the deterministic schedule there, `par_map` sequentially), parallel `spawn`ed tasks in the interpreter, task migration between workers and work stealing, preemption and preemptive deadlines, `Supervisor`, bounded actor mailboxes, schedule exploration, `try_recv`, `select` send arms |
| Capabilities | `System`, `Out`, `In` (standard input), `Fs`, `FsRead`, `Args`, `Net` (with `only(host)`, `only_port`), `Clock`, `Rng`, `SecureRandom`, `Env`, `Process`, `Foreign`, in the interpreter and in C and LLVM builds on Unix (C builds on Windows have `Clock`, `Rng`, `SecureRandom`, `Env`, signals, files, processes and standard input but no Unix sockets); `fs.under(path)` narrowing (refuses `..`, absolute paths and escaping symlinks); fakes `Fs.fake()`, `Clock.fake(ms)`, `Rng.seeded(n)`, `SecureRandom.fake(seed)`, `Env.fake(pairs)` | `Spawn`, `Net.fake()`, `In.fake()`; `sys.stdin` in wasm builds (`M1004`); `Process` in wasm builds (`M1004`); fs fakes, the `std.fs` operations beyond `read_text` and `fs.under` in wasm builds (`M1004`); `Clock`, `Rng`, `SecureRandom`, `Env` and `std.log` in wasm builds (`M1004`); `Net` in wasm (`M1205`) |
| Stdlib | Built-in helpers written in Mizan over C and Rust primitives. Strings (Unicode case in every backend), lists, maps, `Set`, `Bytes`, math and bit operations, `std.time` (UTC dates, ISO-8601), `std.json` (RFC 8259), `std.regex` (linear-time Pike VM), `std.log`, `std.bigint`, `std.decimal` (parts of these two and of `std.time` are proved), `std.toml`, `std.binary` (a compact format, `@derive(Binary)`), `std.watch` (file changes), `std.ini`, `std.unicode` (normalization, grapheme clusters, case folding), `std.csv`, `std.cli`, `std.path`, `std.process` (commands, pipelines and children, [docs/process.md](docs/process.md); not on wasm), `std.heap`, `std.deque`, `std.iter` (lazy iterators, [docs/iteration.md](docs/iteration.md)), `std.compress` (DEFLATE, zlib, gzip, Zstandard), `std.encoding` (hex, base64, percent) and `std.crypto` (SHA-2, SHA-1, HMAC, HKDF, CRC-32, checks of RSA, ECDSA and Ed25519 signatures with `PublicKey`, AES-GCM and ChaCha20-Poly1305 encryption, X25519 and signing, [docs/crypto.md](docs/crypto.md); not independently audited); `std.net` (TCP, UDP), `std.tls` (TLS 1.3 client and server with certificate verification, its own std-only cryptography, not independently audited) and `std.http` (HTTP/1.1 and HTTPS client and server, with a router, deadlines, streamed bodies and concurrent connections) in the interpreter and in native builds, the same TLS engine linked into C and LLVM executables; and `std.text`, `std.template`, `std.timezone`, `std.url`, `std.uuid`, `std.semver`, `std.glob`, `std.random`, `std.password`, `std.secret`, and `std.file` (open files, not on wasm) ([docs/stdlib.md](docs/stdlib.md), [docs/net.md](docs/net.md), [docs/tls.md](docs/tls.md)) | HTTP/2, reuse of client connections in `std.http`, TLS 1.2, TLS session resumption and client certificates, certificate revocation checks, an independent audit of `std.crypto`, Unicode classes and word boundaries in regexes; networking in wasm |
| Backends | `mizan build` through C (default), through LLVM IR (`--backend llvm`, similar speed), and to `wasm32-wasi` (own freestanding libc, no wasi-libc; files through preopened directories; tasks, channels and actors through WebAssembly stack switching, `wasmtime run -W stack-switching=y`); networking, TLS and FFI in the C and LLVM backends; each checked against the interpreter by a differential test over every conformance, stdlib and example program ([docs/native.md](docs/native.md), [docs/llvm.md](docs/llvm.md), [docs/wasm.md](docs/wasm.md)) | LLVM: some generic-impl methods and `From` in `?` (`M1300`); wasm: networking (`M1205`), threads, `CStr`/`Ptr` across imports (`M1203`); debug info |
| FFI | `@trusted` modules, `foreign "C"` blocks with assumed contracts checked at run time, `Ptr[T]`/`CStr`/C numeric types, sized integers as `int8_t`..`uint64_t`, `out` parameters, variadics with a fixed list, C structs checked against the header (also by value up to 16 bytes), callbacks into Mizan (during a call or kept in a resource), `mizan bind` from a header, `Foreign` capability, `@export("C")` and `mizan build --lib`, `mizan audit` ([docs/ffi.md](docs/ffi.md)); in the C and LLVM backends; on wasm32-wasi foreign functions over numeric types are imports from another wasm module | Unions, bit-fields, arrays of pointers, callbacks from other threads, structs and callbacks in wasm, `CStr`/`Ptr` across wasm imports, WIT, `bindgen` for Rust |
| Tooling | `mizan run`, `check`, `test`, `prove`, `fmt`, `new`, `expand`, `build`, `repl` (line editing, history, completion; [docs/repl.md](docs/repl.md)), `lsp` (see [Language server](#language-server-mizan-lsp)), `pkg`, `registry`, `audit`; human and JSON diagnostics | Incremental re-checking in the language server, completion of built-in types' members, breaking long binary expressions in `mizan fmt` |
| Platforms | Linux x86-64 (every suite run natively) and Linux AArch64 (every suite run under qemu-user, `tools/test-aarch64-qemu.sh`); task switches by a small assembly routine on x86-64 and AArch64; the LLVM module takes clang's target triple and data layout; compile checks for macOS arm64 and Windows x86-64; CI for Linux x86-64 and AArch64, macOS and Windows ([docs/platforms.md](docs/platforms.md)) | A passing run on macOS and Windows (their CI jobs may fail for now); Unix sockets in native builds, the LLVM backend and interpreter FFI on Windows; reading the macOS keychain; other architectures |

### Diagnostic code ranges

| Codes | Where | Documented in |
| --- | --- | --- |
| `M0001`-`M0113`, `M0130`-`M0132`, `M0201`-`M0801` | lexer, parser and checker | [Diagnostics](#diagnostics) below, [docs/types-v05.md](docs/types-v05.md), [docs/dyn.md](docs/dyn.md), [docs/resources.md](docs/resources.md), [docs/parallel.md](docs/parallel.md) |
| `M0114`-`M0124`, `M0150`-`M0158` | projects, packages, registry | [docs/packages.md](docs/packages.md) |
| `M0125`-`M0129` | FFI | [docs/ffi.md](docs/ffi.md) |
| `M0900`-`M0932` | verifier | [Verification diagnostics](#verification-diagnostics) below |
| `M1000`-`M1010` | C backend (`M1010`: FFI and `--lib`) | [docs/native.md](docs/native.md), [docs/ffi.md](docs/ffi.md) |
| `M1101`-`M1112` | macros | [docs/macros.md](docs/macros.md) |
| `M1203`, `M1205` | wasm target (`M1200`-`M1202`, `M1204` retired) | [docs/wasm.md](docs/wasm.md) |
| `M1300`-`M1306` | LLVM backend | [docs/llvm.md](docs/llvm.md) |

### Deviations from docs/DESIGN.md

- **Named arguments.** The rule applies to user functions, methods, handlers and constructors. Built-in
  methods take positional arguments (`xs.fold(init, f)`, `s.map(xs, f)`), as the design's own examples do.
  The `Monoid` example's `combine(a, b)` becomes `combine(self, other: Self)` so that calls follow the rule.
- **`inout` at the call site.** The caller writes `normalize(inout p)` (and `b: inout y`); the design does
  not say how calls look.
- **Line continuation** also happens when the next line starts with `|>` or `.` (method chains), which the
  design's pipeline examples need; the design text mentions only trailing operators.
- **Flow-fact narrowing exists only in `@total`/`@proved` code**, where the verifier proves it; in checked code
  tour examples that need it use `Int`: the `RateLimiter` token count, the word counters (`Map[String, Int]`), and
  `Inventory` stock.
- **Verification.** Levels are `@total`, `@proved` and `@proved(laws)`; `@proved(laws)` is written on a trait impl
  or a module line. `decreases` is written in a function's contract (`requires ... ensures ... decreases n`).
  `@total` does not prove a function's own `ensures`, which stays a run-time check. Proved code keeps its run-time
  checks unless `--elide-proved-checks` is given. Trait method contracts are proved for every impl but not checked
  at run time. Functions taking a capability (such as `main`) and trait-impl methods inside a verified module
  (other than impls of methods with a contract and `@proved(laws)` impls) are reported and not proved. Lemmas are called with the
  usual argument rule (`sorted_slice(xs, lo: 1, hi: 3)`).
- **Library surface.** `sys.args` is an `Args` value (`flag`, `positional`, `all`, `len`, `Args.from`) as
  wordfreq needs; `read_text(path: Path) -> Result[String, FsError]`; `print` and `print_line` return
  `Unit`: a write that fails ends the program with exit code 1, and `sys.out.flush()` returns the error to handle it. `Fs.Read` is spelled `FsRead`; `Array` is `List`.
  `Path` is `distinct String`; `Nat`, `Positive`, `NonEmpty[T]`, `IoError` and `AskError` come from a
  prelude written in Mizan.
- **Names.** Variant names are unique per program (constructors are unqualified; `Shape.Circle` also
  works). In patterns an uppercase name is a variant and a lowercase name is a binding. A variant field
  cannot carry an inline `where` (use a named refinement alias). `x |> f(a)` calls `f(x, a)` when a
  function `f` is in scope and the method `x.f(a)` otherwise.
- **Projects.** All modules of a project are checked as one program, so top-level names must be unique across
  the project's modules, private ones included (M0104), as variant names already are; the design implies
  per-module namespaces. A module refers to imported items by their bare names; `module.item` paths are not
  supported. Unused modules under `src/` are still loaded and checked.
- **Channels.** The design's "closing case" of `select` is a `closed => ...` arm, taken when every channel of the
  `select` is closed and drained. `select` is a keyword; `channel` followed by `[` always starts a channel
  expression. `try_send` reports a full channel as `Err(Full(capacity: n))` (`Full` is a prelude record);
  sending on a closed channel panics. In `mizan run` tasks are not parallel and switch only at blocking points; native builds run them in parallel (docs/parallel.md).
- **Return types.** An omitted return type means `Unit`; public functions must write it (`-> Unit`).
- **Scope bodies** are closures: `?` and `return` inside them leave the scope body with the scope's value.
- **Integers.** Range refinements are over `Int` only, so the design's `type Port = UInt16 range 1..=65535`
  is written over `Int`. Besides the design's total `T.from`, narrowing conversions are named:
  `T.narrow` (panics), `T.try_from` (a `Result`), `T.wrapping_from`, `T.saturating_from`
  ([docs/integers.md](docs/integers.md)).

## Layout

```
crates/mizan-syntax        lexer, parser, AST, spans, diagnostics, formatter (fmt.rs)
crates/mizan-check         name resolution, type checker, exhaustiveness, prelude, projects, packages, desugaring
crates/mizan-macro         macro expander and `@derive`
crates/mizan-eval          reference interpreter, task scheduler (sched.rs), networking
crates/mizan-tls           TLS 1.3 client and server, X.509 verification and the cryptography they use
crates/mizan-verify        verifier: program model, IR lowering, VC generation, SMT encoding, solver, cache
crates/mizan-codegen-c     C backend and its runtime (also the wasm32-wasi target and its libc)
crates/mizan-codegen-llvm  LLVM IR backend
crates/mizan-lsp           language server: JSON, positions, project index, LSP methods (`mizan lsp`)
crates/mizan-cli           the `mizan` binary (run, build, pkg, registry, repl, audit) and the test harnesses
editors                    Neovim, Helix and Emacs setups; a minimal VS Code extension (editors/vscode)
proof                      Lean 4 proof of type safety for Mizan Core
site                       the website (static HTML) and the checks for its code samples
bench                      benchmark programs for the backends
tools                      test-aarch64-qemu.sh: the test suite for AArch64 under qemu-user
.github/workflows          CI (Linux x86-64 and AArch64, macOS, Windows; site; Lean) and the Pages deployment
tests/conformance          programs with expected output, error codes or panics
tests/stdlib               standard library programs, run like the conformance programs
tests/projects             multi-file projects with expected output, errors or proof results
tests/packages             package, lockfile and registry scenarios
tests/verify               programs with expected obligation counts, failure codes and counterexamples
tests/macros, tests/ffi    macro and FFI programs
examples                   tour.mz, wordfreq.mz, inventory.mz, proved_bank.mz (fully proved), shapes.mz, invoice.mz, http_hello.mz
```

## License

Apache-2.0, see [LICENSE](LICENSE).
