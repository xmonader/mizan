#!/bin/sh
# Runs tests/*.monkey with both engines under `mizan run`, a C build and an LLVM build.
# MIZAN names the compiler; builds go to OUT (default: build/ in the project).
cd "$(dirname "$0")/.." || exit 1
MIZAN=${MIZAN:-mizan}
OUT=${OUT:-build}
mkdir -p "$OUT"
"$MIZAN" build . -o "$OUT/monkey-c" >/dev/null || exit 1
"$MIZAN" build --backend llvm . -o "$OUT/monkey-llvm" >/dev/null || exit 1
failed=0
for program in tests/*.monkey; do
  want="${program%.monkey}.out"
  for engine in vm eval; do
    for how in "$MIZAN run . --" "$OUT/monkey-c" "$OUT/monkey-llvm"; do
      if ! $how --engine=$engine "$program" 2>&1 | cmp -s - "$want"; then
        echo "FAIL $program engine=$engine: $how"
        failed=1
      fi
    done
  done
done
[ $failed = 0 ] && echo "monkey: all programs agree"
exit $failed
