#!/bin/sh
# Run the benchmark suite in bench/suite/ (Mizan, Python 3, Go, Ruby) and write bench/RESULTS.md.
# Options are bench/bench.py's: --runs N, --only fib,nbody, --engines python,go,..., --no-write.
# See docs/performance.md.
set -e
cd "$(dirname "$0")/.."
cargo build --release -q
exec python3 bench/bench.py "$@"
