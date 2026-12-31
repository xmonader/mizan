# cache

A bounded cache that keeps what is asked for often, with time to live and time to idle; on its own
or shared by the tasks of a program, where one missing key is loaded once.

```toml
[dependencies]
cache = { git = "https://...", rev = "<commit>", dir = "pkg/cache", allow = ["Clock"] }
```

## One owner: `cache.local`

```mizan
module main

import cache.local.{Cache, new_cache}

fn main(sys: System) {
  var pages: Cache[String, String] = new_cache(sys.clock, max_cost: 1000).with_ttl(1.minutes)
  let _ = pages.put("/a", value: "<p>a</p>")
  let _ = pages.put("/b", value: "<p>b</p>", cost: 20)
  sys.out.print_line("${pages.get("/a")} ${pages.len()} ${pages.cost()}")
  sys.out.print_line("${pages.stats()}")
}
```

- `new_cache(clock, max_cost:)` with `with_ttl(d)` and `with_tti(d)`; `get`, `put(key, value:,
  cost:)`, `remove`, `clear`, `purge`, `len`, `cost`, `stats`.
- The key is any type with `Ord` and `Hash`. Each entry costs at least 1, so the number of entries
  is bounded too. `put` returns `false` only for an entry that costs more than the whole cache.
- **What stays.** Eviction is W-TinyLFU: a new entry waits in a small window (1%), and after that
  it stays only if it has been asked for more often than the entry it would push out. A count-min
  sketch of fixed size estimates how often, and halves its counts now and then. A scan over many
  keys used once therefore leaves the busy ones in place.
- **Expiry** is checked when a key is asked for. An expired entry takes space until then, or until
  it is pushed out or `purge` looks at everything.
- The clock is a capability: `Clock.fake(0)` and `advance` make tests exact.

## Shared by tasks: `cache.shared`

```mizan
module main

import cache.shared.{SharedCache, shared_cache}
import std.binary.{BinaryData, BinaryError}

@derive(Binary, Show)
record User {
  name: String
}

fn fetch(id: String) -> Result[User, String] = Ok(User(name: "user ${id}"))

fn main(sys: System) {
  scope(deadline: 30.seconds) { tasks =>
    let users: SharedCache[User] = shared_cache(tasks, clock: sys.clock, max_bytes: 1000000)
    match users.get_or_load("7", load: fn() => fetch("7")) {
      Ok(u) => sys.out.print_line(u.name)
      Err(e) => sys.out.print_line(e.message())
    }
  }
}
```

- `shared_cache(tasks, clock:, max_bytes:)` or `expiring_cache(tasks, clock:, max_bytes:, ttl:,
  tti:)`; `get_or_load`, `get`, `put`, `remove`, `clear`, `purge`, `report`. Keys are strings.
- **Single flight.** Of the tasks that miss a key at the same time, one runs `load`; the others get
  its value, or its error. An error is not kept. When the loader panics or is cancelled, one of
  those who wait loads instead. They wait 30 seconds at most (`with_load_wait`), in real time.
- `put` and `remove` during a load win over what the load brings back.
- `load` must not ask the same cache for the same key: it would wait for itself.
- **Memory** is at most `max_bytes` of keys, values and 64 bytes for each entry, not counting the
  fixed overhead of the structures. Keys over 200 characters are kept as their SHA-256.
- Values are kept in their binary form (`@derive(Binary)`), because an actor cannot be generic; each
  hit decodes. State is per process.

## Tests

`mizan pkg lock pkg/cache/tests && mizan run pkg/cache/tests`, and the example:
`mizan pkg lock pkg/cache/examples/users && mizan run pkg/cache/examples/users`.
