# Verification reference (`mizan prove`)

This page is the current reference for what `mizan prove` accepts. The README's "Verification" section
introduces `@total`/`@proved`, the obligations (M0901-M0911), the encoding of `Int`, records, enums, lists,
`Option` and `Result`, the proof cache and the trust base. Its "What verified code may use" section is a
summary of the tables below.

## What verified code may use

| Construct | Supported | Encoding and notes |
| --- | --- | --- |
| `Int`, `Bool`, `Unit` | yes | SMT `Int` with explicit i64 obligations, `Bool`, a one-value datatype |
| `List[T]` | yes | `(Seq T)`: literals, `len`, `is_empty`, `push`, `xs[i]`, `xs[i] = v` |
| `Option[T]`, `Result[T, E]` | yes | parametric datatypes; `is_some`, `is_none`, `is_ok`, `is_err` |
| `String` | yes | SMT strings (Unicode code points, as `len` and `slice` count them at run time) |
| string literals and patterns | yes | `"..."` and `match s { "a" => ... }` |
| `a + b` on strings, interpolation | yes | `str.++`; `"${x}"` for `String`, `Int` (`istr`, sign included) and `Bool` (`"true"`/`"false"`) |
| `len`, `is_empty`, `contains`, `starts_with`, `ends_with` | yes | `str.len`, `str.contains`, `str.prefixof`, `str.suffixof` |
| `s.slice(lo, hi)` | yes | `str.substr`; obligation `0 <= lo <= hi <= len` (M0903). One character is `s.slice(i, i + 1)` |
| `==`, `!=`, `<`, `<=`, `>`, `>=` on strings | yes | equality, `str.<`, `str.<=` (code-point order, as at run time) |
| `Map[K, V]` | yes | datatype `(Map K V)` = an array `K -> Option V` plus a ghost size |
| `Map.empty()`, `get`, `contains_key`, `len`, `is_empty` | yes | constant-`None` array with size 0; `select`; `Map.size` |
| `m.insert(k, v)`, `m[k] = v`, `m.remove(k)` | yes | `store`; the size grows only for a new key and shrinks only for a present one |
| `m[k]` | yes | obligation that the key is present (M0903, "key may be missing") |
| generic functions `fn f[T](...)` | yes | verified once, each type parameter an uninterpreted sort (`tp.T`), so the proof holds for every instantiation |
| calls to generic functions | yes | the callee's `requires`/`ensures` at the instantiated types; the result is a fresh value of the call's type |
| generic records and enums | yes | parametric SMT datatypes |
| lambdas passed to `map`, `filter`, `fold`, `any`, `all` on a list | yes | see "Lambdas" |
| `for x in xs`, `for i in a..<b`, `for i in a..=b` | yes | see "`for` loops" |
| `break`, `continue` (in `while` and `for`) | yes | `break` states join the loop exit; `continue` checks the invariants and measure |
| `e?` on `Option` / `Result` | yes | early return through the function's postconditions; the error type must be the function's own |
| `Float64` | no (M0910) | see "Not supported" |
| `loop { ... }` | no (M0910) | the grammar has no `decreases` for `loop`; write `while true decreases m { ... break ... }` |
| other closures and function values | no (M0910) | function-typed parameters, lambdas stored in variables or passed to user functions |
| tuples, `distinct` types, trait method calls, `T.check(...)`, scopes, tasks, actors, channels, `select`, destructuring `let`, `break` with a value | no (M0910) | unchanged |

### Not supported

- `Float64`: rejected with M0910. Z3's floating-point theory (`FloatingPoint 11 53`) could encode IEEE
  doubles bit-exactly, but `sqrt`, `pow`, formatting and the conversions to and from `Int` are not cheap to model
  faithfully, and FP queries are slow; it is left out deliberately.
- Quantifiers over map keys (`forall k in m.keys()`): bound variables are `Int` only. Map contents are
  reasoned about through `get`/`contains_key`/`m[k]` at specific keys.
- `@inline` user higher-order functions and `requires forall x { f(x) ... }` specs for function-typed
  parameters: not done; function-typed parameters are rejected.
- `mizan prove` itself still checks the same set of obligations; only `--trust-proofs` (below) uses its results
  at run time.

## Encodings in detail

### Strings

`String` is the SMT `String` sort. A literal is written with `""` for a quote and `\u{..}` for every character
outside printable ASCII and for `\`. Interpolation concatenates the pieces with `str.++`; an `Int` piece is
`istr x = ite(x >= 0, str.from_int x, "-" ++ str.from_int (-x))`. Model values print as string literals:

```
$ mizan prove tests/verify/46_string_slice_fails.mz
error[M0903]: slice may be out of range in `s.slice(1, s.len())`
  = note: counterexample: s = ""
```

### Maps

`Map[K, V]` is `(Map K V)`, declared as
`(declare-datatypes ((Map 2)) ((par (K V) ((Map.mk (Map.arr (Array K (Option V))) (Map.size Int))))))`.
The size is ghost state maintained by every update. Every map value is assumed to satisfy
`0 <= size <= i64 max` and `size == 0 ==> arr == const None` (true of real maps); values read out of a map
are assumed to satisfy the facts of `V` (i64 range, refinements). Counterexamples print maps as `{k: v, ...}`
when the model gives the array as stores over a constant.

### Generics

Every type parameter name used by a function becomes `(declare-sort |tp.T| 0)`. A generic function body is
verified once over these sorts; nothing about `T` is known except equality, which is the parametricity
argument: a proof that does not depend on `T` holds for every `T`. Generic records and enums become `par`
datatypes. Constructor tests on parametric datatypes (`Option`, `Result`, generic enums) are written as
equations with the sort-qualified constructor (`x = (as None (Option Int))`, `x = ((as Ok S) (Ok.value x))`)
rather than recognizers, because Z3 5.5 binds a parametric recognizer to the first instantiation it sees in
a query. A generic function has no SMT function symbol: a call's result is a fresh constant constrained by the
callee's `ensures`, so a generic function's body is never unfolded into a contract.

### Lambdas

`xs.map(f)`, `xs.filter(f)`, `xs.any(f)`, `xs.all(f)` and `xs.fold(init, f)`, where `f` is a lambda literal
`fn(x) => body`:

- The lambda body's run-time checks (overflow, bounds, callee preconditions, ...) are proved once for an
  arbitrary element `xs[k]` with `0 <= k < len`, and for `fold` an arbitrary accumulator satisfying the facts of
  its type. Their effects are discarded (`S::Scoped`). `return`, `break`, `continue` and `?` inside the body are
  rejected.
- The result is described by axioms over the body read as a pure expression (the "ghost axioms" of these
  std functions): `all` is `forall k in range { body(xs[k]) }`, `any` the matching `exists`; `map` gives a list
  of the same length with `ys[k] == body(xs[k])`; `filter` gives a list no longer than `xs` whose every element
  satisfies the body and occurs in `xs`; `fold` gives a value of its type that is `init` when `xs` is empty.
- `any` and `all` may also be used in contracts.

### `for` loops

`for x in xs` and `for i in a..<b` / `a..=b` are lowered to a loop over a hidden counter `c`: the list or the
bounds are evaluated once before the loop, the condition is `c < end`, the body first sets the loop variable
(`xs[c]`, or `c`) and increments `c`, so `continue` is safe. Termination needs no annotation: the measure is
`end - c`. The grammar has no `invariant` clause on `for`, so **`assert` statements at the start of the body
are the loop's invariants**: they are proved on entry and preserved by every iteration (M0908), and assumed at
the loop head and after the loop, in addition to an automatic invariant on the counter's bounds. In a range
loop the loop variable stands for the counter inside these invariants (after the loop it equals the end); in a
list loop the element is not in scope there, so an invariant that needs the position is written with
`for i in 0..<xs.len()` and `xs[i]`.

```mizan
fn count_up(n: Int) -> Int
  requires n >= 0 and n <= 1000
  ensures result == 3 * n
{
  var t = 0
  for i in 0..<n {
    assert t == 3 * i      // invariant
    t += 3
  }
  t
}
```

### `break`, `continue`, `?`

`break` records the state at that point; the states of every `break` and of the loop condition failing are
joined after the loop. `continue` ends the iteration: the invariants and the measure decrease are checked
there. `e?` evaluates `e` once; on `None` (or `Err(x)`) it returns `None` (or `Err(x)`) through the function's
postconditions, otherwise it continues with the payload.

## Running proved code without its checks: `--trust-proofs`

`mizan run FILE --trust-proofs`, `mizan test FILE --trust-proofs` and `mizan build FILE --trust-proofs` look
up, without running a solver, which functions have every obligation in the proof cache
(`.mizan-cache/proofs` in the current directory, written by an earlier `mizan prove` with the default
`--rlimit`), and drop the run-time `ensures` checks of those functions. A note on stderr says how many. The
default stays fully checked.

Kept on purpose: `requires` (an unverified caller may still violate it), and the overflow, bounds, refinement,
loop-invariant and record-invariant checks inside the body (they are not individually removable at the AST
level that the interpreter and the C backend share; they are cheap, and proved not to fail).

## Type safety of the core calculus (Lean 4)

[`proof/`](../proof/README.md) holds a machine-checked Lean 4 proof, with no `sorry` and no custom axioms, that
well-typed programs of Mizan Core don't get stuck: they finish with a value, trap with a defined runtime error, or
keep stepping. Core covers `Int`/`Bool`/`Unit`, range types with checked arithmetic and narrowing, first-class
recursive functions with `requires`/`ensures` checked at run time, records, enums with exhaustive `match`, and `var`
locals with a store (with a no-aliasing theorem); the semantics is also proved deterministic. It models the Checked
level, not `mizan prove`, and it is a proof about the calculus, not about the Rust checker or interpreter. Build it
with `lake build` and check it with `proof/check.sh`; `cargo test -p mizan-cli --test lean_proof` runs the check when
`lake` is on PATH.

The proof also contains an executable checker and evaluator for Core, proved sound against the typing rules and the
semantics, and built as the program `mizan-core-ref`. `mizan core FILE [ENTRY]` translates the Core subset of a Mizan
program into its input format, and two differential tests (`lean_link_programs`, `lean_link_random`) require the Rust
checker and interpreter to agree with it on accept/reject, trap versus success and the result value, on every
repository program in the subset and on 3000 generated programs. This tests the Rust implementation against a proved
reference; it does not prove it. See "The link to the Rust implementation" in [`proof/README.md`](../proof/README.md).

## Tests

Every program in `tests/verify` is run by `cargo test -p mizan-cli --test verify`. Added for these features:

| Program | Kind | Shows |
| --- | --- | --- |
| `45_strings.mz` | prove (10) | concatenation, interpolation, `slice`, `starts_with`/`ends_with`/`contains`, string patterns |
| `46_string_slice_fails.mz` | fail M0903 | counterexample `s = ""` |
| `47_maps.mz` | prove (11) | `insert`, `remove`, `m[k]`, `m[k] = v`, size, `Map.empty()`, `old(m)[k]` |
| `48_map_missing_key_fails.mz` | fail M0903 | key may be missing, counterexample with `m = {}` |
| `49_generics.mz` | prove (6) | generic functions, generic record and enum, instantiation at call sites |
| `50_generic_fails.mz` | fail M0906 | counterexample over an uninterpreted sort |
| `51_lambdas.mz` | prove (7) | `map`, `all`, `any`, `filter`, `fold` |
| `52_lambda_overflow_fails.mz` | fail M0901 | overflow inside a lambda body, counterexample list |
| `53_for_loops.mz` | prove (46) | range and list `for`, `break`, `continue`, `while true` with `break` |
| `54_for_invariant_fails.mz` | fail M0908 | a leading `assert` that is not preserved |
| `55_try.mz` | prove (7) | `?` on `Option` and `Result` |
| `21_unsupported_float.mz`, `22_unsupported_loop.mz` | fail M0910 | what is still rejected |

`trust_proofs_uses_the_proof_cache` (in `crates/mizan-cli/tests/verify.rs`) runs a program with
`--trust-proofs` before and after `mizan prove`.
