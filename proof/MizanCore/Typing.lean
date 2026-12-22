import MizanCore.Syntax

/-!
# Mizan Core: subtyping and typing

Subtyping is Mizan's free widening of refinements: `Int[lo..hi] <: Int[lo'..hi']` when
the first range is inside the second (so every range type inside the i64 range is a
subtype of `Int`), lifted through function types (contravariant argument, covariant
result). Records and enums are invariant. Narrowing is never implicit: it needs
`narrow` (traps) or `tryNarrow` (returns a result).

The typing judgment is `HasType Θ Δ Γ e T` where
* `Θ` types the store locations (run time),
* `Δ` types the mutable variables in scope,
* `Γ` types the immutable variables in scope.

Rules whose result type has proper supertypes (ranges, functions) end in a `Sub`
premise ("subsumption at the root"), so inversion is a plain `cases` and general
subsumption is admissible (`HasType.sub`).
-/

namespace MizanCore

inductive Sub : Ty → Ty → Prop
  | refl (T : Ty) : Sub T T
  | trans {S U T : Ty} : Sub S U → Sub U T → Sub S T
  | range {lo hi lo' hi' : Int} : lo' ≤ lo → hi ≤ hi' → Sub (.range lo hi) (.range lo' hi')
  | arrow {A B A' B' : Ty} : Sub A' A → Sub B B' → Sub (.arrow A B) (.arrow A' B')

/-- Types with proper super- or subtypes. -/
def Ty.flex : Ty → Bool
  | .range _ _ => true
  | .arrow _ _ => true
  | _ => false

/-- `bool`, `unit`, records and variants have no proper supertypes. -/
theorem Sub.rigid {S T : Ty} (h : Sub S T) : S.flex = false → T = S := by
  induction h with
  | refl => intro _; rfl
  | trans _ _ ih1 ih2 =>
    intro hf
    have h1 := ih1 hf
    subst h1
    exact ih2 hf
  | range => intro h; cases h
  | arrow => intro h; cases h

theorem Sub.up_range {S T : Ty} (h : Sub S T) :
    ∀ {lo hi : Int}, S = .range lo hi → ∃ lo' hi', T = .range lo' hi' ∧ lo' ≤ lo ∧ hi ≤ hi' := by
  induction h with
  | refl => intro lo hi h; subst h; exact ⟨lo, hi, rfl, Int.le_refl _, Int.le_refl _⟩
  | trans _ _ ih1 ih2 =>
    intro lo hi h
    obtain ⟨a, b, rfl, h1, h2⟩ := ih1 h
    obtain ⟨c, d, rfl, h3, h4⟩ := ih2 rfl
    exact ⟨c, d, rfl, Int.le_trans h3 h1, Int.le_trans h2 h4⟩
  | range h1 h2 => intro lo hi h; cases h; exact ⟨_, _, rfl, h1, h2⟩
  | arrow => intro _ _ h; cases h

theorem Sub.up_arrow {S T : Ty} (h : Sub S T) :
    ∀ {A B : Ty}, S = .arrow A B → ∃ A' B', T = .arrow A' B' ∧ Sub A' A ∧ Sub B B' := by
  induction h with
  | refl => intro A B h; subst h; exact ⟨A, B, rfl, .refl _, .refl _⟩
  | trans _ _ ih1 ih2 =>
    intro A B h
    obtain ⟨A1, B1, rfl, h1, h2⟩ := ih1 h
    obtain ⟨A2, B2, rfl, h3, h4⟩ := ih2 rfl
    exact ⟨A2, B2, rfl, .trans h3 h1, .trans h2 h4⟩
  | range => intro _ _ h; cases h
  | arrow h1 h2 => intro A B h; cases h; exact ⟨_, _, rfl, h1, h2⟩

/-- The typing judgment `HasType Θ Δ Γ e T`. -/
inductive HasType : List Ty → List Ty → List Ty → Tm → Ty → Prop
  | var {Θ Δ Γ : List Ty} {i : Nat} {S T : Ty} :
      Γ[i]? = some S → Sub S T → HasType Θ Δ Γ (.var i) T
  /-- A literal `n` has the singleton range type `Int[n..n]`, hence every range type that
  contains `n` (the compile-time literal check of Mizan). -/
  | lit {Θ Δ Γ : List Ty} {n : Int} {T : Ty} :
      Sub (.range n n) T → HasType Θ Δ Γ (.lit n) T
  | bool {Θ Δ Γ : List Ty} {b : Bool} : HasType Θ Δ Γ (.bool b) .bool
  | unit {Θ Δ Γ : List Ty} : HasType Θ Δ Γ .unit .unit
  | arith {Θ Δ Γ : List Ty} {op : ArithOp} {lo hi : Int} {e1 e2 : Tm} {T : Ty} :
      HasType Θ Δ Γ e1 (.range lo hi) → HasType Θ Δ Γ e2 (.range lo hi) →
      Sub (.range lo hi) T → HasType Θ Δ Γ (.arith op lo hi e1 e2) T
  | cmp {Θ Δ Γ : List Ty} {op : CmpOp} {e1 e2 : Tm} {a b c d : Int} :
      HasType Θ Δ Γ e1 (.range a b) → HasType Θ Δ Γ e2 (.range c d) →
      HasType Θ Δ Γ (.cmp op e1 e2) .bool
  | ite {Θ Δ Γ : List Ty} {c e1 e2 : Tm} {T : Ty} :
      HasType Θ Δ Γ c .bool → HasType Θ Δ Γ e1 T → HasType Θ Δ Γ e2 T →
      HasType Θ Δ Γ (.ite c e1 e2) T
  | letIn {Θ Δ Γ : List Ty} {e1 e2 : Tm} {S T : Ty} :
      HasType Θ Δ Γ e1 S → HasType Θ Δ (S :: Γ) e2 T → HasType Θ Δ Γ (.letIn e1 e2) T
  | seq {Θ Δ Γ : List Ty} {e1 e2 : Tm} {S T : Ty} :
      HasType Θ Δ Γ e1 S → HasType Θ Δ Γ e2 T → HasType Θ Δ Γ (.seq e1 e2) T
  /-- Function bodies and contracts see no store locations and no mutable variables:
  closures capture by value, and contracts are pure. -/
  | fn {Θ Δ Γ : List Ty} {T1 T2 T : Ty} {pre post body : Tm} :
      HasType [] [] (T1 :: Γ) pre .bool →
      HasType [] [] (T2 :: T1 :: Γ) post .bool →
      HasType [] [] (T1 :: .arrow T1 T2 :: Γ) body T2 →
      Sub (.arrow T1 T2) T → HasType Θ Δ Γ (.fn T1 T2 pre post body) T
  | app {Θ Δ Γ : List Ty} {f a : Tm} {A B T : Ty} :
      HasType Θ Δ Γ f (.arrow A B) → HasType Θ Δ Γ a A → Sub B T → HasType Θ Δ Γ (.app f a) T
  | record {Θ Δ Γ : List Ty} {es : List Tm} {Ts : List Ty} :
      es.length = Ts.length →
      (∀ (i : Nat) (e : Tm) (S : Ty), es[i]? = some e → Ts[i]? = some S → HasType Θ Δ Γ e S) →
      HasType Θ Δ Γ (.record es) (.record Ts)
  | proj {Θ Δ Γ : List Ty} {i : Nat} {e : Tm} {Ts : List Ty} {S T : Ty} :
      HasType Θ Δ Γ e (.record Ts) → Ts[i]? = some S → Sub S T → HasType Θ Δ Γ (.proj i e) T
  | upd {Θ Δ Γ : List Ty} {i : Nat} {e1 e2 : Tm} {Ts : List Ty} {S : Ty} :
      HasType Θ Δ Γ e1 (.record Ts) → Ts[i]? = some S → HasType Θ Δ Γ e2 S →
      HasType Θ Δ Γ (.upd i e1 e2) (.record Ts)
  | inj {Θ Δ Γ : List Ty} {Ts : List Ty} {i : Nat} {e : Tm} {S : Ty} :
      Ts[i]? = some S → HasType Θ Δ Γ e S → HasType Θ Δ Γ (.inj Ts i e) (.variant Ts)
  /-- Exhaustiveness is part of typing: exactly one arm per case of the enum. -/
  | case {Θ Δ Γ : List Ty} {e : Tm} {arms : List Tm} {Ts : List Ty} {T : Ty} :
      HasType Θ Δ Γ e (.variant Ts) → arms.length = Ts.length →
      (∀ (i : Nat) (a : Tm) (S : Ty), arms[i]? = some a → Ts[i]? = some S →
        HasType Θ Δ (S :: Γ) a T) →
      HasType Θ Δ Γ (.case e arms) T
  | narrow {Θ Δ Γ : List Ty} {lo hi a b : Int} {e : Tm} {T : Ty} :
      HasType Θ Δ Γ e (.range a b) → Sub (.range lo hi) T → HasType Θ Δ Γ (.narrow lo hi e) T
  | tryNarrow {Θ Δ Γ : List Ty} {lo hi a b : Int} {e : Tm} :
      HasType Θ Δ Γ e (.range a b) → HasType Θ Δ Γ (.tryNarrow lo hi e) (.checkResult lo hi)
  | trap {Θ Δ Γ : List Ty} {T : Ty} : HasType Θ Δ Γ .trap T
  | ens {Θ Δ Γ : List Ty} {p e : Tm} {S T : Ty} :
      HasType Θ Δ Γ e S → HasType Θ Δ (S :: Γ) p .bool → Sub S T → HasType Θ Δ Γ (.ens p e) T
  | mvar {Θ Δ Γ : List Ty} {k : Nat} {S T : Ty} :
      Δ[k]? = some S → Sub S T → HasType Θ Δ Γ (.mvar k) T
  /-- Assignment takes a value of the variable's own type: assigning to a range-typed
  variable needs a `narrow` (a checked assignment) unless the value's type is already
  inside the range. -/
  | massign {Θ Δ Γ : List Ty} {k : Nat} {e : Tm} {S : Ty} :
      Δ[k]? = some S → HasType Θ Δ Γ e S → HasType Θ Δ Γ (.massign k e) .unit
  | declVar {Θ Δ Γ : List Ty} {init body : Tm} {S T : Ty} :
      HasType Θ Δ Γ init S → HasType Θ (S :: Δ) Γ body T → HasType Θ Δ Γ (.declVar init body) T
  | while_ {Θ Δ Γ : List Ty} {c body : Tm} :
      HasType Θ Δ Γ c .bool → HasType Θ Δ Γ body .unit → HasType Θ Δ Γ (.while_ c body) .unit
  | loc {Θ Δ Γ : List Ty} {l : Nat} {S T : Ty} :
      Θ[l]? = some S → Sub S T → HasType Θ Δ Γ (.loc l) T
  | lassign {Θ Δ Γ : List Ty} {l : Nat} {e : Tm} {S : Ty} :
      Θ[l]? = some S → HasType Θ Δ Γ e S → HasType Θ Δ Γ (.lassign l e) .unit

/-- Subsumption is admissible. -/
theorem HasType.sub {Θ Δ Γ : List Ty} {e : Tm} {S : Ty} (h : HasType Θ Δ Γ e S) :
    ∀ {T : Ty}, Sub S T → HasType Θ Δ Γ e T := by
  induction h with
  | var h1 h2 => exact fun hs => .var h1 (.trans h2 hs)
  | lit h1 => exact fun hs => .lit (.trans h1 hs)
  | bool => intro T hs; rw [Sub.rigid hs rfl]; exact .bool
  | unit => intro T hs; rw [Sub.rigid hs rfl]; exact .unit
  | arith h1 h2 h3 => exact fun hs => .arith h1 h2 (.trans h3 hs)
  | cmp h1 h2 => intro T hs; rw [Sub.rigid hs rfl]; exact .cmp h1 h2
  | ite h1 _ _ _ ih2 ih3 => exact fun hs => .ite h1 (ih2 hs) (ih3 hs)
  | letIn h1 _ _ ih2 => exact fun hs => .letIn h1 (ih2 hs)
  | seq h1 _ _ ih2 => exact fun hs => .seq h1 (ih2 hs)
  | fn h1 h2 h3 h4 => exact fun hs => .fn h1 h2 h3 (.trans h4 hs)
  | app h1 h2 h3 => exact fun hs => .app h1 h2 (.trans h3 hs)
  | record h1 h2 => intro T hs; rw [Sub.rigid hs rfl]; exact .record h1 h2
  | proj h1 h2 h3 => exact fun hs => .proj h1 h2 (.trans h3 hs)
  | upd h1 h2 h3 => intro T hs; rw [Sub.rigid hs rfl]; exact .upd h1 h2 h3
  | inj h1 h2 => intro T hs; rw [Sub.rigid hs rfl]; exact .inj h1 h2
  | case h1 h2 _ _ ih3 => exact fun hs => .case h1 h2 (fun i a S ha hS => ih3 i a S ha hS hs)
  | narrow h1 h2 => exact fun hs => .narrow h1 (.trans h2 hs)
  | tryNarrow h1 => intro T hs; rw [Sub.rigid hs rfl]; exact .tryNarrow h1
  | trap => exact fun _ => .trap
  | ens h1 h2 h3 => exact fun hs => .ens h1 h2 (.trans h3 hs)
  | mvar h1 h2 => exact fun hs => .mvar h1 (.trans h2 hs)
  | massign h1 h2 => intro T hs; rw [Sub.rigid hs rfl]; exact .massign h1 h2
  | declVar h1 _ _ ih2 => exact fun hs => .declVar h1 (ih2 hs)
  | while_ h1 h2 => intro T hs; rw [Sub.rigid hs rfl]; exact .while_ h1 h2
  | loc h1 h2 => exact fun hs => .loc h1 (.trans h2 hs)
  | lassign h1 h2 => intro T hs; rw [Sub.rigid hs rfl]; exact .lassign h1 h2

/-- A term that has type `T` in every context: what a closed, location-free value is. -/
def Closed (v : Tm) (T : Ty) : Prop := ∀ Θ Δ Γ, HasType Θ Δ Γ v T

end MizanCore
