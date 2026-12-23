import MizanCore.Determinism

/-!
# An executable reference evaluator for Mizan Core

`step?` is a computable one-step function and `eval` iterates it with a fuel bound. Both are
proved to agree with the relational semantics of `Semantics.lean`:

* `step?_sound`, `step?_complete`: `step? σ e = some (σ', e')` exactly when `Step σ e σ' e'`.
* `eval_value_sound`, `eval_trap_sound`: an answer of `eval` is reached by `Steps`.
* `eval_complete`: a run that reaches a value or `trap` is found by `eval` with enough fuel.
* `eval_not_stuck`: on a well-typed program `eval` never answers `stuck`.

Nothing here is trusted beyond Lean's kernel: the evaluator is an ordinary Lean function and
the compiled executable (`RefMain.lean`) runs this same definition.
-/

namespace MizanCore

/-! ## Values, decided -/

mutual
/-- Decides `IsValue`. -/
def isValue : Tm → Bool
  | .lit _ | .bool _ | .unit | .fn .. => true
  | .record es => isValueList es
  | .inj _ _ v => isValue v
  | _ => false

def isValueList : List Tm → Bool
  | [] => true
  | e :: es => isValue e && isValueList es
end

mutual
theorem isValue_sound : (e : Tm) → isValue e = true → IsValue e
  | .lit n, _ => .lit n
  | .bool b, _ => .bool b
  | .unit, _ => .unit
  | .fn .., _ => .fn ..
  | .record es, h => .record es (isValueList_sound es (by simpa [isValue] using h))
  | .inj Ts i v, h => .inj Ts i v (isValue_sound v (by simpa [isValue] using h))
  | .var _, h | .arith .., h | .cmp .., h | .ite .., h | .letIn .., h | .seq .., h | .app .., h
  | .proj .., h | .upd .., h | .case .., h | .narrow .., h | .tryNarrow .., h | .trap, h
  | .ens .., h | .mvar _, h | .massign .., h | .declVar .., h | .while_ .., h | .loc _, h
  | .lassign .., h => by simp [isValue] at h

theorem isValueList_sound : (es : List Tm) → isValueList es = true → ∀ e ∈ es, IsValue e
  | [], _ => by simp
  | e :: es, h => by
    simp only [isValueList, Bool.and_eq_true] at h
    intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact isValue_sound _ h.1
    · exact isValueList_sound es h.2 x hx
end

theorem isValueList_of_forall : (es : List Tm) → (∀ e ∈ es, isValue e = true) → isValueList es = true
  | [], _ => rfl
  | e :: es, h => by
    simp only [isValueList, Bool.and_eq_true]
    exact ⟨h e (List.mem_cons_self ..), isValueList_of_forall es (fun x hx => h x (List.mem_cons_of_mem _ hx))⟩

theorem isValue_complete {e : Tm} (h : IsValue e) : isValue e = true := by
  induction h with
  | lit | bool | unit | fn => rfl
  | record es _ ih => simp only [isValue]; exact isValueList_of_forall es ih
  | inj _ _ _ _ ih => simpa [isValue] using ih

theorem isValue_iff {e : Tm} : isValue e = true ↔ IsValue e :=
  ⟨isValue_sound e, isValue_complete⟩

/-! ## One step -/

/-- Step inside frame `F` given the step result `r` of the hole `e`: a `trap` in the hole
propagates, otherwise the hole's step is plugged back into the frame. -/
def inFrame (σ : Store) (F : Frame) (e : Tm) (r : Option (Store × Tm)) : Option (Store × Tm) :=
  match e with
  | .trap => some (σ, .trap)
  | _ => r.map fun p => (p.1, F.plug p.2)

mutual
/-- The next configuration, if any: a computable version of `Step`. -/
def step? (σ : Store) : Tm → Option (Store × Tm)
  | .arith op lo hi e1 e2 =>
      if isValue e1 then
        if isValue e2 then
          match e1, e2 with
          | .lit a, .lit b => some (σ, checkRange lo hi (op.eval lo hi a b))
          | _, _ => none
        else inFrame σ (.arithR op lo hi e1) e2 (step? σ e2)
      else inFrame σ (.arithL op lo hi e2) e1 (step? σ e1)
  | .cmp op e1 e2 =>
      if isValue e1 then
        if isValue e2 then
          match e1, e2 with
          | .lit a, .lit b => some (σ, .bool (op.eval a b))
          | _, _ => none
        else inFrame σ (.cmpR op e1) e2 (step? σ e2)
      else inFrame σ (.cmpL op e2) e1 (step? σ e1)
  | .ite c e1 e2 =>
      if isValue c then
        match c with
        | .bool b => some (σ, if b then e1 else e2)
        | _ => none
      else inFrame σ (.ite e1 e2) c (step? σ c)
  | .letIn e1 e2 =>
      if isValue e1 then some (σ, subst 0 e1 e2) else inFrame σ (.letIn e2) e1 (step? σ e1)
  | .seq e1 e2 =>
      if isValue e1 then some (σ, e2) else inFrame σ (.seq e2) e1 (step? σ e1)
  | .app f a =>
      if isValue f then
        if isValue a then
          match f with
          | .fn T1 T2 pre post body => some (σ, callBody T1 T2 pre post body a)
          | _ => none
        else inFrame σ (.appR f) a (step? σ a)
      else inFrame σ (.appL a) f (step? σ f)
  | .record es => stepRecord σ [] es
  | .proj i e =>
      if isValue e then
        match e with
        | .record vs => vs[i]?.map fun v => (σ, v)
        | _ => none
      else inFrame σ (.proj i) e (step? σ e)
  | .upd i e1 e2 =>
      if isValue e1 then
        if isValue e2 then
          match e1 with
          | .record vs => if i < vs.length then some (σ, .record (vs.set i e2)) else none
          | _ => none
        else inFrame σ (.updR i e1) e2 (step? σ e2)
      else inFrame σ (.updL i e2) e1 (step? σ e1)
  | .inj Ts i e => if isValue e then none else inFrame σ (.inj Ts i) e (step? σ e)
  | .case e arms =>
      if isValue e then
        match e with
        | .inj _ i v => arms[i]?.map fun a => (σ, subst 0 v a)
        | _ => none
      else inFrame σ (.case arms) e (step? σ e)
  | .narrow lo hi e =>
      if isValue e then
        match e with
        | .lit n => some (σ, checkRange lo hi (some n))
        | _ => none
      else inFrame σ (.narrow lo hi) e (step? σ e)
  | .tryNarrow lo hi e =>
      if isValue e then
        match e with
        | .lit n => some (σ, checkResult lo hi n)
        | _ => none
      else inFrame σ (.tryNarrow lo hi) e (step? σ e)
  | .ens p e =>
      if isValue e then some (σ, .ite (subst 0 e p) e .trap) else inFrame σ (.ens p) e (step? σ e)
  | .loc l => σ[l]?.map fun v => (σ, v)
  | .lassign l e =>
      if isValue e then (if l < σ.length then some (σ.set l e, .unit) else none)
      else inFrame σ (.lassign l) e (step? σ e)
  | .declVar init body =>
      if isValue init then some (σ ++ [init], substM 0 σ.length body)
      else inFrame σ (.declVar body) init (step? σ init)
  | .while_ c b => some (σ, .ite c (.seq b (.while_ c b)) .unit)
  | .var _ | .lit _ | .bool _ | .unit | .fn .. | .trap | .mvar _ | .massign .. => none

/-- Steps the first element of `es` that is not a value; `vs` are the values before it. -/
def stepRecord (σ : Store) (vs : List Tm) : List Tm → Option (Store × Tm)
  | [] => none
  | e :: rest =>
      if isValue e then stepRecord σ (vs ++ [e]) rest
      else inFrame σ (.record vs rest) e (step? σ e)
end

theorem inFrame_sound {σ σ' : Store} {F : Frame} {e e' : Tm} {r : Option (Store × Tm)}
    (hF : F.WF) (ih : ∀ σ1 e1, r = some (σ1, e1) → Step σ e σ1 e1)
    (h : inFrame σ F e r = some (σ', e')) : Step σ (F.plug e) σ' e' := by
  unfold inFrame at h
  split at h
  · cases h; exact .trap hF
  · cases hr : r with
    | none => rw [hr] at h; cases h
    | some p =>
      rw [hr] at h
      cases h
      exact .ctx hF (ih p.1 p.2 hr)

theorem step_ite_bool {σ : Store} {e1 e2 : Tm} (b : Bool) :
    Step σ (.ite (.bool b) e1 e2) σ (if b then e1 else e2) := by
  cases b
  · exact .head .iteF
  · exact .head .iteT

mutual
theorem step?_sound : (σ : Store) → (e : Tm) → ∀ {σ' e'}, step? σ e = some (σ', e') →
    Step σ e σ' e'
  | σ, .arith op lo hi e1 e2, σ', e', h => by
    simp only [step?] at h
    split at h
    · split at h
      · split at h
        · cases h; exact .head .arith
        · cases h
      · exact inFrame_sound (F := .arithR op lo hi e1) (isValue_sound _ ‹_›)
          (fun _ _ hr => step?_sound σ e2 hr) h
    · exact inFrame_sound (F := .arithL op lo hi e2) trivial (fun _ _ hr => step?_sound σ e1 hr) h
  | σ, .cmp op e1 e2, σ', e', h => by
    simp only [step?] at h
    split at h
    · split at h
      · split at h
        · cases h; exact .head .cmp
        · cases h
      · exact inFrame_sound (F := .cmpR op e1) (isValue_sound _ ‹_›)
          (fun _ _ hr => step?_sound σ e2 hr) h
    · exact inFrame_sound (F := .cmpL op e2) trivial (fun _ _ hr => step?_sound σ e1 hr) h
  | σ, .ite c e1 e2, σ', e', h => by
    simp only [step?] at h
    split at h
    · split at h
      · rename_i b
        cases h
        exact step_ite_bool _
      · cases h
    · exact inFrame_sound (F := .ite e1 e2) trivial (fun _ _ hr => step?_sound σ c hr) h
  | σ, .letIn e1 e2, σ', e', h => by
    simp only [step?] at h
    split at h
    · cases h; exact .head (.letIn (isValue_sound _ ‹_›))
    · exact inFrame_sound (F := .letIn e2) trivial (fun _ _ hr => step?_sound σ e1 hr) h
  | σ, .seq e1 e2, σ', e', h => by
    simp only [step?] at h
    split at h
    · cases h; exact .head (.seq (isValue_sound _ ‹_›))
    · exact inFrame_sound (F := .seq e2) trivial (fun _ _ hr => step?_sound σ e1 hr) h
  | σ, .app f a, σ', e', h => by
    simp only [step?] at h
    split at h
    · split at h
      · rename_i ha
        split at h
        · cases h; exact .head (.app (isValue_sound _ ha))
        · cases h
      · exact inFrame_sound (F := .appR f) (isValue_sound _ ‹_›)
          (fun _ _ hr => step?_sound σ a hr) h
    · exact inFrame_sound (F := .appL a) trivial (fun _ _ hr => step?_sound σ f hr) h
  | σ, .record es, σ', e', h => by
    simp only [step?] at h
    have := stepRecord_sound σ [] es (by simp) h
    simpa using this
  | σ, .proj i e, σ', e', h => by
    simp only [step?] at h
    split at h
    · rename_i hv
      split at h
      · rename_i vs
        cases hi : vs[i]? with
        | none => rw [hi] at h; cases h
        | some v => rw [hi] at h; cases h; exact .head (.proj (isValue_sound _ hv) hi)
      · cases h
    · exact inFrame_sound (F := .proj i) trivial (fun _ _ hr => step?_sound σ e hr) h
  | σ, .upd i e1 e2, σ', e', h => by
    simp only [step?] at h
    split at h
    · rename_i h1
      split at h
      · rename_i h2
        split at h
        · split at h
          · cases h; exact .head (.upd (isValue_sound _ h1) (isValue_sound _ h2) ‹_›)
          · cases h
        · cases h
      · exact inFrame_sound (F := .updR i e1) (isValue_sound _ h1)
          (fun _ _ hr => step?_sound σ e2 hr) h
    · exact inFrame_sound (F := .updL i e2) trivial (fun _ _ hr => step?_sound σ e1 hr) h
  | σ, .inj Ts i e, σ', e', h => by
    simp only [step?] at h
    split at h
    · cases h
    · exact inFrame_sound (F := .inj Ts i) trivial (fun _ _ hr => step?_sound σ e hr) h
  | σ, .case e arms, σ', e', h => by
    simp only [step?] at h
    split at h
    · rename_i hv
      split at h
      · rename_i Ts j v
        cases hj : arms[j]? with
        | none => rw [hj] at h; cases h
        | some a =>
          rw [hj] at h; cases h
          have : IsValue v := by simpa [isValue] using isValue_sound _ hv
          exact .head (.case this hj)
      · cases h
    · exact inFrame_sound (F := .case arms) trivial (fun _ _ hr => step?_sound σ e hr) h
  | σ, .narrow lo hi e, σ', e', h => by
    simp only [step?] at h
    split at h
    · split at h
      · cases h; exact .head .narrow
      · cases h
    · exact inFrame_sound (F := .narrow lo hi) trivial (fun _ _ hr => step?_sound σ e hr) h
  | σ, .tryNarrow lo hi e, σ', e', h => by
    simp only [step?] at h
    split at h
    · split at h
      · cases h; exact .head .tryNarrow
      · cases h
    · exact inFrame_sound (F := .tryNarrow lo hi) trivial (fun _ _ hr => step?_sound σ e hr) h
  | σ, .ens p e, σ', e', h => by
    simp only [step?] at h
    split at h
    · cases h; exact .head (.ens (isValue_sound _ ‹_›))
    · exact inFrame_sound (F := .ens p) trivial (fun _ _ hr => step?_sound σ e hr) h
  | σ, .loc l, σ', e', h => by
    simp only [step?] at h
    cases hl : σ[l]? with
    | none => rw [hl] at h; cases h
    | some v => rw [hl] at h; cases h; exact .head (.loc hl)
  | σ, .lassign l e, σ', e', h => by
    simp only [step?] at h
    split at h
    · split at h
      · cases h; exact .head (.lassign (isValue_sound _ ‹_›) ‹_›)
      · cases h
    · exact inFrame_sound (F := .lassign l) trivial (fun _ _ hr => step?_sound σ e hr) h
  | σ, .declVar init body, σ', e', h => by
    simp only [step?] at h
    split at h
    · cases h; exact .head (.declVar (isValue_sound _ ‹_›))
    · exact inFrame_sound (F := .declVar body) trivial (fun _ _ hr => step?_sound σ init hr) h
  | σ, .while_ c b, σ', e', h => by
    simp only [step?] at h
    cases h; exact .head .while_
  | _, .var _, _, _, h | _, .lit _, _, _, h | _, .bool _, _, _, h | _, .unit, _, _, h
  | _, .fn .., _, _, h | _, .trap, _, _, h | _, .mvar _, _, _, h | _, .massign .., _, _, h => by
    simp [step?] at h

theorem stepRecord_sound : (σ : Store) → (vs es : List Tm) → (∀ v ∈ vs, IsValue v) →
    ∀ {σ' e'}, stepRecord σ vs es = some (σ', e') → Step σ (.record (vs ++ es)) σ' e'
  | _, _, [], _, _, _, h => by simp [stepRecord] at h
  | σ, vs, e :: rest, hvs, σ', e', h => by
    simp only [stepRecord] at h
    split at h
    · rename_i he
      have hvs' : ∀ v ∈ vs ++ [e], IsValue v := by
        intro v hv
        rcases List.mem_append.mp hv with hv | hv
        · exact hvs v hv
        · simp at hv; subst hv; exact isValue_sound _ he
      have := stepRecord_sound σ (vs ++ [e]) rest hvs' h
      simpa using this
    · have := inFrame_sound (F := .record vs rest) hvs (fun _ _ hr => step?_sound σ e hr) h
      simpa [Frame.plug] using this
end

/-! ## Completeness of `step?` -/

theorem inFrame_of_step {σ : Store} {F : Frame} {e : Tm} {r : Option (Store × Tm)}
    (ht : e ≠ .trap) : inFrame σ F e r = r.map fun p => (p.1, F.plug p.2) := by
  unfold inFrame; split
  · exact absurd rfl ht
  · rfl

theorem stepRecord_values {σ : Store} : ∀ (acc vs es : List Tm), (∀ v ∈ vs, IsValue v) →
    stepRecord σ acc (vs ++ es) = stepRecord σ (acc ++ vs) es
  | acc, [], es, _ => by simp
  | acc, v :: vs, es, h => by
    have hv : isValue v = true := isValue_complete (h v (List.mem_cons_self ..))
    simp only [List.cons_append, stepRecord, hv, if_true]
    have := stepRecord_values (σ := σ) (acc ++ [v]) vs es (fun x hx => h x (List.mem_cons_of_mem _ hx))
    simpa using this

/-- `step?` inside a frame whose hole is not yet a value. -/
theorem step?_plug {σ : Store} {F : Frame} {e : Tm} (hF : F.WF) (hv : ¬ IsValue e) :
    step? σ (F.plug e) = inFrame σ F e (step? σ e) := by
  have hv' : isValue e = false := by
    cases h : isValue e
    · rfl
    · exact absurd (isValue_sound _ h) hv
  cases F <;> simp only [Frame.plug, Frame.WF] at hF ⊢ <;>
    simp only [step?, hv', Bool.false_eq_true, ↓reduceIte]
  all_goals first
    | rfl
    | (simp only [isValue_complete hF, ↓reduceIte]; done)
    | skip
  case record vs rest =>
    rw [stepRecord_values [] vs (e :: rest) hF]
    simp [stepRecord, hv']

theorem step?_complete {σ σ' : Store} {e e' : Tm} (h : Step σ e σ' e') :
    step? σ e = some (σ', e') := by
  induction h with
  | ctx hF hs ih =>
    rw [step?_plug hF (value_no_step hs), inFrame_of_step (fun ht => by subst ht; exact trap_no_step hs), ih]
    rfl
  | trap hF =>
    rw [step?_plug hF not_isValue_trap]
    rfl
  | head h =>
    cases h with
    | arith => simp [step?, isValue]
    | cmp => simp [step?, isValue]
    | iteT => simp [step?, isValue]
    | iteF => simp [step?, isValue]
    | letIn hv => simp [step?, isValue_complete hv]
    | seq hv => simp [step?, isValue_complete hv]
    | app hv => simp [step?, isValue, isValue_complete hv]
    | proj hv hi => simp [step?, isValue_complete hv, hi]
    | upd hr hv hi => simp [step?, isValue_complete hr, isValue_complete hv, hi]
    | case hv ha => simp [step?, isValue, isValue_complete hv, ha]
    | narrow => simp [step?, isValue]
    | tryNarrow => simp [step?, isValue]
    | ens hv => simp [step?, isValue_complete hv]
    | loc hl => simp [step?, hl]
    | lassign hv hl => simp [step?, isValue_complete hv, hl]
    | declVar hv => simp [step?, isValue_complete hv]
    | while_ => simp [step?]

/-- `step?` decides `Step`. -/
theorem step?_iff {σ σ' : Store} {e e' : Tm} : step? σ e = some (σ', e') ↔ Step σ e σ' e' :=
  ⟨step?_sound σ e, step?_complete⟩

/-! ## Fuel-bounded evaluation -/

/-- How a bounded run ended. `stuck` is impossible for well-typed programs (`eval_not_stuck`);
`outOfFuel` means the run did not finish within the step budget. -/
inductive Outcome where
  | value (σ : Store) (v : Tm)
  | trap (σ : Store)
  | stuck (σ : Store) (e : Tm)
  | outOfFuel

def isTrap : Tm → Bool
  | .trap => true
  | _ => false

theorem isTrap_eq {e : Tm} (h : isTrap e = true) : e = .trap := by
  cases e <;> simp_all [isTrap]

/-- Run at most `fuel` steps. -/
def eval : Nat → Store → Tm → Outcome
  | 0, _, _ => .outOfFuel
  | n + 1, σ, e =>
      if isValue e then .value σ e
      else if isTrap e then .trap σ
      else match step? σ e with
        | some (σ', e') => eval n σ' e'
        | none => .stuck σ e

/-- **Soundness**: a value returned by `eval` is the result of a run of the semantics. -/
theorem eval_value_sound : ∀ {n : Nat} {σ σ' : Store} {e v : Tm},
    eval n σ e = .value σ' v → Steps σ e σ' v ∧ IsValue v
  | 0, _, _, _, _, h => by simp [eval] at h
  | n + 1, σ, σ', e, v, h => by
    simp only [eval] at h
    split at h
    · cases h; exact ⟨.refl, isValue_sound _ ‹_›⟩
    · split at h
      · cases h
      · split at h
        · rename_i σ1 e1 hs
          obtain ⟨h1, h2⟩ := eval_value_sound h
          exact ⟨.step (step?_sound σ e hs) h1, h2⟩
        · cases h

/-- **Soundness**: a `trap` returned by `eval` is reached by a run of the semantics. -/
theorem eval_trap_sound : ∀ {n : Nat} {σ σ' : Store} {e : Tm},
    eval n σ e = .trap σ' → Steps σ e σ' .trap
  | 0, _, _, _, h => by simp [eval] at h
  | n + 1, σ, σ', e, h => by
    simp only [eval] at h
    split at h
    · cases h
    · split at h
      · rename_i ht; cases h; rw [isTrap_eq ht]; exact .refl
      · split at h
        · rename_i σ1 e1 hs
          exact .step (step?_sound σ e hs) (eval_trap_sound h)
        · cases h

/-- A `stuck` answer is a reachable configuration that is not final and cannot step. -/
theorem eval_stuck_sound : ∀ {n : Nat} {σ σ' : Store} {e e' : Tm},
    eval n σ e = .stuck σ' e' → Steps σ e σ' e' ∧ Stuck σ' e'
  | 0, _, _, _, _, h => by simp [eval] at h
  | n + 1, σ, σ', e, e', h => by
    simp only [eval] at h
    split at h
    · cases h
    · rename_i hv
      split at h
      · cases h
      · rename_i ht
        split at h
        · rename_i σ1 e1 hs
          obtain ⟨h1, h2⟩ := eval_stuck_sound h
          exact ⟨.step (step?_sound σ e hs) h1, h2⟩
        · rename_i hs
          cases h
          refine ⟨.refl, fun h => hv (isValue_complete h), fun h => ht (by simp [h, isTrap]), ?_⟩
          rintro ⟨σ2, e2, h2⟩
          rw [step?_complete h2] at hs
          simp at hs

/-- **Completeness**: a run that reaches a value or `trap` is found by `eval` with enough fuel. -/
theorem eval_complete {σ σ' : Store} {e v : Tm} (h : Steps σ e σ' v) (hf : Final v) :
    ∃ n, eval n σ e = (if isValue v then .value σ' v else .trap σ') := by
  induction h with
  | @refl σ e =>
    refine ⟨1, ?_⟩
    rcases hf with hv | rfl
    · simp [eval, isValue_complete hv]
    · simp [eval, isValue, isTrap]
  | @step σ σ1 σ2 e e1 e2 hs _ ih =>
    obtain ⟨n, hn⟩ := ih hf
    refine ⟨n + 1, ?_⟩
    have hv : isValue e = false := by
      cases h : isValue e
      · rfl
      · exact absurd (isValue_sound _ h) (value_no_step hs)
    have ht : isTrap e = false := by
      cases h : isTrap e
      · rfl
      · rw [isTrap_eq h] at hs; exact absurd hs trap_no_step
    simp only [eval, hv, ht, step?_complete hs]
    exact hn

/-- **Well-typed programs never make `eval` answer `stuck`.** -/
theorem eval_not_stuck {e e' : Tm} {T : Ty} {σ : Store} {n : Nat} (h : WellTypedProgram e T) :
    eval n [] e ≠ .stuck σ e' := by
  intro he
  obtain ⟨hs, hst⟩ := eval_stuck_sound he
  exact well_typed_not_stuck h hs hst

/-- The answer of `eval` is *the* outcome: any other run to a value or `trap` agrees with it. -/
theorem eval_value_unique {e v w : Tm} {σ σ1 σ2 : Store} {n : Nat}
    (he : eval n σ e = .value σ1 v) (hs : Steps σ e σ2 w) (hw : Final w) : σ1 = σ2 ∧ v = w := by
  obtain ⟨h1, h2⟩ := eval_value_sound he
  exact outcome_unique h1 hs (.inl h2) hw

theorem eval_trap_unique {e w : Tm} {σ σ1 σ2 : Store} {n : Nat}
    (he : eval n σ e = .trap σ1) (hs : Steps σ e σ2 w) (hw : Final w) : σ1 = σ2 ∧ w = .trap := by
  have := outcome_unique (eval_trap_sound he) hs (.inr rfl) hw
  exact ⟨this.1, this.2.symm⟩

end MizanCore
