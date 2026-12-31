# Macros

Mizan macros are ordinary Mizan functions that run at compile time. They take syntax and return
syntax. Every use is marked: `name!(...)`, `name! { ... }` or `@name(...)` before an item, so a
reader always knows where code is generated. `mizan expand <file|project>` prints the program
after expansion.

```mizan fragment
macro fn retry(times: Expr, body: Expr) -> Expr {
  quote {
    {
      var attempt = 1
      var result = $body
      while result.is_err() and attempt < $times {
        attempt += 1
        result = $body
      }
      result
    }
  }
}

let r = retry!(3, fetch(url))
```

## Declaring a macro

`macro fn name(p1: Kind, ...) -> Kind { body }`

| Parameter kind | The argument must be | Value in the body |
|---|---|---|
| `Expr` | an expression | `Code` |
| `Type` | a type | `Code` |
| `Pattern` | a pattern | `Code` |
| `Block` | a `{ ... }` block | `Code` |
| `Tokens` | anything (balanced brackets) | `Code` |
| `Record`, `Enum`, `Item` | the item under `@name` (first parameter only) | `Decl` |

The result kind is `Expr` (used as `name!(...)` in expression position), `Items` (used as
`name! { ... }` at the top level or as `@name(...)` on an item), `Type` (used as `name!(...)`
where a type is written) or `Pattern` (used as `name!(...)` where a pattern is written). A use
whose macro returns another kind than its position needs is M1104. Arguments are split at top-level commas; a last `Tokens` parameter
takes everything after the earlier arguments. `name! { ... }` passes the braces' content. Each
argument is parsed against its kind before the macro runs (M1104 otherwise).

A macro's own name space is the module it is declared in; built-in macros (`assert_eq!`,
`assert_ne!`, `@derive`) can be shadowed by a user macro of the same name. In a project,
`pub macro fn` exports a macro to other modules (see "Sharing macros across modules").

## `quote`, splices and `std.syntax`

`quote { ... }` (only inside a macro or the macro library) builds a `Code` value from the tokens
written. `$x` splices the `Code` in the variable `x`, `${expr}` splices the `Code` an expression
computes, and `stringify($x)` becomes a string literal with the source text of `x`.

`std.syntax` is in scope in every macro body (source: `crates/mizan-macro/src/syntax.mz`):

- Values: `Tok { kind, text, id, quoted }` (kind is `ident`, `kw`, `punct`, `int`, `float`, `str`,
  `nl`), `Code { toks }`, `Decl { kind, name, generic, fields, variants, code }`,
  `FieldInfo { name, ty: Code, tref: TypeRef }`, `VariantInfo { name, fields }`,
  `TypeRef { name, args }`.
- Building: `ident(name)`, `str_lit(s)`, `int_lit(n)`, `punct(p)`, `newline()`, `empty_code()`,
  `seq(parts)`, `sep_by(parts, sep: ",")`, `on_lines(parts)`, `stringify(c)`, `unhygienic(c)`.
- Inspecting: `code_len(c)`, `text_of(c)`, the fields above.
- Parsing tokens: `cursor(code)`, `at_end(c)`, `peek_text(c)`, `peek_kind(c)`,
  `take_tok(inout c)`, `expect_text(inout c, text: "=>")`, `skip_newlines(inout c)`,
  `parse_expr(inout c)` (the tokens of one expression: up to a top-level `,`, `=>`, end of line or
  closing bracket).
- Reporting: `return fail("message")` stops expansion with M1105 at the use site.

### Repetition

Inside `quote`, `$( ... )` followed by `*` or `+` repeats its body once per element of the
`List[Code]` values it splices. A single token between `)` and `*`/`+` is a separator written
between repetitions (`$( $xs ),*`, `$( $a * $b )++`, `$( $k => $v );*`, where `;` becomes a line
break). `*` allows zero repetitions, `+` needs at least one.

- Every `$name` in the body that holds a `List` is walked in lockstep: in each round `$name` is
  the current element. All such lists must have the same length (M1110).
- A `$name` that holds a single `Code` is repeated as it is in every round.
- At least one spliced variable must be a list (M1111 at run time when none is; M1102 when the
  body splices no `$name` at all).
- `$( ... )+` over empty lists is M1112.
- Repetitions nest: with `rows: List[List[Code]]`, `$( [$( $rows ),*] ),*` walks the rows, and
  inside, `$rows` is one row, walked by the inner repetition.
- `${expr}` inside a repetition sees the current elements of the repeated variables.
- `$(` not followed by `*`, `+` or a separator and one of them is M1102.

```mizan fragment
macro fn list_of(args: Tokens) -> Expr {
  var c = cursor(args)
  var xs: List[Code] = []
  while not at_end(c) {
    xs.push(parse_expr(inout c))
    let _ = expect_text(inout c, text: ",")
  }
  quote { [$( $xs ),*] }
}

let v = list_of!(1, 2, 3)   // [1, 2, 3]
```

A match-arm generator (tests/conformance/231_macro_match_arms.mz):

```mizan fragment
macro fn lookup(x: Expr, default: Expr, table: Tokens) -> Expr {
  // ... fill keys and vals from the table with a cursor ...
  quote {
    match $x {
      $( $keys => $vals );*
      _ => $default
    }
  }
}

lookup!(n, "many", 1 => "one", 2 => "two")
```

### Type and pattern macros

A macro returning `Type` stands for a type in signatures, fields, aliases, impl headers, `let`
annotations and inside other types; one returning `Pattern` stands for a pattern in `match` arms,
`let`, `for` and inside other patterns. The expansion must parse as one type or one pattern
(M1106 otherwise, with the tokens in a note).

```mizan
macro fn pair_of(t: Type) -> Type {
  quote { ($t, $t) }
}

macro fn ok_pair(a: Pattern, b: Pattern) -> Pattern {
  quote { Ok(($a, $b)) }
}

fn swap(p: pair_of!(Int)) -> pair_of!(Int) = (p.1, p.0)

fn describe(r: Result[pair_of!(Int), String]) -> String = match r {
  ok_pair!(0, y) => "starts at zero, then ${y}"
  ok_pair!(x, y) => "${x} and ${y}"
  Err(e) => e
}
```

Names the user passes into a pattern macro bind as written. A name the macro's own quote binds
is renamed like any other quote binder, so the arm cannot see it (tests/macros/33).

### Sharing macros across modules

In a project, `pub macro fn` exports a macro, and other modules import it by name with the usual
syntax, next to functions and types: `import dsl.{list_of, pair_of, total}`. Imports are resolved
before a module's macros are expanded, so an imported macro is used like a local one.

- The same works across packages: a dependency's `pub macro fn` is imported as
  `import foo.m.{name}` (tests/packages/16_macro_dep).
- Importing a macro that is not `pub` is M0110; using a macro that was not imported is M1101.
- A local `macro fn` with the same name as an imported one is M1102.
- Import cycles are M0111, whether the modules share macros, functions or both.
- Imported macro names are dropped from the `import` that `mizan expand` prints, since the
  expanded program no longer uses them.
- Free names in an exported macro's expansion (functions, types, other macros) resolve where the
  macro is used, not where it is declared. If `pub macro fn outer` expands to `helper(...)` or
  `inner!(...)`, the importing module must import `helper` or `inner` too, so they must be `pub`.

A block DSL (tests/macros/04_routes_dsl.mz):

```mizan fragment
macro fn routes(body: Tokens) -> Expr {
  var c = cursor(body)
  var rows: List[Code] = []
  skip_newlines(inout c)
  while not at_end(c) {
    let m = str_lit(peek_text(c))
    let _ = take_tok(inout c)
    let p = take_tok(inout c)
    if not expect_text(inout c, text: "=>") { return fail("expected `=>` after the path") }
    let h = stringify(parse_expr(inout c))
    rows.push(quote { Route(method: $m, path: $p, handler: $h) })
    skip_newlines(inout c)
  }
  let all = sep_by(rows, sep: ",")
  quote { [$all] }
}

let table = routes! {
  GET "/users" => list_users
  POST "/users" => create_user
}
```

## Execution

After a module is parsed, its macros are collected and type-checked as pure functions over
`std.syntax` values, together with the macro library; type errors in a macro body are ordinary
diagnostics. Then every use is expanded, outermost first: the macro runs in the reference
interpreter, the tokens it returns are parsed as an expression or as items, and uses inside the
result are expanded in turn. Name resolution and type checking run afterwards on the expanded
program, exactly as on hand-written code.

- **Pure.** A macro's parameters are syntax kinds only, so no capability can reach it; a
  parameter, `let` or lambda typed `System`, `Out`, `In`, `Fs`, `FsRead` or `Args`, or a use of `sys`,
  is M1103. Macros print nothing, read nothing and see no clock.
- **Deterministic.** The interpreter is deterministic and gensym numbers count up per module in
  source order, so the same program always expands to the same code.
- **Bounded.** Expansions nest at most 128 levels (M1107), which stops a macro that expands to
  itself. A macro body that loops forever is not stopped (no fuel limit yet).
- **Located.** Tokens a macro writes carry the span of the use; tokens passed in keep their own
  spans. A diagnostic or panic inside an expansion points at the use site, and diagnostics get the
  note ``in expansion of `name!` `` (or `` `@derive` ``).

## Hygiene

Names a `quote` binds are renamed to `name__N`, with a fresh `N` for each expansion: `let`, `var`
and `for` patterns, function and lambda parameters, and match-arm patterns. Uses of those names
written in the same quote are renamed with them; names passed in by the user are never renamed.
So a macro's `tmp` can neither capture the user's `tmp` passed as an argument nor shadow it
(tests/macros/05 and 06), and a user's argument cannot see a macro's local (tests/macros/08).
Free names a quote refers to (functions, types, fields, labels) are left alone.

`unhygienic(code)` opts names out, for anaphoric macros:

```mizan fragment
macro fn if_some(opt: Expr, then: Expr) -> Expr {
  let it = unhygienic(ident("it"))
  quote {
    match $opt {
      Some($it) => $then
      None => 0
    }
  }
}

if_some!(lookup(k), it * 2)
```

Names ending in `__` and digits are reserved for hygiene; passing one to a macro is M1104.

## Embedding files

`embed_text!("path")` is the text of a file of the project as a `String`, and
`embed_bytes!("path")` its contents as `Bytes`. The file is read when the program is checked or
built, so the program needs no file when it runs.

```mizan fragment
const PAGE: String = embed_text!("assets/index.html")

fn icon() -> Bytes = embed_bytes!("assets/icon.png")
```

- The path is relative to the package's directory (the one with `mizan.toml`), for a single file
  outside a project to the file's own directory. It is written with `/`.
- Only files inside that directory can be named: no absolute paths, no `..`, nothing hidden (a
  name starting with `.`, such as `.env`), and a symbolic link must stay inside too.
- The path is a string literal written in the file that uses it; a macro cannot make it.
- A file has at most 16 MiB. `embed_text!` wants UTF-8 and turns CRLF into LF;
  `embed_bytes!` takes the bytes as they are.
- The bytes are part of the built program and are not copied when it is evaluated again; a program
  that changes its value changes a copy of its own.
- Embedded files are part of the package: they are in its content hash, in `mizan pkg vendor`
  and in the published archive, and `mizan run --watch` sees them change.

## Built-in macros

- `assert_eq!(a, b)` and `assert_ne!(a, b)` expand to an `assert` over two hygienic locals; a
  failure shows the use (`assertion failed: `assert_eq!(add(1, b: 2), 4)``) and both values.
- `@derive(Eq, Show, Hash, Ord, Json, Binary)` on a record or enum (`Binary` is the compact form of
  [`std.binary`](stdlib.md#stdbinary-mizan-all-backends)), written as Mizan macros in
  `syntax.mz`. Each adds an `impl`:

| Derive | Methods |
|---|---|
| `Eq` | `eq(self, other: T) -> Bool`, `ne` (structural) |
| `Show` | `show(self) -> String` (the same text as `"${x}"`) |
| `Hash` | `impl Hash for T {}`: `hash(self) -> Int`, FNV-1a of the shown value, stable across runs; equal values hash equal |
| `Ord` | `impl Ord for T {}`: `<`, `compare`, `sort`, `Map` keys and the rest of [comparing values](stdlib.md#comparing-values), by fields in order, enums by variant order, then fields; also `variant_index` for enums |
| `Json` | `impl JsonData for T` ([std.json](stdlib.md)): `x.to_json() -> String`, `T.from_json(s: String) -> Result[T, String]`, `x.to_json_value() -> Json`, `T.from_json_value(j: Json)` |

A type parameter gets the derived trait as a bound, next to its own: `@derive(Json)` on
`record Page[T]` writes `impl[T: JsonData] JsonData for Page[T]`. `Show` needs none.

JSON: records are objects in field order, unit variants are strings (`"Dot"`), other variants are
one-field objects (`{"Rect":{"w":3,"h":4}}`). A field can have any type that implements `JsonData`:

| Type | JSON |
|---|---|
| `Int`, sized integers | number; one out of range is an `Err`. A `UInt64` above the largest `Int` is a string |
| `Float64` | number; NaN and the infinities are written as `null`, which is not read back |
| `Bool`, `String`, `Path` | `true`, string |
| `List[T]`, `NonEmpty[T]`, `Bytes` | list; of numbers for `Bytes` |
| `Map[String, V]` | object, keys in the order of the map |
| `Option[T]` | `null` for `None`; a missing key reads as `None` |
| `Secret[T]` | written as `"***"`, which is not read back |
| `Json` | itself |
| a type with `@derive(Json)` | as derived |

`@derive(Json)` also goes on `type Percent = Int range 0..=100` (the value is checked when it is read)
and on `type Meters = distinct Float64`. For any other type write `impl JsonData for T`, with
`to_json_value` and `from_json_value`.

A missing key takes the default value of the field, if it has one. `Json(...)` gives fields and
variants other names in JSON:

```mizan
@derive(Json(user_id: "userId"))
record Page[T] {
  user_id: Int
  items: List[T]
  size: Int = 20
}
```

`Page.from_json(text)` reports the first problem and where it is: ``Err("`items[2]`: expected an
integer")``, ``Err("missing field `userId`")``. Unknown keys are ignored. The macro adds
`import std.json.{Json as DeriveJson, JsonData as DeriveJsonData}` to the module, so the module can have
its own `Json`.

Two built-in string methods support derives and are usable anywhere: `s.chars()` (a list of
one-character strings) and `s.hash()`.

## Diagnostics

| Code | Meaning |
|---|---|
| M1101 | unknown macro |
| M1102 | bad macro declaration: parameter or result kind, contracts, type parameters, duplicate, malformed splice |
| M1103 | impure macro: it uses a capability |
| M1104 | a use does not fit: argument count or kind, attribute vs call, reserved name |
| M1105 | the macro reported `fail(...)` or panicked |
| M1106 | the expansion does not parse as what the use needs (the note shows the tokens) |
| M1107 | expansion nested more than 128 levels |
| M1108 | macro syntax reached the checker unexpanded (a tool without the expander) |
| M1109 | internal error in the macro library |
| M1110 | a repetition walks lists of different lengths |
| M1111 | a repetition has nothing to repeat: no spliced variable is a list |
| M1112 | `$( ... )+` over empty lists |
| M1113 | `embed_text!` or `embed_bytes!` cannot take the file |

Project errors for shared macros use the existing project codes: M0110 (private macro
imported), M0111 (import cycle).

## Tooling

- `mizan expand <file|project>` prints the expanded program through the formatter; the output is
  plain Mizan that checks and runs alone (the macro tests verify this for every program).
- `mizan fmt` keeps macro uses, attributes and quotes exactly as written (their tokens are the
  syntax tree) and formats everything around them; `macro fn` declarations are formatted like
  functions.
- The language server shows diagnostics of expanded code at the use site, with the note.
  Hover on a macro use's name shows its expansion (expression, items, type or pattern), and
  go-to-definition on it jumps to the `macro fn`, also across modules of a project.

## Supported / not yet

| Area | Supported | Not yet |
|---|---|---|
| Declarations | `macro fn` with Expr, Type, Pattern, Block, Tokens, Record, Enum, Item parameters; Expr, Items, Type and Pattern results; `pub macro fn` exported to other modules of a project | generic or contract-carrying macros; helper `fn`s of the user's own that use `quote` (only the macro library has them) |
| Uses | `name!(...)` and `name! { ... }` in expressions, `name! { ... }` as items, `@name(args)` on items, `name!(...)` in type and pattern position, stacked attributes, macros expanding to macro uses | qualified uses (`dsl.name!()`); definition-site resolution of an exported macro's free names |
| Quote | `$x`, `${expr}`, `stringify($x)`, nesting, repetition `$(...)*`, `$(...)+` with an optional one-token separator, nested, in lockstep | `$(...)?`; separators longer than one token; splices inside string literals |
| Syntax API | tokens, `Decl` with fields, variants and structured types, a token cursor, expression splitting | a full syntax tree (`Expr` nodes to match on), parsing types or patterns from a cursor |
| Hygiene | renaming of let/var/for, parameter and match-arm binders; `unhygienic` | `scope { s => }` and `select` binders; protecting a quote's free names from a user's local of the same name |
| Execution | pure, deterministic, depth limit 128, use-site spans and notes | a step limit for macro bodies that never return |
| Derives | Eq, Show, Hash, Ord, Json on non-generic records and enums | generic types, `Map` and `Float64` in Json, custom field names |
| Tooling | `mizan expand`, `mizan fmt`, LSP diagnostics, hover with the expansion, go-to-definition for macro uses | completion of macro names; semantic tokens inside quotes |
