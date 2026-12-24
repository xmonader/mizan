# Performance: `mizan run`, the native runtime and the benchmark suite

## How `mizan run` executes a program

`mizan run prog.mz` checks the program as before. Then, instead of always starting the reference
interpreter (`crates/mizan-eval`), it tries the fast path:

1. The C backend (docs/native.md) compiles the checked program to C. A program it rejects (for example
   one that uses `Clock`, `Rng`, `Env`, `Process` or the `std.fs` fakes, code `M1004`) runs in the
   interpreter.
2. The C is hashed. If the cache holds an executable for that hash, it is started. Otherwise the C
   compiler builds one at `-O1` into the cache and it is started.
3. The executable runs with `MIZAN_SCHEDULE=deterministic`, the interpreter's task schedule, and
   inherits stdin, stdout, stderr and the program arguments. On Unix it replaces the `mizan` process,
   so signals and the exit status are the program's own.

A program that ran through the fast path prints what the interpreter prints: the same stdout, the
same panic messages on stderr, the same exit status. `crates/mizan-cli/tests/run_engine.rs` holds it
to that: it runs every program in `tests/conformance`, `tests/stdlib`, `tests/macros`, `examples`,
`crates/mizan-codegen-c/tests/programs` and every project in `tests/projects` with `--engine interp`
and with the default engine (twice, the second time from the cache) and compares all three. Programs
that fail to compile are compared too.

If no C compiler is found, the build fails, the cache directory cannot be written or the executable
cannot be started, `mizan run` falls back to the interpreter without printing anything. Nothing has
been printed by the program at that point, so the fallback is invisible except for the time it takes.

### The cache

- Location: `MIZAN_CACHE_DIR`, else `$XDG_CACHE_HOME/mizan`, else `~/.cache/mizan`. `mizan cache dir`
  prints it, `mizan cache clean` empties it.
- `run/<2 hex>/<sha256>`: executables. The key is the SHA-256 of the generated C (which contains the
  whole C runtime and every rendered source snippet used in panic messages), the size and modification
  time of the `mizan` executable and of the C compiler, the compiler flags and the foreign libraries.
  A new `mizan` build or a new compiler therefore never reuses an old executable.
- `front/<2 hex>/<sha256>`: the source index. For a single file it maps the file's path as given and
  its exact text (plus the same toolchain identity) to an executable key and to the warnings its check
  printed. A run of an unchanged file finds the executable there, prints the stored warnings and
  starts it without parsing, checking or generating C. Projects, `--trust-proofs` and
  `--elide-proved-checks` always take the full path.
- At most 256 executables are kept; when a build adds one past that, the least recently used are
  removed. Builds write to a temporary file and rename it, so concurrent runs of the same program are
  safe; leftovers of interrupted builds older than an hour are removed.

### Flags and environment

```sh
mizan run prog.mz                    # auto: cached native code when possible, else the interpreter
mizan run --engine interp prog.mz    # always the reference interpreter
mizan run --engine native prog.mz    # native code or an error (M1004 etc., or "no C compiler")
MIZAN_ENGINE=interp mizan run prog.mz
MIZAN_RUN_LOG=1 mizan run prog.mz    # one `note: mizan run:` line on stderr: compiled, cache hit, or why it fell back
CC=clang mizan run prog.mz           # the C compiler for the fast path (default `cc`)
mizan cache dir
mizan cache clean
```

`--engine` must come before the file: everything after the file is a program argument.

### What differs from the interpreter

Nothing observable in the output of the programs above. Two things are worth knowing:

- Resource use is that of a native executable: the program runs on a thread with a 1 GiB stack, like
  the interpreter, and uses less memory. Programs that run out of memory or stack are not part of the
  comparison.
- The first run of a program pays for the C compiler (see the start-up numbers below). Editing a
  program and running it again pays again.

## Start-up and build times

Measured on the machine in bench/RESULTS.md, median of 10 runs with hyperfine, `hello.mz` printing
one line, and the `--release` builds of the benchmark programs. "Before" is v0.8 (`main` at d4cb26b),
where `mizan run` always used the interpreter.

START_TABLE

## The native runtime

These changes make native code (C, LLVM, and therefore `mizan run`) faster without changing what a
program prints:

- Operators on values the checker typed as `Int` or `Float64` skip the generic arithmetic dispatch
  (an overflow check stays on `Int`).
- Field reads and writes keep a per-site cache of the field index.
- Maps of 16 or more entries keep a hash index; new keys are appended and key order is restored only
  when an ordered use (iteration, display, equality) needs it. Maps are sorted and indexed before they
  are shared with another thread.
- `s += t` on a local string that only that variable holds appends in place with doubling capacity
  (C, LLVM and the interpreter), so building a string in a loop is linear.
- Strings remember their character count, so indexing and slicing ASCII text is O(1).
- Requests of up to 128 bytes come from per-thread free lists of 16-byte size classes.
- `xs[i]` with an `Int` index and `len()` are inline; `for x in a..<b` reads the bounds directly
  instead of allocating a range; typed `x.f op= e` uses the `Int` and `Float64` operators.
- Variants without fields and `None` are shared immortal objects.

## The benchmark suite

`bench/suite/` holds eight programs, each written in Mizan, Python, Go and Ruby to do the same work in
the same way (no library calls in one language that another implements by hand):

| program | what it exercises |
| --- | --- |
| fib | recursive calls, `fib(32)` |
| nbody | `Float64` records, 200 000 steps |
| spectralnorm | `Float64` loops over lists, n = 400 |
| binarytrees | allocation of small records, depth 16 |
| fannkuch | permutations of small lists, n = 9 |
| jsonrt | JSON serialize and parse of 20 000 objects, three times (`std.json` is written in Mizan) |
| strings | append, split, replace, upper case, join, a regular expression |
| wordfreq | word counts of a generated 8 MB file |

`bench/run.sh` builds the release `mizan`, builds every program for every engine (Go with
`go build`, Mizan with `mizan build --release` and `mizan build --backend llvm --release`), runs each
once and stops if any output differs from the others, then times each with hyperfine (`-N`, one
warm-up run, 5 runs by default; a program slower than 20 s is timed once). It writes
`bench/RESULTS.md`.

```sh
bench/run.sh                         # everything
bench/run.sh --runs 10 --only fib,nbody
bench/run.sh --engines mizan-run,python --no-write
```

The engines: `mizan-interp` is `mizan run --engine interp`, `mizan-run` is `mizan run` with a warm
cache (the time includes starting `mizan`, looking up the source index and the executable),
`mizan-run-cold` is `mizan run` with an empty cache (it includes the C compiler), `mizan-c` and
`mizan-llvm` are the executables `mizan build` wrote. It needs `python3`, and uses `go`, `ruby`,
`hyperfine` and `clang` when they are installed (`apt-get install golang-go ruby hyperfine clang`).

## Results

RESULTS_SUMMARY

The full tables, with the machine, versions and build times, are in
[bench/RESULTS.md](../bench/RESULTS.md).

## Limits

- The interpreter is slow: 10 to 100 times slower than CPython on these programs. Programs the C
  backend rejects run in it, so their speed is unchanged by the fast path.
- The first run of a program compiles the whole C runtime with it (about 0.3 s for a small program
  and 1 to 2.5 s for the larger benchmarks on this machine); there is no precompiled runtime object yet.
- Go is faster on every program but `binarytrees`, by 1.3 to 20 times; the gap is largest on code
  dominated by `Float64` arithmetic on record fields and on small lists, where every value is still
  boxed and reference counted.
- The LLVM backend is slower than the C backend on most of these programs: it does not have the C
  backend's field inline caches and typed compound assignment yet, and its runtime calls go through
  the pointer-taking wrappers of `shim.c`, compiled apart from the program.
- The machine the numbers come from was shared with other jobs (see the load average in
  bench/RESULTS.md), so differences under about 20% are within noise.
