import MizanCore.Weakening

/-!
# Substitution lemmas

* `HasType.subst`: substituting a closed value for an immutable variable preserves typing.
* `HasType.substM`: replacing a mutable variable by a store location of the same type
  preserves typing.
-/

namespace MizanCore

theorem map_lookup {f : Tm → Tm} {es : List Tm} {i : Nat} {e : Tm}
    (h : (es.map f)[i]? = some e) : ∃ e0, es[i]? = some e0 ∧ e = f e0 := by
  rw [List.getElem?_map] at h
  cases h' : es[i]? with
  | none => rw [h'] at h; cases h
  | some e0 => rw [h'] at h; cases h; exact ⟨e0, rfl, rfl⟩

theorem HasType.subst {v : Tm} {Tv : Ty} (hv : Closed v Tv)
    {Θ Δ Γ : List Ty} {e : Tm} {U : Ty} (h : HasType Θ Δ Γ e U) :
    ∀ Γ1 Γ2, Γ = Γ1 ++ Tv :: Γ2 → HasType Θ Δ (Γ1 ++ Γ2) (MizanCore.subst Γ1.length v e) U := by
  induction h with
  | @var _ _ _ i S T hget hsub =>
    intro Γ1 Γ2 heq
    subst heq
    simp only [MizanCore.subst]
    by_cases h1 : i < Γ1.length
    · rw [if_pos h1]; rw [lookup_mid_lt h1] at hget; exact .var hget hsub
    · rw [if_neg h1]
      by_cases h2 : i = Γ1.length
      · rw [if_pos h2]; subst h2; rw [lookup_mid_eq] at hget; cases hget; exact (hv _ _ _).sub hsub
      · rw [if_neg h2]; rw [lookup_mid_gt (by omega)] at hget; exact .var hget hsub
  | lit h1 => intro _ _ _; simp only [MizanCore.subst]; exact .lit h1
  | bool => intro _ _ _; simp only [MizanCore.subst]; exact .bool
  | unit => intro _ _ _; simp only [MizanCore.subst]; exact .unit
  | arith _ _ h3 ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .arith (ih1 Γ1 Γ2 heq) (ih2 Γ1 Γ2 heq) h3
  | cmp _ _ ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .cmp (ih1 Γ1 Γ2 heq) (ih2 Γ1 Γ2 heq)
  | ite _ _ _ ih1 ih2 ih3 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]
    exact .ite (ih1 Γ1 Γ2 heq) (ih2 Γ1 Γ2 heq) (ih3 Γ1 Γ2 heq)
  | @letIn _ _ _ _ _ S _ _ _ ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]
    exact .letIn (ih1 Γ1 Γ2 heq) (ih2 (S :: Γ1) Γ2 (by rw [heq]; rfl))
  | seq _ _ ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .seq (ih1 Γ1 Γ2 heq) (ih2 Γ1 Γ2 heq)
  | @fn _ _ _ T1 T2 _ _ _ _ _ _ _ h4 ih1 ih2 ih3 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]
    exact .fn (ih1 (T1 :: Γ1) Γ2 (by rw [heq]; rfl))
      (ih2 (T2 :: T1 :: Γ1) Γ2 (by rw [heq]; rfl))
      (ih3 (T1 :: .arrow T1 T2 :: Γ1) Γ2 (by rw [heq]; rfl)) h4
  | app _ _ h3 ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .app (ih1 Γ1 Γ2 heq) (ih2 Γ1 Γ2 heq) h3
  | record hlen _ ih =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]
    refine .record (by simpa using hlen) (fun i e S he hS => ?_)
    obtain ⟨e0, he0, rfl⟩ := map_lookup he
    exact ih i e0 S he0 hS Γ1 Γ2 heq
  | proj _ h2 h3 ih =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .proj (ih Γ1 Γ2 heq) h2 h3
  | upd _ h2 _ ih1 ih3 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .upd (ih1 Γ1 Γ2 heq) h2 (ih3 Γ1 Γ2 heq)
  | inj h1 _ ih => intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .inj h1 (ih Γ1 Γ2 heq)
  | case _ hlen _ ih1 ih3 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]
    refine .case (ih1 Γ1 Γ2 heq) (by simpa using hlen) (fun i a S ha hS => ?_)
    obtain ⟨a0, ha0, rfl⟩ := map_lookup ha
    exact ih3 i a0 S ha0 hS (S :: Γ1) Γ2 (by rw [heq]; rfl)
  | narrow _ h2 ih => intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .narrow (ih Γ1 Γ2 heq) h2
  | tryNarrow _ ih => intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .tryNarrow (ih Γ1 Γ2 heq)
  | trap => intro _ _ _; simp only [MizanCore.subst]; exact .trap
  | @ens _ _ _ _ _ S _ _ _ h3 ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]
    exact .ens (ih1 Γ1 Γ2 heq) (ih2 (S :: Γ1) Γ2 (by rw [heq]; rfl)) h3
  | mvar h1 h2 => intro _ _ _; simp only [MizanCore.subst]; exact .mvar h1 h2
  | massign h1 _ ih =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .massign h1 (ih Γ1 Γ2 heq)
  | declVar _ _ ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .declVar (ih1 Γ1 Γ2 heq) (ih2 Γ1 Γ2 heq)
  | while_ _ _ ih1 ih2 =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .while_ (ih1 Γ1 Γ2 heq) (ih2 Γ1 Γ2 heq)
  | loc h1 h2 => intro _ _ _; simp only [MizanCore.subst]; exact .loc h1 h2
  | lassign h1 _ ih =>
    intro Γ1 Γ2 heq; simp only [MizanCore.subst]; exact .lassign h1 (ih Γ1 Γ2 heq)

/-- Substitution for the innermost variable, the form used by the semantics. -/
theorem HasType.subst0 {v : Tm} {S : Ty} (hv : Closed v S) {Θ Δ Γ : List Ty} {e : Tm} {T : Ty}
    (h : HasType Θ Δ (S :: Γ) e T) : HasType Θ Δ Γ (MizanCore.subst 0 v e) T :=
  h.subst hv [] Γ rfl

theorem HasType.substM {Θ Δ Γ : List Ty} {e : Tm} {U : Ty} (h : HasType Θ Δ Γ e U) :
    ∀ (Δ1 Δ2 : List Ty) (S : Ty) (l : Nat), Δ = Δ1 ++ S :: Δ2 → Θ[l]? = some S →
      HasType Θ (Δ1 ++ Δ2) Γ (MizanCore.substM Δ1.length l e) U := by
  induction h with
  | var h1 h2 => intro _ _ _ _ _ _; simp only [MizanCore.substM]; exact .var h1 h2
  | lit h1 => intro _ _ _ _ _ _; simp only [MizanCore.substM]; exact .lit h1
  | bool => intro _ _ _ _ _ _; simp only [MizanCore.substM]; exact .bool
  | unit => intro _ _ _ _ _ _; simp only [MizanCore.substM]; exact .unit
  | arith _ _ h3 ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .arith (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl) h3
  | cmp _ _ ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .cmp (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl)
  | ite _ _ _ ih1 ih2 ih3 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .ite (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl) (ih3 Δ1 Δ2 S l heq hl)
  | letIn _ _ ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .letIn (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl)
  | seq _ _ ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .seq (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl)
  | fn h1 h2 h3 h4 => intro _ _ _ _ _ _; simp only [MizanCore.substM]; exact .fn h1 h2 h3 h4
  | app _ _ h3 ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .app (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl) h3
  | record hlen _ ih =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    refine .record (by simpa using hlen) (fun i e S' he hS => ?_)
    obtain ⟨e0, he0, rfl⟩ := map_lookup he
    exact ih i e0 S' he0 hS Δ1 Δ2 S l heq hl
  | proj _ h2 h3 ih =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]; exact .proj (ih Δ1 Δ2 S l heq hl) h2 h3
  | upd _ h2 _ ih1 ih3 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .upd (ih1 Δ1 Δ2 S l heq hl) h2 (ih3 Δ1 Δ2 S l heq hl)
  | inj h1 _ ih =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]; exact .inj h1 (ih Δ1 Δ2 S l heq hl)
  | case _ hlen _ ih1 ih3 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    refine .case (ih1 Δ1 Δ2 S l heq hl) (by simpa using hlen) (fun i a S' ha hS => ?_)
    obtain ⟨a0, ha0, rfl⟩ := map_lookup ha
    exact ih3 i a0 S' ha0 hS Δ1 Δ2 S l heq hl
  | narrow _ h2 ih =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]; exact .narrow (ih Δ1 Δ2 S l heq hl) h2
  | tryNarrow _ ih =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]; exact .tryNarrow (ih Δ1 Δ2 S l heq hl)
  | trap => intro _ _ _ _ _ _; simp only [MizanCore.substM]; exact .trap
  | ens _ _ h3 ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .ens (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl) h3
  | @mvar _ _ _ k _ _ hget hsub =>
    intro Δ1 Δ2 S l heq hl
    subst heq
    simp only [MizanCore.substM]
    by_cases h1 : k < Δ1.length
    · rw [if_pos h1]; rw [lookup_mid_lt h1] at hget; exact .mvar hget hsub
    · rw [if_neg h1]
      by_cases h2 : k = Δ1.length
      · rw [if_pos h2]; subst h2; rw [lookup_mid_eq] at hget; cases hget; exact .loc hl hsub
      · rw [if_neg h2]; rw [lookup_mid_gt (by omega)] at hget; exact .mvar hget hsub
  | @massign _ _ _ k _ _ hget _ ih =>
    intro Δ1 Δ2 S l heq hl
    have ih' := ih Δ1 Δ2 S l heq hl
    subst heq
    simp only [MizanCore.substM]
    by_cases h1 : k < Δ1.length
    · rw [if_pos h1]; rw [lookup_mid_lt h1] at hget; exact .massign hget ih'
    · rw [if_neg h1]
      by_cases h2 : k = Δ1.length
      · rw [if_pos h2]; subst h2; rw [lookup_mid_eq] at hget; cases hget; exact .lassign hl ih'
      · rw [if_neg h2]; rw [lookup_mid_gt (by omega)] at hget; exact .massign hget ih'
  | @declVar _ _ _ _ _ S0 _ _ _ ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .declVar (ih1 Δ1 Δ2 S l heq hl) (ih2 (S0 :: Δ1) Δ2 S l (by rw [heq]; rfl) hl)
  | while_ _ _ ih1 ih2 =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]
    exact .while_ (ih1 Δ1 Δ2 S l heq hl) (ih2 Δ1 Δ2 S l heq hl)
  | loc h1 h2 => intro _ _ _ _ _ _; simp only [MizanCore.substM]; exact .loc h1 h2
  | lassign h1 _ ih =>
    intro Δ1 Δ2 S l heq hl; simp only [MizanCore.substM]; exact .lassign h1 (ih Δ1 Δ2 S l heq hl)

end MizanCore
