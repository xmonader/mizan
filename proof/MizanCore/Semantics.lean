import MizanCore.Typing

/-!
# Mizan Core: small-step semantics (the Checked level)

A configuration is a store `σ` (the values of the `var` locals allocated so far) and a
term. Evaluation is call-by-value, left to right, through one-layer evaluation frames.
Every check that the Checked level performs at run time (overflow, division by zero,
range narrowing, `requires`, `ensures`) steps to `trap` when it fails, and `trap`
propagates through every frame to the top. This is a Mizan panic: it ends the program
(the task), and it cannot be caught.
-/

namespace MizanCore

abbrev Store := List Tm

/-- Evaluation frames: a term with one hole in evaluation position. -/
inductive Frame where
  | arithL (op : ArithOp) (lo hi : Int) (e2 : Tm)
  | arithR (op : ArithOp) (lo hi : Int) (v1 : Tm)
  | cmpL (op : CmpOp) (e2 : Tm)
  | cmpR (op : CmpOp) (v1 : Tm)
  | ite (e1 e2 : Tm)
  | letIn (e2 : Tm)
  | seq (e2 : Tm)
  | appL (a : Tm)
  | appR (f : Tm)
  | record (vs rest : List Tm)
  | proj (i : Nat)
  | updL (i : Nat) (e2 : Tm)
  | updR (i : Nat) (v1 : Tm)
  | inj (Ts : List Ty) (i : Nat)
  | case (arms : List Tm)
  | narrow (lo hi : Int)
  | tryNarrow (lo hi : Int)
  | ens (p : Tm)
  | declVar (body : Tm)
  | lassign (l : Nat)

def Frame.plug : Frame → Tm → Tm
  | .arithL op lo hi e2, e => .arith op lo hi e e2
  | .arithR op lo hi v1, e => .arith op lo hi v1 e
  | .cmpL op e2, e => .cmp op e e2
  | .cmpR op v1, e => .cmp op v1 e
  | .ite e1 e2, e => .ite e e1 e2
  | .letIn e2, e => .letIn e e2
  | .seq e2, e => .seq e e2
  | .appL a, e => .app e a
  | .appR f, e => .app f e
  | .record vs rest, e => .record (vs ++ e :: rest)
  | .proj i, e => .proj i e
  | .updL i e2, e => .upd i e e2
  | .updR i v1, e => .upd i v1 e
  | .inj Ts i, e => .inj Ts i e
  | .case arms, e => .case e arms
  | .narrow lo hi, e => .narrow lo hi e
  | .tryNarrow lo hi, e => .tryNarrow lo hi e
  | .ens p, e => .ens p e
  | .declVar body, e => .declVar e body
  | .lassign l, e => .lassign l e

/-- Left-to-right order: everything to the left of the hole is already a value. -/
def Frame.WF : Frame → Prop
  | .arithR _ _ _ v1 => IsValue v1
  | .cmpR _ v1 => IsValue v1
  | .appR f => IsValue f
  | .updR _ v1 => IsValue v1
  | .record vs _ => ∀ v ∈ vs, IsValue v
  | _ => True

/-- The result of a range check: the literal if it is inside `[lo, hi]`, else `trap`.
`none` (division by zero) also traps. -/
def checkRange (lo hi : Int) : Option Int → Tm
  | some n => if lo ≤ n ∧ n ≤ hi then .lit n else .trap
  | none => .trap

/-- The result of `Int[lo..hi].check(n)`. -/
def checkResult (lo hi n : Int) : Tm :=
  if lo ≤ n ∧ n ≤ hi then .inj [.range lo hi, .unit] 0 (.lit n)
  else .inj [.range lo hi, .unit] 1 .unit

/-- A call of `fn self(x) requires pre ensures post { body }` on the argument `v`:
check `pre[x := v]`, run `body[x := v, self := f]`, then check `post[x := v]` on the
result; a failed contract traps. -/
def callBody (T1 T2 : Ty) (pre post body v : Tm) : Tm :=
  .ite (subst 0 v pre)
    (.ens (subst 1 v post) (subst 0 (.fn T1 T2 pre post body) (subst 0 v body)))
    .trap

/-- Head reductions: one rule per construct, with every operand already a value. -/
inductive Head : Store → Tm → Store → Tm → Prop
  | arith {σ : Store} {op : ArithOp} {lo hi a b : Int} :
      Head σ (.arith op lo hi (.lit a) (.lit b)) σ (checkRange lo hi (op.eval lo hi a b))
  | cmp {σ : Store} {op : CmpOp} {a b : Int} :
      Head σ (.cmp op (.lit a) (.lit b)) σ (.bool (op.eval a b))
  | iteT {σ : Store} {e1 e2 : Tm} : Head σ (.ite (.bool true) e1 e2) σ e1
  | iteF {σ : Store} {e1 e2 : Tm} : Head σ (.ite (.bool false) e1 e2) σ e2
  | letIn {σ : Store} {v e : Tm} : IsValue v → Head σ (.letIn v e) σ (subst 0 v e)
  | seq {σ : Store} {v e : Tm} : IsValue v → Head σ (.seq v e) σ e
  | app {σ : Store} {T1 T2 : Ty} {pre post body v : Tm} :
      IsValue v → Head σ (.app (.fn T1 T2 pre post body) v) σ (callBody T1 T2 pre post body v)
  | proj {σ : Store} {i : Nat} {vs : List Tm} {v : Tm} :
      IsValue (.record vs) → vs[i]? = some v → Head σ (.proj i (.record vs)) σ v
  | upd {σ : Store} {i : Nat} {vs : List Tm} {v : Tm} :
      IsValue (.record vs) → IsValue v → i < vs.length →
      Head σ (.upd i (.record vs) v) σ (.record (vs.set i v))
  | case {σ : Store} {Ts : List Ty} {i : Nat} {v a : Tm} {arms : List Tm} :
      IsValue v → arms[i]? = some a → Head σ (.case (.inj Ts i v) arms) σ (subst 0 v a)
  | narrow {σ : Store} {lo hi n : Int} :
      Head σ (.narrow lo hi (.lit n)) σ (checkRange lo hi (some n))
  | tryNarrow {σ : Store} {lo hi n : Int} :
      Head σ (.tryNarrow lo hi (.lit n)) σ (checkResult lo hi n)
  /-- `ensures`: keep the result if `post[result := v]` holds, else trap. -/
  | ens {σ : Store} {p v : Tm} : IsValue v → Head σ (.ens p v) σ (.ite (subst 0 v p) v .trap)
  /-- Reading a variable copies its value out of the store. -/
  | loc {σ : Store} {l : Nat} {v : Tm} : σ[l]? = some v → Head σ (.loc l) σ v
  /-- Assignment replaces the value in exactly one slot. -/
  | lassign {σ : Store} {l : Nat} {v : Tm} :
      IsValue v → l < σ.length → Head σ (.lassign l v) (σ.set l v) .unit
  /-- `var x = v; body` allocates a fresh slot for `x`. -/
  | declVar {σ : Store} {v body : Tm} :
      IsValue v → Head σ (.declVar v body) (σ ++ [v]) (substM 0 σ.length body)
  | while_ {σ : Store} {c b : Tm} :
      Head σ (.while_ c b) σ (.ite c (.seq b (.while_ c b)) .unit)

/-- One step of the Checked-level semantics: a head reduction inside any number of
evaluation frames, or a trap propagating out of a frame. -/
inductive Step : Store → Tm → Store → Tm → Prop
  | ctx {σ σ' : Store} {e e' : Tm} {F : Frame} :
      F.WF → Step σ e σ' e' → Step σ (F.plug e) σ' (F.plug e')
  /-- Traps propagate. -/
  | trap {σ : Store} {F : Frame} : F.WF → Step σ (F.plug .trap) σ .trap
  | head {σ σ' : Store} {e e' : Tm} : Head σ e σ' e' → Step σ e σ' e'

/-- Reflexive-transitive closure. -/
inductive Steps : Store → Tm → Store → Tm → Prop
  | refl {σ : Store} {e : Tm} : Steps σ e σ e
  | step {σ σ' σ'' : Store} {e e' e'' : Tm} :
      Step σ e σ' e' → Steps σ' e' σ'' e'' → Steps σ e σ'' e''

/-- A store agrees with the store typing `Θ`: one value per location, each closed and
of its location's type. -/
def StoreTyped (Θ : List Ty) (σ : Store) : Prop :=
  σ.length = Θ.length ∧
  ∀ (l : Nat) (v : Tm) (S : Ty), σ[l]? = some v → Θ[l]? = some S → IsValue v ∧ Closed v S

end MizanCore
