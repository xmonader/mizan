# testing

What `mizan test` does not do: properties over generated values with shrinking, named table
cases, readable differences, snapshot files, test directories and state-machine tests.

`mizan test` already property-checks trait laws, and `std.test` has the capability fakes
(`Fs.fake()`, `Clock.fake`, `Rng.seeded`, `SecureRandom.fake`, `Env.fake`); use those for them.

```toml
[dependencies]
testing = { path = "../testing", allow = ["Out", "Fs", "Rng"] }
```

A test program reports on `Out`, which a `test` block does not have:

```mizan
module main

import testing.gen.{Gens}
import testing.suite.{Suite, Case}
import testing.diff.{expect_eq}

fn main(sys: System) {
  var t = Suite.from_env(sys.out, env: sys.env, rng: sys.rng)
  t.property(
    "reversing twice changes nothing",
    gen: Gens.list(Gens.any_int(), max: 50),
    holds: fn(xs) => expect_eq(xs.reversed().reversed(), want: xs),
  )
  t.table(
    "trim",
    cases: [Case(name: "both ends", input: " a ", want: "a")],
    run: fn(s) => s.trim(),
  )
  sys.process.exit(t.done())
}
```

In a `test` block use `check`, which only returns a value:

```mizan fragment
let out = check(Gens.any_int(), holds: fn(n) => expect(n == n, what: "eq"), seed: 7, trials: 100)
assert out.failure.is_none()
```

## A failure

```
FAIL the recent values are the last three
    value: [0, 0, 1, 0]
    after command 4: want: [0, 1, 0]
    got:  [0, 0, 0]
              ^ character 5
    failed at trial 7, 18 shrinks in 166 attempts
    replay: MIZAN_TEST_SEED=2026
```

`value` is the simplest failing input found. `Suite.from_env` takes the seed from
`MIZAN_TEST_SEED`, so setting it replays the run; each property derives its own seed from it and
its name. The same seed gives the same values with `run`, C and LLVM builds.

## Modules

| Module | Holds |
| --- | --- |
| `testing.suite` | `Suite` (`new`, `from_env`, `check`, `eq`, `scenario`, `property`, `table`, `machine`, `snapshot`, `done`), `Case`, `Snapshots` |
| `testing.gen` | `Gens`, `Gen[T]` (`map`, `then`, `filter`), `Tape` |
| `testing.prop` | `check`, `sample`, `Outcome`, `Failure` |
| `testing.diff` | `expect_eq`, `expect`, `difference`, `pretty` |
| `testing.fakes` | `fake_files`, `tree`, `temp_dir`, `TempDir` |

## Generators

`Gens.` `just`, `int(lo, hi:)`, `any_int`, `bool`, `float(lo, hi:)`, `any_float` (infinities, NaN,
-0.0), `string(max)`, `string_of(alphabet, max:)`, `bytes(max)`, `list(g, max:)`,
`map_of(keys, values:, max:)`, `optional`, `one_of`, `elements`, `pair(a, b:)`,
`triple(a, b:, c:)`, `recursive(leaf, branch:, depth:)`; and `g.map(f)`, `g.then(f)`,
`g.filter(keep)`.

A generator reads a tape of small numbers. Shrinking shortens the tape and lowers its numbers
and builds the value again, so it needs nothing from `map`, `then` or `filter`, and a shrunk value
is always one the generator can make. It works well when 0, or the first alternative, is the
simplest choice: put it first in `one_of` and `elements`. It does not promise the smallest
counterexample.

## State machines

`machine(name, start:, command:, step:, steps:)` runs random commands from `start`. The state
holds the system and a model of it; `step` applies one command to both and returns `Err` when they
disagree. It works on values: a resource (a socket, a file handle) cannot be part of the state.

## Snapshots

`Snapshots.open(fs, dir:, env:)` compares with `dir/<name>.snap`; `MIZAN_SNAPSHOTS=update` writes
them. A missing snapshot fails.

## Limits

- A panic in a property is caught and shrunk, but the runtime also prints each one to stderr,
  one for every attempt.
- A property that does not end hangs the run.
- `TempDir` removes its files when dropped; `Fs` cannot remove directories, so those stay.
- `int` with one bound `Int.MIN` and the other at most 0 never produces `Int.MIN` itself unless
  the range starts and ends there.
- Trials shrink for at most 3 000 attempts.

## Tests

```sh
mizan pkg lock pkg/testing/tests
mizan run pkg/testing/tests
```

It checks the shrunk result of each kind of generator, then shows the reports for bugs planted in
`src/planted.mz`.
