# Prolog

An ISO-style Prolog core in Mizan.

```
mizan run . family.pl          # consults the file, then reads queries from standard input
mizan run . < queries.pl       # queries only
mizan build --release . -o prolog
```

There is no `;` to type at the prompt: up to ten solutions of a query are printed at once.
Arguments are given without `--`.

## What it has

- A reader by operator precedence with `op/3`, quoted atoms, `0'c`, radix numbers, comments,
  strings (read as code lists) and positions in syntax errors.
- Unification (`unify_with_occurs_check/2`, `set_prolog_flag(occurs_check, true)`), the
  standard order of terms, a clause database with first-argument indexing and the logical
  update view, `assert`/`asserta`/`assertz`/`retract`/`retractall`/`abolish`/`clause`.
- Cut, `;`, `->`, `\+`, `call/1..8`, `findall`/`bagof`/`setof` with `^`, `aggregate_all`,
  `catch`/`throw` with ISO error terms, `between`, `repeat`, `halt`.
- Integers of any size, floats, the usual evaluable functors.
- Atom and number conversion, `sub_atom`, `atomic_list_concat`, `format/1,2,3`, `write`,
  `writeq`, `print`, `write_canonical`.
- DCG translation and `phrase/2,3`.
- A library written in Prolog (`src/lib.mz`): lists, `maplist/2..5`, `foldl/4`, sorting with a
  predicate, pairs and so on. A consulted file may redefine any of it.

## Design

A term is one `Int`: three tag bits and an index or a value. Variables live in one heap with a
trail, stored clauses are flat arrays copied onto the heap on each use. What is left to prove is
an immutable linked list of continuations and what to try instead is a stack of choice points,
so no Prolog program recurses in Mizan and the last call of a clause costs no frame. Reader,
writer, unification, comparison and copying use explicit stacks for the same reason.

## Limits and what is missing

- **No garbage collection.** The heap is reclaimed only on backtracking. A deterministic loop
  grows it, and stops with `resource_error(memory)` at 20 million cells (a few million
  iterations of a simple counting loop). Clauses removed by `retract` are not freed either, and
  at most a million clauses can ever be added.
- Other limits, all reported as `resource_error`: a million choice points, a million results of
  one `findall`, three million open clause bodies, 2,000 levels of nesting in arithmetic. The
  reader refuses terms nested deeper than 2,000 levels, and output is cut after 2 MB.
- No modules, streams or file I/O, `read_term`, `char_conversion`, stream properties, global
  variables, constraints, attributed variables or tabling. `listing` and `portray_clause` are
  missing, as are yall lambdas and most `set_prolog_flag` flags.
- Cyclic terms can be built but not compared or unified reliably, and are cut when written.
- An uncaught error names the line of the directive, not of the goal that raised it, and there
  is no backtrace. Variables are printed as `_G` and a number.
- Where ISO and SWI-Prolog differ for `/` on integers, this follows SWI: an exact quotient stays
  an integer.

## Tests

`mizan test .` covers the basics. `tests/run.sh` runs `tests/*.pl` (n-queens, naive reverse, the
zebra puzzle, grammars, exceptions, limits, bad programs, the prompt) under `mizan run`, a C
build and an LLVM build and compares with the `.out` files. It takes many minutes, nearly all of
it in `mizan run` on the programs that run into the limits. SWI-Prolog was not available, so the
expected output was checked by hand against the ISO standard and SWI's documented behaviour.

## Speed

C build on a 12-core machine that was busy with other work (load 8 to 18), so read these as
rough. `bench/nrev.pl`: 0.9 to 1.3 million logical inferences per second, the LLVM build about
the same. SWI-Prolog typically reaches tens of millions; it was not run here.
`bench/queens.pl` (all solutions of 10 queens): 1.8 to 4.7 s. The same search written directly
in Python (`bench/queens.py`, not a Prolog interpreter) takes 0.1 s. Profiles show most of the
time in allocation and freeing: continuation frames, argument lists and reference counts.
