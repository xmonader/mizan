# Items

A module is a sequence of items: functions, constants, records, enums, type aliases, traits, impls, actors,
tests, macros and foreign blocks.

## Top-level items

Items may come in any order; every item sees every other one. `pub` makes an item visible to other modules
([modules](modules.md#visibility)). Top-level names must be unique across the whole program, a project's
private names included, and enum variant names too ([M0104](errors.md#m0104)).

```mizan,error=M0104
fn total() -> Int = 1

fn total() -> Int = 2

fn main(sys: System) -> Unit {}
```

## Functions

```text
[pub] [@total | @proved] fn name[T: Bound, ...](first: T, second: U, ...) -> R
  requires cond        // zero or more
  ensures cond         // zero or more; `result` is the return value
  decreases measure    // for recursion
{ body }               // or `= expr`
```

A missing return type means `Unit`; a `pub` function must write it ([M0106](errors.md#m0106)). Parameters are
values; `inout p: T` lets the function write back to the caller's variable ([memory model](memory.md#inout-parameters)),
and `sink p: T` takes ownership of a resource. A function is **pure** exactly when no parameter's type holds a
capability; contracts may only call pure functions. `ghost fn` and `lemma` exist only for proofs
([contracts](contracts.md#ghost-code-and-lemmas)). Contracts are in [contracts](contracts.md).

```mizan
pub fn mean(xs: List[Float64]) -> Float64
  requires xs.len() > 0
{
  var s = 0.0
  for x in xs {
    s += x
  }
  s / xs.len().to_float()
}

fn swap(inout a: Int, inout b: Int) {
  let t = a
  a = b
  b = t
}

fn main(sys: System) -> Result[Unit, IoError] {
  var x = 1
  var y = 2
  swap(inout x, b: inout y)
  sys.out.print_line("${mean([1.0, 2.0, 6.0])} ${x} ${y}")
}
```

```output
3.0 2 1
```

```mizan,error=M0106
pub fn greet() {}

fn main(sys: System) -> Unit {}
```

## Constants

`const NAME: T = expr` is a pure value with a `SCREAMING_CASE` name. Its initializer may not loop, start
tasks or return early ([M0131](errors.md#m0131)), and constants may not refer to themselves, directly or
through others ([M0130](errors.md#m0130)).

```mizan
const LIMIT: Int = 10

const DOUBLE_LIMIT: Int = LIMIT * 2

fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("${LIMIT} ${DOUBLE_LIMIT}")
}
```

```output
10 20
```

```mizan,error=M0130
const A: Int = B + 1

const B: Int = A + 1

fn main(sys: System) -> Unit {}
```

## Records

`record Name[T] { field: Type ... invariant cond ... }`. An invariant is checked when a value is built, by
`with`, and when a field of a `var` is written. `resource record` makes the type affine and may have a
`drop { ... }` block ([memory model](memory.md#resources)).

```mizan,panics
record Span {
  lo: Int
  hi: Int
  invariant lo <= hi
}

fn main(sys: System) -> Result[Unit, IoError] {
  let r = Span(lo: 1, hi: 5)
  sys.out.print_line("${r}")?
  let bad = r with { lo: 9 }
  sys.out.print_line("${bad}")
}
```

```output
Span(lo: 1, hi: 5)
panic: invariant of `Span` violated: `lo <= hi`
  --> docs/reference/items.md:115:13
    |
115 |   let bad = r with { lo: 9 }
    |             ^^^^^^^^^^^^^^^^
  = where lo = 9, hi = 5
```

## Enums

`enum Name[T] { Variant(field: Type, ...) ... }`. A variant without fields is written bare. Variants are
built and matched unqualified (`Some(1)`, `Circle(radius: 1.0)`); `Shape.Circle` also works.

```mizan
enum Tree {
  Leaf
  Node(left: Tree, value: Int, right: Tree)
}

fn sum(t: Tree) -> Int = match t {
  Leaf => 0
  Node(left: l, value: v, right: r) => sum(l) + v + sum(r)
}

fn main(sys: System) -> Result[Unit, IoError] {
  let t = Node(left: Node(left: Leaf, value: 1, right: Leaf), value: 2, right: Leaf)
  sys.out.print_line("${sum(t)}")
}
```

```output
3
```

## Type aliases

`type Name = T` is a plain alias; `type Name = Base range lo..=hi where pred` a refinement; `type Name =
distinct T` a new type ([types](types.md#refinement-types)).

## Traits and impls

A trait lists method signatures, optional default bodies, associated types (`type Item`) and laws. `impl
Trait for Type { ... }` implements it; `impl Type { ... }` adds inherent methods. A method whose first
parameter is `self` is called on a value; one without it is called on the type (`T.empty()`). Methods are
private unless `pub`. A generic impl is written `impl[T: Show] Show for List[T]`.

- A missing method, or a signature that differs from the trait's, is [M0701](errors.md#m0701); calling a
  bounded generic function with a type that lacks the impl is M0701 too.
- Two impls of one trait for one type are [M0702](errors.md#m0702), and generic impls that could both apply
  are [M0706](errors.md#m0706).
- Methods can be added only to named types and the built-in value types ([M0704](errors.md#m0704)); a std
  trait implemented for a std type is an orphan ([M0707](errors.md#m0707)).
- Associated types must be given in the impl ([M0708](errors.md#m0708)), known to the trait
  ([M0709](errors.md#m0709)) and used consistently ([M0710](errors.md#m0710)).
- `impl From[E] for F` lets `?` convert errors ([expressions](expressions.md#the-question-mark-operator)).
- A law is an equation every impl must satisfy; `mizan test` checks it on generated values and `@proved(laws)`
  proves it ([contracts](contracts.md#laws)).

```mizan
trait Describe {
  fn name(self) -> String
  fn describe(self) -> String = "this is ${self.name()}"
}

record Cat {
  lives: Int
}

impl Describe for Cat {
  fn name(self) -> String = "a cat with ${self.lives} lives"
}

impl Cat {
  pub fn kitten() -> Cat = Cat(lives: 9)
}

fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line(Cat.kitten().describe())
}
```

```output
this is a cat with 9 lives
```

```mizan,error=M0701
trait Describe {
  fn name(self) -> String
}

record Cat {
  lives: Int
}

impl Describe for Cat {}

fn main(sys: System) -> Unit {}
```

```mizan,error=M0702
trait Describe {
  fn name(self) -> String
}

impl Describe for Int {
  fn name(self) -> String = "int"
}

impl Describe for Int {
  fn name(self) -> String = "integer"
}

fn main(sys: System) -> Unit {}
```

## Actors

`actor Name { var field: T = init ... invariant cond ... on handler(args) -> R { } }` declares a type whose
state is changed only by its handlers, one message at a time. Actors are started in a scope and talked to
with `send` and `ask` ([concurrency](concurrency.md#actors)).

## Tests, benchmarks and snapshots

`test "name" { ... }` passes unless it panics; `test "name" for pattern in rows { ... }` runs once per row and
reports each row. `snapshot "name" { expr }` compares the value of `expr` with a stored file, and `bench
"name" { ... }` is timed by `mizan bench`. Test bodies are pure: they get no `System`, and use fakes such as
`Out.fake()` for code that takes a capability. All of this is in [tooling](../tooling.md#the-test-runner-mizan-test).

```mizan,test
fn add(a: Int, b: Int) -> Int = a + b

test "adds" {
  assert add(1, b: 2) == 3
}

test "table" for (a, b, want) in [(1, 1, 2), (2, 3, 5)] {
  assert add(a, b: b) == want
}
```

## Macros

`macro fn name(p: Kind, ...) -> Kind { ... }` runs at compile time and produces syntax; it is used as
`name!(...)`, `name! { ... }` or `@name(...)` on an item ([macros](macros.md)).

## Foreign functions

A module marked `@trusted`, in a package whose `mizan.toml` says `trusted = true` ([M0125](errors.md#m0125)),
may declare `foreign "C" lib "name" { fn ... }` blocks and use the raw C types `CInt`, `CLong`, `CDouble`,
`CSize`, `CStr` and `Ptr[T]`; elsewhere they are [M0126](errors.md#m0126). Raw types may not appear in a
`pub` signature ([M0127](errors.md#m0127)), a function that calls a foreign function needs a `Foreign`
capability parameter ([M0128](errors.md#m0128)), and a signature the bridge cannot call is
[M0129](errors.md#m0129). `@export("C")` exports a function to C. Details: [FFI](../ffi.md).

## The main function

A program's entry point is `fn main(sys: System) -> Unit` or `fn main(sys: System) -> Result[Unit, E]`; the
parameter may be left out. `mizan run` exits with 1 when `main` returns `Err`. Any other signature is
[M0801](errors.md#m0801).

```mizan,error=M0801
fn main(n: Int) -> Int = n

```
