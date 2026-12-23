# Mizan Core: a mechanized type-safety proof in Lean 4

This directory holds a Lean 4 proof that **well-typed Mizan Core programs don't get stuck**: at
every point of a run they are a value, they have trapped with a defined runtime error, or they can
take another step. Every theorem is checked by Lean's kernel. There is no `sorry`, no `admit` and
no custom axiom; the theorems use only Lean's standard axioms (`propext`, `Quot.sound`, and
`Classical.choice` for one case split in progress).

The proof is about the **core calculus**, defined here in Lean. It is not a proof about the Rust
implementation: nothing here shows that `crates/mizan-check` implements the typing rules below, that
`crates/mizan-eval` or the native backends implement the semantics below, or that surface Mizan is
correctly desugared into Core. What connects the two is an executable checker and evaluator proved
correct in Lean and a differential test against the Rust checker and interpreter; see "The link to
the Rust implementation" and "What is not covered".

## Build and check

Lean 4.26.0, core library only (no Mathlib, no dependencies, nothing downloaded):

```
export PATH=/path/to/lean-4.26.0-linux/bin:$PATH
cd proof
lake build        # about 50 s from a clean state
lake build mizan-core-ref   # the reference checker and evaluator as a program
./check.sh        # both builds + no sorry/admit/axiom + only standard axioms
```

`check.sh` builds the library, fails if `sorry`, `admit` or `axiom` appears in the sources, and
runs `AxiomCheck.lean`, which prints the axioms of the main theorems and must show only the
standard ones. `cargo test -p mizan-cli --test lean_proof` runs `check.sh` when `lake` is on PATH
and skips (passes with a note) otherwise. `SKIP_IF_NO_LEAN=1 ./check.sh` does the same from a shell.

The Lean release ships its own `clang`. When running the whole `cargo test`, put Lean's `bin` at the
*end* of `PATH` (`export PATH=$PATH:/path/to/lean-4.26.0-linux/bin`) so the C and LLVM backends
keep using the system compiler and its headers.

## The calculus

| Mizan | Core (`MizanCore/Syntax.lean`) |
| --- | --- |
| `Int` (64-bit signed) | `Ty.int`, defined as the range type `Int[-2^63 .. 2^63-1]` |
| `type Percent = Int range 0..=100`, `Int8`, `UInt16`, ... | `Ty.range lo hi` |
| `Bool`, `Unit` | `Ty.bool`, `Ty.unit` |
| free widening of a refinement to its base | subtyping `Sub`: range inclusion, lifted through function types |
| literal checked at compile time (`let p: Percent = 42`) | `lit n` has the singleton type `Int[n..n]`, hence every range that contains `n` |
| `+ - * / %` with overflow and division-by-zero panics | `arith op lo hi e1 e2`: computed at `Int[lo..hi]`, traps outside `[lo, hi]` or on `/ 0`, `% 0` |
| `< <= > >= == !=` on integers | `cmp op e1 e2` |
| `if`, `let`, `;` | `ite`, `letIn`, `seq` |
| `fn` (top level, recursive) and lambdas | `fn dom cod pre post body`; `var 1` in the body is the function itself |
| `requires` / `ensures` (Checked level: run-time checks) | `pre` / `post` of `fn`; a call steps to `callBody`: check `pre`, run, check `post` on `result`; a failure traps |
| record, `p.x`, `p with { x: e }` | `record es`, `proj i e`, `upd i e1 e2` (fields by position) |
| enum, constructor, exhaustive `match` | `variant Ts`, `inj Ts i e`, `case e arms` with exactly one arm per case |
| narrowing by a run-time check ("refinement violated") | `narrow lo hi e`: traps when out of range |
| `Percent.check(x)` returning `Ok`/`Err` | `tryNarrow lo hi e`, of type `variant [Int[lo..hi], Unit]` |
| `var x = e`, `x`, `x = e`, `while` | `declVar`, `mvar`, `massign`, `while_` |
| panic (ends the task, cannot be caught) | `trap`; it propagates through every evaluation frame |
| closures capture by value (M0207) | function bodies are typed with no mutable variables in scope |
| contracts are pure | `pre`/`post` are typed with no mutable variables and no store |

Binding uses de Bruijn indices, with separate index spaces for immutable variables (`var`) and
mutable variables (`mvar`). At run time `declVar` allocates a store slot and replaces the mutable
variable by its location (`loc`, `lassign`), so running programs never mention `mvar`.

The semantics (`MizanCore/Semantics.lean`) is small-step, call-by-value, left to right:
`Step σ e σ' e'` is a head reduction (`Head`) inside evaluation frames (`Frame`), or a `trap`
leaving a frame. The store `σ` is a list of values, one per `var` allocated so far.

## What is proved

All names are in namespace `MizanCore`. `Θ` is a store typing (one type per location), `Δ` the
mutable variables in scope, `Γ` the immutable ones; `HasType Θ Δ Γ e T` is the typing judgment and
`StoreTyped Θ σ` says the store holds a closed value of the right type in every slot.
`WellTypedProgram e T` is `HasType [] [] [] e T`: a source program, typed with an empty store and
no free variables, run from the empty store.

Type safety (`Progress.lean`, `Preservation.lean`, `Safety.lean`):

- `progress`: if `HasType Θ [] [] e T` and `StoreTyped Θ σ`, then `e` is a value, or `e` is
  `trap`, or there are `σ'`, `e'` with `Step σ e σ' e'`.
- `preservation`: if `Step σ e σ' e'`, `HasType Θ [] [] e T` and `StoreTyped Θ σ`, then for some
  extension `Θ ++ Θ'` of the store typing, `HasType (Θ ++ Θ') [] [] e' T` and
  `StoreTyped (Θ ++ Θ') σ'`. The type does not change; existing slots keep their types.
- `type_safety`: if `WellTypedProgram e T` and `Steps [] e σ e'` (any number of steps), then `e'`
  is a value, or `trap`, or steps again.
- `well_typed_not_stuck`: the same, stated as `¬ Stuck σ e'`, where `Stuck` means "not a value,
  not `trap`, and no step possible".
- `range_result`: a program of type `Int[lo..hi]` that finishes with a value finishes with an
  integer literal `n` with `lo ≤ n ≤ hi`. For `Int` this is a 64-bit integer: overflow never wraps
  silently.
- `variant_result`: a program of enum type that finishes with a value finishes with one of the
  enum's cases, so a `match` on it has an arm for it.

The checks that the Checked level performs at run time are in the semantics, so they are part of
these statements: overflow (at any range, including `Int` and the sized integers), division and
remainder by zero, `narrow`, `requires` and `ensures` all step to `trap` when they fail, and a
trap is a defined outcome, never "stuck".

Determinism and contracts (`Determinism.lean`):

- `Step.det`: `Step σ e σ1 e1` and `Step σ e σ2 e2` imply `σ1 = σ2` and `e1 = e2`.
- `outcome_unique`: two runs of the same configuration that both reach a value or `trap` reach
  the same one, with the same store.
- `call_checks_requires`: a call `app (fn T1 T2 pre post body) v` on a value can only step to
  `ite pre[x := v] (ens post[x := v] body[x := v, self := f]) trap`: the precondition is checked
  before the body runs.
- `return_checks_ensures`: `ens p v` on a value can only step to `ite p[result := v] v trap`: a
  result is returned only after the postcondition is checked on it.

Mutable value semantics, no aliasing (`NoAlias.lean`):

- `value_locFree`, `Closed.locFree`: a well-typed value contains no store location (values hold
  no references).
- `store_locFree`: in a well-typed store no slot holds a value that mentions another slot.
- `read_copies`: reading a variable (`loc l`) leaves the store unchanged and yields a
  location-free copy of slot `l`.
- `step_store`: every step either leaves the store unchanged, or writes exactly one existing slot
  `l`, the one assigned by the redex in evaluation position (`Writes e l`), or appends one new slot.
- `step_preserves_unwritten`: a step does not change any existing slot that its redex does not
  assign. Updating one variable does not change another.
- `assign_only_target`: `(σ.set l v)[l']? = σ[l']?` when `l ≠ l'`.
- `declVar_fresh`: `var x = v; body` binds `x` to the new slot `σ.length`, which did not exist
  before, so two variables never share a slot.

Supporting lemmas: admissible subsumption (`HasType.sub`), weakening (`HasType.weaken`), closed
values are typed in every context (`value_closed`), substitution of a closed value for an
immutable variable (`HasType.subst`) and of a location for a mutable variable (`HasType.substM`),
canonical forms (`canon_range`, `canon_bool`, `canon_arrow`, `canon_record`, `canon_variant`),
frame inversion (`Frame.typing`), unique decomposition into frames (`Frame.plug_inj`).

`Examples.lean` checks that the definitions are not vacuous: `7 / 0`, `Int.max + 1`, `Int8`
`100 + 100`, `Int.min % -1` and narrowing `101` to `Int[0..100]` trap; `-7 % 2` is `-1`; `Percent.check(101)` returns `Err`; the
literal `101` is rejected at `Int[0..100]`; an `Int` variable is not implicitly a `Percent`; a
`match` with a missing arm is rejected; a recursive `fact` with `requires n >= 0` and
`ensures result >= 1`, a `var`/`while` counter and an enum `match` type-check; `fact(5)` cannot get
stuck; `fact(-1)` steps to `trap` through its precondition.

## Files

| File | Lines | Contents |
| --- | --- | --- |
| `MizanCore/Syntax.lean` | 220 | types, operators, terms, values, the two substitutions, `locFree` |
| `MizanCore/Typing.lean` | 178 | subtyping, typing rules, admissible subsumption |
| `MizanCore/Semantics.lean` | 148 | frames, head reductions, steps, store typing |
| `MizanCore/Weakening.lean` | 116 | list lookups, weakening, closed values |
| `MizanCore/Substitution.lean` | 176 | substitution lemmas |
| `MizanCore/Progress.lean` | 266 | canonical forms, progress |
| `MizanCore/Preservation.lean` | 261 | frame inversion, store lemmas, preservation |
| `MizanCore/Safety.lean` | 96 | multi-step preservation, type safety, results |
| `MizanCore/NoAlias.lean` | 146 | no aliasing of mutable state |
| `MizanCore/Determinism.lean` | 153 | determinism, unique outcomes, contract checks |
| `MizanCore/Examples.lean` | 199 | sanity examples |
| `MizanCore/Exec.lean` | 543 | computable `step?` and fuel-bounded `eval`, proved against `Step` |
| `MizanCore/Check.lean` | 628 | computable `typeOf?` and `checkProgram`, proved sound against `HasType` |
| `RefMain.lean` | 173 | `mizan-core-ref`: S-expression reader, printer, `main` (not verified) |
| `AxiomCheck.lean`, `check.sh` | 79 | completeness check |

## The link to the Rust implementation

The Rust checker and interpreter are not verified. The link to them has two parts: a reference
checker and evaluator written in Lean and proved correct against the definitions above, and a
differential test that runs real Mizan programs through both the Rust implementation and the
Lean reference and requires the same answer.

### Proved in Lean

`MizanCore/Exec.lean` and `MizanCore/Check.lean` define functions that Lean compiles and runs, and
prove them correct against the inductive definitions (`Step`, `HasType`) that the safety proof
is about:

- `step?_sound`, `step?_complete` (together `step?_iff`): `step? σ e = some (σ', e')` exactly when
  `Step σ e σ' e'`. `step?` is the small-step semantics as a function.
- `eval n σ e` runs at most `n` steps and answers `value`, `trap`, `stuck` or `outOfFuel`.
  `eval_value_sound` and `eval_trap_sound`: a `value` or `trap` answer is reached by a run of
  `Steps`. `eval_complete`: every run of `Steps` to a value or `trap` is found with enough fuel.
  `eval_value_unique`, `eval_trap_unique`: that answer is the program's only outcome.
- `typeOf?_sound` and `checkProgram_sound`: when the checker returns a type, the term has that type
  under `HasType`. The checker is not proved complete: it may reject a well-typed term (it infers
  one type per term and joins `if` branches by range hull), which the tests would show as a
  disagreement with the Rust checker.
- `eval_not_stuck`, `checked_eval_not_stuck`: an accepted program never makes `eval` answer `stuck`.
  This is the type-safety theorem applied to the executable pair.

`check.sh` requires these theorems to use only the standard axioms, like the others.

`RefMain.lean` wraps the two functions as the executable `mizan-core-ref` (`lake build
mizan-core-ref`, then `.lake/build/bin/mizan-core-ref [fuel]`). It reads one Core term per line as
an S-expression (the syntax is at the top of `RefMain.lean`) and prints `reject`,
`ok <type> value <v>`, `ok <type> trap` or `ok <type> fuel` (the step budget, 20 million by
default, ran out). The reader and printer are not verified; a bug there shows up as a
disagreement or a parse error, not as a wrong verdict that the theorems cover.

### Tested against Rust

`crates/mizan-check/src/core_ir.rs` translates the Core subset of surface Mizan into that format:
an entry function with no parameters and the functions it calls. `mizan core FILE [ENTRY]` prints
the term, or says why the program is outside the subset:

- types: `Int`, `Bool`, `Unit`, `range` refinements of `Int` (and `Nat`, `Positive`), records and
  enums of these (not generic, no invariants, not resources), `Result[R, String]` from `R.check`;
- expressions: literals, names, `+ - * / %`, unary `-`, comparisons, `==`/`!=` on `Int` and `Bool`,
  `and`/`or`/`not`, `if`, blocks, `let`, `var`, assignment (also `x.f = e` and `op=`), `while`
  without invariants or measures, `assert`, calls of top-level functions (self-recursion, no
  mutual recursion), record and enum construction, field access, `with`, `R.check(x)`, `match`
  with flat constructor and `_` arms and no guards;
- functions: no generics, `inout`, `sink`, ghost code, lemmas or `decreases`; `requires` and
  `ensures` become Core contracts.

The translation passes several parameters as one record, gives each record an extra first field and
each enum an extra last case of a singleton type so that two nominal types are never the same
structural Core type, and ascribes every binder, parameter and field to its declared type
(`case (inj [T] 0 e) [var 0]`), since Core gives literals singleton types and records structural
types. Sized integers (`Int8` ... `UInt64`) are outside the subset.

Two cargo tests compare the two sides; both build `mizan-core-ref` and skip (pass with a note) when
`lake` is not on PATH:

- `cargo test -p mizan-cli --test lean_link_programs`: every repository program (tests, examples,
  bench, site samples, C backend programs, and `tests/core/*.mz`, written for this test) is
  analyzed, and each function with no parameters that is in the subset is run through the Rust
  checker and interpreter and through `mizan-core-ref`. 59 entry functions today (42 values, 16
  traps, 1 rejected); most repository programs print through `System` and are outside the subset.
- `cargo test -p mizan-cli --test lean_link_random`: a deterministic generator writes 3000 programs
  in the subset (records, enums, `match`, `check`, contracts, loops, a recursive function, edge
  literals such as `Int.min`), a third of them with one planted type error (a wrong-typed operand,
  an out-of-range literal, a missing `match` arm). About 2940 are compared: about 1070 values, 1200
  traps and 680 rejections. It runs in about 4 s. `LEAN_LINK_CASES`, `LEAN_LINK_SEED` and
  `LEAN_LINK_DUMP=<file>` change the count, the seed and dump every case.

The tests require, for each entry: if the Rust checker reports an error inside the translated code,
the Lean checker rejects; otherwise the Lean checker accepts at the translated result type, and
either both runs trap (any Rust panic: overflow, division by zero, `requires`, `ensures`,
`assert`) or both return the same value. These cases are skipped as not
comparable, and counted: Rust errors outside the translated code, errors only for surface rules
that Core does not model (M0201, arguments after the first must be named), runs that hit the
interpreter's call-depth limit, and runs where the Lean step budget (200000 in the tests) ran out.

### Disagreements found and fixed

- `Int.min % -1`: Core computed the mathematical remainder `0`; the interpreter (and the native
  backends) panic, as Rust's `checked_rem` reports overflow. Core now traps too: `ArithOp.eval`
  takes the range and a remainder fails when the quotient of the same division is outside it,
  which at `Int` is exactly `Int.min % -1`. The safety proof is unchanged otherwise.
- The translator first ascribed only range types; a record literal with a wrong-typed field that
  was never read type-checked in Core (records are structural) while Mizan rejects it. Every fixed
  type is now ascribed.
- `decreases` measures on loops and functions are checked at run time by the interpreter and do not
  exist in Core, so they are outside the subset.

### What the link does not give

It is not a proof that the Rust implementation is correct. The Lean side is proved; the Rust side
is only tested, on the programs above, through an unverified translator whose output the Lean
checker checks again. Programs outside the subset (most real programs: strings, lists, I/O,
traits, generics, concurrency) are not compared, nor are the C, LLVM and wasm backends (they are
compared with the interpreter by their own differential tests). The Lean evaluator is small-step
with substitution and costs time proportional to the term's depth at each step, so deep recursion
is slow; it is a reference, not a fast interpreter.

## What is not covered

The calculus is a core; these are outside it, and the proof says nothing about them:

- **The implementation.** The type checker, the interpreter, the C/LLVM/wasm backends and the
  desugaring of surface Mizan into Core are not verified against these definitions. The checker and
  interpreter are tested against the proved Lean reference (above); that is evidence, not proof.
- **Concurrency**: scopes, tasks, actors, channels, `select`, the deterministic scheduler.
- **Traits, generics, impls, `dyn`**, associated types; **macros**; **FFI**; **modules and packages**.
- **The SMT layer**: `@proved`, `@total`, `mizan prove`, `--trust-proofs`, ghost code, lemmas,
  `old(...)`, loop invariants, `decreases` and termination. Core models the Checked level only, where
  contracts are run-time checks.
- **Other data**: strings, floats, `Decimal`, `BigInt`, lists, maps, tuples, `Option` and `Result`
  as built-ins (enums with payloads cover them in principle), `distinct` types, `where`
  refinements (only `range` refinements are modelled), record `invariant`s, affine resource types
  and capabilities.
- **Other control and calling conventions**: `return`, `break`, `continue`, `?`, `inout`
  parameters and the law of exclusivity, multi-argument functions (pass a record), mutual
  recursion between top-level functions (each `fn` recurses only on itself), the call-depth limit.
- **Patterns**: nested, literal, range and guard patterns and wildcards; Core has one flat arm
  per enum case, which a match compiler would target.
- **Depth subtyping**: records and enums are invariant in Core.
- **Wrapping and saturating operators** (`+%`, `+|`): deliberately not modelled; every Core
  operator is checked.

Known differences from the Rust implementation: Core has no call-depth limit, so unbounded
recursion runs forever instead of panicking; Core has no names, so the named-argument rule (M0201)
is not modelled. (`Int.min % -1` used to be `0` in Core; it now traps, as in Rust.)
