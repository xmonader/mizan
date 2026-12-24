# Benchmark results

Written by `bench/run.sh` (bench/bench.py); see docs/performance.md for what each column means
and how to reproduce. Wall time of the whole process, median of 5 runs (hyperfine; a program slower than 20 s is timed once, marked `*`).
Every implementation printed the same output. Lower is better.

## Machine

- cpu: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 cores
- os: Linux 6.18.44-fc-v5705
- python: Python 3.13.18
- ruby: ruby 3.3.6 (2024-11-05 revision 75015d4c1f) [x86_64-linux]
- go: go version go1.27.5 linux/amd64
- cc: cc (Ubuntu 13.3.0-6ubuntu2~24.04.2) 13.3.0
- clang: Ubuntu clang version 18.1.3 (1ubuntu1)
- mizan: mizan at 4a3761a
- hyperfine: hyperfine 1.18.0

## Run time

| benchmark | Python 3 | Ruby | Go | `mizan run --engine interp` | `mizan run` (cached) | `mizan run` (cold cache) | `mizan build` (C) | `mizan build --backend llvm` |
|---|---|---|---|---|---|---|---|---|
| fib (recursive calls, fib(32)) | 282 ms | 227 ms | 12 ms | 3543 ms | 39 ms | 388 ms | 17 ms | 19 ms |
| nbody (Float64 records, 200 000 steps) | 728 ms | 953 ms | 16 ms | 9059 ms | 192 ms | 924 ms | 216 ms | 384 ms |
| spectralnorm (Float64 loops over lists, n = 400) | 1312 ms | 732 ms | 21 ms | 4657 ms | 32 ms | 396 ms | 21 ms | 106 ms |
| binarytrees (allocation, depth 16) | 1068 ms | 1315 ms | 270 ms | 18.0 s | 265 ms | 562 ms | 289 ms | 579 ms |
| fannkuch (small list permutations, n = 9) | 738 ms | 1041 ms | 30 ms | 5180 ms | 117 ms | 673 ms | 96 ms | 153 ms |
| jsonrt (JSON serialize and parse, 20 000 objects x 3) | 212 ms | 262 ms | 134 ms | 14.8 s | 1009 ms | 2857 ms | 1049 ms | 1267 ms |
| strings (append, split, replace, join, regex) | 284 ms | 881 ms | 300 ms | 141.7 s* | 413 ms | 2448 ms | 354 ms | 61.5 s* |
| wordfreq (word counts of an 8 MB file) | 200 ms | 872 ms | 182 ms | 1914 ms | 365 ms | 1074 ms | 388 ms | 380 ms |

## `mizan run` (cached) against the others

Ratio of the other engine's time to `mizan run`'s: above 1 means `mizan run` is faster.

| benchmark | Python 3 | Ruby | Go |
|---|---|---|---|
| fib | 7.28 | 5.85 | 0.31 |
| nbody | 3.80 | 4.97 | 0.08 |
| spectralnorm | 40.96 | 22.85 | 0.64 |
| binarytrees | 4.02 | 4.95 | 1.02 |
| fannkuch | 6.30 | 8.88 | 0.26 |
| jsonrt | 0.21 | 0.26 | 0.13 |
| strings | 0.69 | 2.13 | 0.73 |
| wordfreq | 0.55 | 2.39 | 0.50 |

## Build time

One build of each program (Go with a warm build cache; Mizan `--release`).

| benchmark | Go | `mizan build` (C) | `mizan build --backend llvm` |
|---|---|---|---|
| fib | 39 ms | 356 ms | 1778 ms |
| nbody | 36 ms | 1090 ms | 2205 ms |
| spectralnorm | 34 ms | 665 ms | 2951 ms |
| binarytrees | 45 ms | 456 ms | 2076 ms |
| fannkuch | 41 ms | 728 ms | 1920 ms |
| jsonrt | 37 ms | 2031 ms | 3411 ms |
| strings | 45 ms | 2823 ms | 4666 ms |
| wordfreq | 108 ms | 1158 ms | 2936 ms |
