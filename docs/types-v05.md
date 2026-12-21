# v0.5 `types` branch: what was added

## Type system

- **Trait default methods.** A trait method with a body is a default. An `impl` that leaves the
  method out gets a copy of the body, checked and run with `Self` as the impl's type; an impl may
  still define it. Generic code with a bound (`fn f[T: Describe](x: T)`) calls defaults like any
  other trait method. Implemented as a desugaring pass (`mizan-check/src/desugar.rs`) that runs
  after macro expansion, so the checker, interpreter, C backend and verifier all see plain impls.
  Test: `tests/conformance/150_trait_defaults.mz`.
- **Top-level constants.** `const NAME: Type = expr` (also `pub const`). Names are
  `SCREAMING_CASE`. A constant is the nullary function `fn NAME() -> Type = expr`, and every bare
  use of `NAME` becomes `NAME()`; `mizan fmt` prints such a function back as `const`. A constant
  takes no capabilities, so it is pure. Its initializer may not loop, start tasks, or return early
  (M0131), and constants may not refer to themselves directly or through others (M0130).
  Tests: `151_consts.mz`, `152_const_cycle.mz`.
- **Must-use for `Result` (W0101).** A `Result` computed in statement position and dropped is a
  warning: `this Result[...] is dropped; handle it with ? or match, or write let _ = ...`. Writes
  through `Out` (`sys.out.print_line(...)`) are exempt. Warnings do not fail a check: they are in
  `CheckOutput::warnings`, printed by `mizan check`/`run`/`test`/`prove` as `warning[W0101]` (JSON
  severity `"warning"`), and `Diagnostic::is_warning` tells them apart (`W` codes). The native
  differential test ignores them, since an executable reports nothing at run time.
  Test: `153_must_use.mz`.

## Native backend

- Set (`Set.empty`, `Set.from`, `insert`, `remove`, `contains`, `len`, `is_empty`, `to_list`,
  `union`, `intersection`, `difference`, `is_subset`), `Map.from`, `get_or`, `merge`, `update`, and
  list `insert`, `remove`, `to_set` now compile natively (C runtime `std.c`; a set is a sorted map
  whose values are `Unit`, as in the interpreter). `tests/stdlib/22`-`25` match the interpreter.
- Native differential: 104 programs compile and match the interpreter, 0 mismatches.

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

## Not done (still open)

- Associated types (`type Item`, `Self.Item`), generic impls (`impl[T: Show] Show for List[T]`)
  with coherence/overlap checks, `dyn Trait` values and C vtables, `From` conversions in `?`.
- Affine `resource record` types with `drop {}`, explicit type arguments `f[Int](x)`,
  compile-time evaluation of constants (they are pure and evaluated on use), `Int8`..`UInt64` with
  `from`/`try_from`, saturating `+|`.
- LSP code actions (missing import, missing match arms, naming an argument).
- REPL: completion of record fields and methods after `.`; values that hold closures may misbehave
  after a later `import` shifts node ids.
