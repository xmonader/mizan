import Lake
open Lake DSL

/-! Mizan Core: a mechanized type-safety proof for the core calculus of Mizan.
No dependencies: only Lean 4 core (`Init`). -/

package «mizan-core» where

@[default_target]
lean_lib MizanCore where

/-- The reference checker and evaluator as a program (reads S-expressions, see RefMain.lean). -/
lean_exe «mizan-core-ref» where
  root := `RefMain
