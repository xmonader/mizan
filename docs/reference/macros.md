# Macros

Macros are Mizan functions that run at compile time: they take syntax and return syntax. Every use is
marked, so a reader always knows where code is generated, and `mizan expand` prints the program after
expansion. The full description, including `std.syntax`, hygiene and sharing macros between packages, is in
[macros](../macros.md).

## Using macros

| Form | Position |
| --- | --- |
| `name!(args)` | an expression, a type or a pattern, by the macro's result kind |
| `name! { ... }` | items at the top level |
| `@name(args)` before an item | an attribute: the macro receives the item |

Built in: `assert_eq!(a, b)`, `assert_ne!(a, b)` and `@derive(Eq, Show, Hash, Ord, Json)`. An unknown macro
is [M1101](errors.md#m1101); a use that does not fit the declaration (argument count or kind, attribute
versus call) is [M1104](errors.md#m1104); an expansion that does not parse as what the position needs is
[M1106](errors.md#m1106); expansion nested more than 128 levels is [M1107](errors.md#m1107). M1108 and M1109
are internal errors ([M1108](errors.md#m1108), [M1109](errors.md#m1109)).

```mizan
@derive(Eq, Ord, Json)
record Version {
  major: Int
  minor: Int
}

fn main(sys: System) -> Result[Unit, IoError] {
  let a = Version(major: 0, minor: 7)
  let b = Version(major: 0, minor: 6)
  assert_eq!(a.compare(b), 1)
  sys.out.print_line("${a.lt(b)} ${a.to_json()}")
}
```

```output
false {"major":0,"minor":7}
```

```mizan,error=M1101
fn main(sys: System) -> Unit {
  let x = nothing_here!(1)
}
```

## Declaring macros

`macro fn name(p: Kind, ...) -> Kind { body }`. Parameter kinds are `Expr`, `Type`, `Pattern`, `Block`,
`Tokens`, and for an attribute's first parameter `Record`, `Enum` or `Item`; result kinds are `Expr`, `Items`,
`Type` and `Pattern`. A bad declaration is [M1102](errors.md#m1102). A macro is pure: it may not take or use a
capability ([M1103](errors.md#m1103)), so builds do not depend on the outside world. `return fail("message")`
stops expansion with [M1105](errors.md#m1105) at the use site, and so does a panic in the macro. Macros are
hygienic: names a macro introduces do not capture or shadow the user's.

```mizan
macro fn twice(e: Expr) -> Expr {
  quote { ($e) + ($e) }
}

fn main(sys: System) -> Result[Unit, IoError] {
  let x = 21
  sys.out.print_line("${twice!(x)}")
}
```

```output
42
```

```mizan,error=M1103
macro fn noisy(out: Out, e: Expr) -> Expr {
  quote { $e }
}

fn main(sys: System) -> Unit {}
```

## Quote and repetition

`quote { ... }` builds code from the tokens written; `$x` splices a `Code` value, `${expr}` the `Code` an
expression computes. `$( ... ),*` repeats its body once per element of the `List[Code]` values it splices
(`+` needs at least one); lists walked together must have the same length ([M1110](errors.md#m1110)), and a
repetition with no list in it is [M1111](errors.md#m1111).

```mizan
macro fn squares(items: Tokens) -> Expr {
  var c = cursor(items)
  var xs: List[Code] = []
  while not at_end(c) {
    xs.push(parse_expr(inout c))
    let _ = expect_text(inout c, text: ",")
  }
  quote { [$( $xs * $xs ),*] }
}

fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("${squares!(1, 2, 3)}")
}
```

```output
[1, 4, 9]
```
