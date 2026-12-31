# schedule

Retries with backoff, cron lines with time zones, and jobs that run periodically without overlaps.

```toml
[dependencies]
schedule = { git = "https://...", rev = "<commit>", dir = "pkg/schedule", allow = ["Clock", "Rng"] }
```

## Retries: `schedule.retry`

```mizan
module main

import schedule.retry.{RetryPolicy, Jitter, retry}
import std.rand.{Rng}
import std.time.{Clock}

fn fetch() -> Result[String, Int] = Err(503)

fn main(sys: System) {
  let policy = RetryPolicy.exponential(10.millis, max: 1.seconds, attempts: Some(5))
    .with_jitter(FullJitter(rng: sys.rng))
    .with_max_time(10.seconds)
  let got = retry(policy, clock: sys.clock, work: fn() => fetch(), when: fn(status) => status >= 500)
  sys.out.print_line("${got}")
}
```

- A policy is a value: `RetryPolicy.constant(delay, attempts:)` or `exponential(first, max:,
  attempts:, factor:)`, then `with_jitter` (`FullJitter` or `EqualJitter`, each with its `Rng`) and
  `with_max_time`. `attempts` counts the first one, is 3 unless said, and `None` is no limit. No
  attempt starts later than `max_time` after the first.
- `retry(policy, clock:, work:, when:)` gives the result of the last attempt. `when` says which
  errors are worth another try (all, unless given). `work` must be safe to run again.
- Waiting is `clock.sleep`, so cancelling the task or its scope ends the retries, also between
  attempts with no delay.
- When the work changes something a function value cannot, such as a connection, loop yourself
  with `var delays = policy.delays(clock)`, `delays.next_delay()` and `delays.wait(d)`.

## Cron: `schedule.cron`

`Cron.parse("*/15 9-17 * * mon-fri")`, then `cron.next(after, zone:) -> Option[Instant]`, the first
run after `after`. Five fields (minute, hour, day of month, month, day of week) with `*`, ranges,
lists, steps and names, and `@yearly`, `@monthly`, `@weekly`, `@daily`, `@hourly`. When both day
fields are restricted, a day matching either one counts. `None` means no run within nine years.

**Daylight saving time**, as in the cron of Debian:

| The line | A time the clock skips | A time the clock repeats |
| --- | --- | --- |
| hour field starts with `*` (every hour, every few minutes) | does not run | runs both times |
| names hours (`30 2 * * *`) | runs, moved forward by the gap (02:30 at 03:30); runs that coincide happen once | runs the first time only |

## Periodic jobs: `schedule.runner`

`run_schedule(clock, schedule:, job:, until:, limit:)` runs `job(firing)` at each time of
`Every(interval: d)` or `At(cron: c, zone: z)`, in the calling task, until the job returns `false`,
the next time is after `until`, or the task is cancelled.

- **No overlaps.** Times that pass while a run is busy are skipped, not queued, and counted
  (`Firing.missed`, `RunReport.missed`).
- **Panics** are contained: the run counts in `failures`, the runner goes on. A run longer than
  `limit` (a day) ends the runner with a panic.
- **Stopping.** Give each job its own task and `s.cancel()` the scope; this also interrupts a run at
  its next blocking operation. To let runs finish, have the job read a channel and return `false`.
- **Testing.** On `Clock.fake` days pass at once, and the deadline of a scope around the runner counts
  them: give that scope `deadline: none`, or a deadline longer than the simulated time.
- It reads the clock at least once a minute, so a clock that is set does not put it far off.
  Nothing is remembered across restarts.

`pkg/sql`'s `retrying_transaction` retries at once and needs no clock, so it does not use this.

## Tests

`mizan pkg lock pkg/schedule/tests && mizan run pkg/schedule/tests`, and the example:
`mizan pkg lock pkg/schedule/examples/jobs && mizan run pkg/schedule/examples/jobs`.
`tests/src/vectors.mz` holds run times computed by Python from the same zone files, across the
changes of three zones.
