# Mizan

Mizan is a general-purpose language that aims to be easy to read for people and agents and hard to misuse:
brace syntax with significant newlines, value semantics, Ada-style range and refinement types, contracts,
capabilities instead of ambient effects, and structured concurrency. The full design is in [docs/DESIGN.md](docs/DESIGN.md).

This repository holds a static checker, a reference interpreter and a static verifier for `@total` and `@proved`
code, written in Rust (std only, no crate dependencies). The verifier runs an SMT solver (Z3 or cvc5) as a subprocess.

## Build and run

```sh
cargo build --release
./target/release/mizan run examples/wordfreq.mz --top 3 examples/sample.txt
./target/release/mizan check file.mz                # types only
./target/release/mizan check file.mz --format json  # diagnostics as JSON lines on stdout
./target/release/mizan test file.mz                 # `test` blocks + property tests of trait laws
./target/release/mizan prove examples/proved_bank.mz  # prove @total/@proved code (needs z3 or cvc5)
./target/release/mizan new hello && ./target/release/mizan run hello   # a multi-file project
./target/release/mizan fmt src/ --check             # canonical formatting; lists files that differ
./target/release/mizan lsp                          # language server on stdin/stdout (see editors/)
cargo test                                          # unit tests, conformance, project, formatter, verification and LSP suites
```

Every command that takes a file also takes a project directory.

Exit code is 0 on success and 1 on any diagnostic, panic, failed test, failed or undecided proof obligation, or `main`
returning `Err`.

## A tour of what works in v0.1

```mizan
module tour

import std.text.{words, lowercase}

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
  for w in words(text) {
    m[lowercase(w)] = m.get(lowercase(w)).or(0) + 1
  }
  m
}

pub fn main(sys: System) -> Result[Unit, AskError] {
  let p: Percent = 42
  let c = clamp(250, lo: 0, hi: 100) // arguments after the first are named
  let evens = [5, 2, 8, 1] |> filter(fn(x) => Even.check(x).is_ok()) |> sort()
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

More programs: [tests/conformance](tests/conformance) (91 programs, each with its expected output or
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
- **Concurrency is one deterministic interleaving.** `s.spawn(f)` starts a task and runs it at once until it
  blocks or finishes; then the spawner continues. Tasks switch only at blocking points (a full or empty
  channel, `select`, `join`, the end of a scope), always to the next task of a FIFO ready queue, so a program
  prints the same thing on every run (see Channels below). It is not parallel execution. `s.map(xs, f)` runs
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
| M0110 | importing or calling an item that is private to another module | M0604 | `select` that could wait forever (no `after`/`closed` arm), or more than one of either |
| M0111 | import cycle (the cycle is printed) | M0605 | channel capacity below 1 |
| M0112 | `module` line does not match the file's path under `src/` | M0113 | another module's item used without importing it |
| M0114 | bad project: `mizan.toml` missing or invalid, no `src/main.mz` | | |
| M0207 | assignment to a captured variable | M0208 | `inout` misuse or aliasing |
| M0720-M0723 | trait not usable as `dyn` (object safety, docs/dyn.md) | M0724 | `dyn` value holding a capability |
| M0209 | `?` misuse or error type mismatch | M0210 | `break`/`continue`/`return` out of place |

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
every module of a project is checked.

```mizan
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
  usable. Using another module's item without importing it is M0113; a private item or method is M0110.
- Import cycles are rejected with the cycle, e.g. `import cycle: a -> b -> a` (M0111).
- `mizan.toml` has one `[package]` table with `name`, `version` (`MAJOR.MINOR.PATCH`), `authors` and `license`;
  any other key or table is an error (M0114), since there are no dependencies yet.
- Modules are checked, run and proved together: contracts of a function in another module are used modularly by
  `mizan prove`, as within one file. See [tests/projects](tests/projects) (11 projects with expected results).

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
before the nearest following statement, item, member, arm or contract clause. String literals and integer
literals are printed as written. `cargo test` checks, over every `.mz` file in `tests/` and `examples/`, that
formatting is idempotent, leaves the syntax tree unchanged (spans and node ids aside) and keeps every comment, and
that the repository's own files are formatted.

## Channels and `select`

```mizan
module main

fn main(sys: System) -> Result[Unit, IoError] {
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
- Tasks run as cooperative threads: each task has its own OS thread (and stack), but only the task holding the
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

`ghost fn` and `lemma` are always verified at the `@proved` level. Functions that take a capability (`main(sys:
System)`) in a verified module are reported with a note and not proved; trait-impl methods are reported the same
way. `mizan prove` prints `N obligations, M proved, K cached, F failed, U unknown` and exits 1 unless every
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

Assumed without proof at each point: the parameters' types (i64 range, refinements, record invariants, list
element types), the function's `requires`, the callee's `ensures` and result type after a call, loop invariants
at the loop head, and a lemma's `ensures` after `lemma_name(args)` is called as a statement.

### What verified code may use

Supported: `Int`, `Bool`, `Unit`; `List[T]` (literals, `len`, `is_empty`, `push`, indexing, `xs[i] = v`);
`Option[T]` and `Result[T, E]`; non-generic records and enums (construction, field access, field assignment,
`with`, invariants); refinement aliases (`range`, `where`, also generic ones such as `NonEmpty[T]`) and plain
aliases; `let`/`var`, assignment and `+= -= *=`; `if`/`else` and `match` (variant, literal, range, wildcard and
binding patterns, guards) as statements and expressions; `while` with `invariant` and `decreases`; `return`;
`and`/`or` with short-circuit obligations; wrapping operators `+% -% *%`; `assert`; calls to user functions,
inherent methods and lemmas, including `inout` arguments that are variables; `forall`/`exists` over `a..<b`,
`a..=b`, `xs.indices` and a list's elements; `old(e)` in `ensures`.

Rejected with M0910, naming the construct (never skipped): `String` and `Float64` values, `Map`, tuples and tuple
patterns, `distinct` types, closures and function values, generic functions and generic records/enums, trait method
calls, `for` and `loop` (use `while` with `invariant` and `decreases`), `break`/`continue`, `?`, `T.check(...)`
(narrow with `if` instead), scopes, tasks, actors, channels and `select`, destructuring `let`. `@total`/`@proved` loops without
`decreases` are M0931; recursion without `decreases` is M0930; a contract that calls back into its own recursion
group is M0932.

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
44 programs in `tests/verify`, including programs that must fail, but not mechanically verified); the type checker
and its exhaustiveness check (a `match` is assumed to cover every value); the reference interpreter for the
behaviour that the encoding models. Calls from verified code to unverified (checked) functions assume those
functions' `ensures`, which are checked at run time. Run-time checks are not removed from proved code: the
interpreter checks every contract whether or not it was proved, except clauses that mention ghost functions,
which are erased and are established only by `mizan prove`.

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
| | | M0932 | contract depends on its own recursion group |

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

Unknown notifications are ignored, unknown requests get MethodNotFound, and malformed JSON or framing gets a
ParseError response while the server keeps serving. While a buffer does not parse, hover, definition,
references and rename answer from the last analysis that type-checked. Not yet: semantic tokens, signature help,
code actions, workspace symbols, incremental re-checking (every change re-checks the file or project),
`file://` URIs with Windows drive letters, and fields or methods of built-in types in completion.

## Status

| Area | Done (v0.6) | Not yet |
| --- | --- | --- |
| Syntax | Lexer with spans, `${}` interpolation, newline rules; recursive-descent parser for every construct in the tour, error recovery at item boundaries; `mizan fmt`; hygienic macros (`name!()`, `name! {}`, `@attr`), `@derive(Eq, Show, Hash, Ord, Json)`, `mizan expand` ([docs/macros.md](docs/macros.md)) | `$(...)*` repetition, macros in type/pattern position, sharing macros across modules (see docs/macros.md) |
| Modules | `module`, explicit `import` of std items (`std.text`, `std.fs`, `std.cli`, `std.io`, `std.concurrent`, `std.time`, `std.rand`, `std.env`, `std.process`, `std.collections`, `std.json`, `std.regex`, `std.log`, `std.test`); projects with `mizan.toml` and `src/`, user modules, `pub` visibility, cycle detection, `mizan new`; packages with path/git dependencies, `mizan.lock` with SHA-256 hashes, vendoring, capability manifests and approvals, API diff and semver check ([docs/packages.md](docs/packages.md)) | Registry, signing, version ranges, `publish`, separate compilation, private names repeated across modules (see deviations), re-exports, qualified references (`util.f()`) |
| Types | Int, Float64, Bool, String, Unit, List, Map, Set, Option, Result, tuples, functions, records, enums, generics with local inference and trait bounds, `range`/`where` refinements, `distinct` | Int8..UInt64, Float32, Decimal, BigInt, `Array[T, N]`, saturating ops (`+|`), resource/affine types, associated types, `dyn Trait`, explicit type arguments at call sites, generic impls (`impl Show for List[T]`), trait default methods, `From` conversions for `?` |
| Static checks | Exhaustiveness and reachability (Maranget usefulness), definite initialization, immutability, purity of contracts, named-argument rule, compile-time literal range checks, actor rules; in `@total`/`@proved` code, implicit narrowing from flow facts (`if x >= 0 { let n: Nat = x }`) becomes a proof obligation | Flow narrowing in unverified code (still needs `T.check`), must-use for `Result` values |
| Verification | Run-time checking of every contract, invariant, refinement, loop invariant and measure; trait laws by property testing; `@total`/`@proved` modules and functions, `ghost fn`, `lemma`, `old()`, `decreases` on functions, `mizan prove` with Z3 (see Verification above), counterexamples, proof cache | Removing run-time checks from proved code, `@proved(laws)`, `assume` and `trusted`, strings/maps/floats/generics/closures/`for` in verified code, quantifiers over unbounded domains, running Z3 and cvc5 in parallel per query (one solver is used), differential testing of the VC generator, shrinking of counterexamples, contract-driven input generation, `mizan fuzz`, `mizan mutate`, `mizan audit` |
| Concurrency | `scope(deadline:)` with `spawn`/`join`/`map`, actors with `send`/`ask`, invariants and failure reporting; bounded channels with `send`/`try_send`/`recv`/`close`, close on drop, fair `select` with `after` and `closed` arms; tasks as deterministic cooperative threads, deadlock reports naming every blocked task, cancellation of a failed scope's tasks at their next blocking point | Concurrency in native builds (`mizan build` rejects it with M1000-M1003),  Real parallelism (M:N scheduler), preemption (a task that never blocks runs until it finishes), preemptive deadlines, `Supervisor`, bounded actor mailboxes, schedule exploration (`--schedules`), `try_recv`, `select` send arms |
| Capabilities | `System`, `Out`, `Fs`, `FsRead`, `Args`, `Clock`, `Rng`, `Env`, `Process`; `fs.under(path)` narrowing (refuses `..`, absolute paths and escaping symlinks); fakes `Fs.fake()`, `Clock.fake(ms)`, `Rng.seeded(n)`, `Env.fake(pairs)` | `Net`, `Spawn`, `Foreign`, `.only(host:)`; capabilities other than `Out`/`FsRead.read_text` in native builds (M1004) |
| Stdlib | Strings (find, replace, slice, pad, Unicode case in both backends), lists (search, zip, chunks, sum/min/max, ...), maps, `Set`, math and bit operations, `std.time` (UTC dates, ISO-8601), `std.json` (RFC 8259), `std.regex` (linear-time Pike VM), `std.log`; 55 programs in `tests/stdlib` ([docs/stdlib.md](docs/stdlib.md)) | BigInt, Decimal, Bytes, net/http, toml, csv, crypto; `Set`/`Map.from`/list `insert`/`remove` in native builds |
| Tooling | `mizan run`, `check`, `test`, `prove`, `fmt`, `new`, `repl`, `lsp` (language server: diagnostics incl. verification on save, hover with contracts, definition, references, symbols, completion, formatting, rename; editor setups in [editors/](editors/README.md)); `mizan build` native executables through C, checked against the interpreter on 48 programs ([docs/native.md](docs/native.md)); `mizan pkg`; human and JSON diagnostics | Mizan Core IR, LSP semantic tokens/signature help/code actions, LLVM backend, breaking long binary expressions in `mizan fmt` |
| FFI | `@trusted` modules, `foreign "C"` blocks with assumed contracts checked at run time, `Ptr[T]`/`CStr`/C numeric types, `Foreign` capability, `@export("C")` and `mizan build --lib`, `mizan audit` ([docs/ffi.md](docs/ffi.md)) | Out-params, structs, callbacks, variadics, more than 6 integer/8 double args, WebAssembly/WIT, `bindgen` |
| Top-level items | functions, types, traits (with default methods), impls, actors, tests, `const` | |

Added in v0.5, each with its own doc: networking (`sys.net`, TCP/UDP, HTTP/1.1 client and server, [docs/net.md](docs/net.md));
native concurrency matching the interpreter's schedule, and `s.par_map` running on real threads in native builds
([docs/native.md](docs/native.md), [docs/parallel.md](docs/parallel.md)); `mizan prove` over strings, maps, generics,
list lambdas, `for`/`break`/`continue` and `?`, plus `--trust-proofs` ([docs/verify.md](docs/verify.md)); trait default
methods, `const`, the must-use warning, LSP signature help/workspace symbols/semantic tokens, and a REPL that runs each
statement once with history and completion ([docs/types-v05.md](docs/types-v05.md)). Rows above that say otherwise are
superseded by those docs.

Added in v0.6: an LLVM backend (`mizan build --backend llvm`, same coverage as the C backend, [docs/llvm.md](docs/llvm.md)); a
WebAssembly target (`mizan build --target wasm32-wasi`, [docs/wasm.md](docs/wasm.md)); a signed package registry with an
append-only Merkle log and version ranges (`mizan registry serve`, `mizan pkg publish`, [docs/registry.md](docs/registry.md));
associated types, generic impls with coherence checks, `From` in `?`, explicit type arguments, sized integer types and LSP
code actions ([docs/types-v05.md](docs/types-v05.md)). Still not done: `dyn Trait`, affine resource types, the Lean
soundness proof of the core calculus, TLS.

Added in v0.7: `dyn Trait` values with object-safety checks (M0720-M0724) and dynamic dispatch in the interpreter and
the C, wasm and LLVM backends ([docs/dyn.md](docs/dyn.md)); affine `resource record` types with `sink` parameters and
deterministic `drop` at every scope exit, checked by an ownership pass (M0480-M0488) and supported in the interpreter,
C and wasm (the LLVM backend refuses them with M1100, [docs/resources.md](docs/resources.md)); and a machine-checked
type-safety proof of Mizan Core in Lean 4 with no `sorry` or custom axioms: progress, preservation, range and contract
checks, determinism and no aliasing of mutable state ([proof/README.md](proof/README.md)). Still not done: TLS,
networking and FFI in the LLVM and wasm backends, true machine-width sized integers, saturating operators, and resource
types in the LLVM backend.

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
- **Verification.** Levels are `@total` and `@proved` (no `@proved(laws)` yet). `decreases` is written in a
  function's contract (`requires ... ensures ... decreases n`). `@total` does not prove a function's own `ensures`,
  which stays a run-time check. Proved code keeps its run-time checks. Functions taking a capability (such as
  `main`) and trait-impl methods inside a verified module are reported and not proved. Lemmas are called with the
  usual argument rule (`sorted_slice(xs, lo: 1, hi: 3)`).
- **Library surface.** `sys.args` is an `Args` value (`flag`, `positional`, `all`, `len`, `Args.from`) as
  wordfreq needs; `read_text(path: Path) -> Result[String, IoError]`; `print_line` returns
  `Result[Unit, IoError]` as in the hello-world example. `Fs.Read` is spelled `FsRead`; `Array` is `List`.
  `Path` is `distinct String`; `Nat`, `Positive`, `NonEmpty[T]`, `IoError`, `AskError` and `abs` come from a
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
  sending on a closed channel panics. Tasks are not parallel and switch only at blocking points.
- **Return types.** An omitted return type means `Unit`; public functions must write it (`-> Unit`).
- **Scope bodies** are closures: `?` and `return` inside them leave the scope body with the scope's value.

## Layout

```
crates/mizan-syntax   lexer, parser, AST, spans, diagnostics, formatter (fmt.rs)
crates/mizan-check    name resolution, type checker, exhaustiveness, prelude, projects and modules (project.rs)
crates/mizan-eval     reference interpreter, task scheduler (sched.rs)
crates/mizan-verify   verifier: program model, IR lowering, VC generation, SMT encoding, solver, cache
crates/mizan-lsp      language server: JSON, positions, project index, LSP methods (`mizan lsp`)
crates/mizan-cli      the `mizan` binary, the conformance and verification harnesses
editors               Neovim, Helix and Emacs setups; a minimal VS Code extension (editors/vscode)
tests/conformance     91 programs with expected output, error codes or panics
tests/projects        11 multi-file projects with expected output, errors or proof results
tests/verify          44 programs with expected obligation counts, failure codes and counterexamples
examples              wordfreq.mz, inventory.mz, proved_bank.mz (fully proved, and runnable)
```

## License

Apache-2.0, see [LICENSE](LICENSE).
