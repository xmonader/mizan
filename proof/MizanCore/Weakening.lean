import MizanCore.Semantics

/-!
# Weakening, and closedness of values

Contexts only ever grow at the end here (new store locations are appended, and closed
values are typed in the empty context), so weakening needs no shifting of indices.
-/

namespace MizanCore

/-! ## List lookups -/

theorem lookup_append {α : Type} {l l' : List α} {i : Nat} {a : α} (h : l[i]? = some a) :
    (l ++ l')[i]? = some a := by
  have hi : i < l.length := (List.getElem?_eq_some_iff.mp h).1
  rw [List.getElem?_append_left hi, h]

theorem lookup_mid_lt {α : Type} {l1 l2 : List α} {a : α} {i : Nat} (h : i < l1.length) :
    (l1 ++ a :: l2)[i]? = (l1 ++ l2)[i]? := by
  rw [List.getElem?_append_left h, List.getElem?_append_left h]

theorem lookup_mid_eq {α : Type} {l1 l2 : List α} {a : α} : (l1 ++ a :: l2)[l1.length]? = some a := by
  simp

theorem lookup_mid_gt {α : Type} {l1 l2 : List α} {a : α} {i : Nat} (h : l1.length < i) :
    (l1 ++ a :: l2)[i]? = (l1 ++ l2)[i - 1]? := by
  rw [List.getElem?_append_right (by omega), List.getElem?_append_right (by omega)]
  obtain ⟨m, hm⟩ : ∃ m, i - l1.length = m + 1 := ⟨i - l1.length - 1, by omega⟩
  rw [hm, show i - 1 - l1.length = m by omega]
  simp

theorem lookup_cons_ne {α : Type} {vs rest : List α} {a b : α} {i : Nat} (h : i ≠ vs.length) :
    (vs ++ a :: rest)[i]? = (vs ++ b :: rest)[i]? := by
  rcases Nat.lt_or_gt_of_ne h with h | h
  · rw [lookup_mid_lt h, lookup_mid_lt h]
  · rw [lookup_mid_gt h, lookup_mid_gt h]

theorem lookup_exists {α β : Type} {l : List α} {l' : List β} {i : Nat} {b : β}
    (hlen : l.length = l'.length) (h : l'[i]? = some b) : ∃ a, l[i]? = some a := by
  have hi : i < l'.length := (List.getElem?_eq_some_iff.mp h).1
  exact ⟨l[i]'(by omega), List.getElem?_eq_getElem _⟩

/-! ## Weakening -/

theorem HasType.weaken {Θ Δ Γ : List Ty} {e : Tm} {T : Ty} (h : HasType Θ Δ Γ e T) :
    ∀ Θ' Δ' Γ', HasType (Θ ++ Θ') (Δ ++ Δ') (Γ ++ Γ') e T := by
  induction h with
  | var h1 h2 => exact fun _ _ _ => .var (lookup_append h1) h2
  | lit h1 => exact fun _ _ _ => .lit h1
  | bool => exact fun _ _ _ => .bool
  | unit => exact fun _ _ _ => .unit
  | arith _ _ h3 ih1 ih2 => exact fun Θ' Δ' Γ' => .arith (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ') h3
  | cmp _ _ ih1 ih2 => exact fun Θ' Δ' Γ' => .cmp (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ')
  | ite _ _ _ ih1 ih2 ih3 =>
    exact fun Θ' Δ' Γ' => .ite (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ') (ih3 Θ' Δ' Γ')
  | letIn _ _ ih1 ih2 => exact fun Θ' Δ' Γ' => .letIn (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ')
  | seq _ _ ih1 ih2 => exact fun Θ' Δ' Γ' => .seq (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ')
  | fn _ _ _ h4 ih1 ih2 ih3 =>
    exact fun _ _ Γ' => .fn (ih1 [] [] Γ') (ih2 [] [] Γ') (ih3 [] [] Γ') h4
  | app _ _ h3 ih1 ih2 => exact fun Θ' Δ' Γ' => .app (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ') h3
  | record h1 _ ih => exact fun Θ' Δ' Γ' => .record h1 (fun i e S he hS => ih i e S he hS Θ' Δ' Γ')
  | proj _ h2 h3 ih => exact fun Θ' Δ' Γ' => .proj (ih Θ' Δ' Γ') h2 h3
  | upd _ h2 _ ih1 ih3 => exact fun Θ' Δ' Γ' => .upd (ih1 Θ' Δ' Γ') h2 (ih3 Θ' Δ' Γ')
  | inj h1 _ ih => exact fun Θ' Δ' Γ' => .inj h1 (ih Θ' Δ' Γ')
  | case _ h2 _ ih1 ih3 =>
    exact fun Θ' Δ' Γ' => .case (ih1 Θ' Δ' Γ') h2 (fun i a S ha hS => ih3 i a S ha hS Θ' Δ' Γ')
  | narrow _ h2 ih => exact fun Θ' Δ' Γ' => .narrow (ih Θ' Δ' Γ') h2
  | tryNarrow _ ih => exact fun Θ' Δ' Γ' => .tryNarrow (ih Θ' Δ' Γ')
  | trap => exact fun _ _ _ => .trap
  | ens _ _ h3 ih1 ih2 => exact fun Θ' Δ' Γ' => .ens (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ') h3
  | mvar h1 h2 => exact fun _ _ _ => .mvar (lookup_append h1) h2
  | massign h1 _ ih => exact fun Θ' Δ' Γ' => .massign (lookup_append h1) (ih Θ' Δ' Γ')
  | declVar _ _ ih1 ih2 => exact fun Θ' Δ' Γ' => .declVar (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ')
  | while_ _ _ ih1 ih2 => exact fun Θ' Δ' Γ' => .while_ (ih1 Θ' Δ' Γ') (ih2 Θ' Δ' Γ')
  | loc h1 h2 => exact fun _ _ _ => .loc (lookup_append h1) h2
  | lassign h1 _ ih => exact fun Θ' Δ' Γ' => .lassign (lookup_append h1) (ih Θ' Δ' Γ')

/-- Store growth preserves typing. -/
theorem HasType.weakenΘ {Θ Δ Γ : List Ty} {e : Tm} {T : Ty} (h : HasType Θ Δ Γ e T)
    (Θ' : List Ty) : HasType (Θ ++ Θ') Δ Γ e T := by
  simpa using h.weaken Θ' [] []

/-- A closed term typed in the empty store, with no variables, is typed everywhere. -/
theorem HasType.closed {e : Tm} {T : Ty} (h : HasType [] [] [] e T) : Closed e T :=
  fun Θ Δ Γ => h.weaken Θ Δ Γ

/-- A value typed with no immutable variables in scope is closed: it mentions no store
location and no mutable variable either (function bodies cannot), so it has its type in
every context. -/
theorem value_closed {v : Tm} (hv : IsValue v) :
    ∀ {Θ Δ : List Ty} {T : Ty}, HasType Θ Δ [] v T → Closed v T := by
  induction hv with
  | lit => intro _ _ _ h; cases h with | lit h => exact fun _ _ _ => .lit h
  | bool => intro _ _ _ h; cases h; exact fun _ _ _ => .bool
  | unit => intro _ _ _ h; cases h; exact fun _ _ _ => .unit
  | fn =>
    intro _ _ _ h
    cases h with
    | fn h1 h2 h3 h4 =>
      exact fun _ _ Γ => .fn (h1.weaken [] [] Γ) (h2.weaken [] [] Γ) (h3.weaken [] [] Γ) h4
  | record es _ ih =>
    intro _ _ _ h
    cases h with
    | record hlen hf =>
      exact fun Θ Δ Γ => .record hlen (fun i e S he hS =>
        ih e (List.mem_of_getElem? he) (hf i e S he hS) Θ Δ Γ)
  | inj Ts i v _ ih =>
    intro _ _ _ h
    cases h with
    | inj h1 h2 => exact fun Θ Δ Γ => .inj h1 (ih h2 Θ Δ Γ)

theorem Closed.sub {v : Tm} {S T : Ty} (h : Closed v S) (hs : Sub S T) : Closed v T :=
  fun Θ Δ Γ => (h Θ Δ Γ).sub hs

end MizanCore
