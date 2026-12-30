# metrics

Counters, gauges and histograms with labels, in the Prometheus text format.

```toml
[dependencies]
metrics = { git = "https://...", rev = "<commit>", dir = "pkg/metrics", allow = ["Clock"] }
```

```mizan
module main

import metrics.registry.{Registry}
import metrics.http.{http_metrics, metrics_response}

fn main(sys: System) {
  scope(deadline: none) { tasks =>
    let registry = Registry.start(tasks)
    let jobs = registry.counter("jobs_total", help: "Jobs done.", labels: ["kind"])
    jobs.inc(["mail"])
    sys.out.print(registry.render())
  }
}
```

A `Registry` is an actor, so it lives in the scope it was started in; the registry and its
metrics can be copied into any task of that scope.

- `counter`, `gauge(name, help:, labels:)`, `histogram(name, help:, labels:, bounds:)`;
  `duration_bounds()` for seconds. Asking twice for the same metric gives the same one. An invalid
  name, or a name already used for something else, panics.
- `inc(values)`, `add(values, x:)` (counters; `x >= 0`), `set`, `move_by` (gauges),
  `observe(values, x:)` (histograms), `value(values)`. The number of values must be that of the
  labels.
- A metric keeps at most 1000 series and label values of 128 characters; updates beyond that
  are counted in `metrics_dropped_total`. Still, do not use values a client chooses as labels.
- `http_metrics(registry, clock:)` is a middleware (of [pkg/web](../web)'s type, or around any
  `fn(Request) -> Response`): requests by method and status, durations, requests in flight.
  Durations have the clock's millisecond resolution.
- `metrics_response(registry)` is the page to scrape. Keep it away from the public.

Cost: every update is a message to one actor, about a microsecond in a native build; that actor
is shared by all tasks.

Not supported: summaries, exemplars, OpenMetrics, default process metrics.

## Tests

`mizan pkg lock pkg/metrics/tests && mizan run pkg/metrics/tests`.
