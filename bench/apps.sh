#!/bin/sh
# Time the larger programs: the interpreters in examples/ and the packages in pkg/.
#   bench/apps.sh OUT MIZAN...
# Builds each with each `mizan` binary under OUT, runs the builds interleaved REPS (default 5) times
# and prints the median user CPU time in ms. With the C backend it also prints the millions of
# allocations of one run (the runtime built with -DMZ_STATS). PROGS and BACKENDS select a subset.
set -e
mkdir -p "$1"
out=$(cd "$1" && pwd); shift
here=$(cd "$(dirname "$0")" && pwd)
root=$here/..
progs=${PROGS:-"scheme-fib scheme-loop monkey-fib prolog-nrev prolog-queens yaml markdown kv-scan kv-get"}
backends=${BACKENDS:-"c llvm"}

cat >"$out/fib.scm" <<'END'
(define (fib n) (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2)))))
(display (fib 27))
(newline)
END
sed 's/3000000/1000000/' "$root/examples/scheme/bench/loop.scm" >"$out/loop.scm"
sed 's/fib(30)/fib(27)/' "$root/examples/monkey/bench/fib.monkey" >"$out/fib.monkey"

src() {
  case $1 in
    scheme-*) echo "$root/examples/scheme" ;;
    monkey-*) echo "$root/examples/monkey" ;;
    prolog-*) echo "$root/examples/prolog" ;;
    kv-*) echo "$here/apps/kv" ;;
    *) echo "$here/apps/$1" ;;
  esac
}
args() {
  case $1 in
    scheme-*) echo "$out/${1#scheme-}.scm" ;;
    monkey-fib) echo "$out/fib.monkey" ;;
    prolog-*) echo "$root/examples/prolog/bench/${1#prolog-}.pl" ;;
    kv-*) echo "${1#kv-}" ;;
  esac
}
for p in yaml markdown kv; do "$1" pkg lock "$here/apps/$p" >/dev/null; done

for p in $progs; do
  name=${p%-*}
  for b in $backends; do
    n=0
    for m in "$@"; do
      n=$((n + 1)); mkdir -p "$out/$n"
      flag=--release; [ "$b" = llvm ] && flag=-O2
      "$m" build "$(src "$p")" --backend "$b" $flag -o "$out/$n/$name.$b" >/dev/null
      if [ "$b" = c ]; then
        "$m" build "$(src "$p")" --emit-c -o "$out/$n/$name.gen.c" >/dev/null
        ${CC:-cc} -std=c11 -ffp-contract=off -O2 -DMZ_STATS -w "$out/$n/$name.gen.c" -o "$out/$n/$name.stats" -lm -lpthread
      fi
    done
    r=0
    while [ $r -lt "${REPS:-5}" ]; do
      r=$((r + 1)); n=0
      for m in "$@"; do
        n=$((n + 1))
        /usr/bin/env time -f "$n %U" -o "$out/time" "$out/$n/$name.$b" $(args "$p") >"$out/$n/$p.$b.out"
        cat "$out/time"
      done
    done >"$out/times"
    printf "%-14s %-5s" "$p" "$b"
    n=0
    for m in "$@"; do
      n=$((n + 1))
      t=$(awk -v n=$n '$1 == n {print $2 * 1000}' "$out/times" | sort -n | awk '{a[NR] = $1} END {print a[int((NR + 1) / 2)]}')
      allocs=""
      if [ "$b" = c ]; then
        allocs=$("$out/$n/$name.stats" $(args "$p") 2>&1 >/dev/null | awk '/^allocations:/ {printf "%9.2f M allocs", $2 / 1e6}')
      fi
      printf " | %7d ms %s" "$t" "$allocs"
    done
    echo
  done
done
