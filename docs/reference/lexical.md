# Lexical structure

A Mizan source file is UTF-8 text. This chapter covers how it is split into tokens: comments, newlines,
identifiers, keywords, literals and operators. Codes in brackets link to [the list of diagnostics](errors.md).

## Comments

A comment starts with `//` and runs to the end of the line. There are no block comments.

- `///` lines directly above an item, field, variant, method or handler are its **doc comment** (Markdown).
  `//!` lines at the top of a file document the module. `mizan doc` renders them and `mizan test --doc` runs
  the examples in them ([tooling](../tooling.md#api-documentation-mizan-doc)).
- Where an item has no `///` lines, a run of plain `//` lines directly above it serves as its documentation,
  as in Go.

```mizan
//! A module doc comment.
module main

/// The answer, as a doc comment.
fn answer() -> Int = 42 // a trailing comment

fn main(sys: System) -> Result[Unit, IoError] {
  // an ordinary comment
  sys.out.print_line("${answer()}")
}
```

```output
42
```

## Newlines and statements

Statements end at a newline. A newline does not end a statement when the line ends with a token that needs
more: a binary operator (`+`, `==`, `and`, `|>`, ...), `,`, `(`, `[`, `{`, `=`, `=>`, `->` or `.`. A newline is
also skipped when the next non-blank line starts with `|>` or with `.` (a method chain). `;` is the same as a
newline, so two statements can share a line.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let total = 1 +
    2 +
    3
  let words = "b a c"
    .split(" ")
    .sort()
  let a = 1; let b = 2
  sys.out.print_line("${total} ${words} ${a + b}")
}
```

```output
6 ["a", "b", "c"] 3
```

## Tokens

Identifiers start with a letter or `_` and continue with letters, digits and `_`. By convention types, traits,
variants and actors are `UpperCamelCase`, functions and bindings `snake_case`, constants `SCREAMING_CASE`
(enforced for `const`). In a pattern, an uppercase name is a variant and a lowercase one a new binding.

Keywords:

```text
module import pub fn let var if else match while for in loop break continue return
record enum type trait impl law requires ensures invariant decreases test actor on
scope with and or not true false inout assert forall exists distinct range where select
```

Contextual words, keywords only where they are expected: `after`, `closed`, `from` (in `select`), `ghost`,
`lemma`, `macro`, `quote`, `resource`, `sink`, `drop`, `channel`, `as`, `dyn`, `const`, `foreign`, `bench`
and `snapshot` (before a test name). A character that cannot start a token is an error
([M0001](errors.md#m0001)); `!` on its own is one of them, since negation is written `not`. Anything that does
not parse is a syntax error ([M0010](errors.md#m0010)).

```mizan,error=M0001
fn main(sys: System) -> Unit {
  let ok = !true
}
```

## Numbers

Integer literals are decimal (`255`), hexadecimal (`0xFF`), binary (`0b1010`) or octal (`0o17`); `_` may
separate digits (`1_000_000`). A literal must fit in 64 bits ([M0003](errors.md#m0003)); its type is `Int` unless the context
asks for a sized integer (`let b: UInt8 = 255`). A float literal has a `.` with digits on both sides and an
optional exponent: `1.5`, `2.0e-3`. There is no implicit conversion between `Int` and `Float64`.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let mask = 0xFF
  let bits = 0b1010
  let perms = 0o755
  let million = 1_000_000
  let small: UInt8 = 200
  sys.out.print_line("${mask} ${bits} ${perms} ${million} ${small} ${2.5e2}")
}
```

```output
255 10 493 1000000 200 250.0
```

```mizan,error=M0003
fn main(sys: System) -> Unit {
  let n = 99999999999999999999
}
```

## Strings

String literals are in double quotes and may not span lines. Escapes are `\n`, `\t`, `\r`, `\0`, `\\`, `\"`
and `\$`; any other escape is an error, and so is a string or `${` without its end ([M0002](errors.md#m0002)).
`${expr}` interpolates any expression; strings inside it are shown as they are, other values as `mizan run`
prints them.

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let name = "Mizan"
  let xs = [1, 2]
  sys.out.print_line("hello, ${name}! ${xs.len()} items: ${xs}\tcost: \$5")
}
```

```output
hello, Mizan! 2 items: [1, 2]	cost: $5
```

```mizan,error=M0002
fn main(sys: System) -> Unit {
  let s = "bad \q escape"
}
```

## Operators and punctuation

| Tokens | Meaning |
| --- | --- |
| `+ - * / %` | checked arithmetic ([expressions](expressions.md#operators)) |
| `+% -% *%` | wrapping arithmetic |
| `+\| -\| *\|` | saturating arithmetic (sized integers) |
| `== != < <= > >=` | comparison (not chainable) |
| `and or not` | boolean logic, short-circuiting |
| `..= ..<` | ranges |
| `\|>` | pipeline |
| `?` | error propagation |
| `= += -= *=` | assignment |
| `-> =>` | result types; arms and lambdas |
| `@` | annotations (`@total`, `@proved`, `@derive`, `@trusted`) |
| `!` after a name | a macro use (`name!(...)`) |
