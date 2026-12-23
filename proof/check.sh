#!/bin/sh
# Builds the Mizan Core proof and checks that it is complete:
#   1. `lake build` succeeds (every theorem is checked by Lean's kernel);
#   2. no `sorry`, `admit` or `axiom` appears in the proof sources;
#   3. the main theorems (and the soundness theorems of the executable checker and
#      evaluator, MizanCore/Check.lean and MizanCore/Exec.lean) depend only on Lean's standard axioms
#      (propext, Classical.choice, Quot.sound): no sorryAx, no custom axioms.
# Exits 0 on success. With SKIP_IF_NO_LEAN=1, exits 0 with a note when `lake` is not
# on PATH (for use from test suites on machines without Lean).
set -eu
cd "$(dirname "$0")"

if ! command -v lake >/dev/null 2>&1; then
  if [ "${SKIP_IF_NO_LEAN:-0}" = "1" ]; then
    echo "check.sh: lake not on PATH, skipping the Lean proof check"
    exit 0
  fi
  echo "check.sh: lake not on PATH (install Lean 4.26.0, see README.md)" >&2
  exit 2
fi

echo "== lake build (the proof and the mizan-core-ref executable)"
lake build
lake build mizan-core-ref

echo "== scanning sources for sorry / admit / axiom"
# Word matches only, in Lean sources; comments count too, so keep them out of the proof.
if grep -nwE 'sorry|admit|axiom' MizanCore.lean MizanCore/*.lean RefMain.lean lakefile.lean; then
  echo "check.sh: found sorry/admit/axiom in the proof sources" >&2
  exit 1
fi

echo "== axioms of the main theorems"
out=$(lake env lean AxiomCheck.lean)
echo "$out"
bad=$(echo "$out" | grep -v "depends on axioms: \[\(propext\|Classical.choice\|Quot.sound\)\(, \(propext\|Classical.choice\|Quot.sound\)\)*\]" || true)
if [ -n "$bad" ]; then
  echo "check.sh: unexpected axioms or missing output:" >&2
  echo "$bad" >&2
  exit 1
fi
n=$(echo "$out" | grep -c "depends on axioms" || true)
if [ "$n" -lt 28 ]; then
  echo "check.sh: expected 28 axiom reports, got $n" >&2
  exit 1
fi
echo "check.sh: OK, the proof is complete"
