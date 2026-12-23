# Mizan for Python programmers

Mizan reads a lot like Python with braces: no semicolons, string interpolation, list and map literals,
`for x in xs`, `and`/`or`/`not`, and a REPL. The differences are about what the compiler knows: every
value has a static type (mostly inferred), there is no `None` that can sneak into any variable, errors are
values, and a function can only do I/O if it is handed the capability to do it. This page puts common
Python idioms next to their Mizan form and ends with what Mizan does not have.

Every Mizan program on this page is checked and run by `mizan test --doc docs/guide/`.

## Hello, world

```python
print("hello, world")
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("hello, world")
}
```

```output
hello, world
```

There is no global `print`. `main` receives `sys`, which holds the program's capabilities (`sys.out`,
`sys.fs`, `sys.net`, `sys.args`, `sys.env`, ...). A function that does not get one of them cannot print,
read files or open sockets, and the checker knows it is pure. Printing can fail (a closed pipe), so
`print_line` returns a `Result`; `main` may return it.

## Variables, numbers and strings

```python
name = "ada"
count = 3
count += 1
ratio = count / 2          # 2.0
label = f"{name}: {count} ({ratio:.2f})"
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let name = "ada"     // immutable
  var count = 3        // mutable
  count += 1
  let ratio = count.to_float() / 2.0
  let half = count / 2 // Int division
  sys.out.print_line("${name}: ${count} (${ratio.format(2)}) ${half}")
}
```

```output
ada: 4 (2.00) 2
```

- `let` names cannot be reassigned; `var` ones can. Writing to a `let` is error [M0205](../reference/errors.md#m0205).
- `Int` is 64 bits and overflow panics instead of growing; use `std.bigint` for big numbers. `Int` and
  `Float64` never mix implicitly (`count / 2.0` is error [M0304](../reference/errors.md#m0304)): convert with `to_float()` and `to_int()`.
- `"${expr}"` interpolates any expression. Strings are Unicode and indexed by character
  (`s.slice(1, 3)`, `s.chars()`), not by byte. `s[i]` does not exist.

## Lists, dicts and comprehensions

```python
xs = [3, 1, 4, 1, 5, 9, 2, 6]
squares = [x * x for x in xs if x % 2 == 0]
counts = {}
for w in "the cat the hat".split():
    counts[w] = counts.get(w, 0) + 1
for i, x in enumerate(xs[:3]):
    print(i, x)
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let xs = [3, 1, 4, 1, 5, 9, 2, 6]
  let squares = xs.filter(fn(x) => x % 2 == 0).map(fn(x) => x * x)
  var counts: Map[String, Int] = Map.empty()
  for w in "the cat the hat".split(" ") {
    counts[w] = counts.get(w).or(0) + 1
  }
  for (i, x) in xs.take(3).enumerate() {
    sys.out.print_line("${i} ${x}")?
  }
  sys.out.print_line("${squares} ${counts} ${xs.sum().or(0)} ${xs.max()}")
}
```

```output
0 3
1 1
2 4
[16, 4, 36] {"cat": 1, "hat": 1, "the": 2} 31 Some(9)
```

There are no comprehensions; `filter`, `map`, `fold`, `flat_map`, `zip`, `enumerate`, `any`, `all` and
`find` take lambdas (`fn(x) => expr`). `|>` pipes a value into a function: `xs |> filter(f) |> sort()`.
A list holds one element type; `Map` is ordered by key (not by insertion) and `m.get(k)` returns an
`Option`. Lists and maps are values: `let ys = xs` copies (cheaply, storage is shared until one side writes),
so changing `ys` never changes `xs`.

## None and Option

```python
def find_user(users, name):
    for u in users:
        if u["name"] == name:
            return u
    return None

u = find_user(users, "lin")
print(u["age"] if u else "no such user")
```

```mizan
record User {
  name: String
  age: Int
}

fn find_user(users: List[User], name: String) -> Option[User] = users.find(fn(u) => u.name == name)

fn main(sys: System) -> Result[Unit, IoError] {
  let users = [User(name: "ada", age: 36), User(name: "lin", age: 29)]
  let msg = match find_user(users, name: "lin") {
    Some(u) => "${u.age}"
    None => "no such user"
  }
  let age = find_user(users, name: "bob").map(fn(u) => u.age).or(0)
  sys.out.print_line("${msg} ${age}")
}
```

```output
29 0
```

A `User` is always a user; "maybe a user" is `Option[User]`, and the checker makes you handle `None` before
you read a field. `match` must cover every case ([M0401](../reference/errors.md#m0401) otherwise). Arguments after the first are passed by
name (`find_user(users, name: "lin")`), which keeps call sites readable without keyword-only tricks.

## Classes

```python
from dataclasses import dataclass
import math

@dataclass(frozen=True)
class Circle:
    radius: float
    def area(self): return math.pi * self.radius ** 2

@dataclass(frozen=True)
class Rect:
    w: float
    h: float
    def area(self): return self.w * self.h

shapes = [Circle(1.0), Rect(2.0, 3.0)]
print(sum(s.area() for s in shapes))
```

```mizan
enum Shape {
  Circle(radius: Float64)
  Rect(w: Float64, h: Float64)
}

impl Shape {
  fn area(self) -> Float64 = match self {
    Circle(radius: r) => Float64.pi * r * r
    Rect(w: w, h: h) => w * h
  }
}

record Account {
  owner: String
  balance: Int
  invariant balance >= 0
}

impl Account {
  fn deposit(self, amount: Int) -> Account = self with { balance: self.balance + amount }
}

fn main(sys: System) -> Result[Unit, IoError] {
  let shapes = [Circle(radius: 1.0), Rect(w: 2.0, h: 3.0)]
  let total = shapes.map(fn(s) => s.area()).sum().or(0.0)
  let acct = Account(owner: "ada", balance: 10).deposit(5)
  sys.out.print_line("${total.format(3)} ${acct}")
}
```

```output
9.142 Account(owner: "ada", balance: 15)
```

Data is a `record` (named fields) or an `enum` (a closed set of variants, like a tagged union).
Methods go in `impl` blocks. There is no inheritance: shared behaviour is a `trait`, with default
methods where useful, and `dyn Trait` holds any value whose type implements it (see the Go and Ruby
guides). Values are immutable unless they sit in a `var`; `r with { field: v }` makes an updated copy.
An `invariant` is checked whenever a value is built or changed, so an `Account` with a negative balance
cannot exist.

## Exceptions

```python
def parse_port(s):
    n = int(s)            # raises ValueError
    if not 1 <= n <= 65535:
        raise ValueError(f"port out of range: {n}")
    return n

try:
    port = parse_port(arg)
except ValueError as e:
    print("error:", e)
```

```mizan
fn parse_port(s: String) -> Result[Int, String] {
  let n = Int.parse(s)?
  if n < 1 or n > 65535 {
    return Err("port out of range: ${n}")
  }
  Ok(n)
}

fn main(sys: System) -> Result[Unit, IoError] {
  for arg in ["8080", "http", "0"] {
    match parse_port(arg) {
      Ok(p) => sys.out.print_line("port ${p}")?
      Err(e) => sys.out.print_line("error: ${e}")?
    }
  }
  Ok(())
}
```

```output
port 8080
error: invalid integer: "http"
error: port out of range: 0
```

Errors that a caller should handle are values of type `Result[T, E]`. `?` returns the error to the caller
(like letting an exception propagate), but it is visible at every call site and the error type is part of
the signature. Dropping a `Result` without looking at it is warning [W0101](../reference/errors.md#w0101). Bugs (an index out of range,
overflow, a broken contract) panic instead; a panic ends the program or the test with a message and a
source location. There is no `except` for panics: they are not meant to be caught.

## Context managers

```python
with open("data.txt") as f:
    text = f.read()
```

Reading a whole file needs no cleanup: `sys.fs.read_text(path)` returns a `Result[String, IoError]`.
For things that must be released (sockets, files kept open, locks), Mizan has resource types: a
`resource record` has a `drop` block that runs exactly once when the value goes out of scope, and the
checker rejects copying or using it after it was moved ([memory model](../reference/memory.md#resources)).

## Type hints

Python's type hints are optional and checked by a separate tool. Mizan's types are always checked, before
the program runs. Inside functions you rarely write them; parameters and results you always do. Types can
also say more than Python's:

```mizan
type Percent = Int range 0..=100
type Even = Int where it % 2 == 0

fn discount(price: Int, pct: Percent) -> Int = price - price * pct / 100

fn main(sys: System) -> Result[Unit, IoError] {
  let ok = Even.check(4)
  let bad = Even.check(3)
  sys.out.print_line("${discount(200, pct: 15)} ${ok.is_ok()} ${bad.is_ok()}")
}
```

```output
170 true false
```

A literal outside `0..=100` passed as a `Percent` is a compile error ([M0301](../reference/errors.md#m0301)); a computed value is checked
when it is converted (`Percent.check(x)` or `Percent.narrow(x)`).

## Threads and asyncio

```python
from concurrent.futures import ThreadPoolExecutor
with ThreadPoolExecutor() as ex:
    sizes = list(ex.map(len, ["a", "bb", "ccc"]))
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let sizes = scope(deadline: 5.seconds) { s =>
    let a = s.spawn(fn() => "a".len())
    let b = s.spawn(fn() => "bb".len())
    let squares = s.par_map([1, 2, 3, 4], fn(x) => x * x)
    (a.join() + b.join(), squares)
  }
  sys.out.print_line("${sizes}")
}
```

```output
(3, [1, 4, 9, 16])
```

There is no `async`/`await` and no function colouring. Tasks live inside a `scope`, which waits for all of
them, cancels the rest when one fails, and enforces its deadline; a task cannot outlive the block that
started it. In native builds tasks run in parallel on a thread pool; the interpreter runs them one at a
time in a fixed order, which makes tests reproducible. `s.par_map` runs a pure function over a list on
several threads. Tasks share no mutable state: they communicate through channels, actors or their
results ([concurrency](../reference/concurrency.md)).

## Tests

```python
def test_parse_port():
    assert parse_port("80") == 80
```

```mizan,test
fn double(x: Int) -> Int = x * 2

test "double" {
  assert double(21) == 42
}

test "double rows" for (x, want) in [(0, 0), (1, 2), (-3, -6)] {
  assert double(x) == want
}
```

`mizan test file.mz` runs `test` blocks (pytest-style filters with `-k`, `--jobs`, JUnit XML, coverage,
snapshot tests: [tooling](../tooling.md)). A failed `assert` prints the values of the variables in it,
like pytest's assertion rewriting. Trait laws are property-tested automatically.

## Tools

| Python | Mizan |
| --- | --- |
| `python prog.py` | `mizan run prog.mz` (interpreter) or `mizan build prog.mz` (native executable) |
| `python -i`, IPython | `mizan repl` |
| `mypy`, `pyright` | built in: `mizan check` |
| `black`, `ruff format` | `mizan fmt` |
| `pytest`, `coverage.py` | `mizan test`, `mizan test --coverage` |
| `pip`, `pyproject.toml` | `mizan pkg`, `mizan.toml` ([packages](../packages.md)) |
| `pdoc`, Sphinx autodoc, doctest | `mizan doc`, `mizan test --doc` |
| `pdb`, debugpy | `mizan debug`, `mizan dap` |
| `cProfile` | `mizan run --profile` |

## What Mizan does not have (yet)

Be clear about these before porting Python code:

- **The ecosystem.** There is no NumPy, pandas, Django, requests or SQLAlchemy equivalent, and the package
  registry is new. The standard library covers text, collections, JSON, regex, time, files, processes,
  sockets, TLS and a small HTTP/1.1 client and server ([stdlib](../stdlib.md)); many smaller modules
  are interpreter-only so far.
- **Dynamic features.** No `eval`, no reflection or `getattr`, no monkey patching, no decorators that rewrite
  functions (macros cover some of this at compile time), no `**kwargs` or `*args`, no default argument
  values (write a second function or take an options record).
- **Inheritance.** Use traits, enums and composition.
- **Generators and `yield`.** Build a list, use a channel between tasks, or write an iterator as a record
  with a `next` method.
- **Arbitrary-precision `int` by default.** `Int` is 64-bit and overflow panics; `std.bigint` is explicit.
- **Interactive notebooks** and a plotting stack.
- **Speed of `mizan run`.** The interpreter is a tree walker, closer to CPython than to PyPy; for speed,
  build natively.
