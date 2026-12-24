# Contracts

Contracts are part of a declaration: `requires`, `ensures`, `invariant` and `decreases`. Every contract is
checked at run time by default. Code marked `@total` or `@proved` is also verified statically by
`mizan prove` with an SMT solver, and the examples marked `prove` below are checked that way by the docs'
test run (skipped where no solver is installed).

## Preconditions and postconditions

`requires cond` must hold when the function is called; a failure blames the caller and names the call site.
`ensures cond` must hold when it returns; `result` is the return value. A failure prints the clause and the
values of its variables.

```mizan,panics
fn isqrt(n: Int) -> Int
  requires n >= 0
  ensures result * result <= n and n < (result + 1) * (result + 1)
{
  var r = 0
  while (r + 1) * (r + 1) <= n {
    r += 1
  }
  r
}

fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("${isqrt(17)}")?
  sys.out.print_line("${isqrt(-1)}")
}
```

```output
4
panic: precondition failed: `n >= 0`
  --> docs/reference/contracts.md:28:25
   |
28 |   sys.out.print_line("${isqrt(-1)}")
   |                         ^^^^^^^^^
  = where n = -1
  = the caller of `isqrt` must ensure it (declared at docs/reference/contracts.md:16:12)
```

`old(e)` in an `ensures` clause is the value of `e` when the call started, for `inout` parameters:

```mizan
fn deposit(inout balance: Int, amount: Int)
  requires amount > 0
  ensures balance == old(balance) + amount
{
  balance += amount
}

fn main(sys: System) -> Result[Unit, IoError] {
  var b = 10
  deposit(inout b, amount: 5)
  sys.out.print_line("${b}")
}
```

```output
15
```

## Invariants

A record's `invariant` holds for every value of the type: it is checked when a value is built, by `with`, and
when a field is assigned ([items](items.md#records)). An actor's invariant is checked after every handler
([concurrency](concurrency.md#actors)).

## Loop invariants and measures

A `while` loop may carry `invariant` clauses, checked before every test of the condition, and a `decreases`
measure, which must stay `>= 0` and strictly decrease from one iteration to the next. A recursive function
writes `decreases` among its contracts.

```mizan,panics
fn main(sys: System) -> Result[Unit, IoError] {
  var i = 0
  var n = 3
  while i < 10
    decreases n
  {
    i += 1
  }
  sys.out.print_line("${i}")
}
```

```output
panic: loop measure did not decrease: `n`
  --> docs/reference/contracts.md:81:15
   |
81 |     decreases n
   |               ^
  = where n = 3
  = it was 3 on the previous iteration and is 3 now
```

## Purity

Contracts, invariants, refinement predicates, `assert` and laws may only call pure functions: functions with
no capability among their parameters. Anything else is [M0501](errors.md#m0501). Purity is decided by
types, so it cannot be hidden behind a helper.

```mizan,error=M0501
fn log_and_check(out: Out, x: Int) -> Bool {
  let _ = out.print_line("checking")
  x > 0
}

fn f(out: Out, x: Int) -> Int
  requires log_and_check(out, x: x)
= x

fn main(sys: System) -> Unit {}
```

## Laws

A trait's `law` is an equation every implementation must satisfy. `mizan test` checks each law for every
impl on `Int`, `String`, `Bool` or a non-generic record of those, with 200 generated cases from a fixed seed,
and reports the first counterexample. An impl marked `@proved(laws)` has its laws proved by `mizan prove`
([M0914](errors.md#m0914) when one may not hold).

```mizan,test
trait Monoid {
  fn empty() -> Self
  fn combine(self, other: Self) -> Self
  law identity(a: Self) { Self.empty().combine(a) == a }
  law associative(a: Self, b: Self, c: Self) { a.combine(b).combine(c) == a.combine(b.combine(c)) }
}

impl Monoid for String {
  fn empty() -> String = ""
  fn combine(self, other: String) -> String = self + other
}
```

## Static verification

`@total` on a function or a module line proves termination and that no run-time check can fail: overflow
([M0901](errors.md#m0901)), division by zero ([M0902](errors.md#m0902)), list bounds
([M0903](errors.md#m0903)), refinements ([M0904](errors.md#m0904)), callee preconditions
([M0905](errors.md#m0905)), record invariants ([M0907](errors.md#m0907)), loop invariants
([M0908](errors.md#m0908)) and `assert` ([M0911](errors.md#m0911)). `@proved` adds the function's own
`ensures` ([M0906](errors.md#m0906)). Verification is modular: a call is reasoned about through the callee's
contract, not its body. A failure comes with a counterexample.

Verified code uses a subset of the language; a construct outside it is [M0910](errors.md#m0910), never
skipped. A query the solver cannot decide within its resource limit is [M0912](errors.md#m0912) and is never
counted as proved; no solver is [M0900](errors.md#m0900), and a solver failure [M0913](errors.md#m0913).
Functions that take a capability, such as `main`, are reported and not proved. The details are in
[verification](../verify.md).

```mizan,prove
module bank @proved

record Account {
  balance: Int
  limit: Int
  invariant limit >= 0 and balance >= -limit
}

fn withdraw(a: Account, amount: Int) -> Account
  requires amount > 0 and amount <= 1_000_000
  requires a.balance - amount >= -a.limit
  ensures result.balance == a.balance - amount
{
  a with { balance: a.balance - amount }
}
```

The same function without the overdraft precondition fails twice, each time with a counterexample: the
subtraction may overflow, and the result may break the invariant.

```mizan,prove,error=M0901+M0907
module bank @proved

record Account {
  balance: Int
  limit: Int
  invariant limit >= 0 and balance >= -limit
}

fn withdraw(a: Account, amount: Int) -> Account
  requires amount > 0 and amount <= 1_000_000
  ensures result.balance == a.balance - amount
{
  a with { balance: a.balance - amount }
}
```

```console
$ mizan prove bank.mz
error[M0901]: `a.balance - amount` may overflow Int
  = note: counterexample: a = Account(balance: -9223372036853775809, limit: 9223372036853775809), amount = 1000000
error[M0907]: invariant of `Account` may not hold: `limit >= 0 and balance >= -limit`
  = note: counterexample: a = Account(balance: 0, limit: 0), amount = 1
bank.mz: 3 obligations, 1 proved, 0 cached, 2 failed, 0 unknown (z3)
```

Overflow is the usual surprise:

```mizan,prove,error=M0901
@total fn fact(n: Int) -> Int
  requires n >= 0
  decreases n
{
  if n == 0 { 1 } else { n * fact(n - 1) }
}
```

`--elide-proved-checks` on `run`, `test` and `build` omits the run-time checks of functions whose obligations
are all proved in the proof cache for exactly that source.

## Termination

In verified code every loop needs `decreases` ([M0931](errors.md#m0931)) and so does every recursive function
([M0930](errors.md#m0930)); the measure must be non-negative and decrease on every iteration and every
recursive call ([M0909](errors.md#m0909)). A contract may not call back into its own recursion group
([M0932](errors.md#m0932)).

```mizan,prove
@total fn gcd(a: Int, b: Int) -> Int
  requires a >= 0 and b >= 0
  decreases b
{
  if b == 0 { a } else { gcd(b, b: a % b) }
}
```

```mizan,prove,error=M0930
@total fn forever(n: Int) -> Int = forever(n)
```

## Ghost code and lemmas

`ghost fn` is a pure function used only in proofs: in contracts, `assert`, other ghost functions and lemmas
([M0920](errors.md#m0920) elsewhere), and only in the contracts of `@proved` code ([M0921](errors.md#m0921)
in unverified code). `lemma` is a ghost function that states a fact: its `ensures` is proved once and assumed
wherever the lemma is called as a statement. `mizan run` erases both.

```mizan,prove
module lemmas @proved

ghost fn even(n: Int) -> Bool = n % 2 == 0

lemma sum_of_evens(a: Int, b: Int)
  requires even(a) and even(b)
  ensures even(a + b)
{}

fn add_evens(a: Int, b: Int) -> Int
  requires even(a) and even(b)
  requires 0 <= a and a <= 1000 and 0 <= b and b <= 1000
  ensures even(result)
{
  sum_of_evens(a, b: b)
  a + b
}
```

```mizan,error=M0921
ghost fn positive(n: Int) -> Bool = n > 0

fn f(n: Int) -> Int
  requires positive(n)
= n

fn main(sys: System) -> Unit {}
```
