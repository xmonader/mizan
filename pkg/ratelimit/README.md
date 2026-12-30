# ratelimit

Token buckets and sliding windows per key, in bounded memory, shared by the tasks of a program.

```toml
[dependencies]
ratelimit = { git = "https://...", rev = "<commit>", dir = "pkg/ratelimit", allow = ["Clock"] }
```

```mizan
module main

import ratelimit.limiter.{token_bucket, sliding_window}
import std.time.{Clock}

fn main(sys: System) {
  scope(deadline: none) { tasks =>
    // Bursts of 20, then 5 a second.
    let api = token_bucket(tasks, clock: sys.clock, capacity: 20, refill: 5, per: 1.seconds)
    // 5 in any minute.
    let logins = sliding_window(tasks, clock: sys.clock, limit: 5, window: 1.minutes)
    let d = api.allow("203.0.113.7")
    sys.out.print_line("${d.allowed}, ${d.remaining} left")
    sys.out.print_line("${logins.allow("ann").allowed}")
  }
}
```

- `allow(key)` and `allow_cost(key, cost:)` give `RateDecision { allowed, remaining,
  retry_after }`. A refused request is not counted.
- `limit(key)` is a middleware for `fn(Request) -> Response` (pkg/web's `Middleware`): 429 with
  `retry-after`. The key is a `fn(Request) -> String`; with pkg/web served through `App`,
  `fn(req) => client_ip(req)`. Behind a proxy that address is the proxy's.
- The clock is a capability: `Clock.fake(0)` and `advance` make tests exact. Time is the
  monotonic `ticks()`.
- **Sliding window** is the usual two-counter estimate, not a log of every request: the previous
  fixed window counts in proportion to how much of it still overlaps.
- **Memory**: at most `max_keys` keys (10,000; `with_max_keys`), keys over 100 characters are
  hashed. When full, the tenth unused longest is forgotten and starts afresh, so someone who can
  invent keys can push others out: size it above the number of clients, and do not key on text a
  client chooses freely.
- A limiter is an actor in the scope it was made in; about a microsecond per request natively.
  State is per process: several servers each count on their own.

Not included: a Redis-backed limiter.

## Tests

`mizan pkg lock pkg/ratelimit/tests && mizan run pkg/ratelimit/tests`.
