# Memory model

Mizan has values, not references. There is no null, no pointer arithmetic, no garbage-collector pause to
tune, and no aliasing to reason about: when two bindings hold "the same" list, writing to one never changes
the other.

## Values and copy on write

Lists, maps, sets, strings, records and enums are values. Assigning or passing one is cheap, because the
copies share storage until one side writes; the first write to a shared value copies it (copy on write).
Storage is reference counted: memory is freed when the last copy goes away, at a predictable point, in the
interpreter and in native builds. Cycles cannot form, since a value cannot refer to itself.

```mizan
fn add_one(xs: List[Int]) -> List[Int] {
  var ys = xs
  ys.push(1)
  ys
}

fn main(sys: System) -> Result[Unit, IoError] {
  let a = [5]
  var b = a
  b.push(6)
  let c = add_one(a)
  sys.out.print_line("${a} ${b} ${c}")
}
```

```output
[5] [5, 6] [5, 1]
```

## Inout parameters

A function changes its caller's variable only through an `inout` parameter, and the call says so:
`normalize(inout p)`, or `swap(inout x, b: inout y)` for a later argument. The argument must be a `var` (or a
field or element of one), and two `inout` arguments of one call may not overlap ([M0208](errors.md#m0208)), so
`inout` is never aliasing in disguise. In an `ensures` clause, `old(p)` is the value on entry.

```mizan
fn normalize(inout xs: List[Int]) {
  xs = xs.sort().dedup()
}

fn main(sys: System) -> Result[Unit, IoError] {
  var xs = [3, 1, 3, 2]
  normalize(inout xs)
  sys.out.print_line("${xs}")
}
```

```output
[1, 2, 3]
```

```mizan,error=M0208
fn swap(inout a: Int, inout b: Int) {
  let t = a
  a = b
  b = t
}

fn main(sys: System) -> Unit {
  var x = 1
  swap(inout x, b: inout x)
}
```

## Closures

A lambda captures the values of the variables it uses when it is created; later writes to those variables
do not reach it, and it cannot write them ([M0207](errors.md#m0207)).

## Capabilities

Effects need authority, and authority is a value. `main` receives `sys: System`, which holds `sys.out`
(`Out`), `sys.fs` (`Fs`), `sys.args`, `sys.net`, `sys.clock`, `sys.env` and the others. A function can print,
read files or open sockets only if it is passed the capability, so its signature says what it may do, and a
function without capability parameters is pure. Capabilities can be narrowed (`sys.fs.read_only()`,
`fs.under(path)`, `net.only(host)`), and tests pass fakes (`Out.fake()`, `Fs.fake()`, `Clock.fake(ms)`,
`Rng.seeded(n)`, `Env.fake(pairs)`).

```mizan
fn report(out: Out, total: Int) -> Result[Unit, IoError] {
  out.print_line("total: ${total}")
}

fn main(sys: System) -> Result[Unit, IoError] {
  report(sys.out, total: 3)?
  let fake = Out.fake()
  report(fake, total: 4)?
  let kept = fake.captured()
  sys.out.print_line("captured: ${kept.trim()}")
}
```

```output
total: 3
captured: total: 4
```

## Resources

A `resource record` is affine: one owner, moved instead of copied, and its `drop` block runs exactly once,
deterministically, when the owner's scope ends: on a normal exit, on a panic unwinding through it, and when a
task is cancelled. A parameter borrows unless it is marked `sink`, which takes ownership. The ownership
rules, checked after type checking, are:

| Code | Rule |
| --- | --- |
| [M0480](errors.md#m0480) | no use after a move (also a second move, or a move on one branch then a use) |
| [M0481](errors.md#m0481) | no move out of a borrow: a parameter without `sink`, an `inout`, a `for` variable |
| [M0482](errors.md#m0482) | no moving a resource field out of its record, no indexing a list of resources |
| [M0483](errors.md#m0483) | only a spawned task's closure may capture a resource |
| [M0484](errors.md#m0484) | no borrowing a temporary resource with no owner |
| [M0485](errors.md#m0485) | no `_` or `..` pattern that would discard a resource |
| [M0486](errors.md#m0486) | `Map`, `Set`, function types, actor state and `dyn` may not hold resources |
| [M0487](errors.md#m0487) | no operation that would copy a resource (`with`, most built-in methods) |
| [M0488](errors.md#m0488) | `drop` blocks only on resource records |

```mizan
resource record Conn {
  name: String
  out: Out
  drop {
    let _ = out.print_line("close ${name}")
  }
}

fn open(out: Out, name: String) -> Conn {
  let _ = out.print_line("open ${name}")
  Conn(name: name, out: out)
}

fn ping(c: Conn) -> String = "ping ${c.name}"

fn finish(sink c: Conn) -> Unit {}

fn main(sys: System) -> Result[Unit, IoError] {
  let db = open(sys.out, name: "db")
  {
    let cache = open(sys.out, name: "cache")
    sys.out.print_line(ping(cache))?
  }
  let log = open(sys.out, name: "log")
  finish(log)
  sys.out.print_line("main ends")
}
```

```output
open db
open cache
ping cache
close cache
open log
close log
main ends
close db
```

```mizan,error=M0480
resource record Conn {
  name: String
}

fn finish(sink c: Conn) -> Unit {}

fn main(sys: System) -> Unit {
  let c = Conn(name: "db")
  finish(c)
  finish(c)
}
```

```mizan,error=M0488
record Plain {
  n: Int
  drop {}
}

fn main(sys: System) -> Unit {}
```
