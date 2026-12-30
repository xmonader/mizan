#!/bin/sh
# Runs tests/*.pl under `mizan run`, a C build and an LLVM build. repl.pl is typed at the prompt,
# the others are consulted. MIZAN names the compiler; builds go to OUT (default: build/).
cd "$(dirname "$0")/.." || exit 1
MIZAN=${MIZAN:-mizan}
OUT=${OUT:-build}
mkdir -p "$OUT"
"$MIZAN" build . -o "$OUT/prolog-c" >/dev/null || exit 1
"$MIZAN" build --backend llvm . -o "$OUT/prolog-llvm" >/dev/null || exit 1
failed=0
for program in tests/*.pl; do
  want="${program%.pl}.out"
  for how in "$MIZAN run ." "$OUT/prolog-c" "$OUT/prolog-llvm"; do
    case $program in
      */repl.pl) got=$($how < "$program" 2>&1) ;;
      *) got=$($how "$program" </dev/null 2>&1) ;;
    esac
    if [ "$got" != "$(cat "$want")" ]; then
      echo "FAIL $program: $how"
      failed=1
    fi
  done
done
[ $failed = 0 ] && echo "prolog: all programs agree"
exit $failed
