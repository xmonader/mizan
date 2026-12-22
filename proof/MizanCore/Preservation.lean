import MizanCore.Progress

/-!
# Preservation

A step keeps the program's type. The store may grow (a `var` allocates a slot), so the
store typing may be extended at the end; existing slots keep their types.
-/

namespace MizanCore

/-! ## Frames -/

/-- Inverting the typing of a term in a frame: the hole has some type `U`, and any term of
type `U` (typed against a grown store) can be put back in the hole. -/
theorem Frame.typing {Θ Δ Γ : List Ty} {F : Frame} {e : Tm} {T : Ty}
    (h : HasType Θ Δ Γ (F.plug e) T) :
    ∃ U, HasType Θ Δ Γ e U ∧
      ∀ (Θ' : List Ty) (e' : Tm), HasType (Θ ++ Θ') Δ Γ e' U →
        HasType (Θ ++ Θ') Δ Γ (F.plug e') T := by
  cases F <;> simp only [Frame.plug] at h ⊢
  case arithL => cases h with
    | arith h1 h2 h3 => exact ⟨_, h1, fun Θ' _ he => .arith he (h2.weakenΘ Θ') h3⟩
  case arithR => cases h with
    | arith h1 h2 h3 => exact ⟨_, h2, fun Θ' _ he => .arith (h1.weakenΘ Θ') he h3⟩
  case cmpL => cases h with
    | cmp h1 h2 => exact ⟨_, h1, fun Θ' _ he => .cmp he (h2.weakenΘ Θ')⟩
  case cmpR => cases h with
    | cmp h1 h2 => exact ⟨_, h2, fun Θ' _ he => .cmp (h1.weakenΘ Θ') he⟩
  case ite => cases h with
    | ite h1 h2 h3 => exact ⟨_, h1, fun Θ' _ he => .ite he (h2.weakenΘ Θ') (h3.weakenΘ Θ')⟩
  case letIn => cases h with
    | letIn h1 h2 => exact ⟨_, h1, fun Θ' _ he => .letIn he (h2.weakenΘ Θ')⟩
  case seq => cases h with
    | seq h1 h2 => exact ⟨_, h1, fun Θ' _ he => .seq he (h2.weakenΘ Θ')⟩
  case appL => cases h with
    | app h1 h2 h3 => exact ⟨_, h1, fun Θ' _ he => .app he (h2.weakenΘ Θ') h3⟩
  case appR => cases h with
    | app h1 h2 h3 => exact ⟨_, h2, fun Θ' _ he => .app (h1.weakenΘ Θ') he h3⟩
  case record vs rest =>
    cases h with
    | @record _ _ _ _ Ts hlen hf =>
      have hlt : vs.length < Ts.length := by simp at hlen; omega
      obtain ⟨U, hU⟩ : ∃ U, Ts[vs.length]? = some U :=
        ⟨Ts[vs.length]'hlt, List.getElem?_eq_getElem _⟩
      refine ⟨U, hf vs.length e U (by simp) hU, fun Θ' e' he' => ?_⟩
      refine .record (by simpa using hlen) (fun i e0 S h1 h2 => ?_)
      by_cases hi : i = vs.length
      · subst hi
        rw [lookup_mid_eq] at h1; cases h1
        rw [hU] at h2; cases h2
        exact he'
      · rw [lookup_cons_ne (b := e) hi] at h1
        exact (hf i e0 S h1 h2).weakenΘ Θ'
  case proj => cases h with
    | proj h1 h2 h3 => exact ⟨_, h1, fun _ _ he => .proj he h2 h3⟩
  case updL => cases h with
    | upd h1 h2 h3 => exact ⟨_, h1, fun Θ' _ he => .upd he h2 (h3.weakenΘ Θ')⟩
  case updR => cases h with
    | upd h1 h2 h3 => exact ⟨_, h3, fun Θ' _ he => .upd (h1.weakenΘ Θ') h2 he⟩
  case inj => cases h with
    | inj h1 h2 => exact ⟨_, h2, fun _ _ he => .inj h1 he⟩
  case case => cases h with
    | case h1 h2 h3 =>
      exact ⟨_, h1, fun Θ' _ he => .case he h2 (fun i a S ha hS => (h3 i a S ha hS).weakenΘ Θ')⟩
  case narrow => cases h with
    | narrow h1 h2 => exact ⟨_, h1, fun _ _ he => .narrow he h2⟩
  case tryNarrow => cases h with
    | tryNarrow h1 => exact ⟨_, h1, fun _ _ he => .tryNarrow he⟩
  case ens => cases h with
    | ens h1 h2 h3 => exact ⟨_, h1, fun Θ' _ he => .ens he (h2.weakenΘ Θ') h3⟩
  case declVar => cases h with
    | declVar h1 h2 => exact ⟨_, h1, fun Θ' _ he => .declVar he (h2.weakenΘ Θ')⟩
  case lassign => cases h with
    | lassign h1 h2 => exact ⟨_, h2, fun Θ' _ he => .lassign (lookup_append h1) he⟩

/-! ## Results of checks -/

theorem checkRange_typed {Θ Δ Γ : List Ty} {lo hi : Int} {r : Option Int} :
    HasType Θ Δ Γ (checkRange lo hi r) (.range lo hi) := by
  cases r with
  | none => exact .trap
  | some n =>
    simp only [checkRange]
    split
    · rename_i h; exact .lit (.range h.1 h.2)
    · exact .trap

theorem checkResult_typed {Θ Δ Γ : List Ty} {lo hi n : Int} :
    HasType Θ Δ Γ (checkResult lo hi n) (.checkResult lo hi) := by
  simp only [checkResult]
  split
  · rename_i h; exact .inj rfl (.lit (.range h.1 h.2))
  · exact .inj rfl .unit

/-! ## Store typing -/

theorem StoreTyped.set {Θ : List Ty} {σ : Store} {l : Nat} {v : Tm} {S : Ty}
    (hst : StoreTyped Θ σ) (hl : Θ[l]? = some S) (hv : IsValue v) (hc : Closed v S) :
    StoreTyped Θ (σ.set l v) := by
  refine ⟨by simpa using hst.1, fun l' w T hw hT => ?_⟩
  rw [List.getElem?_set] at hw
  by_cases h : l = l'
  · subst h
    rw [if_pos rfl] at hw
    split at hw
    · cases hw; rw [hl] at hT; cases hT; exact ⟨hv, hc⟩
    · cases hw
  · rw [if_neg h] at hw
    exact hst.2 l' w T hw hT

theorem StoreTyped.push {Θ : List Ty} {σ : Store} {v : Tm} {S : Ty}
    (hst : StoreTyped Θ σ) (hv : IsValue v) (hc : Closed v S) :
    StoreTyped (Θ ++ [S]) (σ ++ [v]) := by
  refine ⟨by simp [hst.1], fun l w T hw hT => ?_⟩
  by_cases hl : l < σ.length
  · rw [List.getElem?_append_left hl] at hw
    rw [List.getElem?_append_left (by rw [← hst.1]; exact hl)] at hT
    exact hst.2 l w T hw hT
  · rw [List.getElem?_append_right (by omega)] at hw
    rw [List.getElem?_append_right (by rw [← hst.1]; omega)] at hT
    rw [← hst.1] at hT
    cases hk : l - σ.length with
    | zero => rw [hk] at hw hT; cases hw; cases hT; exact ⟨hv, hc⟩
    | succ k => rw [hk] at hw; simp at hw

/-! ## Preservation -/

/-- Head reductions preserve types. -/
theorem head_preservation {σ σ' : Store} {e e' : Tm} (hs : Head σ e σ' e') :
    ∀ {Θ : List Ty} {T : Ty}, HasType Θ [] [] e T → StoreTyped Θ σ →
      ∃ Θ', HasType (Θ ++ Θ') [] [] e' T ∧ StoreTyped (Θ ++ Θ') σ' := by
  cases hs with
  | arith =>
    intro Θ T h hst
    cases h with
    | arith _ _ hs => exact ⟨[], checkRange_typed.sub hs, by simpa using hst⟩
  | cmp =>
    intro Θ T h hst
    cases h with
    | cmp => exact ⟨[], .bool, by simpa using hst⟩
  | iteT =>
    intro Θ T h hst
    cases h with
    | ite _ h1 _ => exact ⟨[], by simpa using h1, by simpa using hst⟩
  | iteF =>
    intro Θ T h hst
    cases h with
    | ite _ _ h2 => exact ⟨[], by simpa using h2, by simpa using hst⟩
  | letIn hv =>
    intro Θ T h hst
    cases h with
    | letIn h1 h2 => exact ⟨[], by simpa using h2.subst0 (value_closed hv h1), by simpa using hst⟩
  | seq =>
    intro Θ T h hst
    cases h with
    | seq _ h2 => exact ⟨[], by simpa using h2, by simpa using hst⟩
  | @app T1 T2 pre post body v hv =>
    intro Θ T h hst
    cases h with
    | app hf ha hsub =>
      cases hf with
      | fn hpre hpost hbody hsubf =>
        obtain ⟨A', B', heq, hA, hB⟩ := hsubf.up_arrow rfl
        cases heq
        have hvc : Closed v T1 := value_closed hv (ha.sub hA)
        have hfc : Closed (.fn T1 T2 pre post body) (.arrow T1 T2) := fun _ _ Γ =>
          .fn (hpre.weaken [] [] Γ) (hpost.weaken [] [] Γ) (hbody.weaken [] [] Γ) (.refl _)
        have hpre' : HasType [] [] [] (subst 0 v pre) .bool := hpre.subst0 hvc
        have hpost' : HasType [] [] [T2] (subst 1 v post) .bool := hpost.subst hvc [T2] [] rfl
        have hbody' : HasType [] [] [] (subst 0 (.fn T1 T2 pre post body) (subst 0 v body)) T2 :=
          (hbody.subst0 hvc).subst0 hfc
        refine ⟨[], ?_, by simpa using hst⟩
        simp only [List.append_nil, callBody]
        exact .ite (hpre'.weaken Θ [] []) (.ens (hbody'.weaken Θ [] []) (hpost'.weaken Θ [] [])
          (.trans hB hsub)) .trap
  | proj _ hget =>
    intro Θ T h hst
    cases h with
    | proj hrec hS hsub =>
      cases hrec with
      | record _ hf => exact ⟨[], by simpa using (hf _ _ _ hget hS).sub hsub, by simpa using hst⟩
  | @upd i vs v _ _ _ =>
    intro Θ T h hst
    cases h with
    | upd hrec hS hv2 =>
      cases hrec with
      | record hlen hf =>
        refine ⟨[], ?_, by simpa using hst⟩
        simp only [List.append_nil]
        refine .record (by simpa using hlen) (fun j e S' h1 h2 => ?_)
        rw [List.getElem?_set] at h1
        by_cases hij : i = j
        · subst hij
          rw [if_pos rfl] at h1
          split at h1
          · cases h1; rw [hS] at h2; cases h2; exact hv2
          · contradiction
        · rw [if_neg hij] at h1
          exact hf j e S' h1 h2
  | case hv harm =>
    intro Θ T h hst
    cases h with
    | case hinj _ harms =>
      cases hinj with
      | inj hS hw =>
        exact ⟨[], by simpa using (harms _ _ _ harm hS).subst0 (value_closed hv hw),
          by simpa using hst⟩
  | narrow =>
    intro Θ T h hst
    cases h with
    | narrow _ hs => exact ⟨[], checkRange_typed.sub hs, by simpa using hst⟩
  | tryNarrow =>
    intro Θ T h hst
    cases h with
    | tryNarrow _ => exact ⟨[], checkResult_typed, by simpa using hst⟩
  | ens hv =>
    intro Θ T h hst
    cases h with
    | ens he hp hs =>
      exact ⟨[], by simpa using .ite (hp.subst0 (value_closed hv he)) (he.sub hs) .trap,
        by simpa using hst⟩
  | loc hget =>
    intro Θ T h hst
    cases h with
    | loc hl hs =>
      obtain ⟨_, hc⟩ := hst.2 _ _ _ hget hl
      exact ⟨[], (hc.sub hs) _ _ _, by simpa using hst⟩
  | lassign hv _ =>
    intro Θ T h hst
    cases h with
    | lassign hl he =>
      exact ⟨[], .unit, by simpa using hst.set hl hv (value_closed hv he)⟩
  | @declVar v body hv =>
    intro Θ T h hst
    cases h with
    | @declVar _ _ _ _ _ S _ hinit hbody =>
      refine ⟨[S], ?_, hst.push hv (value_closed hv hinit)⟩
      have hl : (Θ ++ [S])[σ.length]? = some S := by rw [hst.1]; simp
      exact (hbody.weakenΘ [S]).substM [] [] S σ.length rfl hl
  | while_ =>
    intro Θ T h hst
    cases h with
    | while_ hc hb =>
      exact ⟨[], by simpa using .ite hc (.seq hb (.while_ hc hb)) .unit, by simpa using hst⟩

/-- **Preservation.** If a well-typed program steps, the result has the same type,
against a store typing that extends the old one, and the new store matches it. -/
theorem preservation {σ σ' : Store} {e e' : Tm} (hs : Step σ e σ' e') :
    ∀ {Θ : List Ty} {T : Ty}, HasType Θ [] [] e T → StoreTyped Θ σ →
      ∃ Θ', HasType (Θ ++ Θ') [] [] e' T ∧ StoreTyped (Θ ++ Θ') σ' := by
  induction hs with
  | ctx _ _ ih =>
    intro Θ T h hst
    obtain ⟨U, he, k⟩ := Frame.typing h
    obtain ⟨Θ', he', hst'⟩ := ih he hst
    exact ⟨Θ', k Θ' _ he', hst'⟩
  | trap => intro Θ T _ hst; exact ⟨[], .trap, by simpa using hst⟩
  | head h => exact head_preservation h

end MizanCore
