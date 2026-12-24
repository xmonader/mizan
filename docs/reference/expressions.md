# Expressions

Almost everything in Mizan is an expression: `if`, `match`, blocks, `scope` and `select` have values. This
chapter lists the forms in order of precedence and the rules each one checks.

## Names

A name refers to the innermost binding (a parameter, `let`, `var`, pattern or loop variable), then to an item
of the module or one it imports, then to the prelude. An unknown name is [M0101](errors.md#m0101).

```mizan,error=M0101
fn main(sys: System) -> Unit {
  let total = count + 1
}
```

## Operators

From lowest to highest precedence:

| Level | Operators | Notes |
| --- | --- | --- |
| 1 | `x \|> f(a)` | pipeline: `f(x, a)` when a function `f` is in scope, else the method `x.f(a)` |
| 2 | `or` | short-circuit |
| 3 | `and` | short-circuit |
| 4 | `not` | |
| 5 | `== != < <= > >=` | not chainable ([M0011](errors.md#m0011)) |
| 6 | `a..=b`, `a..<b` | inclusive and half-open integer ranges |
| 7 | `+ - +% -% +\| -\|` | left associative |
| 8 | `* / % *% *\|` | left associative |
| 9 | `e as dyn Trait` | |
| 10 | unary `-` | |
| 11 | calls, `.field`, `.method()`, `[index]`, `?` | postfix |

Arithmetic on `Int` and the sized integers is checked: overflow, division by zero and `Int.MIN / -1` panic
with the location. `+%`, `-%`, `*%` wrap and `+|`, `-|`, `*|` saturate. `/` and `%` truncate toward zero.
`==` compares values structurally (records, lists and maps by content). `+` also joins strings; lists use `concat`. An
operator, index or iteration that a type does not have is [M0305](errors.md#m0305).

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let a = 7 / 2
  let b = -7 % 3
  let c = Int.MAX +% 1
  let joined = "ab" + "cd"
  let same = [1, 2] == [1, 2] and not (3 > 4)
  sys.out.print_line("${a} ${b} ${c} ${joined} ${same} ${[1].concat([2])}")
}
```

```output
3 -1 -9223372036854775808 abcd true [1, 2]
```

```mizan,panics
fn main(sys: System) -> Result[Unit, IoError] {
  let big = Int.MAX
  sys.out.print_line("${big + 1}")
}
```

```output
panic: integer overflow: 9223372036854775807 + 1
  --> docs/reference/expressions.md:58:25
   |
58 |   sys.out.print_line("${big + 1}")
   |                         ^^^^^^^
```

```mizan,error=M0011
fn main(sys: System) -> Unit {
  let ok = 1 < 2 < 3
}
```

```mizan,error=M0305
fn main(sys: System) -> Unit {
  let x = true + false
}
```

## Calls and named arguments

The first argument of a call is positional; every later argument is named ([M0201](errors.md#m0201)). A
missing, unknown or repeated argument is [M0202](errors.md#m0202), and calling a value that is not a function
is [M0203](errors.md#m0203). Records and enum variants are built the same way, every field named. Built-in
methods take positional arguments (`xs.fold(0, f)`).

```mizan
fn clamp(x: Int, lo: Int, hi: Int) -> Int = if x < lo { lo } else if x > hi { hi } else { x }

record User {
  name: String
  age: Int
}

fn main(sys: System) -> Result[Unit, IoError] {
  let u = User(name: "ada", age: 36)
  sys.out.print_line("${clamp(250, lo: 0, hi: 100)} ${clamp(5, hi: 3, lo: 0)} ${u.name}")
}
```

```output
100 3 ada
```

```mizan,error=M0201
fn clamp(x: Int, lo: Int, hi: Int) -> Int = x

fn main(sys: System) -> Unit {
  let y = clamp(1, 2, 3)
}
```

```mizan,error=M0202
fn clamp(x: Int, lo: Int, hi: Int) -> Int = x

fn main(sys: System) -> Unit {
  let y = clamp(1, lo: 2)
}
```

```mizan,error=M0203
fn main(sys: System) -> Unit {
  let n = 3
  let y = n(1)
}
```

## Field access and methods

`e.f` reads a field of a record or a variant's field, `t.0` a tuple element. `e.m(args)` calls a method:
first the methods of `impl` blocks for the type (inherent, then trait methods), then the built-in methods of
the type ([standard library](../stdlib.md)). `T.f(args)` calls a static function (`Even.check(x)`,
`Map.empty()`). An unknown field or method is [M0105](errors.md#m0105).

```mizan
record Temp {
  celsius: Float64
}

impl Temp {
  fn fahrenheit(self) -> Float64 = self.celsius * 9.0 / 5.0 + 32.0
  fn freezing() -> Temp = Temp(celsius: 0.0)
}

fn main(sys: System) -> Result[Unit, IoError] {
  let t = Temp(celsius: 100.0)
  let pair = (1, "one")
  sys.out.print_line("${t.fahrenheit()} ${Temp.freezing().celsius} ${pair.1} ${"abc".len()}")
}
```

```output
212.0 0.0 one 3
```

```mizan,error=M0105
record Temp {
  celsius: Float64
}

fn main(sys: System) -> Unit {
  let t = Temp(celsius: 1.0)
  let k = t.kelvin
}
```

## Indexing and ranges

`xs[i]` reads a list element (a panic outside `0..<len`), `m[k]` a map entry (a panic if the key is missing;
`m.get(k)` returns an `Option`). On a `var`, `xs[i] = v` and `m[k] = v` write. `a..<b` and `a..=b` are ranges
of `Int`, used by `for`, `slice` style methods and quantifiers.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  var xs = [10, 20, 30]
  xs[1] = 25
  var m: Map[String, Int] = Map.empty()
  m["a"] = 1
  var total = 0
  for i in 0..<xs.len() {
    total += xs[i]
  }
  sys.out.print_line("${xs} ${m["a"]} ${m.get("z")} ${total}")
}
```

```output
[10, 25, 30] 1 None 65
```

## If and blocks

`if c { a } else { b }` is an expression; both branches must have the same type, and without `else` the value
is `Unit`. A block `{ ... }` runs its statements and has the value of its last expression.

```mizan
fn sign(n: Int) -> String = if n < 0 { "negative" } else if n == 0 { "zero" } else { "positive" }

fn main(sys: System) -> Result[Unit, IoError] {
  let area = {
    let w = 3
    let h = 4
    w * h
  }
  sys.out.print_line("${sign(-2)} ${sign(0)} ${area}")
}
```

```output
negative zero 12
```

## Match

`match v { pattern => expr ... }` tries arms in order. Patterns are literals, ranges (`1..=9`), `_`,
bindings (lowercase names), variants with named fields (`Circle(radius: r)`), tuples, and `..` for the rest
of a variant's fields; an arm may have a guard `if cond`. A `match` must cover every value
([M0401](errors.md#m0401)) and every arm must be reachable ([M0402](errors.md#m0402)); the check uses the
usefulness algorithm, so guards and nested patterns are handled exactly. A `let` pattern must be irrefutable
(also M0401).

```mizan
enum Token {
  Num(value: Int)
  Op(symbol: String)
  End
}

fn describe(t: Token) -> String = match t {
  Num(value: n) if n < 0 => "negative ${n}"
  Num(value: 0) => "zero"
  Num(value: n) => "number ${n}"
  Op(symbol: "+") => "plus"
  Op(..) => "operator"
  End => "end"
}

fn main(sys: System) -> Result[Unit, IoError] {
  let (a, b) = (1, 2)
  let ts = [Num(value: -1), Num(value: 0), Num(value: 7), Op(symbol: "+"), Op(symbol: "*"), End]
  sys.out.print_line("${ts.map(describe)} ${a + b}")
}
```

```output
["negative -1", "zero", "number 7", "plus", "operator", "end"] 3
```

```mizan,error=M0401
enum Light {
  Red
  Amber
  Green
}

fn go(l: Light) -> Bool = match l {
  Green => true
  Red => false
}

fn main(sys: System) -> Unit {}
```

```mizan,error=M0402
fn f(n: Int) -> Int = match n {
  _ => 0
  1 => 1
}

fn main(sys: System) -> Unit {}
```

## Lambdas

`fn(x) => expr` and `fn(x: Int) -> Int { ... }` are function values. A lambda captures the variables it
uses **by value**, when it is created; assigning to a captured variable is [M0207](errors.md#m0207). A named
function can be passed as a value (`xs.map(describe)`).

```mizan
fn apply_twice(f: fn(Int) -> Int, x: Int) -> Int = f(f(x))

fn main(sys: System) -> Result[Unit, IoError] {
  let step = 10
  let add = fn(x: Int) => x + step
  let squares = [1, 2, 3].map(fn(x) => x * x)
  sys.out.print_line("${apply_twice(add, x: 1)} ${squares} ${[3, 1, 2].sort_by(fn(x) => -x)}")
}
```

```output
21 [1, 4, 9] [3, 2, 1]
```

```mizan,error=M0207
fn main(sys: System) -> Unit {
  var count = 0
  let bump = fn() {
    count += 1
  }
}
```

## Pipelines

`x |> f(a)` is `f(x, a)` when `f` is a function in scope, and `x.f(a)` otherwise, so pipelines mix your own
functions and built-in methods. A line may start with `|>` to continue the previous one.

```mizan
fn double(x: Int) -> Int = x * 2

fn main(sys: System) -> Result[Unit, IoError] {
  let r = [5, 3, 8, 1]
    |> filter(fn(x) => x > 2)
    |> sort()
    |> map(double)
  sys.out.print_line("${r}")
}
```

```output
[6, 10, 16]
```

## The question mark operator

`e?` on a `Result` returns its `Ok` value, or returns the `Err` from the enclosing function; on an `Option`
it returns the `Some` value or `None`. The error type must be the function's error type, or convert to it
through an `impl From[E] for F` ([M0711](errors.md#m0711) for a malformed one); anything else is
[M0209](errors.md#m0209). Inside a `scope` body, `?` leaves the body.

```mizan
record AppError {
  message: String
}

impl From[String] for AppError {
  fn from(e: String) -> AppError = AppError(message: "bad number: ${e}")
}

fn parse_sum(a: String, b: String) -> Result[Int, AppError] {
  let x = Int.parse(a)?
  let y = Int.parse(b)?
  Ok(x + y)
}

fn first_even(xs: List[Int]) -> Option[Int] {
  let x = xs.find(fn(x) => x % 2 == 0)?
  Some(x * 10)
}

fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("${parse_sum("2", b: "3")} ${parse_sum("2", b: "x").is_err()} ${first_even([1, 4])} ${first_even([1])}")
}
```

```output
Ok(5) true Some(40) None
```

```mizan,error=M0209
fn f(s: String) -> Int {
  let n = Int.parse(s)?
  n
}

fn main(sys: System) -> Unit {}
```

## With

`r with { field: value }` is a copy of the record `r` with some fields replaced; the record's invariants are
checked on the result. On a `var`, `r.field = v` writes one field (the invariant is checked too).

```mizan
record Account {
  balance: Int
  invariant balance >= 0
}

fn main(sys: System) -> Result[Unit, IoError] {
  let a = Account(balance: 10)
  let b = a with { balance: 4 }
  var c = b
  c.balance = 7
  sys.out.print_line("${a.balance} ${b.balance} ${c.balance}")
}
```

```output
10 4 7
```

## Quantifiers and old

`forall x in iter { pred }` and `exists x in iter { pred }` are `Bool` expressions over a range or a list,
used mostly in contracts and asserts. `old(e)` in an `ensures` clause is the value of `e` on entry (for `inout`
parameters). Both are covered in [contracts](contracts.md).
