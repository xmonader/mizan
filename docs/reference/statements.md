# Statements

A block is a sequence of statements, one per line (or separated by `;`). Its value is the value of its last
expression statement.

## Let and var

`let pattern = expr` binds immutably; `var name = expr` binds a variable that can be assigned. Both may carry
a type (`let n: Int = 0`). A `let` pattern must be irrefutable ([M0401](errors.md#m0401)). Assigning to, or
mutating (`push`, `xs[i] = v`), a `let` binding is [M0205](errors.md#m0205). `var x: T` without a value
declares a variable that must be assigned before it is read ([M0204](errors.md#m0204)).

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let (name, age) = ("ada", 36)
  var xs: List[Int] = []
  xs.push(1)
  xs.push(2)
  var label: String
  if age > 30 {
    label = "senior"
  } else {
    label = "junior"
  }
  sys.out.print_line("${name} ${label} ${xs}")
}
```

```output
ada senior [1, 2]
```

```mizan,error=M0205
fn main(sys: System) -> Unit {
  let xs = [1]
  xs.push(2)
}
```

```mizan,error=M0204
fn main(sys: System) -> Unit {
  var x: Int
  let y = x + 1
}
```

## Assignment

`place = expr` and the compound forms `+=`, `-=`, `*=` write a `var`, one of its fields (`p.x = 1`), a list
element (`xs[i] = v`) or a map entry (`m[k] = v`). Because values are not shared ([memory model](memory.md)),
an assignment never changes any other binding.

```mizan
record P {
  x: Int
  y: Int
}

fn main(sys: System) -> Result[Unit, IoError] {
  var p = P(x: 1, y: 2)
  let before = p
  p.x += 10
  var grid = [[0, 0], [0, 0]]
  grid[1][0] = 5
  sys.out.print_line("${before} ${p} ${grid}")
}
```

```output
P(x: 1, y: 2) P(x: 11, y: 2) [[0, 0], [5, 0]]
```

## Assert

`assert cond` panics with the condition's text and the values of its variables when it is false. It may only
call pure functions ([M0501](errors.md#m0501)). In `@total`/`@proved` code it is also an obligation for the
verifier ([contracts](contracts.md#static-verification)).

```mizan,panics
fn main(sys: System) -> Result[Unit, IoError] {
  let a = 2
  let b = 3
  assert a + b == 6
  sys.out.print_line("unreachable")
}
```

```output
panic: assertion failed: `a + b == 6`
  --> docs/reference/statements.md:83:10
   |
83 |   assert a + b == 6
   |          ^^^^^^^^^^
  = where a = 2, b = 3
```

## Expression statements

Any expression can stand as a statement. A `Result` dropped in statement position is warning
[W0101](errors.md#w0101): handle it with `?`, `match`, or bind it with `let _ =` to ignore it on purpose.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("one")?
  let _ = sys.out.print_line("two")
  sys.out.print_line("three")
}
```

```output
one
two
three
```

## Loops

`while cond { }` repeats while `cond` holds; it may carry `invariant` clauses (checked before every test of
the condition) and a `decreases` measure (non-negative and strictly smaller each time,
[contracts](contracts.md#loop-invariants-and-measures)). `for pattern in iter { }` walks a range, a list (its
elements) or a map (its `(key, value)` pairs, in key order); the list is the value when the loop starts, so
changing the variable inside does not change the iteration. `loop { }` repeats until `break`, and `break v`
gives the loop a value. `continue` starts the next iteration; `return v` leaves the function. `break` or
`continue` outside a loop, and `return` where there is no function to return from, are
[M0210](errors.md#m0210).

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  var n = 10
  var steps = 0
  while n != 1
    decreases n
  {
    n = if n % 2 == 0 { n / 2 } else { n - 1 }
    steps += 1
  }
  let ages = Map.from([("ada", 36), ("lin", 29)])
  var names: List[String] = []
  for (name, age) in ages {
    if age < 30 {
      continue
    }
    names.push(name)
  }
  var i = 0
  let found = loop {
    i += 1
    if i * i > 50 {
      break i
    }
  }
  sys.out.print_line("${steps} ${names} ${found}")
}
```

```output
4 ["ada"] 8
```

```mizan,error=M0210
fn main(sys: System) -> Unit {
  break
}
```
