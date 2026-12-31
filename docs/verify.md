# Verification reference (`mizan prove`)

This page is the current reference for what `mizan prove` accepts. The README's "Verification" section
introduces `@total`/`@proved`, the obligations (M0901-M0911, M0914), the encoding of `Int`, records, enums, lists,
`Option` and `Result`, the proof cache and the trust base. Its "What verified code may use" section is a
summary of the tables below.

## Annotating

`@total` or `@proved` goes on the `module` line (every function), on a single function, or on a single method of
an inherent impl (`impl T { @total fn f(self) ... }`). A method of a trait impl cannot be annotated (M0010): it is
verified through the trait's contracts and laws.

## What verified code may use

| Construct | Supported | Encoding and notes |
| --- | --- | --- |
| `Int`, `Bool`, `Unit` | yes | SMT `Int` with explicit i64 obligations, `Bool`, a one-value datatype |
| `Int8` .. `UInt64` | yes | SMT `Int` with the type's bounds as facts and overflow obligations at its width; saturating, wrapping, conversions exact; bit operations and shifts through bit vectors ([integers.md](integers.md)) |
| `List[T]` | yes | `(Seq T)`: literals, `len`, `is_empty`, `push`, `pop`, `xs[i]`, `xs[i] = v` |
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
| chains such as `xs.iter().filter(f).map(g).to_list()` on a list or range | yes | as the loop they run as ([iteration.md](iteration.md#what-a-chain-costs)); nothing is known of the result but its type |
| `Float64` | yes | `(_ FloatingPoint 11 53)`, see "Floats" |
| other lambdas, function-typed parameters and values, calls of function values | yes | see "Closures and function values" |
| trait method calls (static, on `dyn Trait`, on a bounded type parameter) | yes | the trait method's contract, see "Trait method contracts and `dyn`" |
| `dyn Trait` values | yes | an opaque sort `DynVal` |
| `@proved(laws)` on a trait impl or module | yes | see "`@proved(laws)`" |
| `for x in xs`, `for i in a..<b`, `for i in a..=b` | yes | see "`for` loops" |
| `break`, `continue` (in `while` and `for`) | yes | `break` states join the loop exit; `continue` checks the invariants and measure |
| `e?` on `Option` / `Result` | yes | early return through the function's postconditions; the error type must be the function's own |
| `==` on records, lists, ... that hold `Float64` values; on function or `dyn` values | no (M0910) | IEEE equality inside a structure is not identity; function values never compare equal at run time |
| a generic function instantiated with a type that holds `Float64` | no (M0910) | its proof reads `==` on type parameters as identity |
| a closure calling a function of the enclosing recursion group; such a function used as a value | no (M0910) | termination through function values is not checked |
| `loop { ... }` | no (M0910) | the grammar has no `decreases` for `loop`; write `while true decreases m { ... break ... }` |
| tuples, `distinct` types, `T.check(...)`, scopes, tasks, actors, channels, `select`, destructuring `let`, `break` with a value | no (M0910) | unchanged |

### Not supported

- Quantifiers over map keys (`forall k in m.keys()`): bound variables are `Int` only. Map contents are
  reasoned about through `get`/`contains_key`/`m[k]` at specific keys.
- Contracts that mention a function value (`requires f(0) > 0` for `f: fn(Int) -> Int`): the checker rejects them
  (M0501), because calling a function value may perform effects. A function-typed parameter is therefore opaque.
- Trait method contracts are checked by `mizan prove` only; the interpreter and the backends do not check them at
  run time.
- `mizan prove` itself checks the same set of obligations whatever runs later; `--trust-proofs` and
  `--elide-proved-checks` (below) use its results at run time.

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

### `inout` parameters and `inout self`

A call that changes places evaluates its arguments, proves the callee's `requires`, then gives each place a
fresh value of its type constrained by the callee's `ensures`, where `old(p)` is the value before the call. The
place can be a variable or a field or element of one (`s.top.push(3)`, `xs[1].push(4)`): the new value is
stored back like an assignment, so the index must be in range and the invariants of the records around it are
obligations. So are the refinements of the changed place and of the parts around it (M0904, "this change may
break refinement `NonEmpty[Int]` of `r.xs`"), for built-in methods and assignments to a field or element too;
they are never assumed. Inside the callee `old(self)` is the receiver at entry, in the clauses of the trait it
implements too. An operand that was read before a later one changes the variable (`n + bump(inout n)`) keeps
the value it had. Rejected with M0910: a mutating trait method on a type parameter or a `dyn` value, and an
index that the same statement or call changes.

At run time a contract's `old(...)` costs what it keeps. A scalar that cannot panic (a parameter's
field, length or emptiness, and comparisons of these, such as `old(x.items.len())`) is computed when the
function is entered. Anything else, an index or arithmetic included, is computed where it is read, from a
copy of the `inout` parameter taken at entry: the first change to a list or record that the copy shares
copies it whole, so in a function called in a loop keep `old(...)` to the scalars the clause needs
(`old(x.items.len()) + 1`, not `old(x.items.len() + 1)`).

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

### Floats

`Float64` is the SMT sort `(_ FloatingPoint 11 53)` (IEEE binary64). Literals are written bit for bit
(`(fp #b0 #b... #b...)`), so `0.1` means the same double as at run time. The operators follow what the interpreter
and both native backends do:

| Mizan | SMT | Notes |
| --- | --- | --- |
| `a + b`, `-`, `*`, `/` | `fp.add RNE` ... `fp.div RNE` | round to nearest, ties to even; division by zero gives an infinity or NaN, no check |
| `a % b` | uninterpreted `fp!rem` | C `fmod`; nothing is known about the result |
| `-a` | `fp.neg` | |
| `a == b`, `a != b` | `fp.eq` | IEEE equality: `-0.0 == 0.0`, NaN is not equal to itself |
| `a < b`, `<=`, `>`, `>=` | `fp!lt`, `fp!le` | false when either side is NaN; otherwise the total order of the bits, so `-0.0 < 0.0` (as at run time) |
| `abs`, `sqrt`, `floor`, `ceil`, `round` | `fp.abs`, `fp.sqrt RNE`, `fp.roundToIntegral` RTN, RTP, RNA | `round` rounds half away from zero |
| `min`, `max` | `fp!min`, `fp!max` | the other operand for a NaN; for two zeros of opposite sign either one (the backends differ) |
| `is_nan` | `fp.isNaN` | |
| `to_int` | `fp.to_sbv 64 RTZ` | obligation M0901: not NaN, not infinite, `-2^63 <= x < 2^63` (the run-time check) |
| `n.to_float()` | `to_fp` from a 64-bit vector, RNE | |
| `clamp(lo, hi)` | `ite` | obligation M0905: neither bound NaN and `lo <= hi` (IEEE `>`), as the run time checks |
| `pow`, `format(p)`, `"${x}"`, `to_string` | uninterpreted | `format` has the obligation `0 <= p <= 30` (M0905) |
| `Float64.pi` | its bits | |

`==` on records, lists, options and other structures that hold floats is rejected: the run time compares the
floats inside with IEEE equality, while SMT equality on datatypes is identity. Map keys that hold floats are
rejected for the same reason. A generic function is proved once with `==` on its type parameters read as
identity, so instantiating one with a type that holds `Float64` is rejected in verified code. Float definitions
are sent only with queries that mention floats. Floating-point queries are bit-precise and much harder than
integer ones; when the default `--rlimit` gives up the obligation is M0912 (raise the limit, or split the
argument with `assert`). Counterexamples print floats as Mizan does (`-0.0`, `NaN`, `inf`), with an exponent for
very small or large values (`-4.196921991999515e-308`).

```
$ mizan prove tests/verify/v08_02_float_postcondition_fails.mz
error[M0906]: postcondition of `halve` may not hold: ensures `result * 2.0 == x`
  = note: counterexample: x = -4.196921991999515e-308, result = -2.098460995999757e-308
```

### Closures and function values

The rule is modular and conservative:

- A lambda that becomes a value (stored with `let`, put in a record or list, passed to a user function or returned)
  is proved free of run-time errors **for every argument of its parameter types**, with the variables it captures
  at their values where the lambda is created (closures capture by value, so later assignments to a captured
  `var` do not matter). Use a refinement type on the parameter (`fn(y: Small) => ...`) to restrict the arguments;
  the caller then narrows its argument, which is checked or proved where the call is.
- A lambda passed directly to `map`, `filter`, `fold`, `any` or `all` on a list keeps the more precise treatment of
  "Lambdas" (its body is proved for the list's elements).
- Function values have an opaque sort `FnVal`. A call `g(args)` where `g` is a `let`-bound lambda of the same
  function reads the lambda's body as a pure expression of the arguments (the body's checks were proved where it
  was created). Any other call of a function value (a parameter, a field, an element) is opaque: its result is a
  fresh value of the result type, and two calls with the same arguments may differ, because the function may
  read a clock or a random number generator. For the same reason a function that takes a function value (or a
  `dyn` value) has no SMT function symbol: calls of it are fresh values constrained by its contract.
- A lambda may not call a function of the enclosing function's recursion group unless it is passed directly to a
  list method, and such a function may not be used as a value: termination through function values cannot be
  checked (M0910).
- Contracts cannot mention function values (M0501, from the checker).
- `@total` proves termination modulo the functions it calls through values: a call of a function value is
  assumed to return, like a call of an unverified function.

```mizan
type Small = Int where it >= 0 and it <= 1000

fn apply(f: fn(Small) -> Int, x: Small) -> Int = f(x)   // opaque: only the result type is known

@proved
fn call7() -> Int = apply(fn(y: Small) => 100 / (y - 5), x: 7)   // M0902, counterexample y = 5
```

### Trait method contracts and `dyn`

A trait method signature may carry `requires` and `ensures` (the checker type-checks them with `Self` as a type
parameter; they may use the parameters, `self` and `result`). Then:

- Every impl of the method in the program is proved against the trait's contract, wherever the impl is: the
  impl's body, under the trait's `requires` and its own, must establish the trait's `ensures` (M0906, "the impl of
  `Shape.grow` for `Bad` may not satisfy the trait's `ensures ...`") and its own. The impl's methods are proved
  like `@proved` functions.
- A call on a concrete type is a call of that impl's method: its own contract and the trait's.
- A call on a `dyn Trait` value or on a type parameter bounded by the trait proves the trait's `requires` (M0905)
  and gets a fresh result of its type that satisfies the trait's `ensures`, when every impl of the method in the
  program is proved against it (a generic impl, which is not verified, turns the assumption off).
- Calls of trait methods without a contract on `dyn` values and type parameters are opaque. A trait contract that
  itself calls a trait method (`ensures result == self.size()`) can be used for impls and calls on concrete types
  only; at a `dyn` or generic call it is M0910. A `dyn` value is an
  opaque `DynVal`; coercing to `dyn Trait` gives a fresh one.
- Trait contracts are not checked at run time.

### `@proved(laws)`

`@proved(laws) impl Monoid for Int { ... }` (or `module m @proved(laws)`, for every impl in the module) asks
`mizan prove` to prove every law of the trait for that impl: the law's body is read as a pure expression for
arbitrary parameters of their types (with `Self` the impl's type and the trait's methods resolved to the impl's,
whose bodies become `define-fun`s when they are expressions), one obligation per law (M0914 on failure, with a
counterexample for the law's parameters). The impl's methods are proved like `@proved` functions. `mizan test`
still property-tests the laws. Impls of generic types (`impl[T] ... for List[T]`) cannot prove their laws
(M0910).

```
$ mizan prove tests/verify/v08_13_law_fails.mz
error[M0914]: law `Monoid.identity` may not hold for `Max`
  = note: counterexample: a = Max(v: 0)
  = note: in `Monoid.identity for Max`
```

## Running proved code without its checks: `--elide-proved-checks`

`mizan run FILE --elide-proved-checks`, `mizan test FILE --elide-proved-checks` and
`mizan build FILE --elide-proved-checks` (C, LLVM and wasm) omit the run-time checks that an earlier `mizan prove`
discharged. The default is unchanged: every check runs. A note on stderr counts what was omitted.

Which proofs count. The plan is read from the proof cache (`.mizan-cache/proofs` in the current directory, written
with the default `--rlimit`) without running a solver. An entry counts only if it records the SHA-256 of the exact
query text (every `mizan prove` writes it), so a check goes only when its obligation was proved for this very
source and its callees' contracts; entries from older versions, or for a changed source, omit nothing until
`mizan prove` runs again.

Which functions. The granularity is the function. A function's checks are omitted only when:

- every one of its obligations is proved;
- everything its proof assumes without a run-time check is proved too: impls proved against a trait contract it
  relies on, lemmas it calls, ghost functions its contracts use, and callees whose `ensures` mention ghost
  functions (erased at run time);
- it is not generic, not a ghost function or lemma, and not an impl method of a trait method with `requires`;
- its `requires` hold at run time: either they are checked (and mention no ghost function), or every call of the
  function in the program is a proved call from a function whose checks are omitted (then its `requires` checks go
  too; `main`, `@export` functions and functions used as values always keep them). This is a greatest fixed
  point over the call graph, sound by induction on the call stack, which always starts outside proved code;
- no `drop` block can run it. After a failed check a `drop` block can read a value that breaks its refinement or
  invariant, which the proof assumed. A `drop` block that calls a function value, or a method on a type parameter
  or `dyn` value, could run any function, so then nothing in the program is omitted.

What goes, in such a function:

| Check | How |
| --- | --- |
| `+ - *` overflow on `Int`, compound assignments too | the operator becomes `+%`, `-%`, `*%`, which agree when nothing overflows |
| list read bounds `xs[i]` | the C and LLVM backends read the element directly (`CheckOutput::elided_bounds`); the interpreter's Rust indexing stays |
| implicit narrowing to a refinement | no refinement check |
| the refinements of a place changed in place | no check after the change; the invariants of the records around it are still checked |
| `assert e` | becomes `assert true` |
| `while` loop invariants and measure | removed |
| `ensures` (`@proved` functions) | removed |
| `requires` | removed when every call is proved, as above |
| record invariants | removed from a record type when every construction and `with` of it in the program is in such a function and none of its fields is ever assigned (not with `mizan test`, whose law tests generate records through the invariants) |

Kept: division, remainder and negation checks (the language has no unchecked spelling for them), list writes
`xs[i] = v`, string slicing and map lookups, and the checks inside built-in functions (`to_int`, `clamp`, ...).
`--lib` builds reject the option (exported functions are called from C).

The plan is applied to the checked program, so the interpreter, C, LLVM and wasm omit the same checks. The test
`elide_proved_checks_in_emitted_code` (in `crates/mizan-cli/tests/verify.rs`) builds
[tests/verify/elide/checks.mz](../tests/verify/elide/checks.mz) with `--emit-c` and `--emit-llvm`: before
`mizan prove` and without the option every check is in the output; after it, the proved `sum_prefix` has no
overflow intrinsic, checked `mz_arith(OP_ADD, ...)`, `mz_index`, loop or contract checks, while the unproved
`unproved` keeps its overflow check. `elide_proved_checks_needs_hash_checked_proofs_of_this_source` shows that a
changed function and cache entries without the hash omit nothing.

[bench/proved_checks.mz](../bench/proved_checks.mz) (a proved dot product, 20 000 times over two lists of 1 000)
on the development machine, after `mizan prove`, `--release` builds:

| Backend | default | `--elide-proved-checks` |
| --- | --- | --- |
| C | 0.92 s | 0.18 s |
| LLVM | 0.61 s | 0.21 s |
| interpreter (`mizan run`) | 23.2 s | 7.6 s |

Most of the difference is the `requires forall j in 0..<xs.len() { ... }` of `dot`, an O(n) check on every call,
and the loop invariants checked before every test of the loop condition; the arithmetic and bounds checks are the
rest.

## Running proved code without its `ensures` checks: `--trust-proofs`

`mizan run FILE --trust-proofs`, `mizan test FILE --trust-proofs` and `mizan build FILE --trust-proofs` look
up, without running a solver, which functions have every obligation in the proof cache
(`.mizan-cache/proofs` in the current directory, written by an earlier `mizan prove` with the default
`--rlimit`), and drop the run-time `ensures` checks of those functions. A note on stderr says how many. The
default stays fully checked.

This is the older, narrower option: it keeps `requires` and every check inside the body, and it accepts cache
entries without the SHA-256 line. `--elide-proved-checks` (above) is the one that removes the body's checks.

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
| `56_inout_self.mz` | prove (28) | `inout self` methods, `old(self)`, field and element places, a trait impl, reads before a change |
| `57_inout_self_fails.mz` | fail M0906 | a mutating method that breaks its `ensures` |
| `58_inout_self_invariant_fails.mz` | fail M0907 | a call that breaks the invariant of the record around its receiver |
| `59_inout_self_trait_fails.mz` | fail M0906 | `old(self)` in a trait's `ensures` |
| `60_inout_index_changes_fails.mz` | fail M0910 | a call that changes the index of one of its places |
| `61_refined_change.mz` | prove (18) | places of refinement types changed in place: guarded `pop`, field, element, `inout self` and `inout` of the base type |
| `62_refined_change_fails.mz` | fail M0904 | the same changes without the guard |
| `21_unsupported_float.mz`, `22_unsupported_loop.mz` | fail M0910 | what is still rejected (`==` on records of floats, `loop`) |
| `v08_01_floats.mz` | prove (10) | float arithmetic, comparisons with NaN and signed zeros, `to_int`, `clamp`, `max`, `round`, a float refinement |
| `v08_02_float_postcondition_fails.mz` | fail M0906 | `x / 2.0 * 2.0 == x` fails for a subnormal |
| `v08_03_float_to_int_fails.mz` | fail M0901 | `to_int` of NaN |
| `v08_04_float_max_zero_fails.mz` | fail M0906 | `max` of two zeros of opposite sign |
| `v08_05_closures.mz` | prove (10) | function-typed parameters, `let`-bound lambdas, capture by value, a closure passed to `map` |
| `v08_06_closure_unsafe_fails.mz` | fail M0902 | an escaping closure must be safe for every argument |
| `v08_07_closure_opaque_fails.mz` | fail M0906 | calls through a parameter are opaque and need not repeat |
| `v08_08_closure_recursion.mz` | fail M0910 | a closure calling its own recursion group |
| `v08_09_dyn_contracts.mz` | prove (14) | trait method contracts at `dyn` and static calls, impls proved against them |
| `v08_10_impl_contract_fails.mz` | fail M0906 | an impl that breaks the trait's `ensures` |
| `v08_11_dyn_requires_fails.mz` | fail M0905 | a `dyn` call that breaks the trait's `requires` |
| `v08_12_laws.mz` | prove (7) | `@proved(laws)` for `Int`, `String` and a record |
| `v08_13_law_fails.mz` | fail M0914 | a law that does not hold, with its counterexample |

The `std_*` programs cover method annotations (`std_01`, `std_02`) and verified callers of the proved
std modules (`std_03` to `std_06`); what is proved there is listed in [stdlib.md](stdlib.md).

`trust_proofs_uses_the_proof_cache` (in `crates/mizan-cli/tests/verify.rs`) runs a program with
`--trust-proofs` before and after `mizan prove`; the two `elide_proved_checks_*` tests cover
`--elide-proved-checks`.
