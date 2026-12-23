import MizanCore
/-! Prints the axioms each main theorem depends on. `check.sh` fails unless they are only
Lean's three standard axioms (`propext`, `Classical.choice`, `Quot.sound`). -/
open MizanCore
#print axioms progress
#print axioms preservation
#print axioms type_safety
#print axioms well_typed_not_stuck
#print axioms range_result
#print axioms variant_result
#print axioms Step.det
#print axioms outcome_unique
#print axioms call_checks_requires
#print axioms return_checks_ensures
#print axioms step_store
#print axioms step_preserves_unwritten
#print axioms store_locFree
#print axioms read_copies
#print axioms declVar_fresh
#print axioms MizanCore.Examples.fact_requires_traps
#print axioms step?_sound
#print axioms step?_complete
#print axioms eval_value_sound
#print axioms eval_trap_sound
#print axioms eval_complete
#print axioms eval_not_stuck
#print axioms typeOf?_sound
#print axioms checkProgram_sound
#print axioms checked_eval_not_stuck
#print axioms step?_iff
#print axioms eval_value_unique
#print axioms eval_trap_unique
