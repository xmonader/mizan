# Types

Mizan is statically typed with local inference. Values are immutable or copied on write, so a type says
everything about what a value can do: there are no references, no null, and no implicit conversions.

## Built-in types

| Type | Values |
| --- | --- |
| `Int` | 64-bit signed integers; overflow and division by zero panic |
| `Int8`, `Int16`, `Int32`, `Int64`, `UInt8`, `UInt16`, `UInt32`, `UInt64` | integers at their own width ([integers](../integers.md)) |
| `Float64` | IEEE 754 binary64 |
| `Bool` | `true`, `false` |
| `String` | Unicode text; lengths and positions count characters |
| `Unit` | `()`, the value of statements and of functions with no result |
| `Duration` | `5.seconds`, `250.millis`; used by deadlines and clocks |
| `List[T]` | ordered values: `[1, 2, 3]`, `List.empty()` |
| `Map[K, V]` | ordered by key: `Map.from([("a", 1)])`, `Map.empty()`, `m[k] = v` on a `var` |
| `Set[T]` | ordered set: `Set.from([1, 2])` |
| `Option[T]` | `Some(x)` or `None` |
| `Result[T, E]` | `Ok(x)` or `Err(e)` |
| `(A, B, ...)` | tuples; `t.0`, `t.1`, or destructuring |
| `fn(A, B) -> R` | function values: named functions and lambdas |

The prelude adds `Nat` (`Int range 0..`), `Positive` (`Int range 1..`), `NonEmpty[T]` (a list with at least one
element), `Path` (`distinct String`), and the records `IoError` and `Full` and the enum `AskError`.
Capabilities (`System`, `Out`, `Fs`, `Clock`, ...) are types too ([memory model](memory.md#capabilities)).

A value of the wrong type is [M0300](errors.md#m0300):

```mizan,error=M0300
fn twice(x: Int) -> Int = x * 2

fn main(sys: System) -> Unit {
  let s = twice("two")
}
```

## Numbers

`Int + Float64` is an error, not a conversion ([M0304](errors.md#m0304)); convert with `.to_float()` and
`.to_int()`. Integer types do not mix either: `Int32.from(x)` widens where every value fits, and `T.narrow`,
`T.try_from`, `T.wrapping_from` and `T.saturating_from` say what happens to a value that does not
([integers](../integers.md)). `+%` wraps, `+|` saturates.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let n = 7
  let avg = n.to_float() / 2.0
  let byte: UInt8 = 250
  let more = byte +| UInt8.from(10)
  let wrapped = byte +% UInt8.from(10)
  sys.out.print_line("${avg} ${more} ${wrapped} ${Int8.try_from(300)}")
}
```

```output
3.5 255 4 Err("300 is outside the range of Int8 (-128..=127)")
```

```mizan,error=M0304
fn main(sys: System) -> Unit {
  let x = 1 + 2.5
}
```

## Named types

Records, enums, aliases, traits and actors are declared by name ([items](items.md)); an unknown type or trait
name is [M0102](errors.md#m0102).

```mizan,error=M0102
fn f(x: Widget) -> Int = 1

fn main(sys: System) -> Unit {}
```

A record has named fields and is built with named arguments; `with` copies it with some fields changed. An
enum's variants may carry named fields; variant names are unique in a program and are used unqualified.

```mizan
record Point {
  x: Int
  y: Int
}

enum Shape {
  Circle(radius: Float64)
  Rect(w: Float64, h: Float64)
  Dot
}

fn area(s: Shape) -> Float64 = match s {
  Circle(radius: r) => 3.0 * r * r
  Rect(w: w, h: h) => w * h
  Dot => 0.0
}

fn main(sys: System) -> Result[Unit, IoError] {
  let p = Point(x: 1, y: 2)
  let q = p with { y: 5 }
  sys.out.print_line("${p} ${q} ${area(Rect(w: 2.0, h: 3.0))} ${area(Dot)}")
}
```

```output
Point(x: 1, y: 2) Point(x: 1, y: 5) 6.0 0.0
```

## Generics

Functions, records, enums, traits and impls take type parameters in brackets, optionally bounded by traits
(`T: Show`). Arguments are usually inferred; they can be written: `parse_all[Int](xs)`. The wrong number of
type arguments is [M0108](errors.md#m0108).

```mizan
record Pair[A, B] {
  first: A
  second: B
}

trait Label {
  fn label(self) -> String
}

impl Label for Int {
  fn label(self) -> String = "#${self}"
}

fn swap[A, B](p: Pair[A, B]) -> Pair[B, A] = Pair(first: p.second, second: p.first)

fn labels[T: Label](xs: List[T]) -> String = xs.map(fn(x) => x.label()).join(" ")

fn main(sys: System) -> Result[Unit, IoError] {
  let p = swap(Pair(first: 1, second: "one"))
  sys.out.print_line("${p.first} ${p.second} ${labels([3, 9])}")
}
```

```output
one 1 #3 #9
```

```mizan,error=M0108
fn main(sys: System) -> Unit {
  let xs: List[Int, Int] = []
}
```

## Inference

Types of `let` and `var` bindings, lambda parameters and type arguments are inferred inside a function.
Function signatures are written out: a parameter without a type, or a value whose type nothing determines
where it is used, is [M0107](errors.md#m0107). A missing return type means `Unit`; public functions must write
it ([items](items.md#functions)).

```mizan,error=M0107
fn first(xs) -> Int = 0

fn main(sys: System) -> Unit {}
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let xs: List[Int] = []
  let ys = xs.concat([1])
  sys.out.print_line("${ys}")
}
```

```output
[1]
```

## Refinement types

A refinement type is a base type and a predicate. `range lo..=hi` (either end may be open: `0..`) refines
`Int`; `where pred` refines any type, with `it` naming the value. A refined value widens to its base for free.
Narrowing is explicit: `T.check(x)` returns a `Result`, and `T.parse(s)` parses an integer refinement.

- An integer literal assigned to a `range` type is checked at compile time ([M0301](errors.md#m0301)).
- Any other narrowing must go through `check` ([M0302](errors.md#m0302)); in `@total`/`@proved` code the
  verifier proves narrowings from flow facts instead ([contracts](contracts.md#static-verification)).
- A predicate may only call pure functions ([M0501](errors.md#m0501)).
- `let` keeps the refinement of its value; a `var` without an annotation takes the base type.

```mizan
type Percent = Int range 0..=100

type Even = Int where it % 2 == 0

fn describe(p: Percent) -> String = "${p}%"

fn main(sys: System) -> Result[Unit, IoError] {
  let p: Percent = 42
  let wide: Int = p
  let e = Even.check(7)
  let f = Even.check(8)
  sys.out.print_line("${describe(p)} ${wide + 1} ${e.is_ok()} ${f.is_ok()} ${Percent.parse("101").is_err()}")
}
```

```output
42% 43 false true true
```

```mizan,error=M0301
type Percent = Int range 0..=100

fn main(sys: System) -> Unit {
  let p: Percent = 101
}
```

```mizan,error=M0302
type Percent = Int range 0..=100

fn main(sys: System) -> Unit {
  let n = 5
  let p: Percent = n
}
```

## Distinct types

`type Meters = distinct Float64` is a new type with the same representation. It does not mix with its base or
with other distinct types ([M0303](errors.md#m0303)); `Meters.from(x)` wraps and `m.value` unwraps. `Path` is
`distinct String`.

```mizan
type Meters = distinct Float64

fn run(d: Meters) -> String = "ran ${d.value} m"

fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line(run(Meters.from(400.0)))
}
```

```output
ran 400.0 m
```

```mizan,error=M0303
type Meters = distinct Float64

fn run(d: Meters) -> Float64 = d.value

fn main(sys: System) -> Unit {
  let x = run(400.0)
}
```

## Dyn Trait

`dyn Trait` is an owned value of any type that implements the trait; method calls dispatch on the value's
type at run time ([dyn](../dyn.md)). A value becomes `dyn` where the expected type says so, or with `e as dyn
Trait`. The trait must be usable as an object: no generic methods ([M0720](errors.md#m0720)), `Self` only as
the receiver ([M0721](errors.md#m0721)), every method takes `self` ([M0722](errors.md#m0722)), no associated
types ([M0723](errors.md#m0723)). A `dyn` value may not hold a capability ([M0724](errors.md#m0724)).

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
  fn area(self) -> Float64 = 3.0 * self.r * self.r
  fn name(self) -> String = "circle"
}

fn main(sys: System) -> Result[Unit, IoError] {
  let shapes: List[dyn Shape] = [Square(side: 2.0), Circle(r: 1.0)]
  for s in shapes {
    sys.out.print_line("${s.name()}: ${s.area()}")?
  }
  Ok(())
}
```

```output
square: 4.0
circle: 3.0
```

```mizan,error=M0722
trait Make {
  fn make() -> Self
}

fn f(x: dyn Make) -> Int = 1

fn main(sys: System) -> Unit {}
```

## Resource types

`resource record` declares an affine type: a value has one owner, moves instead of being copied, and its
`drop` block runs exactly once when its owner's scope ends. The rules are in the
[memory model](memory.md#resources).
