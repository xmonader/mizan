# v0.5 and v0.6 `types` branches: what was added

## Type system

- **Trait default methods.** A trait method with a body is a default. An `impl` that leaves the
  method out gets a copy of the body, checked and run with `Self` as the impl's type; an impl may
  still define it. Generic code with a bound (`fn f[T: Describe](x: T)`) calls defaults like any
  other trait method. Implemented as a desugaring pass (`mizan-check/src/desugar.rs`) that runs
  after macro expansion, so the checker, interpreter, C backend and verifier all see plain impls.
  Test: `tests/conformance/150_trait_defaults.mz`.
- **Top-level constants.** `const NAME: Type = expr` (also `pub const`). Names are
  `SCREAMING_CASE`. A constant can have any type that is plain data or a function (not a capability, a
  channel, an actor or a resource, M0131) and can be used wherever a value can. A constant takes no
  capabilities, so it is pure. Its initializer may not loop, start tasks, or return early (M0131; a
  function it calls or holds may), and constants may not refer to themselves directly or through others
  (M0130). A constant that holds a function is called as `NAME(x)`.
  - It is evaluated once, at its first use, in `mizan run` and in native programs, and every use then
    shares the value: a constant table costs nothing in a loop. Copies are values, so changing one does
    not change the constant. An initializer that panics does so again at every use.
  - With the parallel schedule two tasks can both evaluate a constant at the same moment; one of the two
    equal values is kept. Each `par_map` worker of `mizan run` evaluates the constants it uses.
  - Inside the compiler a constant is the nullary function `fn NAME() -> Type = expr`, and every bare use
    of `NAME` becomes `NAME()`; `mizan fmt` prints such a function back as `const`. A parameter or
    an actor field with the name of a constant hides it.
  Tests: `151_consts.mz`, `152_const_cycle.mz`, `292_const_types.mz` to `297_parallel_const.mz`.
- **Calling a function stored in a field.** `r.f(x)` calls the function in field `f` of record `r`; `(r.f)(x)`
  is the same. Methods come first, and a record with a field declared as a function type cannot have a
  method of that name (M0104), so there is never a choice to make. A generic field (`get: T`) that
  happens to hold a function can be called too. Arguments are positional, and contracts cannot call
  function values (M0501). Tests: `290_field_call.mz`, `291_field_call_errors.mz`.
- **Values must be used (M0211).** A statement that computes a value and does nothing with it is an
  error: `xs.sorted()` returns a new list, `h.finish()` a digest, and dropping either does nothing at
  all. `let _ = ...` drops a value on purpose. The rule has two parts:
  1. A statement's value must be `Unit` (or never come back, as `return` does).
  2. A call that changes something in place may drop what it returns, because it has done its work: the
     mutating built-ins (`xs.pop()`, `s.insert(x)`, `m.remove(k)`), `inout self` methods, and any call
     with an `inout` argument.
     A `Result` is the exception to this exception: an error is never dropped silently.

  The last expression of a block whose value is not wanted (the body of a loop or of a function that
  returns `Unit`, a branch of a statement `if` or `match`) is a statement too, so the branches need not agree on a
  type: `if full { xs.pop() } else { xs.push(1) }`. A `Task[Unit]` may be
  dropped, since its scope waits for it and reports its failure. The REPL prints values instead.
  Printing returns `Unit`, see [stdlib.md](stdlib.md#output).
  Tests: `153_must_use.mz`, `287_must_use_errors.mz`, `288_must_use.mz`.

## Native backend

- Set (`Set.empty`, `Set.from`, `insert`, `remove`, `contains`, `len`, `is_empty`, `to_list`,
  `union`, `intersection`, `difference`, `is_subset`), `Map.from`, `get_or`, `merged`, `merge`, `update`, and
  list `insert`, `remove`, `to_set` now compile natively (C runtime `std.c`; a set is a sorted map
  whose values are `Unit`, as in the interpreter). `tests/stdlib/22`-`25` match the interpreter.
- Native differential at the time: 104 programs compiled and matched the interpreter, 0 mismatches
  (current numbers are in docs/native.md).

## Language server

- `textDocument/signatureHelp` (triggers `(` and `,`): the callee's signature with the parameter
  being written active; functions, methods, handlers, record and variant constructors.
- `workspace/symbol`: case-insensitive substring search over the symbols of open documents.
- `textDocument/semanticTokens/full`: functions, methods, records, enums, variants, fields, type
  aliases, traits, actors, locals and parameters, with the `declaration` modifier on definitions.
- Test: `crates/mizan-lsp/tests/features.rs::signature_help_workspace_symbols_semantic_tokens`.

## REPL

- Each accepted statement runs once. The interpreter resumes `main` after the statements that
  already ran (`Interp::run_main_from(skip, env)`), with the bindings they left, so output and other
  side effects are not repeated. Types are still re-checked over the whole session. A statement that
  fails to check or panics is discarded and the bindings stay as they were. Each checked program is
  leaked so that values (closures included) can outlive it; memory grows with the session.
- Diagnostics and panics point at the lines of the input (`--> <input>:2:3`), not at the generated
  program; spans outside the input show as `<session>`.
- On a Linux terminal: a built-in line editor (termios raw mode declared with `extern "C"`), with
  arrows, Home/End, Ctrl-A/E/B/F/P/N, Delete/Backspace, Ctrl-C to drop the input, Ctrl-D to leave,
  history in `~/.mizan_history`, and Tab completion of keywords, builtins and session names. Piped
  input is read as before.

## v0.6 additions

- **Associated types.** A trait declares `type Item`; each impl binds it with `type Item = Int`.
  Signatures use `Self.Item` (in traits and impls) and `T.Item` (in generic functions). A bound can
  fix one: `fn total[T: Source[Item = Int]](s: T)`, checked at each call (M0710). Inside generic code
  an unconstrained `T.Item` is opaque (no methods). A generic call returning `T.Item` gets the
  impl's type once `T` is known. Missing or unknown bindings: M0708; unknown projection: M0709.
  Tests: `160_assoc_types.mz`, `161_assoc_type_errors.mz`.
- **Generic impls.** `impl[T: Show] Show for List[T]`, also for `Map`, `Option`, `Result` and
  generic records (`impl[A: Show, B: Show] Show for Pair[A, B]`). The impl's bounds are checked
  where the impl is used, in method calls and in `T: Show` bounds. Coherence: impls are chosen by
  the outer type constructor, so a second impl of the same trait for the same constructor is an
  overlap (M0706); an impl in user code of a std trait (or inherent methods) for a std or builtin
  type is an orphan (M0707). Both backends bind the impl's parameters from the receiver type when
  they instantiate a method. Tests: `162_generic_impls.mz`, `163_impl_coherence.mz`.
- **`From` in `?`.** `impl From[E1] for E2 { fn from(e: E1) -> E2 }` lets `?` on a `Result[_, E1]`
  return `Err(E2.from(e))` from a function returning `Result[_, E2]` (several `From` impls per
  target are fine). Shape errors: M0711. Interpreter and C backend; the verifier rejects such `?`
  in `@proved` code as unsupported. Test: `164_from_in_try.mz`.
- **Explicit type arguments.** `f[Int](x)`, `f[List[String]]()`, `size[String, Int](m)`. Parsed as
  type arguments when the bracket holds CamelCase type names and is followed by `(`; otherwise it
  is an index. Wrong count or use on a non-generic function: M0108. Tests: `165`, `166`.
- **Parameters nothing infers.** An associated-type bound (`T: Transaction[Db = D]`) infers `D`
  from the `Db` of the type found for `T`. A parameter that stays unknown and has a bound is M0109;
  without a bound it has no way to matter and is `Unit`. Tests: `340`, `341`.
- **Sized integers** (superseded after v0.7: they are now machine types, see
  [integers.md](integers.md)). `Int8`, `Int16`, `Int32`, `Int64`, `UInt8`, `UInt16`, `UInt32`, `UInt64` were
  prelude range refinements of `Int`. Literals are range-checked (M0301); arithmetic runs in
  checked 64-bit `Int`, and the result narrows back only through `T.try_from(x) -> Result[T,
  String]` (a run-time range check) or a proof in `@proved` code (M0302 otherwise). `T.from(x)`
  widens and is accepted only when the argument's range fits (M0302 when it may not). Both
  backends. Limits: `UInt64` covers 0..2^63-1 and `Int64` stops at -2^63+1 (`Int` is 64-bit
  signed). Tests: `167_sized_ints.mz`, `168_sized_int_errors.mz`.
- **LSP code actions** (`textDocument/codeAction`, kind `quickfix`), computed from the current
  diagnostics in the requested range: import a missing name from the std module or project module
  that exports it (M0101/M0102, inserted after the last `import` or the `module` line); add the arms
  a match is missing, each as `Pat => panic("unhandled: Pat")` (M0401); name an argument the
  named-argument rule wants named (M0201); add every argument a call is missing, named, with a
  `panic("todo: ...")` placeholder (M0202). Tests:
  `crates/mizan-lsp/tests/features.rs::code_actions_import_match_arms_named_arguments`,
  `code_action_adds_missing_named_arguments`.

## Not done (still open)

`dyn Trait` values and affine `resource record` types, listed here as open at v0.6, were added in
v0.7: see [dyn.md](dyn.md) and [resources.md](resources.md).

- Saturating `+|` `-|` `*|`, sized integers as distinct machine types with their own overflow traps,
  and full `UInt64` were open at v0.6 and are done after v0.7: see [integers.md](integers.md).
- Generic `From` impls, `From` in `?` inside `@proved` code; specialization (an impl for `List[Int]`
  beside `List[T]` is rejected as overlap); orphan rule per package rather than std vs program.
- Compile-time evaluation of constants (they are evaluated at their first use).
- REPL: completion of record fields and methods after `.`; values that hold closures may misbehave
  after a later `import` shifts node ids.
