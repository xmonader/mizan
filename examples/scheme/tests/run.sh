#!/bin/sh
# Runs tests/*.scm under `mizan run`, a C build and an LLVM build.
# MIZAN names the compiler; builds go to OUT (default: build/ in the project).
cd "$(dirname "$0")/.." || exit 1
MIZAN=${MIZAN:-mizan}
OUT=${OUT:-build}
mkdir -p "$OUT"
"$MIZAN" build . -o "$OUT/scheme-c" >/dev/null || exit 1
"$MIZAN" build --backend llvm . -o "$OUT/scheme-llvm" >/dev/null || exit 1
failed=0
for program in tests/*.scm; do
  want="${program%.scm}.out"
  for how in "$MIZAN run ." "$OUT/scheme-c" "$OUT/scheme-llvm"; do
    if ! $how "$program" 2>&1 | cmp -s - "$want"; then
      echo "FAIL $program: $how"
      failed=1
    fi
  done
done
[ $failed = 0 ] && echo "scheme: all programs agree"
exit $failed
