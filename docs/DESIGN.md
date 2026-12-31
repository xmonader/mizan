# Mizan: language design and build plan

Dec 20, 2026 · @Ahmed Thabet

## Summary

Mizan is a brace-based, expression-oriented, statically typed language with value semantics, Ada-style range types and contracts, capability-passing effects, and structured concurrency with non-blocking actors. Working name: **Mizan** (files `.mz`, tool `mizan`).

Five decisions carry the design:

1. **Mutable value semantics, no shared mutable references.** Data is copied on assignment (copy-on-write under the hood, reference counted with in-place reuse). No aliasing means no data races, no use-after-free, no GC pauses, no lifetime annotations, and an SMT encoding as simple as SPARK’s.
2. **Contracts and refinement types are part of the type, not comments.** `requires`, `ensures`, `invariant`, `range` and `where` are checked at run time by default and proved statically in modules marked `@proved`.
3. **Effects are capabilities passed as values.** A function with no capability parameter cannot do I/O, read the clock or draw randomness. Purity is visible in the signature, with no async/await function colouring.
4. **All concurrency is structured.** Tasks live in scopes that join before they exit; actors never block inside a handler; channels are bounded. Data races, orphan tasks, lost task errors and actor deadlocks are ruled out by construction.
5. **One obvious way to write anything.** One formatter style, no overloading, no implicit conversions, no user-defined operators, mandatory signatures on public items, named arguments past the first. This is what makes it readable for agents as well as people.

The compiler is written in Rust: a query-based front end, a typed core IR that both the verifier and the code generator consume, Cranelift for dev builds and LLVM for release. The build plan runs eight phases to 1.0, each with hard exit criteria; nothing in the goals list is deferred past 1.0.

## Goals and non-goals

**Goals**

- **Trustworthy by default.** Every program that compiles is free of memory errors and data races. Arithmetic overflow, out-of-range values, out-of-bounds access and contract violations are either proved impossible or caught at the exact point they happen.
- **Verifiable in steps.** The same source moves from checked (run-time contracts) to proved (SMT-discharged) one module at a time, like SPARK’s Stone-to-Gold levels, without rewriting.
- **Readable at a glance by humans and agents.** Keyword-led declarations, an LL(1) grammar, no significant indentation, no context-dependent parsing, one canonical format. A token that looks locally right should be globally right or fail to compile.
- **Expressive.** Algebraic data types, exhaustive pattern matching, closures, traits, generics, pipelines and hygienic macros.
- **Concurrency without traps.** Structured tasks, actors and bounded channels, with the bug classes listed in the concurrency section ruled out statically.
- **General purpose and production grade.** Native binaries, predictable latency, a real standard library, a package manager with supply-chain controls, an LSP, a formatter and stable releases.

**Non-goals** (decided, not postponed)

- **Shared mutable object graphs.** No pointer-based cyclic structures in safe code. Graphs use typed arenas and ids.
- **Higher-kinded types and type-level programming.** They cost readability and inference predictability more than they give a general-purpose language. Traits plus macros cover the practical cases.
- **User-defined operators and operator overloading outside the numeric traits.**
- **Exceptions as control flow.** Errors are values; panics end a task and cannot be caught inside it.
- **Implicit conversions of any kind**, including integer widening.
- **A tracing garbage collector.**
- **Self-hosting before 1.0.** The compiler stays in Rust; self-hosting adds risk without adding user value.

## Syntax tour

Braces delimit blocks, newlines end statements, and indentation means nothing. A line continues only when the previous line ends with an operator, a comma or an open bracket, so there is no semicolon-insertion trap. Every block is an expression; its last expression is its value. Generics use square brackets, which keeps the grammar free of the `<` ambiguity.

### Hello world

```mizan run
module hello

fn main(sys: System) -> Unit {
  sys.out.print_line("Hello, world")
}
```

`main` receives the root capability `System`. Nothing else in the program can reach the console, files or network unless `main` hands it a piece of `System`.

### Bindings and functions

```mizan fragment
let rate = 0.07            // immutable
var total: Decimal = 0     // mutable, local only

fn area(w: Float64, h: Float64) -> Float64 = w * h

pub fn clamp(x: Int, lo: Int, hi: Int) -> Int
  requires lo <= hi
  ensures lo <= result and result <= hi
{
  if x < lo { lo } else if x > hi { hi } else { x }
}

let c = clamp(score, lo: 0, hi: 100)   // arguments after the first are named

fn normalize(inout v: Vec3) {          // inout: caller sees the change, no aliasing allowed
  let n = v.length()
  v = Vec3(x: v.x / n, y: v.y / n, z: v.z / n)
}
```

Public functions must declare parameter and return types. Local bindings and lambdas are inferred.

### Records and enums

```mizan fragment
record Point {
  x: Float64
  y: Float64
}

enum Shape {
  Circle(center: Point, radius: Positive)
  Rect(corner: Point, w: Positive, h: Positive)
  Polygon(points: List[Point] where it.len() >= 3)
}

let p = Point(x: 1.0, y: 2.0)
let q = p with { y: 5.0 }             // copy with one field changed
```

### Default values

```mizan
module main

record Retry {
  times: Int = 3
  wait: Duration = 1.seconds
}

fn table(rows: List[String], sep: String = "\n", retry: Retry = Retry()) -> String {
  rows.join(sep) + " (${retry.times} tries)"
}

fn main(sys: System) -> Unit {
  sys.out.print_line(table(["a", "b"]))
  sys.out.print_line(table(["a", "b"], retry: Retry(times: 1), sep: ", "))
}
```

A parameter of a function or method, and a field of a record, may have a default value, which stands for the argument that a call does not write. **It is a constant**: what a `const` can hold, resolved where it is declared, and the same for every call.

- So it uses no other parameter, no other field and no `self` (`M0132`); where the value depends on them, declare an `Option` with the default `None`. As for a `const`, it has no loop and no early return (`M0131`), and it is evaluated at most once unless its type has a type parameter (`xs: List[T] = []`).
- It is no capability (`M0132`): what a function can do is visible in each call. It is no resource and no `inout` parameter either.
- The rule for names does not change: every argument after the first is named. The arguments that a call writes are evaluated first, in the order written.
- Contracts see the default value as if it had been written: `requires` is checked, and `mizan prove` proves the call, with its value.
- In a trait, the declaration gives the default value and an `impl` cannot (`M0132`), so `x.f()` means the same for the type and through the trait.
- A function used as a value, `let g = f`, takes every argument. Function values, actor handlers, laws, lemmas and enum variants have no default values.
- Adding a parameter or a `pub` field with a default value is a compatible change of a package, unless a caller uses the function as a value; removing the default is a breaking one ([packages.md](packages.md#semver)).

### Pattern matching

```mizan fragment
fn area(s: Shape) -> Float64 {
  match s {
    Circle(radius: r, ..) => Float64.pi * r * r
    Rect(w: w, h: h, ..) => w * h
    Polygon(points: ps) => shoelace(ps)
  }
}

fn describe(n: Int) -> String {
  match n {
    0 => "zero"
    1..=9 => "digit"
    x if x < 0 => "negative"
    _ => "large"
  }
}
```

Matches must be exhaustive and every arm must be reachable; both are compile errors, not warnings.

`p | q` matches what `p` or `q` matches. It can stand wherever a pattern can inside a `match`:

```mizan fragment
fn step(e: Event) -> Int {
  match e {
    Key(code: "h" | "left") | Swipe(right: false, ..) => -1
    Key(code: "l" | "right") | Swipe(right: true, ..) => 1
    Moved(by: n) | Scrolled(lines: n, ..) => n
    _ => 0
  }
}
```

- Every alternative binds the same names, each with the same type (`M0403`).
- The first alternative that matches gives the values, and a guard is tested once, for those values.
- An alternative that can never be the one to match is an error (`M0402`), as an unreachable arm is.
- Resources that an or-pattern binds drop in the order of its first alternative, whichever matched.

### Range, distinct and refinement types (the Ada part)

```mizan fragment
type Percent = Int range 0..=100
type Port = UInt16 range 1..=65535
type Meters = distinct Float64          // no mixing with Feet or raw Float64
type Feet = distinct Float64
type Even = Int where it % 2 == 0
type NonEmpty[T] = List[T] where it.len() > 0

record Account {
  id: AccountId
  balance: Money
  limit: Money
  invariant balance >= -limit
}

fn head[T](xs: NonEmpty[T]) -> T = xs[0]   // no bounds check needed: proved by the type

let p: Percent = 42                         // literal checked at compile time
let q = Percent.check(user_input)?          // run-time narrowing returns Result
```

A refined value widens to its base type for free. Narrowing happens only through flow facts the compiler can prove (`if x >= 0 and x <= 100 { let p: Percent = x }`) or an explicit `check`, never a silent cast.

**Changing a refined value in place.** Where a new value is written to a place of a refinement type, it is checked like any narrowing, at compile time: `xs = []` or `n += 2` on an `Even` is `M0302`. A change inside a value (`xs.pop()`, `r.xs[i] = 4`, `r.n -= 1`, `f(inout xs)`, an `inout self` method) makes the value first and is checked after it: from the changed place outward to its variable, the invariant of every record and the refinement of every part must hold, or the program panics at the change (`refinement violated: [] does not satisfy ...`). So a refined place may be lent to an `inout` parameter, or be the receiver of an `inout self` method, of its base type. A callee that names the refinement itself keeps it itself, and the call is not checked again.

- *What is checked.* Only the parts on the path to the change. Changing `rows[3]` checks `rows[3]` and `rows`, never the other rows.
- *Cost.* One evaluation of each predicate on the path per change. A predicate such as `it.len() > 0` keeps `push` and `pop` constant time; one that reads the whole list makes every `push` linear. Build such a value in a `var` of the base type and `check` it once.
- *When the check fails.* The changed value stays where it is and the panic unwinds. No code after the change runs; only `drop` blocks of the resources around it can still read the value. A resource returned by the call that made the change has no owner yet, and drops first.
- *Proof.* In `@proved` code the same condition is an obligation (`M0904`), and `--elide-proved-checks` omits the check only where it was proved.

### Errors

```mizan fragment
enum ConfigError {
  Missing(path: Path)
  Invalid(line: Nat, reason: String)
}

fn load_config(fs: Fs.Read, path: Path) -> Result[Config, ConfigError] {
  let text = fs.read_text(path).map_err(fn(_) => Missing(path: path))?
  parse_config(text)
}
```

`?` returns early on `Err`. Error types convert only through an explicit `From` impl. A panic (failed contract, `unreachable`, overflow in checked mode) ends the current task and is reported to its scope; it cannot be caught in the same task.

### Traits and generics

```mizan fragment
trait Show {
  fn show(self) -> String
}

trait Monoid {
  fn empty() -> Self
  fn combine(a: Self, b: Self) -> Self
  law associative(a: Self, b: Self, c: Self) {
    combine(combine(a, b), c) == combine(a, combine(b, c))
  }
  law identity(a: Self) { combine(empty(), a) == a }
}

impl Show for Point {
  fn show(self) -> String = "(${self.x}, ${self.y})"
}

fn concat_all[T: Monoid](xs: List[T]) -> T = xs.fold(T.empty(), T.combine)
```

Laws are part of the trait. `mizan test` checks them by property testing for every impl, and `@proved` modules must prove them.

### Collections, closures and pipelines

```mizan fragment
let adults = people
  |> filter(fn(p) => p.age >= 18)
  |> map(fn(p) => p.name)
  |> sorted()

var counts: Map[String, Nat] = Map.empty()
for word in words {
  counts[word] = counts.get(word).or(0) + 1   // in place: counts is uniquely owned
}
```

### Strings

```mizan
module main

fn report(name: String, rows: List[String]) -> String = """
  Report for "${name}"
    ${rows.join("\n    ")}
  """

fn main(sys: System) -> Unit {
  sys.out.print_line("tab\there, ${1 + 1} pieces, a \"quote\" and \u{1F600}")
  sys.out.print_line(r"\d+\.\d{2} costs ${not an interpolation}")
  sys.out.print_line(report("May", rows: ["one", "two"]))
}
```

- `"..."` is one line, with the escapes `\n \t \r \0 \\ \" \$ \u{hex}` and interpolation `${expr}`.
- `"""` starts a text of several lines: the lines between the two `"""`, each without the indentation of the closing `"""`. So the first newline and the last one are not part of it; for a newline at the end, leave an empty line before the closing `"""`. Escapes and interpolation work as in `"..."`, quotes need no backslash, and a line break is always `\n`, also in a file with Windows line ends. Text on the line of a delimiter, or a line indented less than the closing one, is an error (`M0004`).
- `r"..."` and `r"""` are raw: every character stands for itself, for regular expressions, SQL and HTML. A raw string on one line cannot hold a `"`, a raw text cannot hold `"""`.
- `mizan fmt` moves a `"""` string with the code around it, text and closing `"""` together, so its value never changes.

### Modules

```mizan fragment
module billing.invoice

import std.time.{Date, Clock}
import billing.tax.{rate_for}

pub record Invoice { ... }
pub fn total(inv: Invoice) -> Money { ... }
fn helper() { ... }                          // private by default
```

One file is one module. Imports are explicit names only; there are no glob imports, so every identifier’s origin is visible in the file.

A name is visible only in the module that declares it and in modules that import it. Two modules, two packages, or a program and the library may therefore declare the same type, variant, function, constant or trait, and adding a name to a std module breaks no program:

- An enum brings its variants: `import std.net.{NetError}` makes `NetTimeout` visible. A variant can also be imported by itself, `import std.net.{NetTimeout as Slow}`. A variant of the module's own enum goes before an imported one, and `NetError.NetTimeout` always means the imported one. When two imported enums have a variant, only the qualified form is accepted (M0123).
- A module that imports a name twice from different modules, or imports a name that it declares, is an error at the import (M0123). `as` gives one of them another name in this module: `import std.url.{Url as WebUrl}`. That works for every name that can be imported (types, traits, functions, constants, macros, variants), the old name is then not visible, and values and messages keep the declared name.
- A module may declare a name of the prelude (`Path`, `Nat`) or a type that belongs to a std module (`Env`, `Net`), and then means its own. The types of the language itself (`Int`, `List`, `Option`, ...) and the traits `Eq`, `Ord` and `Hash` are taken (M0104).
- Values and messages show the declared name. A message about two declarations of one name adds the module: ``expected `std.url.Url`, found `main.Url` ``.

### Loops with invariants

```mizan fragment
fn sum(xs: Array[Int]) -> Int
  requires xs.len() <= 1_000_000
  requires forall i in xs.indices { xs[i].abs() <= 1_000_000 }
{
  var acc = 0
  var i = 0
  while i < xs.len()
    invariant 0 <= i and i <= xs.len()
    invariant acc.abs() <= i * 1_000_000
    decreases xs.len() - i
  {
    acc += xs[i]
    i += 1
  }
  acc
}
```

### Concurrency (details in its own section)

```mizan fragment
fn fetch_all(net: Net, urls: List[Url]) -> Result[List[Page], FetchError] {
  scope(deadline: 10.seconds) { s =>
    s.map(urls, fn(u) => net.get(u))     // runs in parallel, joins before scope exits
  }
}

actor RateLimiter {
  var tokens: Nat = 100
  invariant tokens <= 100

  on take() -> Bool {
    if tokens > 0 { tokens -= 1; true } else { false }
  }
  on refill() { tokens = 100 }
}
```

### Syntax extension

```mizan fragment
let users = sql! { SELECT id, name FROM users WHERE age > ${min_age} }

let app = routes! {
  GET  "/users/{id: UserId}" => get_user
  POST "/users"              => create_user
}

@derive(Eq, Hash, Show, Json)
record User { id: UserId, name: String }
```

Every macro use carries `!` or `@`, so a reader always knows where code is generated.

### A realistic small program

A word-frequency CLI that reads files in parallel and prints the top N.

```mizan
module wordfreq

import std.cli.{Args}
import std.fs.{Fs, FsError, Path}

type TopN = Nat range 1..=1000

record Options {
  top: TopN
  files: NonEmpty[Path]
}

enum AppError {
  Usage(message: String)
  Read(path: Path, cause: FsError)
}

fn parse_args(args: Args) -> Result[Options, AppError] {
  let top = args.flag("top").or("10")
    |> Nat.parse()
    |> and_then(TopN.check)
    |> map_err(fn(_) => Usage(message: "--top must be 1..1000"))?
  let files = NonEmpty.check(args.positional().map(Path.from))
    .map_err(fn(_) => Usage(message: "give at least one file"))?
  Ok(Options(top: top, files: files))
}

fn count(text: String) -> Map[String, Int] {
  var m: Map[String, Int] = Map.empty()
  for w in text.words() {
    let k = w.to_lower()
    m[k] = m.get(k).or(0) + 1
  }
  m
}

fn merge(a: Map[String, Int], b: Map[String, Int]) -> Map[String, Int] =
  b.fold(a, fn(acc, k, v) => acc with { [k]: acc.get(k).or(0) + v })

pub fn main(sys: System) -> Result[Unit, AppError] {
  let opts = parse_args(sys.args)?
  let fs = sys.fs.read_only()                     // hand out only what is needed

  let per_file = scope(deadline: none) { s =>
    s.map(opts.files, fn(p) {
      let text = fs.read_text(p).map_err(fn(e) => Read(path: p, cause: e))?
      Ok(count(text))
    })
  }?

  let totals = per_file.fold(Map.empty(), merge)
  for (word, n) in totals.entries().sorted_by(fn(e) => -e.1).take(opts.top) {
    sys.out.print_line("${n}\t${word}")
  }
  Ok(())
}
```

`count` and `merge` take no capabilities, so the compiler knows they are pure and deterministic: they can be memoized, run in parallel safely, and proved.

## Type system

Mizan’s type system is nominal, statically checked and sound, with bidirectional inference inside function bodies and mandatory annotations at public boundaries.

- **Inference.** Bidirectional checking with local Hindley-Milner unification for lambdas and `let`. Public items must be annotated, so a signature never changes because a body changed, and an agent can read an API without reading its implementation.
- **Numbers.** `Int` is 64-bit signed with checked overflow. `Int8` to `Int64`, `UInt8` to `UInt64`, `Float32`, `Float64`, `Decimal` (128-bit, exact) and `BigInt` exist. `Nat` is `Int range 0..`. Wrapping and saturating arithmetic are separate operators (`+%`, `+|`), never the default. No implicit widening; `Int64.from(x: Int32)` is explicit and total.
- **Algebraic data types.** `record` (product, with optional `invariant`) and `enum` (tagged sum). Every type is a value type; there is no `null`. `Option[T]` and `Result[T, E]` are ordinary enums.
- **Refinements.** `range` and `where` attach a predicate to a base type. Predicates are pure expressions over decidable theories (linear integer arithmetic, bit-vectors, arrays, algebraic data types, uninterpreted functions). The checker treats a refinement as a subtype of its base, so widening is free and narrowing needs proof or an explicit `check`.
- **Distinct types.** `distinct T` creates a new nominal type with the same representation and no implicit conversion, for units and identifiers.
- **Traits.** Type classes with type parameters (`trait Convert[T]`), associated types and laws ([traits.md](traits.md)). Coherence is enforced: an impl must live in the program of the trait, the type or a type argument of the trait (orphan rule), and overlapping impls are rejected. Dispatch is static by monomorphization; `dyn Trait` gives explicit dynamic dispatch where code size matters.
- **Iteration.** `for x in v` runs over lists, ranges, maps, `Bytes` and every type with the trait `Iter` of `std.iter`, whose methods `map`, `filter`, `take`, `zip` and others are lazy ([iteration.md](iteration.md)).
- **Generics.** Type parameters with trait bounds and const parameters (`Array[T, N: Nat]`). No higher-kinded types, no type-level computation.
- **Resource types.** `resource record File { ... }` marks an affine type: it cannot be copied, must be moved or dropped, and its `drop` runs deterministically at scope end. This is how files, sockets, locks and capabilities with lifetimes are modelled, the same role as Ada’s limited types. Implemented as described in docs/resources.md.
- **Capabilities.** Capability types (`Fs`, `Net`, `Clock`, `Rng`, `SecureRandom`, `Spawn`, `Foreign`) are resource types that can be narrowed (`fs.read_only()`, `net.only(host: "api.example.com")`) but never forged.
- **No overloading.** A name in a scope means one thing. Methods are functions whose first parameter is `self`, resolved through the type’s module or a trait in scope.

Soundness target: the core calculus (Mizan Core, the IR after macro expansion and desugaring) gets a mechanized type-soundness proof in Lean 4 before 1.0. The surface language is defined by its translation into Core.

## Memory model and safety guarantees

Mizan uses mutable value semantics: assignment and argument passing behave as copies, and the implementation makes them cheap with reference counting, copy-on-write and in-place reuse. This is the model of Hylo (Val) and Swift’s value types, implemented with Koka’s Perceus reference counting.

**How it works**

- Every value has exactly one logical owner. `let b = a` gives `b` its own logical copy; physically both share one buffer with a count of 2 until one is mutated.
- Mutation goes through `var` locals and `inout` parameters. A method that changes its value declares its receiver `inout self`: `fn add(inout self, x: Int)`, called as `b.add(3)` with no marker, like the built-in `xs.push(3)`. It works in inherent impls, traits (also default methods), generic bounds and `dyn` values. The receiver, like an `inout` argument, must be a place the caller may change: a `var`, an `inout` parameter, or a field or element of one. A `let`, a temporary (`M0205`) or a captured variable (`M0207`) is an error.
- The law of exclusivity is checked statically (`M0208`). A call evaluates its arguments first, in written order, and with them the indices in its places (`xs[i].add(1)`); only then does it borrow the places it changes, for the length of the call. So an argument may read a variable the call changes, and sees the value from before the call: `d.push(d.len())` is fine, also when `d` holds resources. All backends evaluate in written order: first the indices of the receiver, then each argument, or the indices of each `inout` place, left to right. Two places of one call may be different fields of one variable (`swap(inout p.x, b: inout p.y)`, `self.log.add(inout self.next)`); the invariants of the records around them are checked when the call has returned and both are written. Rejected are: two places of one variable that do not part at a field name, so also two elements (`swap(inout xs[i], b: inout xs[j])`), whatever the indices are; and an argument or index that itself changes, assigns or moves a variable the call changes (`xs.push(xs.pop().or(0))`). For a variable that holds a resource, whose reads are borrows and not copies, passing it as another argument of the call is rejected too. Evaluating first would give `s.compound(s.intern("f"))` a meaning, but it stays an error, as in Rust: the receiver is written before the argument that changes it, so a reader cannot tell which state the call sees. The message says which call to bind with `let` first.
- A function type says which parameters are `inout`: `fn(inout Conn) -> Int`. A function with `inout` parameters is a value of such a type, a lambda writes the marker (`fn(inout c) => ...`), and a call of the value writes it too (`f(inout x)`), under the same rules. It is the one way a function value takes a resource: lent, never owned. `@total`/`@proved` code cannot call such a value (`M0910`).
- An actor handler cannot take `inout` parameters (a message carries copies), and a contract cannot change a variable from outside the contract (`M0501`).
- The compiler inserts precise increments and decrements (Perceus), drops values at their last use, and reuses a uniquely owned buffer in place. `counts[word] = ...` in a loop mutates one map, not a copy per iteration.
- Values cannot contain references, so cycles cannot form and reference counting is complete. Graph-shaped data uses `Arena[T]` with typed `Id[T]` handles; a stale id fails a check instead of reading freed memory.
- Resource types (files, sockets, capabilities) are affine and dropped deterministically at scope end.
- Reference counts are non-atomic inside a task. Values sent across tasks are either deeply immutable (atomic counts on the shared buffer, set once at send) or transferred by unique ownership.

**Guarantees in safe code**

| Bug class | Status |
| --- | --- |
| Use-after-free, double free, dangling pointers | Impossible: no references |
| Null dereference | Impossible: no null |
| Data races | Impossible: no shared mutable memory |
| Buffer overflow | Bounds checked; elided where proved |
| Integer overflow | Trap by default; proved absent in `@proved` |
| Uninitialized reads | Impossible: definite initialization is checked |
| Memory leaks through cycles | Impossible: values cannot form cycles |
| Resource leaks | Deterministic drop of affine resources |
| Iterator invalidation | Impossible: the loop owns a logical copy |

**What it costs.** Code that wants a mutable shared graph (a doubly linked list, an observer web) must be written with arenas or actors. Reference counting has a steady cost of a few percent; reuse analysis recovers most of it on functional updates. Latency is predictable because there is no collector.

## Effects and capabilities

Effects are tracked by capability values, not by an effect-row system. A function can perform an effect only if it holds a capability for it, so the signature is the effect annotation.

```mizan fragment
fn pure_score(r: Review) -> Score                         // pure, deterministic
fn log_score(log: Logger, r: Review) -> Score             // can write logs, nothing else
fn fetch_review(net: Net.Client, id: ReviewId) -> Result[Review, NetError]
fn retry_jitter(rng: Rng, clock: Clock) -> Duration        // nondeterminism is explicit
```

- **Root.** `main(sys: System)` is the only source of capabilities. Code narrows them before handing them out: `sys.fs.read_only().under("/var/app")`, `sys.net.client().only(host: "api.stripe.com")`.
- **Unforgeable.** Capabilities are resource types with private constructors. No global state, no ambient authority, no `static mut`.
- **Purity for free.** A function with no capability parameters (and no captured capability) is pure. The compiler uses this for memoization, parallel `map`, constant folding and as the precondition for calling a function inside contracts.
- **Partiality is separate.** Panics are not an effect. Functions that may diverge or panic are allowed by default; `@total` on a function or module asks the compiler to prove termination (`decreases`) and absence of panics.
- **Testing.** Capabilities have fakes in `std.test` (`FakeFs`, `FakeClock`, `SeededRng`), so tests are deterministic without mocking frameworks.
- **Supply chain.** Each package declares in `mizan.toml` which capability kinds its public API accepts. A dependency update that starts requesting `Net` fails the build until you approve it.

**Why not Koka-style effect rows.** Rows give handlers and user-defined effects, but they add a second, harder type language and make signatures hard to read. Capabilities give the same visibility with ordinary parameters, and avoid async/await colouring because suspension is a runtime property of tasks, not a type.

## Concurrency model

Mizan has three concurrency primitives: structured task scopes, actors and bounded channels. Tasks are green threads on an M:N work-stealing scheduler, so there is no async/await and no function colouring; a blocking call suspends only its task.

### Structured scopes

```mizan fragment
fn build_report(db: Db, net: Net.Client) -> Result[Report, ReportError] {
  scope(deadline: 5.seconds) { s =>
    let users = s.spawn(fn() => db.load_users())
    let rates = s.spawn(fn() => net.get_json[Rates](rates_url))
    Report.from(users.join()?, rates.join()?)
  }
}
```

- A task can be spawned only through a scope handle, and the scope does not return until all its tasks finish.
- If one task fails or panics, the scope cancels its siblings and returns the first error. Errors are never lost.
- `s.spawn_isolated(f)` contains a panic instead: `join` gives `Result[T, TaskPanic]`, the siblings go on, and the panic is written to stderr whether or not the task is joined. Its cancellation is not contained (docs/parallel.md).
- Every scope states a deadline. `deadline: none` is allowed but must be written, so an unbounded wait is a visible decision.
- Cancellation is cooperative and checked at every suspension point; `defer` and resource drops run on cancellation. A deadline that passes, and a task that fails, end every wait in the scope and in the scopes inside it at once; code that only computes is stopped at its next wait (docs/parallel.md, "What ends a wait").
- Closures given to `spawn` capture by value. They can hold capabilities and immutable data, never a `var` of the parent.
- Long-lived background work uses `Supervisor`, a capability created in `main` that owns tasks with a restart policy (Erlang-style), so nothing is ever detached.

### Actors

```mizan fragment
actor Inventory {
  var stock: Map[Sku, Nat] = Map.empty()

  on reserve(sku: Sku, qty: Positive) -> Result[Unit, OutOfStock] {
    let have = stock.get(sku).or(0)
    if have < qty { return Err(OutOfStock(sku: sku)) }
    stock[sku] = have - qty
    Ok(())
  }

  on restock(sku: Sku, qty: Positive) {
    stock[sku] = stock.get(sku).or(0) + qty
  }
}

let inv = s.start(Inventory())
inv.send(restock(sku: a, qty: 10))                 // fire and forget
let r = inv.ask(reserve(sku: a, qty: 3))?          // from a task: waits, bounded by the scope deadline
```

- An actor owns its state; nothing outside can read or write it.
- Handlers run to completion, one at a time. A handler cannot `ask` another actor or wait on a channel; it can `send`, or start work in a scope whose result comes back as a message. So handlers never interleave and never block, and the actor `invariant` (like an Ada protected object) is checked after each handler.
- `ask` is available only from tasks, returns `Result[T, AskError]`, and is bounded by the enclosing deadline. A handler that has started runs to completion, bounded by the deadline of the scope that started the actor.
- Mailboxes are bounded. A full mailbox makes `send` suspend the sender (backpressure) or return `Full` with `try_send`.

### Channels

```mizan fragment
let (jobs_tx, jobs_rx) = channel[Job](capacity: 128)

select {
  job from jobs_rx => process(job)
  _ from shutdown  => break
  after 30.seconds => metrics.idle()
}
```

Channels are typed, bounded (no unbounded variant exists) and closed when the last sender is dropped. `select` is fair and must list a timeout or a closing case.

### Bug classes ruled out

| Bug class | How |
| --- | --- |
| Data races | No shared mutable memory; values cross tasks by copy or unique transfer |
| Orphaned or leaked tasks | Tasks exist only inside scopes or supervisors |
| Silently lost task errors | Scope propagates the first failure and cancels siblings; a contained panic (`spawn_isolated`) is always written to stderr |
| Actor-to-actor deadlock | Handlers cannot block or wait |
| Reentrancy interleaving (Swift actor bug) | Handlers never suspend |
| Invariant broken between messages | Actor invariant checked after every handler |
| Unbounded queue growth | All mailboxes and channels are bounded |
| Use of closed resource after cancel | Affine resources dropped on cancel; moved values unusable |
| Infinite hangs | Every wait is under a declared deadline |

**Not ruled out, stated plainly.** Two tasks can still wait on each other through channels; the deadline turns that into a timeout error, and the runtime’s deadlock detector reports it with the wait graph when every task is blocked. Message-ordering logic bugs and livelock remain possible. The deterministic test scheduler (`mizan test --schedules 10000`) explores interleavings to catch them, like Loom for Rust.

## Verification story

Every contract is checked; the module’s level decides whether it is checked at run time or proved at compile time. The source does not change between levels.

**Levels** (set per module, raised one module at a time)

| Level | Annotation | What the compiler guarantees |
| --- | --- | --- |
| Checked | default | Types, memory and race safety; all contracts, ranges and overflow checked at run time |
| Total | `@total` | Checked, plus termination proved and no panics reachable |
| Proved | `@proved` | Total, plus every contract, range, bound and overflow discharged statically; run-time checks removed |
| Proved with laws | `@proved(laws)` | Proved, plus every trait law proved for every impl in the module |

Release builds keep run-time checks in Checked modules. Turning them off is a separate, visible flag (`--unchecked`) that `mizan audit` reports.

> **Implementation note.** The current implementation does not remove run-time checks from `@proved` code by default
> (see "Deviations from docs/DESIGN.md" in the [README](../README.md#deviations-from-docsdesignmd)). The opt-in option
> `--elide-proved-checks` (of `run`, `test` and `build`) omits the overflow (`+ - *`), list-read bounds, refinement,
> `assert`, loop invariant and measure, `requires`/`ensures` and record-invariant checks of functions whose every
> obligation is proved in the proof cache for exactly that source (checked by SHA-256), and never an unproved one
> ([verify.md](verify.md#running-proved-code-without-its-checks---elide-proved-checks)); division, negation and the
> checks inside built-in functions stay, and so does every check in a function that a `drop` block can run. The same applies to "elided where proved" in the table above. The older
> `--trust-proofs` drops only `ensures` checks. There is no `--unchecked` flag.

**Specification language**

```mizan fragment
fn binary_search(xs: Array[Int], key: Int) -> Option[Index]
  requires is_sorted(xs)
  ensures match result {
    Some(i) => xs[i] == key
    None => forall j in xs.indices { xs[j] != key }
  }
{ ... }

ghost fn is_sorted(xs: Array[Int]) -> Bool =
  forall i in 0..<xs.len() - 1 { xs[i] <= xs[i + 1] }

lemma sorted_slice(xs: Array[Int], lo: Index, hi: Index)
  requires is_sorted(xs) and lo <= hi
  ensures is_sorted(xs[lo..hi])
{ ... }
```

- `requires`, `ensures`, `invariant`, `decreases`, `old(e)` and `result`.
- `forall` and `exists` over finite ranges are executable; over infinite domains they are allowed only in `ghost` code.
- `ghost` functions and variables exist for proofs only and are erased from the binary.
- `lemma` states and proves a fact for reuse; `assert` adds a checkpoint; `assume` is allowed only in `trusted` packages and is listed by `mizan audit`.
- Contracts may call only pure functions (no capabilities), so specifications cannot have side effects.

**Pipeline**

1. Mizan Core (typed, desugared, after macro expansion) is lowered to a verification IR in the style of Boogie/Why3.
2. Weakest-precondition VC generation. Value semantics make this simple: no heap model, no separation logic, no frame conditions beyond `inout` parameters.
3. VCs go to Z3 and cvc5 in parallel; the first proof wins. Solver resource limits are counted in solver steps, not wall time, so results are reproducible across machines.
4. Proofs are cached by the hash of the VC and its dependencies, so unchanged functions are never re-proved.
5. A failed VC produces a concrete counterexample shown as Mizan values with the failing line, not solver output.
6. Termination uses `decreases` measures; the checker infers them for structural recursion and simple loops.

**Testing tied to contracts**

- `mizan test` generates inputs that satisfy `requires` and refinement types, runs the function and checks `ensures` (property-based testing with shrinking).
- Trait laws are tested for every impl.
- `mizan fuzz` runs coverage-guided fuzzing against contracts.
- The deterministic scheduler explores task interleavings.
- `mizan mutate` runs mutation testing so weak test suites and weak contracts show up.

**What is proved and what is checked**

| Property | Checked module | Proved module |
| --- | --- | --- |
| Memory safety, data-race freedom | Proved by types | Proved by types |
| Exhaustive matching | Proved by types | Proved by types |
| Overflow, bounds, division by zero | Run time | Proved |
| Ranges and refinements | Run time, plus compile time for literals | Proved |
| `requires` and `ensures` | Run time | Proved |
| Type and actor invariants | Run time at boundaries | Proved |
| Termination | Not checked | Proved |
| Trait laws | Property tests | Proved with `@proved(laws)` |
| Foreign code contracts | Run time | Assumed, listed by audit |

Trust base: the Lean-verified core calculus, the VC generator (checked by differential testing against the reference interpreter), the two SMT solvers, the backend and runtime, and `trusted` FFI packages.

## Syntax extension

Macros are compile-time Mizan functions over typed syntax trees. They extend the language in three fixed positions, so extension never changes how surrounding code parses.

| Position | Form | Input |
| --- | --- | --- |
| Expression | `name!(args)` | Typed syntax: `Expr`, `Type`, `Pattern` |
| Block | `name! { ... }` | `Tokens` (balanced brackets) parsed by the macro’s own grammar |
| Item attribute | `@name(args)` on a declaration | The declaration’s syntax tree |

**Defining one**

```mizan fragment
macro fn assert_eq(a: Expr, b: Expr) -> Expr {
  quote {
    let l = $a
    let r = $b
    if l != r {
      panic("assert_eq failed: ${stringify($a)} = ${l}, ${stringify($b)} = ${r}")
    }
  }
}

macro fn retry(times: Expr, body: Block) -> Expr {
  quote {
    var attempt = 0
    loop {
      match $body {
        Ok(v) => break Ok(v)
        Err(e) if attempt + 1 < $times => attempt += 1
        Err(e) => break Err(e)
      }
    }
  }
}

@derive_macro(Json)
macro fn derive_json(item: Record) -> Items { ... }
```

Block macros that define a small language declare a grammar with `std.syntax`, a parser-combinator library, so `sql!` and `routes!` get the same error-reporting quality as the core language.

**Rules**

- Hygienic by default: names introduced by `quote` cannot capture or shadow user names. `unhygienic(name)` is explicit.
- Macros are pure. They receive no capabilities, so they cannot read files, call the network or depend on the clock. Builds stay reproducible.
- Expansion output is type-checked, and errors point at the user’s source and the macro’s `quote`, both.
- `mizan expand file.mz` and the LSP show the expansion of any use.
- No reader macros, no user-defined operators, no changes to precedence. That keeps Scheme’s power without its noise and keeps every file parseable without loading its macros, which matters for tools and agents.

## FFI

Foreign code is allowed only in packages marked `trusted = true` in `mizan.toml`, and every foreign function must carry a contract that is assumed by the verifier and checked at run time.

```mizan fragment
@trusted
module sqlite.raw

foreign "C" lib "sqlite3" {
  fn sqlite3_open(path: CStr, out db: Ptr[Sqlite3]) -> CInt
    ensures result == 0 implies db != Ptr.null
  fn sqlite3_close(db: Ptr[Sqlite3]) -> CInt
}

pub resource record Connection {
  handle: Ptr[Sqlite3]
  drop { sqlite3_close(handle) }
}

pub fn open(cap: Foreign, path: Path) -> Result[Connection, SqliteError] { ... }
```

- Raw pointers (`Ptr[T]`) and C types exist only inside trusted modules and cannot appear in a public signature.
- Calling foreign code needs the `Foreign` capability, so it is visible in every caller’s signature.
- `mizan audit` lists every trusted package, foreign function and assumed contract in the dependency tree.
- Export: `@export("C")` produces a C ABI symbol and a generated header.
- Targets: native C ABI on Linux, macOS and Windows; WebAssembly with the Component Model and WIT bindings.
- Rust interop goes through the C ABI with a generator (`mizan bindgen`), not a special path.

## Tooling and compiler architecture

The compiler is written in Rust as one query-based, incremental program (salsa-style), so the CLI, the LSP and the verifier share the same analysis and never disagree.

**Compiler pipeline**

1. **Lexer and parser.** Hand-written recursive descent over an LL(1) grammar, producing a lossless concrete syntax tree (rowan-style) that keeps comments and whitespace for the formatter and LSP. Error recovery at every block and item boundary.
2. **Macro expansion.** Macros run in the Core interpreter, sandboxed, with expansion cached by input hash.
3. **Name resolution and modules.** Explicit imports only; one scope graph shared with the LSP.
4. **Type checking.** Bidirectional inference, trait resolution, exhaustiveness and reachability, refinement subtyping, exclusivity and affine-resource checking, capability flow.
5. **Mizan Core.** Typed, desugared A-normal form. This is the language’s definition: the reference interpreter runs it, the verifier reads it, and the backend lowers it.
6. **Verification.** Core to verification IR, VC generation, Z3 and cvc5, proof cache, counterexamples. Runs only for `@total` and `@proved` modules, in parallel per function.
7. **Mid IR.** Monomorphization, Perceus reference-count insertion, reuse and borrow-inference optimizations, check elision using facts the verifier proved.
8. **Backends.** Cranelift for dev builds (fast compile), LLVM for release (optimization), WebAssembly through both.
9. **Runtime.** Written in Rust: M:N work-stealing scheduler, growable task stacks on guard-paged virtual memory, timers, I/O on io\_uring (Linux), kqueue (macOS) and IOCP (Windows), actor mailboxes, panic reporting with stack traces.

**One binary, `mizan`**

| Command | What it does |
| --- | --- |
| `mizan build`, `run` | Incremental build, dev or release profile, cross-compilation |
| `mizan fmt` | One canonical style, no options, idempotent |
| `mizan check` | Types and lints without codegen, the fast loop for editors and agents |
| `mizan prove` | Run the verifier, print counterexamples |
| `mizan test` | Unit, property, law, interleaving and doc tests |
| `mizan fuzz`, `mutate` | Coverage-guided fuzzing and mutation testing |
| `mizan doc` | API docs with contracts and examples, examples run as tests |
| `mizan expand` | Show macro expansion |
| `mizan audit` | Trusted code, assumptions, unchecked flags, capability use per dependency |
| `mizan lsp` | Language server: completion, hover with contracts, go-to, rename, inline proof status |
| `mizan repl` | Interactive Core interpreter |
| `mizan pkg` | Add, update, publish, vendor |

**Package manager**

- `mizan.toml` manifest and a content-hashed lockfile; builds are reproducible bit for bit.
- Semver is enforced: `mizan pkg publish` diffs the public API, including contracts, and refuses a breaking change without a major bump (as Elm does).
- Each package declares the capability kinds it uses; widening them needs explicit approval in the depending project.
- A registry with signed packages, transparency log, and namespace ownership; vendoring and private mirrors supported.

**Error messages**

- Every diagnostic has a stable code (`M0412`), the source span, a plain explanation, and a suggested fix where one is mechanical. `mizan explain M0412` gives the long form.
- `--format json` emits the same diagnostics as structured data with machine-applicable fixes, so agents read errors without scraping text.
- Contract failures at run time print the contract, the values that broke it, and the caller that supplied them.

**Language stability.** Editions (as in Rust) carry any breaking syntax change after 1.0, with an automatic migration tool. The language reference is versioned with the conformance suite.

## Standard library scope

The standard library ships in three tiers, all versioned with the compiler. Core modules are proved at `@proved` level before 1.0; the rest are at least `@total` where they have no I/O.

| Tier | Modules | Level at 1.0 |
| --- | --- | --- |
| core | numbers, `Decimal`, `BigInt`, `Option`, `Result`, `String` (UTF-8), `Bytes`, `List`, `Array`, `Map`, `Set` (persistent, with in-place reuse), `Arena`, iterators, `Ordering`, traits (`Eq`, `Ord`, `Hash`, `Show`, `Monoid`, `From`) | Proved |
| std | `fs`, `net` (TCP, UDP, TLS), `http` client and server (HTTP/1.1, HTTP/2), `time`, `process`, `env`, `cli`, `log`, `json`, `toml`, `csv`, `regex` (linear-time), `unicode`, `crypto` (hashes, AEAD, signatures over audited primitives), `rand`, `concurrency`, `syntax`, `test` and fakes | Total where pure, Checked for I/O |
| ext | `sql` drivers (Postgres, SQLite), `grpc`, `wasm`, `serde` derives, `bench` | Checked, maintained by the core team |

Crypto primitives come from an audited library through trusted FFI rather than being rewritten; the safe Mizan API on top is proved. (Not so yet: `std.crypto` and `std.tls` use Mizan's own, unaudited Rust code, [crypto.md](crypto.md).)

## Comparison

Mizan takes SPARK’s verification discipline, Rust’s safety guarantees without its lifetimes, and OCaml’s expressiveness without its implicit effects.

| Language | What Mizan takes | What Mizan does differently, and why |
| --- | --- | --- |
| Ada / SPARK | Range and distinct types, contracts, levels from checked to proved, protected-object invariants | Modern syntax and type inference; ADTs and traits; SPARK forbids aliasing to make proof work, Mizan makes that the whole memory model |
| Rust | Memory and race safety, traits with coherence, Cargo-grade tooling, editions | No references or lifetimes: value semantics remove most of what makes Rust hard to read and to verify |
| OCaml | ADTs, pattern matching, inference, pipelines | Effects are visible through capabilities; no exceptions; checked arithmetic; no GC |
| Gleam | Simplicity, one formatter, Result-based errors, friendly diagnostics | Static contracts and proofs; native code; actors without a shared-nothing VM |
| Koka | Perceus reference counting with reuse, tracked effects | Capabilities instead of effect rows, to keep signatures readable |
| Swift | Value semantics with copy-on-write, structured concurrency, actors | Actors never suspend in handlers, so no reentrancy bugs; checked contracts; strict exclusivity |

## Build plan to production

Eight phases, each ending at a hard gate. A phase is not done until every exit criterion holds; later phases do not start on a failed gate. Everything in the goals list ships in 1.0.

1. **Phase 0: specification and core semantics.** Language reference draft for every feature in this doc; formal grammar checked LL(1) by a generator; Mizan Core calculus with typing rules and operational semantics; mechanized type soundness of Core in Lean 4 (progress and preservation, including refinements, exclusivity and affine resources); a conformance suite of 500 programs with expected output or expected diagnostic. Exit: Lean proof complete with no `sorry`; every conformance test traced to a reference section.
2. **Phase 1: front end.** Lexer, lossless parser with recovery, formatter, name resolution, diagnostics with codes and JSON output, LSP with syntax, outline, go-to-definition. Exit: parses all conformance programs; formatter idempotent and round-trip safe on 1 million fuzzed files; parser never panics under fuzzing.
3. **Phase 2: type system and reference interpreter.** Inference, traits, generics, ADTs, exhaustiveness, refinements as run-time checks, exclusivity, affine resources, capabilities, macro expansion; Core interpreter as the executable definition. Exit: all conformance tests pass in the interpreter; type checker survives 1 million generated programs with no crash and no accepted ill-typed Core term (checked by an independent Core type checker).
4. **Phase 3: native backend and runtime.** Mid IR, monomorphization, Perceus with reuse, Cranelift backend, runtime scheduler, scopes, actors, channels, supervisors, deterministic test scheduler, panics and stack traces. Exit: zero output divergence between interpreter and native code on 100,000 generated programs; no leaks under sanitizers; benchmark suite within 1.5x of Go and OCaml on CPU-bound tests; p99 actor message latency published.
5. **Phase 4: verifier.** Verification IR, VC generation, Z3 and cvc5, step-based limits, proof cache, counterexamples, ghost code, lemmas, termination, `@total` and `@proved` levels, contract-driven property tests and fuzzing. Exit: core stdlib proved at `@proved`; VC generator soundness checked by running 100,000 random programs whose proved claims are executed in the interpreter with zero contradictions; 95% of stdlib VCs prove in under 1 second; counterexamples reproduce as failing tests.
6. **Phase 5: tooling and packages.** Full LSP (completion, hover with contracts, rename, inline proof status), test runner, doc generator, `audit`, `expand`, `mutate`, package manager with enforced semver and capability manifests, registry with signing and transparency log. Exit: LSP answers in under 100 ms on a 200,000-line project; publish refuses a seeded breaking change; reproducible builds verified across two machines.
7. **Phase 6: standard library, FFI and release backend.** All std and ext modules, C FFI and export, `bindgen`, WebAssembly component target, LLVM release backend, Windows, macOS and Linux on x86-64 and ARM64. Exit: three real programs built in Mizan and run for 30 days: an HTTP service under load, a CLI tool, and a component of the Mizan toolchain itself (for example the formatter); every std module at its target level.
8. **Phase 7: hardening and 1.0.** External security audit of runtime, FFI boundary and registry; continuous fuzzing; the book and reference finished; editions and migration tool; at least two outside teams piloting. Exit: no open critical or high findings; conformance suite at 2,000 programs; stability promise published for language, std and tool output formats.

**Sizing, as an estimate.** This is a team effort: roughly 4 to 6 strong compiler and runtime engineers plus one verification specialist, about 2.5 to 3 years to 1.0. Phases 0 to 2 can be done by 1 to 2 people; parallelism opens up from Phase 3, when backend, verifier and tooling can run side by side on the shared Core IR.

## Risks and open decisions

**Risks**

| Risk | Mitigation |
| --- | --- |
| SMT proofs are slow or flaky | Step-based limits, two solvers, proof cache, lemmas; Checked level always available as the fallback |
| Value semantics feel restrictive for graph-heavy code | Typed arenas and actors in std from day one; a cookbook of patterns (graphs, caches, GUIs) in the book |
| Reference-counting overhead | Perceus reuse, borrow inference, check elision from proofs; benchmark gate in Phase 3 |
| Contracts are as hard to write as code | Inference of simple invariants and termination measures; property tests reward partial contracts |
| Macros used to build unreadable dialects | Three fixed positions, mandatory `!`/`@`, `mizan expand`, lint for macro-heavy modules |
| Scope creep delays 1.0 | Phase gates; every new feature needs a reference section and conformance tests before code |
| No ecosystem at launch | C FFI and `bindgen` in Phase 6; WebAssembly components reach other ecosystems |

**Decisions that are yours** (my recommendation first)

1. **Memory model.** Mutable value semantics with reference counting (recommended), or a tracing GC with shared references. Value semantics is what makes data-race freedom and simple proofs possible; a GC makes graph code easier and proofs much harder.
2. **Statement termination.** Newlines with explicit continuation rules (recommended), or mandatory semicolons. Semicolons are noisier but remove the last layout rule.
3. **Named arguments.** Every argument after the first must be named at call sites (recommended), or only past two parameters. The strict rule reads better and catches swapped arguments.
4. **Default verification level.** Checked by default with opt-in `@proved` (recommended), or `@total` by default for new projects.
5. **Backends.** Cranelift for dev plus LLVM for release (recommended), or LLVM only, which is simpler but slows the edit-compile loop.
6. **Proof assistant for Core.** Lean 4 (recommended) or Coq/Rocq.
7. **License.** Apache-2.0 for compiler and std (recommended), or MIT/BSD-3 to match your other repos.
8. **Name.** Mizan is a working name; check it against existing language and package names before Phase 1.
