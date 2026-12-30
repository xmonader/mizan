# Scheme

An R5RS Scheme written in Mizan.

```sh
mizan run . program.scm     # run a file
mizan run .                 # a REPL
mizan build --release . -o scheme
```

## Design

| File | Contents |
| --- | --- |
| `reader.mz` | text to data with positions, without recursion |
| `syntax.mz` | `syntax-rules`, hygienic by renaming the names a template introduces |
| `expand.mz` | derived forms and macros down to a small core; every variable gets its own number |
| `compile.mz` | closure conversion: unassigned variables are copied into closures, assigned ones live in cells |
| `machine.mz` | the evaluator, a machine with an explicit continuation |
| `collect.mz` | mark and sweep |
| `prims.mz`, `numbers.mz`, `print.mz`, `prelude.mz` | built-ins, the numeric tower, writing, the part written in Scheme |

A continuation is an immutable linked list of frames. So `call/cc` takes a reference and nothing
else, a continuation can be re-entered any number of times, tail calls push nothing, and deep
recursion uses memory, not the Mizan stack.

Mizan has values and no shared mutable references, so everything Scheme can share or change
(pairs, vectors, strings, closures, variables that are assigned) lives in arenas of a heap and is
named by an index. A mark-and-sweep collector frees unreachable entries; freed slots are reused,
but the arenas never shrink. Symbols, quoted data, compiled code (also code made by `eval`) and
the identifiers that macro expansion makes are never freed.

## What is there

Proper tail calls; `call/cc` and `dynamic-wind`; `values` and `call-with-values`; `define-syntax`,
`let-syntax`, `letrec-syntax` with nested ellipses, dotted and vector patterns; all the derived forms
including named `let`, `do`, `case`, `delay` and `quasiquote`; `eval`; exact integers of any size,
exact fractions and floats; strings, characters, vectors and the list procedures. `error` and
`exit` are extensions.

## What of R5RS is missing

- 6.6, input and output: only `display`, `write`, `newline` and `write-char` to standard output.
  There is no `read`, `read-char`, `peek-char`, no ports or files, no `load`, no transcripts.
- 6.2.5: `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `rationalize` and all complex numbers.
- 6.5: `eval` ignores the environment argument and always uses the global environment.

## Where it differs

- Each top-level form runs on its own. Re-entering a continuation captured in an earlier form
  finishes that form and then continues after the current one (as Racket does; Guile, compiling the
  whole file, runs the forms in between again).
- A definition that a macro expands into at top level defines the plain name.
- Constants are not protected against mutation.
- Symbols are folded to lower case, as R5RS says; most current Schemes keep case.

## Limits

Data and code nested more than 1 000 deep are refused (`eval` too). Recursion beyond 1 000 000
frames and more than 4 000 000 live objects and frames are errors. A macro that keeps expanding is
stopped after 3 000 steps. Writing and `equal?` give up on circular or enormous data. There is no
limit on running time.

## Tests

```sh
mizan test .        # through the whole system
tests/run.sh        # tests/*.scm under run, C and LLVM, against the .out files
```

`tests/pitfalls.scm` holds equivalents of the well-known R5RS pitfall tests. The expected files were
compared with Guile; the known differences are case folding (test 4.1) and `equal?` on a list
nested 100 000 deep, which Guile cannot do.

## Speed

On a busy shared Linux machine, C build with `--release`:

| Program | This | Guile 3 (`--no-auto-compile`) |
| --- | --- | --- |
| `bench/fib.scm`, `(fib 30)` | 7.5 s | 0.45 s |
| `bench/loop.scm`, 3 million iterations that each make a vector | 13 s | 1.3 s |
| `bench/ctak.scm`, continuation-heavy | 2.0 s | 1.0 s |

CPython runs `fib(30)` in about 0.15 s. The time goes into allocation: in a Mizan build every
`VInt(..)`, every `Ok(..)` and every continuation frame is a heap object.
