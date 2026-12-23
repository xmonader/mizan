/-!
# Mizan Core: syntax

Mizan Core is the typed, desugared calculus that surface Mizan is translated into
(see `docs/DESIGN.md`, "Type system": "the core calculus (Mizan Core, the IR after macro
expansion and desugaring) gets a mechanized type-soundness proof in Lean 4").

Binding uses de Bruijn indices. There are two independent index spaces:

* immutable variables (`var i`): function parameters, `let`, match arms, and the `result`
  of an `ensures` clause;
* mutable variables (`mvar k`): Mizan `var` locals, introduced by `declVar`.

At run time a mutable variable is replaced by a store location (`loc l`), so the running
program never mentions `mvar`. Values never contain locations (see `NoAlias.lean`).
-/

namespace MizanCore

/-- Smallest and largest `Int` (Mizan's `Int` is 64-bit signed). -/
def i64Min : Int := -9223372036854775808
def i64Max : Int := 9223372036854775807

/-- Types. `range lo hi` is the range type `Int[lo..hi]` (inclusive). Mizan's `Int` is
the range of a signed 64-bit integer, and sized integers (`Int8`, `UInt16`, ...) and
`range` aliases (`type Percent = Int range 0..=100`) are ranges too. -/
inductive Ty where
  | range (lo hi : Int)
  | bool
  | unit
  /-- Function type. Contracts are not part of the type: they are checked at run time. -/
  | arrow (dom cod : Ty)
  /-- Record (product) type; fields are addressed by position after name resolution. -/
  | record (fields : List Ty)
  /-- Variant (enum) type; each case carries one payload (`unit` or a record for
  zero or several fields). -/
  | variant (cases : List Ty)
  deriving Inhabited

/-- `Int` is `Int[-2^63 .. 2^63-1]`. -/
abbrev Ty.int : Ty := .range i64Min i64Max

/-- The type of `T.check(x)` for a range type `T = Int[lo..hi]`: Ok(value) or Err(unit). -/
abbrev Ty.checkResult (lo hi : Int) : Ty := .variant [.range lo hi, .unit]

/-- Checked arithmetic operators. Mizan's wrapping and saturating operators (`+%`, `+|`)
are deliberately not modelled: in Core every operator is checked. -/
inductive ArithOp where
  | add | sub | mul | div | rem
  deriving DecidableEq

/-- Result of an operator computed at the range `Int[lo..hi]`, before the range check of the
result; `none` for division or remainder by zero. Division truncates toward zero, as Rust's
`checked_div`/`checked_rem` do. Remainder also fails when the quotient of the same division
is outside `[lo, hi]`: at `Int` that is exactly `Int.min % -1`, which Rust's `checked_rem`
reports as overflow (the mathematical remainder there is `0`). -/
def ArithOp.eval (lo hi : Int) : ArithOp → Int → Int → Option Int
  | .add, a, b => some (a + b)
  | .sub, a, b => some (a - b)
  | .mul, a, b => some (a * b)
  | .div, a, b => if b = 0 then none else some (a.tdiv b)
  | .rem, a, b =>
      if b = 0 then none
      else if lo ≤ a.tdiv b ∧ a.tdiv b ≤ hi then some (a.tmod b) else none

inductive CmpOp where
  | lt | le | gt | ge | eq | ne
  deriving DecidableEq

def CmpOp.eval : CmpOp → Int → Int → Bool
  | .lt, a, b => decide (a < b)
  | .le, a, b => decide (a ≤ b)
  | .gt, a, b => decide (a > b)
  | .ge, a, b => decide (a ≥ b)
  | .eq, a, b => decide (a = b)
  | .ne, a, b => decide (a ≠ b)

/-- Terms. -/
inductive Tm where
  /-- Immutable variable (de Bruijn index). -/
  | var (i : Nat)
  | lit (n : Int)
  | bool (b : Bool)
  | unit
  /-- `e1 op e2` computed at the range type `Int[lo..hi]`: traps on overflow
  (a result outside `[lo, hi]`) and on division by zero. -/
  | arith (op : ArithOp) (lo hi : Int) (e1 e2 : Tm)
  | cmp (op : CmpOp) (e1 e2 : Tm)
  | ite (c e1 e2 : Tm)
  /-- `let x = e1; e2` (binds `var 0` in `e2`). -/
  | letIn (e1 e2 : Tm)
  /-- `e1; e2` -/
  | seq (e1 e2 : Tm)
  /-- `fn self(x: dom) -> cod requires pre ensures post { body }`.
  In `body`, `var 0` is the parameter and `var 1` is the function itself (recursion);
  in `pre`, `var 0` is the parameter; in `post`, `var 0` is `result` and `var 1` the
  parameter. Top-level functions and lambdas are both `fn` (a lambda ignores `var 1`). -/
  | fn (dom cod : Ty) (pre post body : Tm)
  | app (f a : Tm)
  | record (es : List Tm)
  /-- Field access `e.i`. -/
  | proj (i : Nat) (e : Tm)
  /-- Functional update `e1 with { i: e2 }`. -/
  | upd (i : Nat) (e1 e2 : Tm)
  /-- Enum constructor number `i` of the variant type `variant Ts`. -/
  | inj (Ts : List Ty) (i : Nat) (e : Tm)
  /-- `match e { ... }`: one arm per case, in order; arm `i` binds the payload as `var 0`. -/
  | case (e : Tm) (arms : List Tm)
  /-- Checked narrowing to `Int[lo..hi]`: traps when out of range
  (Checked level: "refinement violated"). -/
  | narrow (lo hi : Int) (e : Tm)
  /-- `Int[lo..hi].check(e)`: returns `Ok(v)` (case 0) or `Err(())` (case 1). -/
  | tryNarrow (lo hi : Int) (e : Tm)
  /-- A defined runtime error (Mizan "panic"): overflow, division by zero, a failed
  range check or a failed contract. -/
  | trap
  /-- Run-time `ensures` check: evaluate `e` to `v`, then check `p[result := v]`.
  Produced by function calls; `var 0` in `p` is `result`. -/
  | ens (p e : Tm)
  /-- Mutable variable (de Bruijn index into the `var` locals in scope). -/
  | mvar (k : Nat)
  /-- `x = e` for a mutable variable `x`. -/
  | massign (k : Nat) (e : Tm)
  /-- `var x = init; body` (binds `mvar 0` in `body`). -/
  | declVar (init body : Tm)
  | while_ (c body : Tm)
  /-- Run time only: store location `l`. -/
  | loc (l : Nat)
  /-- Run time only: assignment to store location `l`. -/
  | lassign (l : Nat) (e : Tm)
  deriving Inhabited

/-- Values. A record or enum value is built from values; functions are values. -/
inductive IsValue : Tm → Prop
  | lit (n : Int) : IsValue (.lit n)
  | bool (b : Bool) : IsValue (.bool b)
  | unit : IsValue .unit
  | fn (T1 T2 : Ty) (pre post body : Tm) : IsValue (.fn T1 T2 pre post body)
  | record (es : List Tm) : (∀ e ∈ es, IsValue e) → IsValue (.record es)
  | inj (Ts : List Ty) (i : Nat) (v : Tm) : IsValue v → IsValue (.inj Ts i v)

/-- Substitute the closed value `v` for immutable variable `k`; variables above `k` move
down by one. No shifting of `v` is needed because the values we substitute are closed. -/
def subst (k : Nat) (v : Tm) : Tm → Tm
  | .var i => if i < k then .var i else if i = k then v else .var (i - 1)
  | .lit n => .lit n
  | .bool b => .bool b
  | .unit => .unit
  | .arith op lo hi a b => .arith op lo hi (subst k v a) (subst k v b)
  | .cmp op a b => .cmp op (subst k v a) (subst k v b)
  | .ite c a b => .ite (subst k v c) (subst k v a) (subst k v b)
  | .letIn a b => .letIn (subst k v a) (subst (k + 1) v b)
  | .seq a b => .seq (subst k v a) (subst k v b)
  | .fn T1 T2 pre post body =>
      .fn T1 T2 (subst (k + 1) v pre) (subst (k + 2) v post) (subst (k + 2) v body)
  | .app f a => .app (subst k v f) (subst k v a)
  | .record es => .record (es.map (subst k v))
  | .proj i e => .proj i (subst k v e)
  | .upd i a b => .upd i (subst k v a) (subst k v b)
  | .inj Ts i e => .inj Ts i (subst k v e)
  | .case e arms => .case (subst k v e) (arms.map (subst (k + 1) v))
  | .narrow lo hi e => .narrow lo hi (subst k v e)
  | .tryNarrow lo hi e => .tryNarrow lo hi (subst k v e)
  | .trap => .trap
  | .ens p e => .ens (subst (k + 1) v p) (subst k v e)
  | .mvar j => .mvar j
  | .massign j e => .massign j (subst k v e)
  | .declVar a b => .declVar (subst k v a) (subst k v b)
  | .while_ c b => .while_ (subst k v c) (subst k v b)
  | .loc l => .loc l
  | .lassign l e => .lassign l (subst k v e)

/-- Replace mutable variable `k` by store location `l`. Function bodies are left alone:
they cannot mention the mutable variables of the enclosing scope (closures capture by
value, so a surface closure that reads `x` is desugared to read an immutable copy). -/
def substM (k l : Nat) : Tm → Tm
  | .var i => .var i
  | .lit n => .lit n
  | .bool b => .bool b
  | .unit => .unit
  | .arith op lo hi a b => .arith op lo hi (substM k l a) (substM k l b)
  | .cmp op a b => .cmp op (substM k l a) (substM k l b)
  | .ite c a b => .ite (substM k l c) (substM k l a) (substM k l b)
  | .letIn a b => .letIn (substM k l a) (substM k l b)
  | .seq a b => .seq (substM k l a) (substM k l b)
  | .fn T1 T2 pre post body => .fn T1 T2 pre post body
  | .app f a => .app (substM k l f) (substM k l a)
  | .record es => .record (es.map (substM k l))
  | .proj i e => .proj i (substM k l e)
  | .upd i a b => .upd i (substM k l a) (substM k l b)
  | .inj Ts i e => .inj Ts i (substM k l e)
  | .case e arms => .case (substM k l e) (arms.map (substM k l))
  | .narrow lo hi e => .narrow lo hi (substM k l e)
  | .tryNarrow lo hi e => .tryNarrow lo hi (substM k l e)
  | .trap => .trap
  | .ens p e => .ens (substM k l p) (substM k l e)
  | .mvar j => if j < k then .mvar j else if j = k then .loc l else .mvar (j - 1)
  | .massign j e =>
      if j < k then .massign j (substM k l e)
      else if j = k then .lassign l (substM k l e)
      else .massign (j - 1) (substM k l e)
  | .declVar a b => .declVar (substM k l a) (substM (k + 1) l b)
  | .while_ c b => .while_ (substM k l c) (substM k l b)
  | .loc l' => .loc l'
  | .lassign l' e => .lassign l' (substM k l e)

/-- Does a term mention no store location? (`true` for every source program.) -/
def Tm.locFree : Tm → Bool
  | .var _ | .lit _ | .bool _ | .unit | .trap | .mvar _ => true
  | .arith _ _ _ a b | .cmp _ a b | .seq a b | .app a b | .upd _ a b | .letIn a b
  | .ens a b | .declVar a b | .while_ a b => a.locFree && b.locFree
  | .ite c a b => c.locFree && a.locFree && b.locFree
  | .fn _ _ pre post body => pre.locFree && post.locFree && body.locFree
  | .record es => (es.map Tm.locFree).all id
  | .proj _ e | .inj _ _ e | .narrow _ _ e | .tryNarrow _ _ e | .massign _ e => e.locFree
  | .case e arms => e.locFree && (arms.map Tm.locFree).all id
  | .loc _ => false
  | .lassign _ _ => false

end MizanCore
