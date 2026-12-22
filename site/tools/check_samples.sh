#!/usr/bin/env bash
# Runs every sample in site/samples/manifest.txt with the real `mizan` and compares the output
# and exit status with what the site shows (site/samples/out/<id>.out). Then checks that the
# samples are formatted and that the HTML pages embed the current sources and outputs.
#
#   site/tools/check_samples.sh            check (exit 1 on any difference)
#   site/tools/check_samples.sh --update   rewrite out/<id>.out from the `mizan run`-style lines
#
# Environment:
#   MIZAN=path/to/mizan   default: target/release/mizan at the repository root
#   STRICT=1              fail instead of skipping when clang, llvm or wasmtime is missing
# `mizan prove` needs z3 (or cvc5) on PATH, or MIZAN_Z3. wasm runs need `wasmtime` on PATH
# (also looked up in ~/.cargo/bin).
set -u

here="$(cd "$(dirname "$0")" && pwd)"
site="$(dirname "$here")"
root="$(dirname "$site")"
samples="$site/samples"
out="$samples/out"
mizan="${MIZAN:-$root/target/release/mizan}"
update=0
[ "${1:-}" = "--update" ] && update=1
export PATH="$PATH:$HOME/.cargo/bin"

if [ ! -x "$mizan" ]; then
  echo "no mizan binary at $mizan: run \`cargo build --release\` first, or set MIZAN" >&2
  exit 2
fi
mkdir -p "$out"

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

# `mizan new` writes the git identity into `authors`; use a fixed, neutral one.
printf '[user]\n\tname = Your Name\n\temail = you@example.com\n' > "$scratch/gitconfig"

pass=0
fail=0
skip=0
declare -A seen

have() { command -v "$1" > /dev/null 2>&1; }

# run_cmd DIR ARGS... : prints combined output, sets $status
run_cmd() {
  local dir="$1"
  shift
  local got="$scratch/got"
  case "$1" in
    @native)
      local backend="$2" file="$3" bin="$scratch/bin"
      local -a build
      case "$backend" in
        c)
          have cc || have gcc || have clang || { status=skip; return; }
          build=(build "$file" -o "$bin")
          ;;
        llvm)
          { have clang && have opt && have llvm-link; } || { status=skip; return; }
          build=(build "$file" --backend llvm -o "$bin")
          ;;
        wasm)
          { have clang && have wasm-ld && have wasmtime; } || { status=skip; return; }
          bin="$scratch/bin.wasm"
          build=(build "$file" --target wasm32-wasi -o "$bin")
          ;;
      esac
      rm -f "$bin"
      if ! (cd "$samples/$dir" && "$mizan" "${build[@]}") > "$scratch/build.log" 2>&1; then
        cat "$scratch/build.log"
        status=build-failed
        return
      fi
      if [ "$backend" = wasm ]; then
        (cd "$samples/$dir" && wasmtime run "$bin") > "$got" 2>&1
      else
        (cd "$samples/$dir" && "$bin") > "$got" 2>&1
      fi
      status=$?
      ;;
    @stdin)
      local input="$2"
      shift 2
      (cd "$samples/$dir" && "$mizan" "$@" < "$input") > "$got" 2>&1
      status=$?
      ;;
    @new)
      local name="$2"
      (cd "$scratch" && rm -rf "$name" && GIT_CONFIG_GLOBAL="$scratch/gitconfig" GIT_CONFIG_NOSYSTEM=1 \
        "$mizan" new "$name") > "$got" 2>&1
      status=$?
      if ! diff -r "$scratch/$name" "$samples/$name" > "$scratch/newdiff" 2>&1; then
        echo "generated project differs from site/samples/$name:" >> "$got"
        cat "$scratch/newdiff" >> "$got"
      fi
      ;;
    *)
      (cd "$samples/$dir" && "$mizan" "$@") > "$got" 2>&1
      status=$?
      ;;
  esac
}

while read -r -u 3 id dir want cmd; do
  case "$id" in '' | '#'*) continue ;; esac
  # shellcheck disable=SC2206
  args=($cmd)
  label="$id: mizan $cmd"
  run_cmd "$dir" "${args[@]}"
  if [ "$status" = skip ]; then
    if [ "${STRICT:-0}" = 1 ]; then
      echo "FAIL $label (tool missing)"
      fail=$((fail + 1))
    else
      echo "skip $label (tool missing)"
      skip=$((skip + 1))
    fi
    continue
  fi
  expected="$out/$id.out"
  if [ "$update" = 1 ] && [ -z "${seen[$id]:-}" ] && [ "${args[0]}" != @native ]; then
    cp "$scratch/got" "$expected"
  fi
  seen[$id]=1
  if [ "$status" = build-failed ]; then
    echo "FAIL $label (build failed)"
    fail=$((fail + 1))
  elif [ "$status" != "$want" ]; then
    echo "FAIL $label (exit $status, expected $want)"
    sed 's/^/    /' "$scratch/got"
    fail=$((fail + 1))
  elif [ ! -f "$expected" ]; then
    echo "FAIL $label (no $expected; run with --update)"
    fail=$((fail + 1))
  elif ! diff -u "$expected" "$scratch/got" > "$scratch/diff"; then
    echo "FAIL $label (output differs)"
    sed 's/^/    /' "$scratch/diff"
    fail=$((fail + 1))
  else
    echo "ok   $label"
    pass=$((pass + 1))
  fi
done 3< "$samples/manifest.txt"

# Every expected output must belong to a manifest line.
for f in "$out"/*.out; do
  id="$(basename "$f" .out)"
  if [ -z "${seen[$id]:-}" ]; then
    echo "FAIL stray expected output $f (not in manifest.txt)"
    fail=$((fail + 1))
  fi
done

# The samples are in the formatter's canonical style.
if fmt_out="$(cd "$samples" && "$mizan" fmt . --check 2>&1)"; then
  echo "ok   samples are formatted (mizan fmt --check)"
  pass=$((pass + 1))
else
  echo "FAIL samples are not formatted:"
  echo "$fmt_out" | sed 's/^/    /'
  fail=$((fail + 1))
fi

# The pages embed exactly the current sources and outputs.
if python3 "$here/highlight.py" --check; then
  echo "ok   pages embed the current samples (highlight.py --check)"
  pass=$((pass + 1))
else
  echo "FAIL pages are out of date: run python3 site/tools/highlight.py"
  fail=$((fail + 1))
fi

echo
echo "$pass passed, $fail failed, $skip skipped"
[ "$fail" = 0 ]
