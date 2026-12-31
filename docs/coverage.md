# Test coverage: `mizan test --coverage`

```sh
mizan test shop --coverage                      # report in shop/.mizan-cache/coverage
mizan test prog.mz --coverage --coverage-out c  # report in c/
```

The tests and laws run as usual, then a table shows for each source file the lines and branches
that ran, and which did not:

```text
coverage (interpreter)
file              lines          branches  not covered
c.mz        12/16 75.0%         6/9 66.6%  14 (branch), 15, 22, 26 (branch), 30-31
total       12/16 75.0%         6/9 66.6%
```

The folder holds `index.html`, one page per file with the source marked (green ran, red did not,
yellow has a branch not taken) and `lcov.info` for editors and CI services.

- **Measured:** the file given, or the `src/` of the project: not its dependencies, not the standard
  library, not `test` blocks, not the code that `@derive` writes.
- **Lines:** a line counts when a statement starts on it, or the body of a function, lambda or arm
  written as an expression. The number is how often the most frequent of them ran.
- **Branches:** the two ways of each `if` (also without `else`), each arm of a `match` with more than
  one arm, and each arm of a `select`. A `while` condition that was true and one that was false;
  for `and` and `or`, the right side looked at and the left side deciding alone; for `?`, a value
  and an early return. Contracts, `assert` and loop invariants among them, have no branches.
- **Tasks:** statements run by spawned tasks and by `par_map` workers are counted like any other.
- **Interpreter only.** `mizan build` programs, C, LLVM or wasm, are not measured; `mizan test` is
  always interpreted.
- Without `--coverage` nothing is counted; the interpreter only checks that there is nothing to
  count.
