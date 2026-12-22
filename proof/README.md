# Mizan Core: a mechanized type-safety proof in Lean 4

This directory holds a Lean 4 proof that **well-typed Mizan Core programs don't get stuck**: at
every point of a run they are a value, they have trapped with a defined runtime error, or they can
take another step. Every theorem is checked by Lean's kernel. There is no `sorry`, no `admit` and
no custom axiom; the theorems use only Lean's standard axioms (`propext`, `Quot.sound`, and
`Classical.choice` for one case split in progress).

The proof is about the **core calculus**, defined here in Lean. It is not a proof about the Rust
implementation: nothing here shows that `crates/mizan-check` implements the typing rules below, that
`crates/mizan-eval` or the native backends implement the semantics below, or that surface Mizan is
correctly desugared into Core. See "What is not covered".

## Build and check

Lean 4.26.0, core library only (no Mathlib, no dependencies, nothing downloaded):

```
export PATH=/path/to/lean-4.26.0-linux/bin:$PATH
cd proof
lake build        # about 50 s from a clean state
./check.sh        # build + no sorry/admit/axiom + only standard axioms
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
`100 + 100` and narrowing `101` to `Int[0..100]` trap; `Percent.check(101)` returns `Err`; the
literal `101` is rejected at `Int[0..100]`; an `Int` variable is not implicitly a `Percent`; a
`match` with a missing arm is rejected; a recursive `fact` with `requires n >= 0` and
`ensures result >= 1`, a `var`/`while` counter and an enum `match` type-check; `fact(5)` cannot get
stuck; `fact(-1)` steps to `trap` through its precondition.

## Files

| File | Lines | Contents |
| --- | --- | --- |
| `MizanCore/Syntax.lean` | 215 | types, operators, terms, values, the two substitutions, `locFree` |
| `MizanCore/Typing.lean` | 178 | subtyping, typing rules, admissible subsumption |
| `MizanCore/Semantics.lean` | 148 | frames, head reductions, steps, store typing |
| `MizanCore/Weakening.lean` | 116 | list lookups, weakening, closed values |
| `MizanCore/Substitution.lean` | 176 | substitution lemmas |
| `MizanCore/Progress.lean` | 266 | canonical forms, progress |
| `MizanCore/Preservation.lean` | 261 | frame inversion, store lemmas, preservation |
| `MizanCore/Safety.lean` | 96 | multi-step preservation, type safety, results |
| `MizanCore/NoAlias.lean` | 146 | no aliasing of mutable state |
| `MizanCore/Determinism.lean` | 153 | determinism, unique outcomes, contract checks |
| `MizanCore/Examples.lean` | 187 | sanity examples |
| `AxiomCheck.lean`, `check.sh` | 65 | completeness check |

## What is not covered

The calculus is a core; these are outside it, and the proof says nothing about them:

- **The implementation.** The type checker, the interpreter, the C/LLVM/wasm backends and the
  desugaring of surface Mizan into Core are not verified against these definitions.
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

Known differences from the Rust implementation: Core's `%` follows mathematics at the boundary,
so `Int.min % -1` is `0`, while Rust's `checked_rem` reports overflow there and the interpreter
panics. Core has no call-depth limit, so unbounded recursion runs forever instead of panicking.
