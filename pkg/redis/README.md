# redis

A Redis client written in Mizan: RESP2 and RESP3 over TCP or TLS.

```toml
[dependencies]
redis = { git = "https://...", rev = "<commit>", dir = "pkg/redis", allow = ["Net", "SecureRandom"] }
```

`Net` is for connecting; `SecureRandom` is only for the token of `lock`.

```mizan
module main

import redis.client.{Redis, Pipeline, RedisScan, SetIf, KeyTtl}
import redis.error.{RedisError}
import std.net.{Net}

fn run(net: Net, out: Out) -> Result[Unit, RedisError] {
  var r = Redis.open(net, url: "redis://127.0.0.1:6379/0")?
  r.set_text("greeting", value: "hello")?
  out.print_line(r.get_text("greeting")?.or("(none)"))
  let fresh = r.set_with("once", value: Bytes.from_text("1"), ttl: Some(1.minutes), only: SetIfAbsent)?
  out.print_line("set: ${fresh}")

  var p = Pipeline.empty()
  p.call(["INCR", "hits"])
  p.call(["EXPIRE", "hits", "60"])
  let replies = r.pipeline(p)?

  var scan = RedisScan.keys("user:*")
  while true {
    match r.scan_next(inout scan)? {
      Some(keys) => out.print_line("${keys.len()} keys")
      None => break
    }
  }
  Ok(())
}
```

## Modules

| Module | Holds |
| --- | --- |
| `redis.client` | `RedisConfig`, `Redis`, `Pipeline`, `RedisScan`, `RedisLock`, `SetIf`, `KeyTtl` |
| `redis.pool` | `RedisPool` |
| `redis.pubsub` | `RedisSubscriber`, `RedisMessage` |
| `redis.resp` | `Reply`, `RespLimits`, `RespParser`, `resp_command` |
| `redis.error` | `RedisError` with `code()`, `message()`, `server_kind()` |

## Connecting

`Redis.open(net, url:)` takes `redis://[[user]:password@]host[:port][/db][?protocol=3]`, or
`rediss://` for TLS with the system's trust store. `@ : / %` in a password are percent-encoded.
`Redis.connect(net, config:)` takes a `RedisConfig`:

```mizan fragment
let config = RedisConfig.new("10.0.0.5") with { password: Some(Secret.new(secret)), timeout: 2.seconds, protocol: 3 }
// A private certificate authority:
let tls = config with { tls: Some(TlsClientConfig.trusting(ca_pem)) }
```

## Commands

- `command(args: List[Bytes]) -> Result[Reply, RedisError]` runs anything, binary safe;
  `call(words: List[String])` is the same for text. An error reply is `Err(RedisServer(..))`.
  `command_within(args, timeout:)` is for commands that block in the server.
- Strings and keys: `get`, `get_text`, `set`, `set_text`, `set_with`, `mget`, `mset`, `append`,
  `strlen`, `incr`, `incr_by`, `decr`, `del`, `contains_key`, `key_type`, `rename`, `ping`.
- Expiry: `expire`, `ttl`, `persist`.
- Hashes: `hset`, `hset_all`, `hget`, `hgetall`, `hdel`, `hexists`, `hlen`, `hincr_by`.
- Lists: `lpush`, `rpush`, `lpop`, `rpop`, `llen`, `lrange`, `blpop`.
- Sets: `sadd`, `srem`, `smembers`, `sismember`, `scard`.
- Sorted sets: `zadd`, `zrem`, `zscore`, `zincr_by`, `zrank`, `zcard`, `zrange`, `zrange_with_scores`.
- Iteration: `scan_next` with `RedisScan.keys`, `.hash`, `.set` or `.sorted_set`. A name can come
  more than once.

Keys, field names and channel names of the typed helpers are `String`; values are `Bytes`. For a
key that is not text use `command`.

## Pipelines and transactions

`pipeline(p)` sends all commands at once and returns a reply for each; a refused one is a
`ReplyError` in its place. `exec(p)` runs them between `MULTI` and `EXEC`, and returns `None` when
a key given to `watch` changed:

```mizan fragment
while true {
  r.watch(["balance"])?
  let old = Int.parse(r.get_text("balance")?.or("0")).or(0)
  var p = Pipeline.empty()
  p.call(["SET", "balance", "${old + 10}"])
  if r.exec(p)?.is_some() { break }
}
```

## Publish and subscribe

```mizan fragment
var sub = RedisSubscriber.new(Redis.open(net, url: url)?)   // the connection moves in
sub.subscribe(["news"])?                                    // returns when confirmed
match sub.next(5.seconds)? {
  Some(m) => out.print_line("${m.channel}: ${m.data.to_text_lossy()}")
  None => out.print_line("nothing yet")                     // the subscriber stays usable
}
```

Publish with `publish` on another connection.

## Pool

```mizan fragment
let pool = RedisPool.new(net, config: config, size: 8)
// in any task:
var c = pool.get()?
let _ = c.incr("hits")?
pool.put(c)
```

A connection that is not put back (an early `?`, a panic) is closed and its place freed. `put`
closes instead of reusing a connection that failed, watches a key or had its state changed
(`SELECT`, `MULTI`, `AUTH`, `CLIENT`, ... through `command`). An idle connection the server has
closed meanwhile is not detected until its next command fails.

## Failures

A `Redis` is a resource with one owner, so two tasks cannot use one connection. After a timeout,
a network or protocol error or a reply over the limits, the connection is closed and every later
call gives `RedisBroken`. An error reply from the server leaves it usable. A command that failed
with `RedisTimeout` or `RedisNet` may have run; nothing is retried.

Replies are bounded by `config.limits` (`RespLimits`): 64 MiB a string, 1 000 000 values, 32
levels of nesting, 64 KiB a line, 256 MiB a reply.

## Locks

`lock(key, ttl:, random:)` is `SET key token NX PX ttl` with a 128-bit token; `unlock` and
`extend_lock` compare the token in a script. It is a lock in one server: it is lost if the server
loses its data or fails over, it expires under a holder that is too slow, and it is no fencing
token.

## Speed

One connection, C backend, 3-byte values, on a loaded 12-core machine, in commands per second.
`redis-benchmark -c 1` against the same server is beside it.

| | this package | redis-benchmark |
| --- | --- | --- |
| SET / GET, one at a time | 4 000 / 4 000 | 22 000 / 26 000 |
| SET / GET, pipelines of 16 | 49 000 / 48 000 | 370 000 / 418 000 |
| SET / GET, pipelines of 100 | 110 000 to 160 000 / 145 000 to 200 000 | 964 000 / 1 096 000 |

Single commands are limited by the runtime, not the client: a task that waits for a socket
sleeps at least 0.2 ms before it looks again, so a reply that takes 0.03 ms costs 0.25 ms.

## Not supported

Cluster redirection, Sentinel, streams and geo helpers (use `command`), sharded publish and
subscribe, client-side caching, Unix sockets, automatic reconnecting.

## Tests

```sh
mizan pkg lock pkg/redis/tests
MIZAN_TEST_REDIS=redis://127.0.0.1:56379 mizan run pkg/redis/tests
```

Without `MIZAN_TEST_REDIS` only the parser tests and those against a scripted server on the
loopback run. `MIZAN_TEST_REDIS_TLS` (and `MIZAN_TEST_REDIS_CA`, a PEM file) add a run over TLS.
Use a server of your own: the tests write keys starting with `test_` and add and remove the user
`test_user`.
