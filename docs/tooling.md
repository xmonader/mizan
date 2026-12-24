# Tooling: docs, tests, coverage, benchmarks, profiling and debugging

This page covers the developer tools that ship in the `mizan` binary besides the compiler:
`mizan doc`, the test runner (`mizan test`, `mizan bench`), coverage, the profilers
(`mizan run --profile`, `mizan build --profile`), the terminal debugger (`mizan debug`) and the
Debug Adapter Protocol server (`mizan dap`). The formatter, language server and REPL have their own
pages ([README](../README.md#use), [repl.md](repl.md), [editors/](../editors/README.md)).

Everything here runs on the reference interpreter, except `mizan build --profile`, which instruments
a native build from the C backend.

## API documentation: `mizan doc`

```sh
mizan doc file.mz                  # HTML into target/doc/
mizan doc my-project -o docs/api   # a project: one page per module, plus an index
mizan doc file.mz --format markdown  # Markdown on stdout (or -o api.md)
mizan doc file.mz --private        # include items that are not `pub`
mizan doc --std -o std-docs        # the standard library reference
mizan doc --site site              # regenerate the website's std/, reference/ and guide/ pages
mizan doc --site site --check      # fail if those pages differ from their sources
```

A doc comment is the run of `///` lines directly above an item, a field, a variant, a method or an
actor handler. Where an item has no `///` lines, a run of plain `//` lines directly above it (with no
blank line in between) is used instead, as in Go, so code that is already commented documents itself.
A module's doc comment is the run of `//!` lines at the top of the file, or else the leading `//`
block before the `module` line. Doc comments are Markdown (paragraphs, lists, tables, inline code,
links, fenced code).

Each item's page shows its signature, its contracts (`requires`, `ensures`, `invariant`,
`decreases`), whether it is `@total` or `@proved`, and its members. Without `--private` only `pub`
items are shown.

## Doc tests: `mizan test --doc`

```sh
mizan test --doc file.mz           # the examples in the doc comments of a file or project
mizan test --doc docs/guide/       # the mizan fences of Markdown files (a directory is searched)
mizan test --doc std               # the examples in the standard library's doc comments
```

In a `.mz` file a fenced block in a doc comment is a list of statements, run as a `test` block inside
the documented module, so private items are in scope. A line `expr // => want` asserts
`expr == want`. A line that starts with `# ` runs but is hidden in the rendered docs.

In a Markdown file every ```` ```mizan ```` fence is a whole program. It is type-checked; when it has
`main` it runs, and when the next fence is ```` ```output ```` the output (and a panic message, if it
panics) must match exactly. Attributes after the language, separated by commas, change what is
expected:

| Attribute | In `.mz` doc comments | In Markdown |
| --- | --- | --- |
| (none) | runs, must not panic | type-checked; `main` runs; output compared |
| `panics` | must panic | `main` must panic |
| `no_run` | type-checked only | type-checked only (for programs that need files, arguments or the network) |
| `ignore` | skipped | skipped |
| `test` | | runs the program's `test` blocks instead of `main` |
| `error=M0300` | | exactly these diagnostic codes (several joined by `+`) |
| `prove` | | `mizan prove` must prove every obligation, or with `error=M0901` fail exactly those; skipped without Z3 or cvc5 |

The language reference and the guides in [docs/](reference/README.md) are checked this way by
`cargo test` (`docs_examples_run` in `crates/mizan-cli/tests/tooling.rs`).

## The test runner: `mizan test`

```sh
mizan test file.mz                         # every test, snapshot and trait law
mizan test file.mz --filter parse          # names that contain `parse` (-k; may repeat)
mizan test file.mz --filter "parse digits" --exact
mizan test file.mz --jobs 4                # tests on 4 threads (-j; default: the core count, at most 16)
mizan test file.mz --junit report.xml      # JUnit XML for CI
mizan test file.mz --update-snapshots      # write snapshot files instead of comparing
mizan test file.mz --format json           # one JSON object per result
```

Each test runs in its own interpreter, so tests cannot see each other's state, and `--jobs` does not
change results. The summary line counts passed, failed, skipped and filtered-out tests. A run in which
the filter selects nothing passes.

### Table-driven tests

```mizan
fn fizz(n: Int) -> String = if n % 15 == 0 { "FizzBuzz" } else if n % 3 == 0 { "Fizz" } else if n % 5 == 0 { "Buzz" } else { "${n}" }

test "fizz" for (n, want) in [(1, "1"), (3, "Fizz"), (5, "Buzz"), (15, "FizzBuzz")] {
  assert fizz(n) == want
}
```

Each row is its own case, named `fizz [0]`, `fizz [1]`, ...; a failing row is reported with its
value, and the other rows still run.

### Snapshot tests

`snapshot "name" { expr }` renders the value of `expr` (a `String` as is, any other value as
`"${value}"`) and compares it with `snapshots/<file stem>/<name>.snap` next to the file (in a project,
`snapshots/` at its root). A missing or different snapshot fails with a line diff;
`--update-snapshots` writes the files. Commit them with the code.

### Fixtures and fakes

There is no fixture syntax: a fixture is a function that builds what the test needs. Code that does
an effect takes the capability as a parameter, and tests pass a fake of the same type:
`Out.fake()` keeps what is printed (`captured()` returns it), `Fs.fake()` is an in-memory file system,
`Clock.fake(ms)`, `Rng.seeded(n)` and `Env.fake(pairs)` are deterministic
([stdlib.md](stdlib.md#test-fakes-stdtest)).

### Benchmarks: `mizan bench`

`bench "name" { ... }` blocks are skipped by `mizan test`. `mizan bench file.mz [--filter S] [--time MS]` runs
each one repeatedly for about a second (or `MS` milliseconds) after a warm-up and prints the mean time per iteration, the
median and the spread. These are interpreter timings: use them to compare two versions of the same
code, not to predict the speed of a native build.

## Coverage

```sh
mizan test file.mz --coverage              # line and branch summary per file on stderr
mizan test file.mz --lcov coverage.info    # lcov tracefile (genhtml, Codecov, editors)
mizan test file.mz --coverage-dir cov/     # HTML: an index and one annotated page per file
```

`--lcov` and `--coverage-dir` imply `--coverage`. A line is executable when a statement, or the
expression body of a function, lambda or match arm, starts on it, and covered when that runs. Branches are the arms of `if` (then, else, also an implicit else),
`match` (one per arm), `while` (another iteration, exit) and `for` (at least one iteration, none).
Test blocks and the standard library are not measured. Coverage is measured in the interpreter;
`par_map` workers run on other threads and are not observed, so the body of a `par_map` lambda shows
as not run.

## Profiling

### In the interpreter: `mizan run --profile`

```sh
mizan run prog.mz --profile                  # table on stderr, stacks in mizan-profile.folded
mizan run prog.mz --profile-out run.folded   # choose the stacks file
```

Every call and return is timed. The flat table lists, per function, self time, its share, total time
and calls, sorted by self time. A function's total counts each outermost call once, so recursion is
not double counted. The interpreter runs one task at a time, and each task has its own clock that runs
only while it does: while `main` waits in `join` for a task, the time is the task's. Time during which
no task can run (a sleep, waiting for a deadline or the network) counts as self time of the function
that waits. The folded-stacks file has one line per call path with its self
time in microseconds (`main;parse;next_token 1234`), the input of `flamegraph.pl`, `inferno` and
speedscope.

Interpreter profiles show where the interpreter spends time, which mostly follows where the program
does, but the costs of individual operations differ from native code.

### In native builds: `mizan build --profile`

```sh
mizan build prog.mz --profile -o prog
./prog                                       # table on stderr, stacks in mizan-profile.folded
MIZAN_PROFILE_OUT=run.folded ./prog
```

The C backend's output gets a timed frame per function call, kept per thread and carried across task
switches and caught panics, so each task has its own call path. At exit the per-thread trees are
merged, and the same flat table and folded stacks are written. The instrumentation costs a clock read
on every call and return, which matters for very small functions. `--profile` cannot be combined with
`--backend llvm` or `--target wasm32-wasi`.

## Debugging

### The terminal debugger: `mizan debug`

```sh
mizan debug prog.mz [program args...]
```

The program stops before its first statement. Commands:

| Command | Effect |
| --- | --- |
| `break FILE:LINE`, `break LINE`, `break FUNCTION` (`b`) | set a breakpoint |
| `delete N`, `delete` | remove one breakpoint, or all |
| `breakpoints` (`info b`) | list them |
| `continue` (`c`, `run`) | run to the next breakpoint or the end |
| `step` (`s`), `next` (`n`), `finish` (`out`) | step into, over, out of the current call |
| `print PATH` (`p`) | a variable, then `.field`, `.0`, `[index]`, `["key"]`, `.len()` |
| `locals` | the bindings of the selected frame |
| `backtrace` (`bt`), `frame N` | the calls of the stopped task; select one |
| `watch PATH`, `unwatch N` | print PATH at every stop |
| `list` (`l`) | the source around the current line |
| `quit` (`q`) | stop the program |

Commands are read line by line from stdin, so a session can be scripted:
`printf 'break add\ncontinue\nlocals\ncontinue\n' | mizan debug prog.mz`. Tasks run one at a time in
the interpreter; a breakpoint in a spawned task stops that task, and `backtrace` shows its calls.
`print` reads variables and paths into them; it does not evaluate arbitrary expressions or call
functions.

### Debug Adapter Protocol: `mizan dap`

`mizan dap` serves the Debug Adapter Protocol on stdin and stdout for the interpreter. It supports
`launch` (`program`, `args`, `stopOnEntry`), line and function breakpoints, `configurationDone`,
`threads`, `stackTrace`, `scopes`, `variables` (records, enum variants, tuples, lists and maps expand, up to 1000 children),
`evaluate` (the same paths as `print`), `continue`, `next`, `stepIn`, `stepOut`, `pause`,
`terminate` and `disconnect`. Tasks run one at a time in the interpreter and appear as one thread; the
`stopped` event's description names the task, and the stack trace shows the stopped task's calls.
Program output arrives as `output` events, compile errors as an
`output` event and a non-zero exit code. The VS Code extension in [editors/vscode](../editors/README.md)
registers a `mizan` debug type that runs it.

Not yet: conditional breakpoints and hit counts, setting variables, breaking on panics, attaching to a
running program, and debugging native builds (use `gdb` or `lldb` on a `mizan build` executable built
with `-O0`; the C backend emits `#line` information for neither, so they show the generated C).
