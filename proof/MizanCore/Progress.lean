import MizanCore.Substitution

/-!
# Progress

A well-typed running program (no free variables, store matching its typing) is a value,
is `trap`, or can take a step.
-/

namespace MizanCore

/-! ## Canonical forms -/

theorem canon_range {Θ Δ Γ : List Ty} {v : Tm} {lo hi : Int} (hv : IsValue v)
    (h : HasType Θ Δ Γ v (.range lo hi)) : ∃ n, v = .lit n ∧ lo ≤ n ∧ n ≤ hi := by
  cases hv with
  | lit n =>
    cases h with
    | lit hs =>
      obtain ⟨a, b, heq, h1, h2⟩ := hs.up_range rfl
      cases heq
      exact ⟨n, rfl, h1, h2⟩
  | bool => cases h
  | unit => cases h
  | fn =>
    cases h with
    | fn _ _ _ hs => obtain ⟨_, _, heq, _⟩ := hs.up_arrow rfl; cases heq
  | record => cases h
  | inj => cases h

theorem canon_bool {Θ Δ Γ : List Ty} {v : Tm} (hv : IsValue v) (h : HasType Θ Δ Γ v .bool) :
    ∃ b, v = .bool b := by
  cases hv with
  | lit n => cases h with | lit hs => obtain ⟨_, _, heq, _⟩ := hs.up_range rfl; cases heq
  | bool b => exact ⟨b, rfl⟩
  | unit => cases h
  | fn => cases h with | fn _ _ _ hs => obtain ⟨_, _, heq, _⟩ := hs.up_arrow rfl; cases heq
  | record => cases h
  | inj => cases h

theorem canon_arrow {Θ Δ Γ : List Ty} {v : Tm} {A B : Ty} (hv : IsValue v)
    (h : HasType Θ Δ Γ v (.arrow A B)) : ∃ T1 T2 pre post body, v = .fn T1 T2 pre post body := by
  cases hv with
  | lit n => cases h with | lit hs => obtain ⟨_, _, heq, _⟩ := hs.up_range rfl; cases heq
  | bool => cases h
  | unit => cases h
  | fn T1 T2 pre post body => exact ⟨T1, T2, pre, post, body, rfl⟩
  | record => cases h
  | inj => cases h

theorem canon_record {Θ Δ Γ : List Ty} {v : Tm} {Ts : List Ty} (hv : IsValue v)
    (h : HasType Θ Δ Γ v (.record Ts)) : ∃ vs, v = .record vs := by
  cases hv with
  | lit n => cases h with | lit hs => obtain ⟨_, _, heq, _⟩ := hs.up_range rfl; cases heq
  | bool => cases h
  | unit => cases h
  | fn => cases h with | fn _ _ _ hs => obtain ⟨_, _, heq, _⟩ := hs.up_arrow rfl; cases heq
  | record vs => exact ⟨vs, rfl⟩
  | inj => cases h

theorem canon_variant {Θ Δ Γ : List Ty} {v : Tm} {Ts : List Ty} (hv : IsValue v)
    (h : HasType Θ Δ Γ v (.variant Ts)) :
    ∃ i w, v = .inj Ts i w ∧ IsValue w ∧ i < Ts.length := by
  cases hv with
  | lit n => cases h with | lit hs => obtain ⟨_, _, heq, _⟩ := hs.up_range rfl; cases heq
  | bool => cases h
  | unit => cases h
  | fn => cases h with | fn _ _ _ hs => obtain ⟨_, _, heq, _⟩ := hs.up_arrow rfl; cases heq
  | record => cases h
  | inj _ i w hw =>
    cases h with
    | inj hS _ => exact ⟨i, w, rfl, hw, (List.getElem?_eq_some_iff.mp hS).1⟩

/-! ## Helpers -/

/-- A list of terms is all values, or has a first non-value. -/
theorem first_nonvalue (es : List Tm) :
    (∀ e ∈ es, IsValue e) ∨
      ∃ vs e rest, es = vs ++ e :: rest ∧ (∀ v ∈ vs, IsValue v) ∧ ¬ IsValue e := by
  induction es with
  | nil => left; intro e he; cases he
  | cons a as ih =>
    by_cases ha : IsValue a
    · rcases ih with h | ⟨vs, e, rest, rfl, hvs, he⟩
      · left; intro e he; cases he with
        | head => exact ha
        | tail _ h' => exact h e h'
      · right; refine ⟨a :: vs, e, rest, rfl, ?_, he⟩
        intro v hv; cases hv with
        | head => exact ha
        | tail _ h' => exact hvs v h'
    · right; exact ⟨[], a, as, rfl, fun v hv => absurd hv List.not_mem_nil, ha⟩

/-- If the term in the hole of a frame traps or steps, the whole term steps. -/
theorem frame_step {σ : Store} {e : Tm} {F : Frame} (hF : F.WF)
    (h : e = .trap ∨ ∃ σ' e', Step σ e σ' e') : ∃ σ' e', Step σ (F.plug e) σ' e' := by
  rcases h with rfl | ⟨σ', e', hs⟩
  · exact ⟨σ, .trap, .trap hF⟩
  · exact ⟨σ', F.plug e', .ctx hF hs⟩

/-! ## Progress -/

theorem progress' {Θ Δ Γ : List Ty} {e : Tm} {T : Ty} (h : HasType Θ Δ Γ e T) :
    ∀ {σ : Store}, Δ = [] → Γ = [] → StoreTyped Θ σ →
      IsValue e ∨ e = .trap ∨ ∃ σ' e', Step σ e σ' e' := by
  induction h with
  | var hget =>
    intro _ _ hΓ _; subst hΓ; simp at hget
  | lit => intro _ _ _ _; left; exact .lit _
  | bool => intro _ _ _ _; left; exact .bool _
  | unit => intro _ _ _ _; left; exact .unit
  | @arith _ _ _ op lo hi e1 e2 _ h1 h2 _ ih1 ih2 =>
    intro σ hΔ hΓ hst; right; right
    rcases ih1 hΔ hΓ hst with hv1 | ht1 | hs1
    · rcases ih2 hΔ hΓ hst with hv2 | ht2 | hs2
      · obtain ⟨a, rfl, -⟩ := canon_range hv1 h1
        obtain ⟨b, rfl, -⟩ := canon_range hv2 h2
        exact ⟨_, _, .head (.arith)⟩
      · exact frame_step (F := .arithR op lo hi e1) hv1 (.inl ht2)
      · exact frame_step (F := .arithR op lo hi e1) hv1 (.inr hs2)
    · exact frame_step (F := .arithL op lo hi e2) trivial (.inl ht1)
    · exact frame_step (F := .arithL op lo hi e2) trivial (.inr hs1)
  | @cmp _ _ _ op e1 e2 _ _ _ _ h1 h2 ih1 ih2 =>
    intro σ hΔ hΓ hst; right; right
    rcases ih1 hΔ hΓ hst with hv1 | ht1 | hs1
    · rcases ih2 hΔ hΓ hst with hv2 | ht2 | hs2
      · obtain ⟨a, rfl, -⟩ := canon_range hv1 h1
        obtain ⟨b, rfl, -⟩ := canon_range hv2 h2
        exact ⟨_, _, .head (.cmp)⟩
      · exact frame_step (F := .cmpR op e1) hv1 (.inl ht2)
      · exact frame_step (F := .cmpR op e1) hv1 (.inr hs2)
    · exact frame_step (F := .cmpL op e2) trivial (.inl ht1)
    · exact frame_step (F := .cmpL op e2) trivial (.inr hs1)
  | @ite _ _ _ c e1 e2 _ hc _ _ ihc _ _ =>
    intro σ hΔ hΓ hst; right; right
    rcases ihc hΔ hΓ hst with hv | ht | hs
    · obtain ⟨b, rfl⟩ := canon_bool hv hc
      cases b
      · exact ⟨_, _, .head (.iteF)⟩
      · exact ⟨_, _, .head (.iteT)⟩
    · exact frame_step (F := .ite e1 e2) trivial (.inl ht)
    · exact frame_step (F := .ite e1 e2) trivial (.inr hs)
  | @letIn _ _ _ e1 e2 _ _ _ _ ih1 _ =>
    intro σ hΔ hΓ hst; right; right
    rcases ih1 hΔ hΓ hst with hv | ht | hs
    · exact ⟨_, _, .head (.letIn hv)⟩
    · exact frame_step (F := .letIn e2) trivial (.inl ht)
    · exact frame_step (F := .letIn e2) trivial (.inr hs)
  | @seq _ _ _ e1 e2 _ _ _ _ ih1 _ =>
    intro σ hΔ hΓ hst; right; right
    rcases ih1 hΔ hΓ hst with hv | ht | hs
    · exact ⟨_, _, .head (.seq hv)⟩
    · exact frame_step (F := .seq e2) trivial (.inl ht)
    · exact frame_step (F := .seq e2) trivial (.inr hs)
  | fn => intro _ _ _ _; left; exact .fn _ _ _ _ _
  | @app _ _ _ f a _ _ _ hf _ _ ihf iha =>
    intro σ hΔ hΓ hst; right; right
    rcases ihf hΔ hΓ hst with hvf | htf | hsf
    · rcases iha hΔ hΓ hst with hva | hta | hsa
      · obtain ⟨T1, T2, pre, post, body, rfl⟩ := canon_arrow hvf hf
        exact ⟨_, _, .head (.app hva)⟩
      · exact frame_step (F := .appR f) hvf (.inl hta)
      · exact frame_step (F := .appR f) hvf (.inr hsa)
    · exact frame_step (F := .appL a) trivial (.inl htf)
    · exact frame_step (F := .appL a) trivial (.inr hsf)
  | @record _ _ _ es Ts hlen _ ih =>
    intro σ hΔ hΓ hst
    rcases first_nonvalue es with hall | ⟨vs, e, rest, rfl, hvs, hne⟩
    · left; exact .record _ hall
    · right; right
      have hlt : vs.length < Ts.length := by simp at hlen; omega
      obtain ⟨S, hS⟩ : ∃ S, Ts[vs.length]? = some S :=
        ⟨Ts[vs.length]'hlt, List.getElem?_eq_getElem _⟩
      rcases ih vs.length e S (by simp) hS hΔ hΓ hst with hv | ht | hs
      · exact absurd hv hne
      · exact frame_step (F := .record vs rest) hvs (.inl ht)
      · exact frame_step (F := .record vs rest) hvs (.inr hs)
  | @proj _ _ _ i e _ _ _ he hS _ ih =>
    intro σ hΔ hΓ hst; right; right
    rcases ih hΔ hΓ hst with hv | ht | hs
    · obtain ⟨vs, rfl⟩ := canon_record hv he
      cases he with
      | record hlen _ =>
        obtain ⟨w, hw⟩ := lookup_exists hlen hS
        exact ⟨_, _, .head (.proj hv hw)⟩
    · exact frame_step (F := .proj i) trivial (.inl ht)
    · exact frame_step (F := .proj i) trivial (.inr hs)
  | @upd _ _ _ i e1 e2 _ _ h1 hS _ ih1 ih2 =>
    intro σ hΔ hΓ hst; right; right
    rcases ih1 hΔ hΓ hst with hv1 | ht1 | hs1
    · rcases ih2 hΔ hΓ hst with hv2 | ht2 | hs2
      · obtain ⟨vs, rfl⟩ := canon_record hv1 h1
        cases h1 with
        | record hlen _ =>
          have hi : i < vs.length := by
            have := (List.getElem?_eq_some_iff.mp hS).1; omega
          exact ⟨_, _, .head (.upd hv1 hv2 hi)⟩
      · exact frame_step (F := .updR i e1) hv1 (.inl ht2)
      · exact frame_step (F := .updR i e1) hv1 (.inr hs2)
    · exact frame_step (F := .updL i e2) trivial (.inl ht1)
    · exact frame_step (F := .updL i e2) trivial (.inr hs1)
  | @inj _ _ _ Ts i e _ _ _ ih =>
    intro σ hΔ hΓ hst
    rcases ih hΔ hΓ hst with hv | ht | hs
    · left; exact .inj _ _ _ hv
    · right; right; exact frame_step (F := .inj Ts i) trivial (.inl ht)
    · right; right; exact frame_step (F := .inj Ts i) trivial (.inr hs)
  | @case _ _ _ e arms _ _ he hlen _ ih _ =>
    intro σ hΔ hΓ hst; right; right
    rcases ih hΔ hΓ hst with hv | ht | hs
    · obtain ⟨i, w, rfl, hw, hi⟩ := canon_variant hv he
      have hi' : i < arms.length := by omega
      exact ⟨_, _, .head (.case hw (List.getElem?_eq_getElem hi'))⟩
    · exact frame_step (F := .case arms) trivial (.inl ht)
    · exact frame_step (F := .case arms) trivial (.inr hs)
  | @narrow _ _ _ lo hi _ _ e _ he _ ih =>
    intro σ hΔ hΓ hst; right; right
    rcases ih hΔ hΓ hst with hv | ht | hs
    · obtain ⟨n, rfl, -⟩ := canon_range hv he
      exact ⟨_, _, .head (.narrow)⟩
    · exact frame_step (F := .narrow lo hi) trivial (.inl ht)
    · exact frame_step (F := .narrow lo hi) trivial (.inr hs)
  | @tryNarrow _ _ _ lo hi _ _ e he ih =>
    intro σ hΔ hΓ hst; right; right
    rcases ih hΔ hΓ hst with hv | ht | hs
    · obtain ⟨n, rfl, -⟩ := canon_range hv he
      exact ⟨_, _, .head (.tryNarrow)⟩
    · exact frame_step (F := .tryNarrow lo hi) trivial (.inl ht)
    · exact frame_step (F := .tryNarrow lo hi) trivial (.inr hs)
  | trap => intro _ _ _ _; right; left; rfl
  | @ens _ _ _ p e _ _ _ _ _ ih _ =>
    intro σ hΔ hΓ hst; right; right
    rcases ih hΔ hΓ hst with hv | ht | hs
    · exact ⟨_, _, .head (.ens hv)⟩
    · exact frame_step (F := .ens p) trivial (.inl ht)
    · exact frame_step (F := .ens p) trivial (.inr hs)
  | mvar hget => intro _ hΔ _ _; subst hΔ; simp at hget
  | massign hget => intro _ hΔ _ _; subst hΔ; simp at hget
  | @declVar _ _ _ init body _ _ _ _ ih _ =>
    intro σ hΔ hΓ hst; right; right
    rcases ih hΔ hΓ hst with hv | ht | hs
    · exact ⟨_, _, .head (.declVar hv)⟩
    · exact frame_step (F := .declVar body) trivial (.inl ht)
    · exact frame_step (F := .declVar body) trivial (.inr hs)
  | while_ => intro _ _ _ _; right; right; exact ⟨_, _, .head (.while_)⟩
  | loc hget =>
    intro σ _ _ hst; right; right
    obtain ⟨v, hv⟩ := lookup_exists hst.1 hget
    exact ⟨_, _, .head (.loc hv)⟩
  | @lassign _ _ _ l e _ hget _ ih =>
    intro σ hΔ hΓ hst; right; right
    rcases ih hΔ hΓ hst with hv | ht | hs
    · have hl : l < σ.length := by
        have := (List.getElem?_eq_some_iff.mp hget).1; rw [hst.1]; exact this
      exact ⟨_, _, .head (.lassign hv hl)⟩
    · exact frame_step (F := .lassign l) trivial (.inl ht)
    · exact frame_step (F := .lassign l) trivial (.inr hs)

/-- **Progress.** A closed well-typed term, run against a store that matches the store
typing, is a value, is `trap` (a defined runtime error), or steps. -/
theorem progress {Θ : List Ty} {σ : Store} {e : Tm} {T : Ty}
    (h : HasType Θ [] [] e T) (hst : StoreTyped Θ σ) :
    IsValue e ∨ e = .trap ∨ ∃ σ' e', Step σ e σ' e' :=
  progress' h rfl rfl hst

end MizanCore
