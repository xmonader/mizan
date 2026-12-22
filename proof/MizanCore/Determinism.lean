import MizanCore.NoAlias

/-!
# Determinism, and what it says about contracts

The Checked-level semantics is deterministic: a configuration has at most one next
step, so a program has at most one outcome. With progress this makes the contract
checks unavoidable: a call can only step into its `requires` check, and a returning
function body can only step into its `ensures` check.
-/

namespace MizanCore

@[simp] theorem isValue_lit {n : Int} : IsValue (.lit n) := .lit n
@[simp] theorem isValue_bool {b : Bool} : IsValue (.bool b) := .bool b
@[simp] theorem isValue_unit : IsValue .unit := .unit
@[simp] theorem isValue_fn {T1 T2 : Ty} {pre post body : Tm} :
    IsValue (.fn T1 T2 pre post body) := .fn _ _ _ _ _
@[simp] theorem isValue_inj_iff {Ts : List Ty} {i : Nat} {v : Tm} :
    IsValue (.inj Ts i v) ↔ IsValue v :=
  ⟨fun h => by cases h; assumption, fun h => .inj _ _ _ h⟩
@[simp] theorem not_isValue_trap : ¬ IsValue .trap := fun h => by cases h

/-- Head reductions are deterministic. -/
theorem Head.det {σ σ1 σ2 : Store} {e e1 e2 : Tm} (h1 : Head σ e σ1 e1) (h2 : Head σ e σ2 e2) :
    σ1 = σ2 ∧ e1 = e2 := by
  cases h1 <;> cases h2 <;> simp_all

/-- The hole of a frame around a head redex holds a value: head reductions happen only
once their operands are evaluated. -/
theorem Head.hole_value {σ σ' : Store} {r r' e : Tm} {F : Frame} (h : Head σ r σ' r')
    (hF : F.WF) (he : F.plug e = r) : IsValue e := by
  cases h <;> cases F <;> simp only [Frame.plug, Frame.WF] at he hF <;> simp_all

/-- Elements to the left are values, the elements at the split are not: the split
point of a list is unique. -/
theorem split_unique {vs1 vs2 r1 r2 : List Tm} {e1 e2 : Tm}
    (h1 : ∀ v ∈ vs1, IsValue v) (h2 : ∀ v ∈ vs2, IsValue v)
    (n1 : ¬ IsValue e1) (n2 : ¬ IsValue e2) (h : vs1 ++ e1 :: r1 = vs2 ++ e2 :: r2) :
    vs1 = vs2 ∧ e1 = e2 ∧ r1 = r2 := by
  induction vs1 generalizing vs2 with
  | nil =>
    cases vs2 with
    | nil => simp at h; exact ⟨rfl, h⟩
    | cons b bs =>
      simp at h
      exact absurd (h.1 ▸ h2 b (by simp)) n1
  | cons a as ih =>
    cases vs2 with
    | nil =>
      simp at h
      exact absurd (h.1 ▸ h1 a (by simp)) n2
    | cons b bs =>
      simp at h
      obtain ⟨rfl, h⟩ := h
      obtain ⟨rfl, rfl, rfl⟩ :=
        ih (fun v hv => h1 v (by simp [hv])) (fun v hv => h2 v (by simp [hv])) h
      exact ⟨rfl, rfl, rfl⟩

/-- A term has at most one decomposition into a frame and a non-value hole. -/
theorem Frame.plug_inj {F1 F2 : Frame} {e1 e2 : Tm} (hF1 : F1.WF) (hF2 : F2.WF)
    (n1 : ¬ IsValue e1) (n2 : ¬ IsValue e2) (h : F1.plug e1 = F2.plug e2) :
    F1 = F2 ∧ e1 = e2 := by
  cases F1 <;> cases F2 <;> simp only [Frame.plug, Frame.WF, Tm.arith.injEq, Tm.cmp.injEq,
    Tm.ite.injEq, Tm.letIn.injEq, Tm.seq.injEq, Tm.app.injEq, Tm.record.injEq, Tm.proj.injEq,
    Tm.upd.injEq, Tm.inj.injEq, Tm.case.injEq, Tm.narrow.injEq, Tm.tryNarrow.injEq,
    Tm.ens.injEq, Tm.declVar.injEq, Tm.lassign.injEq, reduceCtorEq] at h hF1 hF2 ⊢
  case record.record vs1 rest1 vs2 rest2 =>
    obtain ⟨rfl, rfl, rfl⟩ := split_unique hF1 hF2 n1 n2 h
    simp
  all_goals simp_all

/-- **Determinism.** The Checked-level semantics has at most one next step. -/
theorem Step.det {σ σ1 σ2 : Store} {e e1 e2 : Tm} (h1 : Step σ e σ1 e1) :
    Step σ e σ2 e2 → σ1 = σ2 ∧ e1 = e2 := by
  induction h1 generalizing σ2 e2 with
  | @ctx σ1 a a' F1 hF1 hs1 ih =>
    intro h2
    generalize hE : F1.plug a = E at h2
    cases h2 with
    | @ctx _ b b' F2 hF2 hs2 =>
      obtain ⟨rfl, rfl⟩ := Frame.plug_inj hF1 hF2 (value_no_step hs1) (value_no_step hs2) hE
      obtain ⟨rfl, rfl⟩ := ih hs2
      exact ⟨rfl, rfl⟩
    | @trap F2 hF2 =>
      obtain ⟨rfl, rfl⟩ := Frame.plug_inj hF1 hF2 (value_no_step hs1) not_isValue_trap hE
      exact absurd hs1 trap_no_step
    | head h => exact absurd (h.hole_value hF1 hE) (value_no_step hs1)
  | @trap F1 hF1 =>
    intro h2
    generalize hE : F1.plug .trap = E at h2
    cases h2 with
    | @ctx _ b b' F2 hF2 hs2 =>
      obtain ⟨rfl, rfl⟩ := Frame.plug_inj hF1 hF2 not_isValue_trap (value_no_step hs2) hE
      exact absurd hs2 trap_no_step
    | @trap F2 hF2 => exact ⟨rfl, rfl⟩
    | head h => exact absurd (h.hole_value hF1 hE) not_isValue_trap
  | head h1 =>
    intro h2
    cases h2 with
    | ctx hF2 hs2 => exact absurd (h1.hole_value hF2 rfl) (value_no_step hs2)
    | trap hF2 => exact absurd (h1.hole_value hF2 rfl) not_isValue_trap
    | head h2 => exact h1.det h2

/-- A final configuration: a value or `trap`. -/
def Final (e : Tm) : Prop := IsValue e ∨ e = .trap

theorem final_no_step {σ σ' : Store} {e e' : Tm} (h : Final e) : ¬ Step σ e σ' e' := by
  rcases h with h | rfl
  · exact fun hs => value_no_step hs h
  · exact trap_no_step

/-- **A program has at most one outcome**: two runs that both finish agree on the
result and on the final store. -/
theorem outcome_unique {σ σ1 σ2 : Store} {e v1 v2 : Tm} (h1 : Steps σ e σ1 v1)
    (h2 : Steps σ e σ2 v2) (f1 : Final v1) (f2 : Final v2) : σ1 = σ2 ∧ v1 = v2 := by
  induction h1 generalizing σ2 v2 with
  | refl =>
    cases h2 with
    | refl => exact ⟨rfl, rfl⟩
    | step s _ => exact absurd s (final_no_step f1)
  | step s1 _ ih =>
    cases h2 with
    | refl => exact absurd s1 (final_no_step f2)
    | step s2 r2 =>
      obtain ⟨rfl, rfl⟩ := s1.det s2
      exact ih r2 f1 f2

/-! ## Contracts cannot be skipped -/

/-- A call of a function on a value can only step to the `requires` check of
`callBody`: the precondition is evaluated first, and if it is false the call traps. -/
theorem call_checks_requires {σ σ' : Store} {T1 T2 : Ty} {pre post body v e' : Tm}
    (hv : IsValue v) (hs : Step σ (.app (.fn T1 T2 pre post body) v) σ' e') :
    σ' = σ ∧ e' = .ite (subst 0 v pre)
      (.ens (subst 1 v post) (subst 0 (.fn T1 T2 pre post body) (subst 0 v body))) .trap := by
  obtain ⟨rfl, rfl⟩ := hs.det (.head (.app hv))
  exact ⟨rfl, rfl⟩

/-- When the body of a call has produced its result `v`, the only next step checks the
postcondition on `v`: the result is returned only if `post[result := v]` is true. -/
theorem return_checks_ensures {σ σ' : Store} {p v e' : Tm} (hv : IsValue v)
    (hs : Step σ (.ens p v) σ' e') : σ' = σ ∧ e' = .ite (subst 0 v p) v .trap := by
  obtain ⟨rfl, rfl⟩ := hs.det (.head (.ens hv))
  exact ⟨rfl, rfl⟩

/-- A failed check stays failed: from `ite (false) _ trap` the only outcome is `trap`. -/
theorem failed_check_traps {σ σ' : Store} {e1 e' : Tm}
    (hs : Step σ (.ite (.bool false) e1 .trap) σ' e') : σ' = σ ∧ e' = .trap := by
  obtain ⟨rfl, rfl⟩ := hs.det (.head .iteF)
  exact ⟨rfl, rfl⟩

end MizanCore
