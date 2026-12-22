# Macros

Mizan macros are ordinary Mizan functions that run at compile time. They take syntax and return
syntax. Every use is marked: `name!(...)`, `name! { ... }` or `@name(...)` before an item, so a
reader always knows where code is generated. `mizan expand <file|project>` prints the program
after expansion.

```mizan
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
`name! { ... }` at the top level or as `@name(...)` on an item) or `Type` (reserved: type-position
uses are not supported yet). Arguments are split at top-level commas; a last `Tokens` parameter
takes everything after the earlier arguments. `name! { ... }` passes the braces' content. Each
argument is parsed against its kind before the macro runs (M1104 otherwise).

A macro's own name space is the module it is declared in; built-in macros (`assert_eq!`,
`assert_ne!`, `@derive`) can be shadowed by a user macro of the same name.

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

A block DSL (tests/macros/04_routes_dsl.mz):

```mizan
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
  parameter, `let` or lambda typed `System`, `Out`, `Fs`, `FsRead` or `Args`, or a use of `sys`,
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

```mizan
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

## Built-in macros

- `assert_eq!(a, b)` and `assert_ne!(a, b)` expand to an `assert` over two hygienic locals; a
  failure shows the use (`assertion failed: `assert_eq!(add(1, b: 2), 4)``) and both values.
- `@derive(Eq, Show, Hash, Ord, Json)` on a non-generic record or enum, written as Mizan macros in
  `syntax.mz`. Each adds an inherent `impl`:

| Derive | Methods |
|---|---|
| `Eq` | `eq(self, other: T) -> Bool`, `ne` (structural) |
| `Show` | `show(self) -> String` (the same text as `"${x}"`) |
| `Hash` | `hash(self) -> Int`: FNV-1a of the shown value, stable across runs; equal values hash equal |
| `Ord` | `compare(self, other: T) -> Int` (-1, 0, 1), `lt`; fields in order (Int, the sized integers, Float64, String, Bool compared directly, other fields by their own `compare`); enums by variant order, then fields; `variant_index` for enums |
| `Json` | `to_json(self) -> String`, `T.from_json(s: String) -> Result[T, String]`, `T.from_json_value(j: JsonValue)` |

JSON: records are objects in field order, unit variants are strings (`"Dot"`), other variants are
one-field objects (`{"Rect":{"w":3,"h":4}}`). Supported field types are `Int`, the sized integers
(written as numbers, read with `T.try_from`, so an out-of-range number is an `Err`), `Bool`, `String`,
`List[T]`, `Option[T]` (`null`, and a missing key reads as `None`) and other derived types,
nested freely. A module that derives `Json` gets the run-time support from
`crates/mizan-macro/src/json.mz` (`JsonValue`, `json_parse` and helpers) added once. Parsing
accepts any JSON whitespace, keys in any order and the escapes `\" \\ \/ \n \t \r`, and reports
the first problem as `Err` (wrong type, missing field, unknown variant, trailing text).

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

## Tooling

- `mizan expand <file|project>` prints the expanded program through the formatter; the output is
  plain Mizan that checks and runs alone (the macro tests verify this for every program).
- `mizan fmt` keeps macro uses, attributes and quotes exactly as written (their tokens are the
  syntax tree) and formats everything around them; `macro fn` declarations are formatted like
  functions.
- The language server shows diagnostics of expanded code at the use site, with the note.

## Supported / not yet

| Area | Supported | Not yet |
|---|---|---|
| Declarations | `macro fn` with Expr, Type, Pattern, Block, Tokens, Record, Enum, Item parameters; Expr and Items results | `Type` results in type position; generic or contract-carrying macros; helper `fn`s of the user's own that use `quote` (only the macro library has them); exporting macros across modules of a project |
| Uses | `name!(...)` and `name! { ... }` in expressions, `name! { ... }` as items, `@name(args)` on items, stacked attributes, macros expanding to macro uses | macro uses in type and pattern position |
| Quote | `$x`, `${expr}`, `stringify($x)`, nesting | `$(...)*` repetition (use `sep_by` / `on_lines` over a list), splices inside string literals |
| Syntax API | tokens, `Decl` with fields, variants and structured types, a token cursor, expression splitting | a full syntax tree (`Expr` nodes to match on), parsing types or patterns from a cursor |
| Hygiene | renaming of let/var/for, parameter and match-arm binders; `unhygienic` | `scope { s => }` and `select` binders; protecting a quote's free names from a user's local of the same name |
| Execution | pure, deterministic, depth limit 128, use-site spans and notes | a step limit for macro bodies that never return |
| Derives | Eq, Show, Hash, Ord, Json on non-generic records and enums | generic types, `Map` and `Float64` in Json, custom field names |
| Tooling | `mizan expand`, `mizan fmt`, LSP diagnostics | LSP hover showing a use's expansion; go-to-definition for macros |
