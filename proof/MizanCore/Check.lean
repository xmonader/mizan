import MizanCore.Exec

/-!
# An executable type checker for Mizan Core

`typeOf? Θ Δ Γ e` computes a type for `e`, or fails. It is proved sound with respect to the
declarative rules of `Typing.lean` (`typeOf?_sound`): every type it returns is derivable. It
is not proved complete; it is algorithmic where the rules are declarative:

* it computes the least type of literals (`Int[n..n]`) and joins the types of `if` and
  `match` branches (range hull; function types must have equal domains);
* `trap` has every type: the checker reports it as "bottom" (`none` inside the result);
* where a rule needs the exact type of a subterm (a scrutinee, a record operand, a `let`
  initializer), a bottom subterm is rejected.

`checkProgram e` checks a closed source program: `WellTypedProgram e T` for the returned `T`
(`checkProgram_sound`).
-/

namespace MizanCore

/-! ## Decidable structure on types -/

mutual
def Ty.beq : Ty → Ty → Bool
  | .range a b, .range c d => decide (a = c) && decide (b = d)
  | .bool, .bool => true
  | .unit, .unit => true
  | .arrow a b, .arrow c d => Ty.beq a c && Ty.beq b d
  | .record xs, .record ys => Ty.beqList xs ys
  | .variant xs, .variant ys => Ty.beqList xs ys
  | _, _ => false

def Ty.beqList : List Ty → List Ty → Bool
  | [], [] => true
  | x :: xs, y :: ys => Ty.beq x y && Ty.beqList xs ys
  | _, _ => false
end

mutual
theorem Ty.beq_sound : (a b : Ty) → Ty.beq a b = true → a = b
  | .range a b, .range c d, h => by simp [Ty.beq] at h; rw [h.1, h.2]
  | .bool, .bool, _ => rfl
  | .unit, .unit, _ => rfl
  | .arrow a b, .arrow c d, h => by
    simp only [Ty.beq, Bool.and_eq_true] at h
    rw [Ty.beq_sound a c h.1, Ty.beq_sound b d h.2]
  | .record xs, .record ys, h => by
    simp only [Ty.beq] at h; rw [Ty.beqList_sound xs ys h]
  | .variant xs, .variant ys, h => by
    simp only [Ty.beq] at h; rw [Ty.beqList_sound xs ys h]
  | .range .., .bool, h | .range .., .unit, h | .range .., .arrow .., h | .range .., .record _, h
  | .range .., .variant _, h | .bool, .range .., h | .bool, .unit, h | .bool, .arrow .., h
  | .bool, .record _, h | .bool, .variant _, h | .unit, .range .., h | .unit, .bool, h
  | .unit, .arrow .., h | .unit, .record _, h | .unit, .variant _, h | .arrow .., .range .., h
  | .arrow .., .bool, h | .arrow .., .unit, h | .arrow .., .record _, h | .arrow .., .variant _, h
  | .record _, .range .., h | .record _, .bool, h | .record _, .unit, h | .record _, .arrow .., h
  | .record _, .variant _, h | .variant _, .range .., h | .variant _, .bool, h
  | .variant _, .unit, h | .variant _, .arrow .., h | .variant _, .record _, h => by
    simp [Ty.beq] at h

theorem Ty.beqList_sound : (xs ys : List Ty) → Ty.beqList xs ys = true → xs = ys
  | [], [], _ => rfl
  | x :: xs, y :: ys, h => by
    simp only [Ty.beqList, Bool.and_eq_true] at h
    rw [Ty.beq_sound x y h.1, Ty.beqList_sound xs ys h.2]
  | [], _ :: _, h | _ :: _, [], h => by simp [Ty.beqList] at h
end

/-- Decides a sufficient condition for `Sub`: range inclusion, through function types. -/
def subTy : Ty → Ty → Bool
  | .range a b, .range c d => decide (c ≤ a) && decide (b ≤ d)
  | .arrow a b, .arrow c d => subTy c a && subTy b d
  | .range _ _, _ => false
  | .arrow _ _, _ => false
  | s, t => Ty.beq s t
termination_by S T => sizeOf S + sizeOf T
decreasing_by all_goals simp_wf; omega

theorem subTy_sound : (S T : Ty) → subTy S T = true → Sub S T
  | .range a b, .range c d, h => by
    simp only [subTy, Bool.and_eq_true, decide_eq_true_eq] at h
    exact .range h.1 h.2
  | .arrow a b, .arrow c d, h => by
    simp only [subTy, Bool.and_eq_true] at h
    exact .arrow (subTy_sound c a h.1) (subTy_sound b d h.2)
  | .range .., .bool, h | .range .., .unit, h | .range .., .arrow .., h | .range .., .record _, h
  | .range .., .variant _, h | .arrow .., .range .., h | .arrow .., .bool, h | .arrow .., .unit, h
  | .arrow .., .record _, h | .arrow .., .variant _, h => by simp [subTy] at h
  | .bool, t, h | .unit, t, h | .record _, t, h | .variant _, t, h => by
    simp only [subTy] at h
    rw [← Ty.beq_sound _ _ h]; exact .refl _
termination_by S T => sizeOf S + sizeOf T
decreasing_by all_goals simp_wf; omega

/-- An upper bound of two types, if one exists in this simple form. -/
def join? : Ty → Ty → Option Ty
  | .range a b, .range c d => some (.range (min a c) (max b d))
  | .arrow a b, .arrow c d =>
      if Ty.beq a c then (join? b d).map (.arrow a ·) else none
  | s, t => if subTy s t then some t else if subTy t s then some s else none

theorem join?_sound : (S T J : Ty) → join? S T = some J → Sub S J ∧ Sub T J
  | .range a b, .range c d, J, h => by
    simp only [join?, Option.some.injEq] at h
    subst h
    exact ⟨.range (Int.min_le_left a c) (Int.le_max_left b d),
           .range (Int.min_le_right a c) (Int.le_max_right b d)⟩
  | .arrow a b, .arrow c d, J, h => by
    simp only [join?] at h
    split at h
    · rename_i hac
      cases hj : join? b d with
      | none => rw [hj] at h; cases h
      | some K =>
        rw [hj] at h
        simp only [Option.map_some, Option.some.injEq] at h
        subst h
        have hac' := Ty.beq_sound a c hac
        subst hac'
        obtain ⟨h1, h2⟩ := join?_sound b d K hj
        exact ⟨.arrow (.refl _) h1, .arrow (.refl _) h2⟩
    · cases h
  | .range a b, .bool, J, h | .range a b, .unit, J, h | .range a b, .arrow _ _, J, h
  | .range a b, .record _, J, h | .range a b, .variant _, J, h
  | .arrow a b, .range _ _, J, h | .arrow a b, .bool, J, h | .arrow a b, .unit, J, h
  | .arrow a b, .record _, J, h | .arrow a b, .variant _, J, h
  | .bool, _, J, h | .unit, _, J, h | .record _, _, J, h | .variant _, _, J, h => by
    simp only [join?] at h
    split at h
    · cases h; exact ⟨subTy_sound _ _ ‹_›, .refl _⟩
    · split at h
      · cases h; exact ⟨.refl _, subTy_sound _ _ ‹_›⟩
      · cases h

/-! ## Types with a bottom -/

/-- A checker type: `none` is bottom (the type of `trap`, which has every type). -/
abbrev TyB := Option Ty

/-- What a checker type promises about a term. -/
def HasTyB (Θ Δ Γ : List Ty) (e : Tm) : TyB → Prop
  | none => ∀ T, HasType Θ Δ Γ e T
  | some T => HasType Θ Δ Γ e T

/-- Can a term of checker type `t` be used at `T`? -/
def fits : TyB → Ty → Bool
  | none, _ => true
  | some S, T => subTy S T

theorem fits_sound {Θ Δ Γ : List Ty} {e : Tm} {t : TyB} {T : Ty} (h : HasTyB Θ Δ Γ e t)
    (hf : fits t T = true) : HasType Θ Δ Γ e T := by
  cases t with
  | none => exact h T
  | some S => exact HasType.sub h (subTy_sound S T hf)

def joinB : TyB → TyB → Option TyB
  | none, t => some t
  | t, none => some t
  | some a, some b => (join? a b).map some

theorem joinB_left {Θ Δ Γ : List Ty} {e : Tm} {t t' j : TyB} (h : HasTyB Θ Δ Γ e t)
    (hj : joinB t t' = some j) : HasTyB Θ Δ Γ e j := by
  cases t with
  | none =>
    cases j with
    | none => exact h
    | some J => exact h J
  | some a =>
    cases t' with
    | none => simp only [joinB, Option.some.injEq] at hj; subst hj; exact h
    | some b =>
      simp only [joinB] at hj
      cases hab : join? a b with
      | none => rw [hab] at hj; cases hj
      | some J =>
        rw [hab] at hj; simp only [Option.map_some, Option.some.injEq] at hj; subst hj
        exact HasType.sub h (join?_sound a b J hab).1

theorem joinB_right {Θ Δ Γ : List Ty} {e : Tm} {t t' j : TyB} (h : HasTyB Θ Δ Γ e t')
    (hj : joinB t t' = some j) : HasTyB Θ Δ Γ e j := by
  cases t' with
  | none =>
    cases j with
    | none => exact h
    | some J => exact h J
  | some b =>
    cases t with
    | none => simp only [joinB, Option.some.injEq] at hj; subst hj; exact h
    | some a =>
      simp only [joinB] at hj
      cases hab : join? a b with
      | none => rw [hab] at hj; cases hj
      | some J =>
        rw [hab] at hj; simp only [Option.map_some, Option.some.injEq] at hj; subst hj
        exact HasType.sub h (join?_sound a b J hab).2

/-- A range type for a comparison operand. -/
def asRange : TyB → Option (Int × Int)
  | none => some (0, 0)
  | some (.range a b) => some (a, b)
  | some _ => none

theorem asRange_sound {Θ Δ Γ : List Ty} {e : Tm} {t : TyB} {a b : Int} (h : HasTyB Θ Δ Γ e t)
    (hr : asRange t = some (a, b)) : HasType Θ Δ Γ e (.range a b) := by
  cases t with
  | none => exact h _
  | some T =>
    cases T <;> simp only [asRange, Option.some.injEq, Prod.mk.injEq, reduceCtorEq] at hr
    obtain ⟨rfl, rfl⟩ := hr
    exact h

/-! ## The checker -/

mutual
def typeOf? (Θ Δ Γ : List Ty) : Tm → Option TyB
  | .var i => Γ[i]?.map some
  | .lit n => some (some (.range n n))
  | .bool _ => some (some .bool)
  | .unit => some (some .unit)
  | .arith _ lo hi e1 e2 =>
      match typeOf? Θ Δ Γ e1, typeOf? Θ Δ Γ e2 with
      | some t1, some t2 =>
          if fits t1 (.range lo hi) && fits t2 (.range lo hi) then some (some (.range lo hi))
          else none
      | _, _ => none
  | .cmp _ e1 e2 =>
      match typeOf? Θ Δ Γ e1, typeOf? Θ Δ Γ e2 with
      | some t1, some t2 =>
          if (asRange t1).isSome && (asRange t2).isSome then some (some .bool) else none
      | _, _ => none
  | .ite c e1 e2 =>
      match typeOf? Θ Δ Γ c, typeOf? Θ Δ Γ e1, typeOf? Θ Δ Γ e2 with
      | some tc, some t1, some t2 => if fits tc .bool then joinB t1 t2 else none
      | _, _, _ => none
  | .letIn e1 e2 =>
      match typeOf? Θ Δ Γ e1 with
      | some (some S) => typeOf? Θ Δ (S :: Γ) e2
      | _ => none
  | .seq e1 e2 =>
      match typeOf? Θ Δ Γ e1, typeOf? Θ Δ Γ e2 with
      | some _, some t => some t
      | _, _ => none
  | .fn T1 T2 pre post body =>
      match typeOf? [] [] (T1 :: Γ) pre, typeOf? [] [] (T2 :: T1 :: Γ) post,
        typeOf? [] [] (T1 :: .arrow T1 T2 :: Γ) body with
      | some p, some q, some b =>
          if fits p .bool && fits q .bool && fits b T2 then some (some (.arrow T1 T2)) else none
      | _, _, _ => none
  | .app f a =>
      match typeOf? Θ Δ Γ f, typeOf? Θ Δ Γ a with
      | some (some (.arrow A B)), some ta => if fits ta A then some (some B) else none
      | _, _ => none
  | .record es => (typeOfList Θ Δ Γ es).map fun Ts => some (.record Ts)
  | .proj i e =>
      match typeOf? Θ Δ Γ e with
      | some (some (.record Ts)) => Ts[i]?.map some
      | _ => none
  | .upd i e1 e2 =>
      match typeOf? Θ Δ Γ e1, typeOf? Θ Δ Γ e2 with
      | some (some (.record Ts)), some t2 =>
          match Ts[i]? with
          | some S => if fits t2 S then some (some (.record Ts)) else none
          | none => none
      | _, _ => none
  | .inj Ts i e =>
      match Ts[i]?, typeOf? Θ Δ Γ e with
      | some S, some t => if fits t S then some (some (.variant Ts)) else none
      | _, _ => none
  | .case e arms =>
      match typeOf? Θ Δ Γ e with
      | some (some (.variant Ts)) => typeOfArms Θ Δ Γ Ts arms
      | _ => none
  | .narrow lo hi e =>
      match typeOf? Θ Δ Γ e with
      | some t => if (asRange t).isSome then some (some (.range lo hi)) else none
      | none => none
  | .tryNarrow lo hi e =>
      match typeOf? Θ Δ Γ e with
      | some t => if (asRange t).isSome then some (some (.checkResult lo hi)) else none
      | none => none
  | .trap => some none
  | .ens p e =>
      match typeOf? Θ Δ Γ e with
      | some (some S) =>
          match typeOf? Θ Δ (S :: Γ) p with
          | some q => if fits q .bool then some (some S) else none
          | none => none
      | _ => none
  | .mvar k => Δ[k]?.map some
  | .massign k e =>
      match Δ[k]?, typeOf? Θ Δ Γ e with
      | some S, some t => if fits t S then some (some .unit) else none
      | _, _ => none
  | .declVar init body =>
      match typeOf? Θ Δ Γ init with
      | some (some S) => typeOf? Θ (S :: Δ) Γ body
      | _ => none
  | .while_ c b =>
      match typeOf? Θ Δ Γ c, typeOf? Θ Δ Γ b with
      | some tc, some tb => if fits tc .bool && fits tb .unit then some (some .unit) else none
      | _, _ => none
  | .loc l => Θ[l]?.map some
  | .lassign l e =>
      match Θ[l]?, typeOf? Θ Δ Γ e with
      | some S, some t => if fits t S then some (some .unit) else none
      | _, _ => none

/-- Exact types of a list of terms (no bottom). -/
def typeOfList (Θ Δ Γ : List Ty) : List Tm → Option (List Ty)
  | [] => some []
  | e :: es =>
      match typeOf? Θ Δ Γ e, typeOfList Θ Δ Γ es with
      | some (some T), some Ts => some (T :: Ts)
      | _, _ => none

/-- The join of the arm types of a `match` on `variant Ts`: one arm per case, in order. -/
def typeOfArms (Θ Δ Γ : List Ty) : List Ty → List Tm → Option TyB
  | [], [] => some none
  | S :: Ts, a :: as =>
      match typeOf? Θ Δ (S :: Γ) a, typeOfArms Θ Δ Γ Ts as with
      | some t, some r => joinB t r
      | _, _ => none
  | _, _ => none
end

mutual
theorem typeOf?_sound : (Θ Δ Γ : List Ty) → (e : Tm) → ∀ {t : TyB},
    typeOf? Θ Δ Γ e = some t → HasTyB Θ Δ Γ e t
  | Θ, Δ, Γ, .var i, t, h => by
    simp only [typeOf?] at h
    cases hi : Γ[i]? with
    | none => rw [hi] at h; cases h
    | some S => rw [hi] at h; cases h; exact .var hi (.refl _)
  | _, _, _, .lit n, t, h => by simp only [typeOf?, Option.some.injEq] at h; subst h; exact .lit (.refl _)
  | _, _, _, .bool _, t, h => by simp only [typeOf?, Option.some.injEq] at h; subst h; exact .bool
  | _, _, _, .unit, t, h => by simp only [typeOf?, Option.some.injEq] at h; subst h; exact .unit
  | Θ, Δ, Γ, .arith op lo hi e1 e2, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i t1 t2 h1 h2
      split at h
      · rename_i hf
        cases h
        simp only [Bool.and_eq_true] at hf
        exact .arith (fits_sound (typeOf?_sound Θ Δ Γ e1 h1) hf.1)
          (fits_sound (typeOf?_sound Θ Δ Γ e2 h2) hf.2) (.refl _)
      · cases h
    · cases h
  | Θ, Δ, Γ, .cmp op e1 e2, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i t1 t2 h1 h2
      split at h
      · rename_i hf
        cases h
        simp only [Bool.and_eq_true, Option.isSome_iff_exists] at hf
        obtain ⟨⟨⟨a, b⟩, ha⟩, ⟨⟨c, d⟩, hc⟩⟩ := hf
        exact .cmp (asRange_sound (typeOf?_sound Θ Δ Γ e1 h1) ha)
          (asRange_sound (typeOf?_sound Θ Δ Γ e2 h2) hc)
      · cases h
    · cases h
  | Θ, Δ, Γ, .ite c e1 e2, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i tc t1 t2 hc h1 h2
      split at h
      · rename_i hf
        have hc' := fits_sound (typeOf?_sound Θ Δ Γ c hc) hf
        have k1 := typeOf?_sound Θ Δ Γ e1 h1
        have k2 := typeOf?_sound Θ Δ Γ e2 h2
        have j1 := joinB_left k1 h
        have j2 := joinB_right k2 h
        cases t with
        | none => exact fun T => .ite hc' (j1 T) (j2 T)
        | some T => exact .ite hc' j1 j2
      · cases h
    · cases h
  | Θ, Δ, Γ, .letIn e1 e2, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i S h1
      have k1 : HasType Θ Δ Γ e1 S := typeOf?_sound Θ Δ Γ e1 h1
      have k2 := typeOf?_sound Θ Δ (S :: Γ) e2 h
      cases t with
      | none => exact fun T => .letIn k1 (k2 T)
      | some T => exact .letIn k1 k2
    · cases h
  | Θ, Δ, Γ, .seq e1 e2, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i t1 t2 h1 h2
      cases h
      have k1 := typeOf?_sound Θ Δ Γ e1 h1
      have k2 := typeOf?_sound Θ Δ Γ e2 h2
      have k1' : HasType Θ Δ Γ e1 (t1.getD .unit) := by
        cases t1 with
        | none => exact k1 _
        | some S => exact k1
      cases t with
      | none => exact fun T => .seq k1' (k2 T)
      | some T => exact .seq k1' k2
    · cases h
  | Θ, Δ, Γ, .fn T1 T2 pre post body, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i p q b hp hq hb
      split at h
      · rename_i hf
        cases h
        simp only [Bool.and_eq_true] at hf
        exact .fn (fits_sound (typeOf?_sound _ _ _ pre hp) hf.1.1)
          (fits_sound (typeOf?_sound _ _ _ post hq) hf.1.2)
          (fits_sound (typeOf?_sound _ _ _ body hb) hf.2) (.refl _)
      · cases h
    · cases h
  | Θ, Δ, Γ, .app f a, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i A B ta hf ha
      split at h
      · rename_i hfit
        cases h
        exact .app (typeOf?_sound Θ Δ Γ f hf) (fits_sound (typeOf?_sound Θ Δ Γ a ha) hfit) (.refl _)
      · cases h
    · cases h
  | Θ, Δ, Γ, .record es, t, h => by
    simp only [typeOf?] at h
    cases hl : typeOfList Θ Δ Γ es with
    | none => rw [hl] at h; cases h
    | some Ts =>
      rw [hl] at h; simp only [Option.map_some, Option.some.injEq] at h; subst h
      obtain ⟨hlen, hall⟩ := typeOfList_sound Θ Δ Γ es hl
      exact .record hlen hall
  | Θ, Δ, Γ, .proj i e, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i Ts he
      cases hi : Ts[i]? with
      | none => rw [hi] at h; cases h
      | some S =>
        rw [hi] at h; cases h
        exact .proj (typeOf?_sound Θ Δ Γ e he) hi (.refl _)
    · cases h
  | Θ, Δ, Γ, .upd i e1 e2, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i Ts t2 h1 h2
      split at h
      · rename_i S hi
        split at h
        · cases h
          exact .upd (typeOf?_sound Θ Δ Γ e1 h1) hi (fits_sound (typeOf?_sound Θ Δ Γ e2 h2) ‹_›)
        · cases h
      · cases h
    · cases h
  | Θ, Δ, Γ, .inj Ts i e, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i S te hi he
      split at h
      · cases h
        exact .inj hi (fits_sound (typeOf?_sound Θ Δ Γ e he) ‹_›)
      · cases h
    · cases h
  | Θ, Δ, Γ, .case e arms, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i Ts he
      have ke : HasType Θ Δ Γ e (.variant Ts) := typeOf?_sound Θ Δ Γ e he
      obtain ⟨hlen, hall⟩ := typeOfArms_sound Θ Δ Γ Ts arms h
      cases t with
      | none => exact fun T => .case ke hlen (fun i a S ha hS => hall i a S ha hS T)
      | some T => exact .case ke hlen hall
    · cases h
  | Θ, Δ, Γ, .narrow lo hi e, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i te he
      split at h
      · rename_i hr
        cases h
        obtain ⟨⟨a, b⟩, hab⟩ := Option.isSome_iff_exists.mp hr
        exact .narrow (asRange_sound (typeOf?_sound Θ Δ Γ e he) hab) (.refl _)
      · cases h
    · cases h
  | Θ, Δ, Γ, .tryNarrow lo hi e, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i te he
      split at h
      · rename_i hr
        cases h
        obtain ⟨⟨a, b⟩, hab⟩ := Option.isSome_iff_exists.mp hr
        exact .tryNarrow (asRange_sound (typeOf?_sound Θ Δ Γ e he) hab)
      · cases h
    · cases h
  | _, _, _, .trap, t, h => by
    simp only [typeOf?, Option.some.injEq] at h; subst h; exact fun _ => .trap
  | Θ, Δ, Γ, .ens p e, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i S he
      split at h
      · rename_i q hp
        split at h
        · cases h
          exact .ens (typeOf?_sound Θ Δ Γ e he) (fits_sound (typeOf?_sound Θ Δ (S :: Γ) p hp) ‹_›)
            (.refl _)
        · cases h
      · cases h
    · cases h
  | Θ, Δ, Γ, .mvar k, t, h => by
    simp only [typeOf?] at h
    cases hk : Δ[k]? with
    | none => rw [hk] at h; cases h
    | some S => rw [hk] at h; cases h; exact .mvar hk (.refl _)
  | Θ, Δ, Γ, .massign k e, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i S te hk he
      split at h
      · cases h; exact .massign hk (fits_sound (typeOf?_sound Θ Δ Γ e he) ‹_›)
      · cases h
    · cases h
  | Θ, Δ, Γ, .declVar init body, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i S hi
      have k1 : HasType Θ Δ Γ init S := typeOf?_sound Θ Δ Γ init hi
      have k2 := typeOf?_sound Θ (S :: Δ) Γ body h
      cases t with
      | none => exact fun T => .declVar k1 (k2 T)
      | some T => exact .declVar k1 k2
    · cases h
  | Θ, Δ, Γ, .while_ c b, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i tc tb hc hb
      split at h
      · rename_i hf
        cases h
        simp only [Bool.and_eq_true] at hf
        exact .while_ (fits_sound (typeOf?_sound Θ Δ Γ c hc) hf.1)
          (fits_sound (typeOf?_sound Θ Δ Γ b hb) hf.2)
      · cases h
    · cases h
  | Θ, Δ, Γ, .loc l, t, h => by
    simp only [typeOf?] at h
    cases hl : Θ[l]? with
    | none => rw [hl] at h; cases h
    | some S => rw [hl] at h; cases h; exact .loc hl (.refl _)
  | Θ, Δ, Γ, .lassign l e, t, h => by
    simp only [typeOf?] at h
    split at h
    · rename_i S te hl he
      split at h
      · cases h; exact .lassign hl (fits_sound (typeOf?_sound Θ Δ Γ e he) ‹_›)
      · cases h
    · cases h

theorem typeOfList_sound : (Θ Δ Γ : List Ty) → (es : List Tm) → ∀ {Ts : List Ty},
    typeOfList Θ Δ Γ es = some Ts →
    es.length = Ts.length ∧
    ∀ (i : Nat) (e : Tm) (S : Ty), es[i]? = some e → Ts[i]? = some S → HasType Θ Δ Γ e S
  | _, _, _, [], Ts, h => by
    simp only [typeOfList, Option.some.injEq] at h; subst h
    exact ⟨rfl, fun i e S he _ => by simp at he⟩
  | Θ, Δ, Γ, e :: es, Ts, h => by
    simp only [typeOfList] at h
    split at h
    · rename_i T Ts' he hes
      cases h
      have k := typeOf?_sound Θ Δ Γ e he
      obtain ⟨hlen, hall⟩ := typeOfList_sound Θ Δ Γ es hes
      refine ⟨by simp [hlen], ?_⟩
      intro i x S hx hS
      cases i with
      | zero => simp at hx hS; subst hx; subst hS; exact k
      | succ i => exact hall i x S (by simpa using hx) (by simpa using hS)
    · cases h

theorem typeOfArms_sound : (Θ Δ Γ : List Ty) → (Ts : List Ty) → (arms : List Tm) → ∀ {r : TyB},
    typeOfArms Θ Δ Γ Ts arms = some r →
    arms.length = Ts.length ∧
    ∀ (i : Nat) (a : Tm) (S : Ty), arms[i]? = some a → Ts[i]? = some S → HasTyB Θ Δ (S :: Γ) a r
  | _, _, _, [], [], r, h => by
    simp only [typeOfArms, Option.some.injEq] at h; subst h
    exact ⟨rfl, fun i a S ha _ => by simp at ha⟩
  | Θ, Δ, Γ, S :: Ts, a :: as, r, h => by
    simp only [typeOfArms] at h
    split at h
    · rename_i t r' ha has
      have k := typeOf?_sound Θ Δ (S :: Γ) a ha
      obtain ⟨hlen, hall⟩ := typeOfArms_sound Θ Δ Γ Ts as has
      refine ⟨by simp [hlen], ?_⟩
      intro i x S' hx hS
      cases i with
      | zero => simp at hx hS; subst hx; subst hS; exact joinB_left k h
      | succ i => exact joinB_right (hall i x S' (by simpa using hx) (by simpa using hS)) h
    · cases h
  | _, _, _, [], _ :: _, r, h | _, _, _, _ :: _, [], r, h => by simp [typeOfArms] at h
end

/-- Check a closed source program. A bottom result (the program is `trap` in every branch)
is reported as `Unit`. -/
def checkProgram (e : Tm) : Option Ty :=
  match typeOf? [] [] [] e with
  | some (some T) => some T
  | some none => some .unit
  | none => none

/-- **Soundness of the checker**: an accepted program is well typed at the reported type. -/
theorem checkProgram_sound {e : Tm} {T : Ty} (h : checkProgram e = some T) :
    WellTypedProgram e T := by
  unfold checkProgram at h
  split at h
  · rename_i S hS; cases h; exact typeOf?_sound [] [] [] e hS
  · rename_i hS; cases h; exact typeOf?_sound [] [] [] e hS .unit
  · cases h

/-- **The reference pipeline is safe**: if the checker accepts a program, the evaluator never
answers `stuck` on it, and every answer it gives is the program's unique outcome. -/
theorem checked_eval_not_stuck {e e' : Tm} {T : Ty} {σ : Store} {n : Nat}
    (h : checkProgram e = some T) : eval n [] e ≠ .stuck σ e' :=
  eval_not_stuck (checkProgram_sound h)

end MizanCore
