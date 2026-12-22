import MizanCore.Safety

/-!
# Mutable value semantics: no aliasing of mutable state

Mizan has no references. In Core this shows up as three facts:

1. Values never contain store locations (`Closed.locFree`), so no stored value refers to
   another slot (`store_locFree`), and reading a variable yields a copy that shares
   nothing with the store (`read_copies`).
2. A step changes at most one existing slot, and only the slot that the assignment in
   evaluation position names (`step_store`, `step_preserves_unwritten`): updating one
   variable never changes another.
3. Each `var` gets a fresh slot (`declVar_fresh`), distinct from every existing one.
-/

namespace MizanCore

theorem all_locFree {es : List Tm} (h : ∀ e ∈ es, e.locFree = true) :
    (es.map Tm.locFree).all id = true := by
  simp only [List.all_map, List.all_eq_true, Function.comp_apply, id]
  exact h

/-- A term typed against the empty store mentions no location. -/
theorem HasType.locFree {Δ Γ : List Ty} {e : Tm} {T : Ty} (h : HasType [] Δ Γ e T) :
    e.locFree = true := by
  generalize hΘ : ([] : List Ty) = Θ at h
  induction h with
  | var | lit | bool | unit | trap | mvar => simp [Tm.locFree]
  | arith _ _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | cmp _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | ite _ _ _ ih1 ih2 ih3 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ, ih3 hΘ]
  | letIn _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | seq _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | fn _ _ _ _ ih1 ih2 ih3 => simp [Tm.locFree, ih1 rfl, ih2 rfl, ih3 rfl]
  | app _ _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | @record _ _ _ es Ts hlen _ ih =>
    simp only [Tm.locFree]
    apply all_locFree
    intro e he
    obtain ⟨i, hi⟩ := List.mem_iff_getElem?.mp he
    have hlt : i < Ts.length := by have := (List.getElem?_eq_some_iff.mp hi).1; omega
    exact ih i e (Ts[i]'hlt) hi (List.getElem?_eq_getElem hlt) hΘ
  | proj _ _ _ ih => simp [Tm.locFree, ih hΘ]
  | upd _ _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | inj _ _ ih => simp [Tm.locFree, ih hΘ]
  | @case _ _ _ e arms Ts _ _ hlen _ ih1 ih3 =>
    simp only [Tm.locFree, ih1 hΘ, Bool.true_and]
    apply all_locFree
    intro a ha
    obtain ⟨i, hi⟩ := List.mem_iff_getElem?.mp ha
    have hlt : i < Ts.length := by have := (List.getElem?_eq_some_iff.mp hi).1; omega
    exact ih3 i a (Ts[i]'hlt) hi (List.getElem?_eq_getElem hlt) hΘ
  | narrow _ _ ih => simp [Tm.locFree, ih hΘ]
  | tryNarrow _ ih => simp [Tm.locFree, ih hΘ]
  | ens _ _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | massign _ _ ih => simp [Tm.locFree, ih hΘ]
  | declVar _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | while_ _ _ ih1 ih2 => simp [Tm.locFree, ih1 hΘ, ih2 hΘ]
  | loc hl => subst hΘ; simp at hl
  | lassign hl => subst hΘ; simp at hl

/-- Closed values contain no locations. -/
theorem Closed.locFree {v : Tm} {T : Ty} (h : Closed v T) : v.locFree = true :=
  (h [] [] []).locFree

/-- Values are references-free: a well-typed value mentions no store location. -/
theorem value_locFree {Θ Δ : List Ty} {v : Tm} {T : Ty} (hv : IsValue v)
    (h : HasType Θ Δ [] v T) : v.locFree = true :=
  (value_closed hv h).locFree

/-- No slot of a well-typed store refers to another slot. -/
theorem store_locFree {Θ : List Ty} {σ : Store} (hst : StoreTyped Θ σ) {l : Nat} {v : Tm}
    (hl : σ[l]? = some v) : v.locFree = true := by
  obtain ⟨S, hS⟩ := lookup_exists hst.1.symm hl
  exact (hst.2 l v S hl hS).2.locFree

/-- Reading a variable copies its value: the store is unchanged and the result is a
location-free value. -/
theorem read_copies {Θ : List Ty} {σ σ' : Store} {l : Nat} {e' : Tm}
    (hst : StoreTyped Θ σ) (hs : Step σ (.loc l) σ' e') :
    σ' = σ ∧ σ[l]? = some e' ∧ e'.locFree = true := by
  generalize he : Tm.loc l = e at hs
  cases hs with
  | @ctx _ _ _ F _ _ => cases F <;> simp [Frame.plug] at he
  | @trap F _ => cases F <;> simp [Frame.plug] at he
  | head h =>
    cases h with
    | loc hl => cases he; exact ⟨rfl, hl, store_locFree hst hl⟩
    | _ => cases he

/-- The redex in evaluation position of `e` is an assignment to slot `l`. -/
inductive Writes : Tm → Nat → Prop
  | here {l : Nat} {v : Tm} : Writes (.lassign l v) l
  | ctx {F : Frame} {e : Tm} {l : Nat} : F.WF → Writes e l → Writes (F.plug e) l

/-- Every step leaves the store alone, writes exactly one existing slot (the one its
redex assigns), or appends one fresh slot. -/
theorem step_store {σ σ' : Store} {e e' : Tm} (hs : Step σ e σ' e') :
    σ' = σ ∨ (∃ l v, l < σ.length ∧ σ' = σ.set l v ∧ Writes e l) ∨ (∃ v, σ' = σ ++ [v]) := by
  induction hs with
  | ctx hF _ ih =>
    rcases ih with h | ⟨l, v, hl, h, hw⟩ | h
    · left; exact h
    · right; left; exact ⟨l, v, hl, h, .ctx hF hw⟩
    · right; right; exact h
  | trap => left; rfl
  | head h =>
    cases h with
    | lassign _ hl => right; left; exact ⟨_, _, hl, rfl, .here⟩
    | declVar => right; right; exact ⟨_, rfl⟩
    | _ => left; rfl

/-- **Updating one variable does not change another.** A step changes no existing slot
other than the one its redex assigns. -/
theorem step_preserves_unwritten {σ σ' : Store} {e e' : Tm} {l : Nat}
    (hs : Step σ e σ' e') (hl : l < σ.length) (hw : ¬ Writes e l) : σ'[l]? = σ[l]? := by
  rcases step_store hs with rfl | ⟨l0, v, _, rfl, hw0⟩ | ⟨v, rfl⟩
  · rfl
  · have hne : l0 ≠ l := fun h => hw (h ▸ hw0)
    rw [List.getElem?_set_ne hne]
  · exact List.getElem?_append_left hl

/-- Assignment to slot `l` changes slot `l` and nothing else. -/
theorem assign_only_target {σ : Store} {l l' : Nat} {v : Tm} (h : l ≠ l') :
    (σ.set l v)[l']? = σ[l']? :=
  List.getElem?_set_ne h

/-- `var x = v; body` binds `x` to a slot that did not exist before, so two variables
never share a slot. -/
theorem declVar_fresh {σ σ' : Store} {v body e' : Tm}
    (hs : Step σ (.declVar v body) σ' e') (hv : IsValue v) :
    σ' = σ ++ [v] ∧ e' = substM 0 σ.length body ∧ σ[σ.length]? = none := by
  generalize he : Tm.declVar v body = e at hs
  cases hs with
  | @ctx _ e0 _ F _ hs0 =>
    cases F <;> simp [Frame.plug] at he
    obtain ⟨rfl, rfl⟩ := he
    exact absurd hv (value_no_step hs0)
  | @trap F _ => cases F <;> simp [Frame.plug] at he; obtain ⟨rfl, _⟩ := he; cases hv
  | head h =>
    cases h with
    | declVar => cases he; exact ⟨rfl, rfl, by simp⟩
    | _ => cases he

end MizanCore
