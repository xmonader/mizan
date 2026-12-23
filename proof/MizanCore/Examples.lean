import MizanCore.NoAlias

/-!
# Examples

Small checks that the definitions mean what they say: the type system accepts ordinary
programs and rejects the errors Mizan rejects at compile time, and the Checked-level
semantics traps where Mizan panics.
-/

namespace MizanCore.Examples

open MizanCore

theorem one_in_int : Sub (.range 1 1) .int := .range (by decide) (by decide)
theorem zero_in_int : Sub (.range 0 0) .int := .range (by decide) (by decide)

/-! ## Run-time checks trap -/

/-- `7 / 0` traps (division by zero). -/
example : Step [] (.arith .div i64Min i64Max (.lit 7) (.lit 0)) [] .trap := by
  have h : checkRange i64Min i64Max (ArithOp.eval i64Min i64Max .div 7 0) = .trap := by
    simp [ArithOp.eval, checkRange]
  exact h ▸ .head .arith

/-- `Int.max + 1` traps (overflow is never silent). -/
example : Step [] (.arith .add i64Min i64Max (.lit i64Max) (.lit 1)) [] .trap := by
  have h : checkRange i64Min i64Max (ArithOp.eval i64Min i64Max .add i64Max 1) = .trap := by
    simp [ArithOp.eval, checkRange, i64Max]
  exact h ▸ .head .arith

/-- `Int8` arithmetic is checked at the bounds of `Int8`: `100 + 100` traps. -/
example : Step [] (.arith .add (-128) 127 (.lit 100) (.lit 100)) [] .trap := by
  have h : checkRange (-128) 127 (ArithOp.eval (-128) 127 .add 100 100) = .trap := by
    simp [ArithOp.eval, checkRange]
  exact h ▸ .head .arith

/-- `Int.min % -1` traps: the quotient `2^63` overflows `Int`, as Rust's `checked_rem`
reports. A remainder whose quotient fits is computed as usual: `-7 % 2 = -1`. -/
example : Step [] (.arith .rem i64Min i64Max (.lit i64Min) (.lit (-1))) [] .trap := by
  have h : checkRange i64Min i64Max (ArithOp.eval i64Min i64Max .rem i64Min (-1)) = .trap := by
    simp [ArithOp.eval, checkRange, i64Min, i64Max]
  exact h ▸ .head .arith

example : Step [] (.arith .rem i64Min i64Max (.lit (-7)) (.lit 2)) [] (.lit (-1)) := by
  have h : checkRange i64Min i64Max (ArithOp.eval i64Min i64Max .rem (-7) 2) = .lit (-1) := by
    simp [ArithOp.eval, checkRange, i64Min, i64Max]
  exact h ▸ .head .arith

/-- Narrowing `42` to `Percent = Int[0..100]` succeeds; narrowing `101` traps. -/
example : Step [] (.narrow 0 100 (.lit 42)) [] (.lit 42) := by
  have h : checkRange 0 100 (some 42) = .lit 42 := by simp [checkRange]
  exact h ▸ .head .narrow

example : Step [] (.narrow 0 100 (.lit 101)) [] .trap := by
  have h : checkRange 0 100 (some 101) = .trap := by simp [checkRange]
  exact h ▸ .head .narrow

/-- `Percent.check(101)` returns `Err(())` instead of trapping. -/
example : Step [] (.tryNarrow 0 100 (.lit 101)) [] (.inj [.range 0 100, .unit] 1 .unit) := by
  have h : checkResult 0 100 101 = .inj [.range 0 100, .unit] 1 .unit := by simp [checkResult]
  exact h ▸ .head .tryNarrow

/-! ## Compile-time rejections -/

/-- The literal check: `let p: Percent = 101` does not type-check. -/
theorem literal_out_of_range {Θ Δ Γ : List Ty} : ¬ HasType Θ Δ Γ (.lit 101) (.range 0 100) := by
  intro h
  cases h with
  | lit hs =>
    obtain ⟨_, _, heq, _, h2⟩ := hs.up_range rfl
    cases heq
    omega

/-- No implicit narrowing: an `Int` variable is not a `Percent`. -/
theorem no_implicit_narrowing {Θ Δ : List Ty} : ¬ HasType Θ Δ [.int] (.var 0) (.range 0 100) := by
  intro h
  cases h with
  | var hget hs =>
    simp at hget
    subst hget
    obtain ⟨_, _, heq, h1, _⟩ := hs.up_range rfl
    cases heq
    simp [i64Min] at h1

/-- Exhaustiveness: a `match` on a two-case enum with one arm does not type-check. -/
theorem non_exhaustive_match {Θ Δ Γ : List Ty} {T : Ty} :
    ¬ HasType Θ Δ Γ (.case (.inj [.unit, .unit] 0 .unit) [.lit 1]) T := by
  intro h
  cases h with
  | case he hlen _ => cases he; simp at hlen

/-- Assigning an `Int` to a `Percent` variable needs a check: `p = n` is rejected,
`p = narrow(n)` is accepted. -/
theorem unchecked_assignment {Θ : List Ty} : ¬ HasType Θ [.range 0 100] [.int] (.massign 0 (.var 0)) .unit := by
  intro h
  cases h with
  | massign hget he =>
    simp at hget
    subst hget
    exact no_implicit_narrowing he

theorem checked_assignment {Θ : List Ty} :
    HasType Θ [.range 0 100] [.int] (.massign 0 (.narrow 0 100 (.var 0))) .unit :=
  .massign rfl (.narrow (a := i64Min) (b := i64Max) (.var rfl (.refl _)) (.refl _))

/-! ## Well-typed programs -/

/-- ```
fn fact(n: Int) -> Int requires n >= 0 ensures result >= 1 {
  if n <= 0 { 1 } else { n * fact(n - 1) }
}
``` -/
def fact : Tm :=
  .fn .int .int
    (.cmp .ge (.var 0) (.lit 0))
    (.cmp .ge (.var 0) (.lit 1))
    (.ite (.cmp .le (.var 0) (.lit 0)) (.lit 1)
      (.arith .mul i64Min i64Max (.var 0)
        (.app (.var 1) (.arith .sub i64Min i64Max (.var 0) (.lit 1)))))

theorem fact_typed : WellTypedProgram fact (.arrow .int .int) := by
  unfold WellTypedProgram fact
  refine .fn ?_ ?_ ?_ (.refl _)
  · exact .cmp (a := i64Min) (b := i64Max) (.var rfl (.refl _)) (.lit (.refl _))
  · exact .cmp (a := i64Min) (b := i64Max) (.var rfl (.refl _)) (.lit (.refl _))
  · refine .ite (.cmp (a := i64Min) (b := i64Max) (.var rfl (.refl _)) (.lit (.refl _)))
      (.lit one_in_int) ?_
    refine .arith (.var rfl (.refl _)) ?_ (.refl _)
    exact .app (.var rfl (.refl _)) (.arith (.var rfl (.refl _)) (.lit one_in_int) (.refl _))
      (.refl _)

/-- `fact(5)` never gets stuck: it returns, traps, or keeps running. -/
theorem fact_call_safe {σ : Store} {e' : Tm} (hs : Steps [] (.app fact (.lit 5)) σ e') :
    ¬ Stuck σ e' :=
  well_typed_not_stuck (.app fact_typed (.lit (.range (by decide) (by decide))) (.refl _)) hs

/-- `fact(-1)` breaks the precondition and traps. -/
theorem fact_requires_traps : Steps [] (.app fact (.lit (-1))) [] .trap := by
  refine .step (.head (.app (.lit _))) ?_
  simp only [callBody, subst]
  simp
  refine .step (Step.ctx (F := .ite _ _) trivial (.head .cmp)) ?_
  simp only [Frame.plug, CmpOp.eval]
  refine .step (by simp; exact .head .iteF) .refl

/-- ```
var x = 0
while x < 10 { x = x + 1 }
x
``` -/
def counter : Tm :=
  .declVar (.lit 0)
    (.seq (.while_ (.cmp .lt (.mvar 0) (.lit 10))
                   (.massign 0 (.arith .add i64Min i64Max (.mvar 0) (.lit 1))))
          (.mvar 0))

theorem counter_typed : WellTypedProgram counter .int := by
  unfold WellTypedProgram counter
  refine .declVar (S := .int) (.lit zero_in_int) (.seq (S := .unit) ?_ (.mvar rfl (.refl _)))
  refine .while_ (.cmp (a := i64Min) (b := i64Max) (.mvar rfl (.refl _)) (.lit (.refl _))) ?_
  exact .massign rfl (.arith (.mvar rfl (.refl _)) (.lit one_in_int) (.refl _))

/-- ```
enum Shape { Square(side: Int)  Rect(w: Int, h: Int) }
match s { Square(side) => side * side   Rect(w, h) => w * h }
``` -/
def shapeTy : List Ty := [.record [.int], .record [.int, .int]]

def area (s : Tm) : Tm :=
  .case s
    [ .arith .mul i64Min i64Max (.proj 0 (.var 0)) (.proj 0 (.var 0)),
      .arith .mul i64Min i64Max (.proj 0 (.var 0)) (.proj 1 (.var 0)) ]

theorem area_typed {Θ Δ Γ : List Ty} {s : Tm} (hs : HasType Θ Δ Γ s (.variant shapeTy)) :
    HasType Θ Δ Γ (area s) .int := by
  refine .case hs rfl (fun i a S ha hS => ?_)
  match i, ha, hS with
  | 0, ha, hS =>
    cases ha; cases hS
    exact .arith (.proj (.var rfl (.refl _)) rfl (.refl _)) (.proj (.var rfl (.refl _)) rfl (.refl _))
      (.refl _)
  | 1, ha, hS =>
    cases ha; cases hS
    exact .arith (.proj (.var rfl (.refl _)) rfl (.refl _)) (.proj (.var rfl (.refl _)) rfl (.refl _))
      (.refl _)
  | n + 2, ha, _ => simp at ha

/-- The area of a 2 x 3 rectangle is a well-typed program, so it cannot get stuck. -/
theorem area_rect_safe {σ : Store} {e' : Tm}
    (hs : Steps [] (area (.inj shapeTy 1 (.record [.lit 2, .lit 3]))) σ e') : ¬ Stuck σ e' := by
  refine well_typed_not_stuck (T := .int) (area_typed (.inj rfl (.record rfl ?_))) hs
  intro i e S he hS
  match i, he, hS with
  | 0, he, hS => cases he; cases hS; exact .lit (.range (by decide) (by decide))
  | 1, he, hS => cases he; cases hS; exact .lit (.range (by decide) (by decide))
  | n + 2, he, _ => simp at he

end MizanCore.Examples
