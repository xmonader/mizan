#!/bin/sh
# Compare native builds of the programs in bench/ (docs/native.md, docs/llvm.md):
#   bench/run.sh OUT MIZAN...
# Builds every program with each `mizan` binary (C --release and LLVM -O2) under OUT, then runs the
# builds interleaved, REPS (default 5) times, and prints the smallest user CPU time in ms and, where
# `perf` can count them, the millions of user instructions.
# PROGS and BACKENDS select a subset.
set -e
out=$1; shift
here=$(dirname "$0")
progs=${PROGS:-"ints lists bytes records strings maps closures compress loops fib"}
backends=${BACKENDS:-"c llvm"}
for p in $progs; do
  for b in $backends; do
    n=0
    for m in "$@"; do
      n=$((n + 1)); mkdir -p "$out/$n"
      flag=--release; [ "$b" = llvm ] && flag=-O2
      "$m" build "$here/$p.mz" --backend "$b" $flag -o "$out/$n/$p.$b" >/dev/null
    done
    r=0
    while [ $r -lt "${REPS:-5}" ]; do
      r=$((r + 1)); n=0
      for m in "$@"; do
        n=$((n + 1))
        perf stat -x, -e user_time,instructions:u -o "$out/stat" "$out/$n/$p.$b" >"$out/$n/$p.$b.out"
        awk -F, -v n=$n '/user_time/ {t=$1} /instructions/ {i=$1} END {print n, t / 1e6, i / 1e6}' "$out/stat"
      done
    done | awk -v p="$p" -v b="$b" -v k=$# '
      { if (!($1 in t) || $2 < t[$1]) t[$1] = $2; if (!($1 in i) || $3 < i[$1]) i[$1] = $3 }
      END { printf "%-9s %-5s", p, b; for (n = 1; n <= k; n++) printf " | %8.1f ms %9.1f Mi", t[n], i[n]; print "" }'
  done
done
