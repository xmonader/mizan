#!/usr/bin/env bash
# Requests per second for a hello-world HTTP server with keep-alive (wrk), and the cost of
# 10 000 idle connections, for Mizan (std.http, native build), Go net/http and a minimal Python
# asyncio server. Needs wrk, go and python3; run from the repository root after
# `cargo build --release`. Numbers depend on the machine and on what else runs on it.
# With PIN=1 (and taskset) the server runs on CPUs 0-1 and wrk on CPUs 2-3, so a one-thread
# server does not get more of the machine than a multi-threaded one.
set -euo pipefail
cd "$(dirname "$0")"
MIZAN=../../target/release/mizan
OUT=${TMPDIR:-/tmp}/mizan-web-bench
mkdir -p "$OUT"
ulimit -n 20000 || true
DUR=${DUR:-10s}
CONNS=${CONNS:-64}
THREADS=${THREADS:-2}
"$MIZAN" build hello.mz -o "$OUT/hello-mizan" --release 2>/dev/null
"$MIZAN" build hello_noisolate.mz -o "$OUT/hello-mizan-noisolate" --release 2>/dev/null
"$MIZAN" build ../../examples/web/todo.mz -o "$OUT/todo-mizan" --release 2>/dev/null
if command -v go > /dev/null; then go build -o "$OUT/hello-go" hello.go; fi
SRV=() WRK=()
if [ "${PIN:-0}" = 1 ]; then SRV=(taskset -c 0,1) WRK=(taskset -c 2,3); fi
run() {
  local name=$1 port=$2; shift 2
  "${SRV[@]}" "$@" > /dev/null 2>&1 &
  local pid=$!
  sleep 1
  local rps
  if [ -n "${SEED:-}" ]; then curl -s -o /dev/null -X POST -d "$SEED" "http://127.0.0.1:$port/api/todos"; fi
  rps=$("${WRK[@]}" wrk -t"$THREADS" -c"$CONNS" -d"$DUR" "http://127.0.0.1:$port${URL_PATH:-/}" | awk '/Requests\/sec/ {print $2}')
  echo "$name: $rps requests/s ($CONNS connections, keep-alive, $DUR)"
  if [ "${IDLE:-1}" = 1 ]; then python3 idle_conns.py "$port" 10000 "$pid" 5 | sed 's/^/  /'; fi
  kill "$pid"; wait "$pid" 2> /dev/null || true
}
run "mizan std.http (handler isolated per request)" 8098 "$OUT/hello-mizan"
run "mizan std.http (isolate: false)" 8098 "$OUT/hello-mizan-noisolate"
if [ -x "$OUT/hello-go" ]; then run "go net/http" 8097 "$OUT/hello-go"; fi
run "python asyncio (minimal protocol, one thread)" 8096 python3 hello_asyncio.py 8096
# std.web routing, middleware (logger, recover, body limit) and one SQLite read per request
rm -f "$OUT"/todo.db*
(cd ../../examples/web && IDLE=0 SEED='{"title": "bench"}' URL_PATH=/api/todos/1 run "mizan examples/web to-do: GET /api/todos/1 (std.web + SQLite read)" 8095 "$OUT/todo-mizan" --port 8095 --db "$OUT/todo.db")
