import MizanCore.Preservation

/-!
# Type safety

Well-typed Mizan Core programs do not get stuck: at every point of a run they are a
value, `trap` (a defined runtime error), or they can take another step.
-/

namespace MizanCore

/-- A configuration is stuck when it is not a value, not `trap`, and cannot step:
the "undefined behaviour" that type safety rules out. -/
def Stuck (σ : Store) (e : Tm) : Prop :=
  ¬ IsValue e ∧ e ≠ .trap ∧ ¬ ∃ σ' e', Step σ e σ' e'

/-- Values are final: they do not step. -/
theorem value_no_step {σ σ' : Store} {e e' : Tm} (hs : Step σ e σ' e') : ¬ IsValue e := by
  induction hs with
  | @ctx _ _ _ F _ _ ih =>
    intro hv
    cases F <;> simp only [Frame.plug] at hv <;> cases hv
    · rename_i h; exact ih (h _ (by simp))
    · rename_i h; exact ih h
  | @trap F _ =>
    intro hv
    cases F <;> simp only [Frame.plug] at hv <;> cases hv
    · rename_i h; cases h .trap (by simp)
    · rename_i h; cases h
  | head h => intro hv; cases h <;> cases hv

/-- `trap` is final: it does not step. -/
theorem trap_no_step {σ σ' : Store} {e' : Tm} : ¬ Step σ .trap σ' e' := by
  intro hs
  generalize he : Tm.trap = e at hs
  cases hs with
  | @ctx _ _ _ F _ _ => cases F <;> simp [Frame.plug] at he
  | @trap F _ => cases F <;> simp [Frame.plug] at he
  | head h => cases h <;> cases he

/-- Preservation over any number of steps. -/
theorem preservation_steps {σ σ' : Store} {e e' : Tm} (hs : Steps σ e σ' e') :
    ∀ {Θ : List Ty} {T : Ty}, HasType Θ [] [] e T → StoreTyped Θ σ →
      ∃ Θ', HasType (Θ ++ Θ') [] [] e' T ∧ StoreTyped (Θ ++ Θ') σ' := by
  induction hs with
  | refl => intro Θ T h hst; exact ⟨[], by simpa using h, by simpa using hst⟩
  | step s _ ih =>
    intro Θ T h hst
    obtain ⟨Θ1, h1, hst1⟩ := preservation s h hst
    obtain ⟨Θ2, h2, hst2⟩ := ih h1 hst1
    exact ⟨Θ1 ++ Θ2, by simpa using h2, by simpa using hst2⟩

/-- A source program is a closed term typed with an empty store and no variables in
scope; it runs from the empty store. -/
def WellTypedProgram (e : Tm) (T : Ty) : Prop := HasType [] [] [] e T

/-- **Type safety.** Every configuration reachable from a well-typed program is a value,
is `trap`, or can step. -/
theorem type_safety {e e' : Tm} {T : Ty} {σ : Store} (h : WellTypedProgram e T)
    (hs : Steps [] e σ e') : IsValue e' ∨ e' = .trap ∨ ∃ σ'' e'', Step σ e' σ'' e'' := by
  obtain ⟨Θ, h', hst'⟩ := preservation_steps hs h ⟨rfl, fun l v S hv _ => by simp at hv⟩
  exact progress h' hst'

/-- **Well-typed programs don't get stuck.** -/
theorem well_typed_not_stuck {e e' : Tm} {T : Ty} {σ : Store} (h : WellTypedProgram e T)
    (hs : Steps [] e σ e') : ¬ Stuck σ e' := by
  intro ⟨hv, ht, hst⟩
  rcases type_safety h hs with h1 | h1 | h1
  · exact hv h1
  · exact ht h1
  · exact hst h1

/-- If a well-typed program finishes with a value, the value has the program's type. -/
theorem result_typed {e v : Tm} {T : Ty} {σ : Store} (h : WellTypedProgram e T)
    (hs : Steps [] e σ v) (_ : IsValue v) : ∃ Θ, HasType Θ [] [] v T ∧ StoreTyped Θ σ := by
  obtain ⟨Θ, h', hst'⟩ := preservation_steps hs h ⟨rfl, fun l v S hv _ => by simp at hv⟩
  exact ⟨[] ++ Θ, h', hst'⟩

/-- Range types are respected at run time: a program of type `Int[lo..hi]` that finishes
with a value finishes with an integer inside `[lo, hi]`. In particular a program of type
`Int` finishes with a 64-bit integer: overflow is never silent. -/
theorem range_result {e v : Tm} {lo hi : Int} {σ : Store}
    (h : WellTypedProgram e (.range lo hi)) (hs : Steps [] e σ v) (hv : IsValue v) :
    ∃ n, v = .lit n ∧ lo ≤ n ∧ n ≤ hi := by
  obtain ⟨Θ, h', _⟩ := result_typed h hs hv
  exact canon_range hv h'

/-- A finished program of enum type is one of the enum's cases: matches on it are
exhaustive. -/
theorem variant_result {e v : Tm} {Ts : List Ty} {σ : Store}
    (h : WellTypedProgram e (.variant Ts)) (hs : Steps [] e σ v) (hv : IsValue v) :
    ∃ i w, v = .inj Ts i w ∧ IsValue w ∧ i < Ts.length := by
  obtain ⟨Θ, h', _⟩ := result_typed h hs hv
  exact canon_variant hv h'

end MizanCore
