# Resource types

A `resource record` is an affine type: a value has exactly one owner, it moves instead of being
copied, and its `drop` block runs exactly once, deterministically, when its owner goes away. This
is how files, sockets, locks and other handles with a lifetime are meant to be modelled.

```mizan
resource record File {
  path: String
  fd: Int
  out: Out
  drop {
    out.print_line("closing ${path}")
  }
}

fn size(f: File) -> Int = f.fd              // borrows: f stays the caller's
fn close(sink f: File) -> Unit {}           // takes ownership: f drops when close returns
fn reopen(inout f: File, out: Out) -> Unit {
  f = File(path: "b", fd: 4, out: out)      // the old value drops, then the new one is stored
}
```

The ownership pass (`crates/mizan-check/src/affine.rs`) runs after type checking, and only when the
program declares a `resource record`; programs without one are unaffected.

## Syntax

- `resource record Name { fields }` declares a resource. A `drop { ... }` block inside it is
  optional; inside the block `self` and the fields are borrowed, so they can be read but not moved.
  A `drop` block on a plain `record` is `M0488`.
- `sink` before a parameter (`sink x: T`, or `sink self` in an `impl`) makes the function take
  ownership. Without `sink` a parameter only borrows; `inout` borrows mutably.

## Which types are affine

A resource record, and any record, enum, tuple, `List`, `Option` or `Result` that contains one, is
affine. A plain record holding a resource field is affine too, and drops its fields when it drops.

Decided and rejected (`M0486`): `Map` and `Set` cannot hold resources (keys and values are copied
on lookup and rehash); function types cannot take or return one, except lent as `inout`; a task cannot return one (send it
over a channel instead); generic user types, actor state, actor messages and foreign functions
cannot carry one; and a resource cannot be coerced to `dyn Trait` (`dyn` values are shared boxes,
so it could drop twice).

A resource type can implement a trait. A default method that would copy the value or move the
borrowed `self` is then not one of its methods: calling it is `M0486`, with the reason. So a resource
can be an iterator ([iteration.md](iteration.md)), but has only `next` and the `for` loop, which
takes it over; `map`, `to_list` and the others copy.

## Generic functions

A generic function or method may be called with a resource type for a type parameter when its body
uses that parameter as a resource. The rule: at each call whose type arguments include resource
types, the checker runs the ownership pass over the body once more with exactly those type
parameters treated as affine. If the body passes, the call is accepted; if not, the call is `M0486`
with a note giving the first reason the body failed (for example a `T` used after it moved, a
borrowed `T` parameter returned, `xs[i]` on a `List[T]`, a built-in that copies, a closure over a
`T`, a `Map[K, T]`).

```mizan fragment
fn id[T](sink x: T) -> T = x                    // id(handle) is accepted: x moves once
fn wrap[T](sink x: T) -> Option[T] = Some(x)    // accepted
fn twice[T](sink x: T) -> List[T] = [x, x]      // twice(handle) is M0486; twice(1) is fine
fn keep[T](x: T) -> T = x                       // keep(handle) is M0486: x is only borrowed
fn describe[T: Show](x: T) -> String = x.show() // accepted: x is borrowed
```

So a generic body is affine-safe when it moves, borrows and drops `T` values but never copies one.
Containers built inside it (`Option[T]`, `List[T]`, tuples) follow the same rules as with a concrete
resource type, so they stay sound. The check is per pattern of affine type parameters and is
memoized; calls between generic functions are checked the same way inside the trial, and a
recursive call with the same pattern is assumed fine while its own body is being checked.

Why inferred rather than declared: existing generic code keeps working for plain types (there is
no `T: Copy` bound to add everywhere), and every generic function that already happens to use `T`
linearly works with resources. The cost is that whether `f[T]` accepts a resource depends on its
body, so changing the body of a public generic function can reject calls that used to pass; treat
"accepts resources" as part of its interface. The backends move and drop `T` values in such a body
for every instantiation; with a plain type those moves and drops do nothing (a moved slot holds
`Unit`, and dropping a value without resources runs no `drop` block).

## Moves

A value moves when it flows into a new owner: `let b = a`, an argument to a `sink` parameter or
`sink self`, a constructor field, a list literal element, `return`/the function result,
`xs.push(r)`, `tx.send(r)`, a store into a field or element (`p.h = r`, `xs[i] = r`, `t.0 = r`), and
a capture by a closure passed to `spawn`. After a move the old name is empty, on every path that may
have moved it.

Taking a resource out of a container is explicit: `xs.pop()`, `match`, `rx.recv()`. Indexing
(`xs[i]`) copies, so reading a resource element that way is rejected (`M0482`).

## Drops

- At the end of the scope that owns it, last declared first. The same holds for every scope left by
  `return`, `?`, `break` and `continue`.
- A local moved on only some paths is dropped at scope end exactly when it still holds its value
  (the backends keep a moved local as `Unit`, and dropping `Unit` does nothing).
- `let _ = e` and an expression statement drop the value at once.
- Assigning to a `var` or `inout` parameter, or storing into a field or element of one
  (`p.h = r`, `xs[i] = r`), stores the new value, then drops the old one; so if the old value's
  `drop` block panics, each of the two still drops once. A store whose index is out of bounds
  panics before anything drops.
- A resource lent to a call as an `inout` argument or an `inout self` receiver stays its owner's: the
  owner drops whatever value the call left there, also when the call panics after replacing it. The
  same call cannot also borrow that resource in another argument (`M0208`).
- When a refinement or invariant check after such a call (or after `pop`) panics, a resource the call
  returned drops first, then the owners unwind as usual; the `drop` block of a record around the change
  sees the changed value (`tests/conformance/322_*`).
- Nested: a resource's own `drop` block runs first, then its fields last to first. List elements drop
  first to last; `Option`/`Result` drop their payload.
- A `for` loop over a list of resources borrows each element; the list drops with its owner.

## Panics

A panic unwinds: every scope and call it leaves drops the resources it still owns, innermost first
and last declared first, exactly as a `return` through those scopes would. This includes `sink`
parameters of the calls it leaves and a value a blocked `send` was handing over. Unwinding stops
where the panic is caught: at the task boundary (a task's panic is reported to its scope, or is the
result of a task started with `spawn_isolated`), at a
`scope` body (the scope cancels its tasks, waits for them, then re-raises), at a test, or at the top
of `main`, where the program then prints the panic and exits with status 1. A panic is never caught
inside the task that raised it (docs/DESIGN.md), so after the drops the remaining code of those
scopes does not run.

- A `drop` block that panics while a scope ends normally starts unwinding from there: the rest of
  that scope and the enclosing scopes still drop.
- A `drop` block that panics while another panic unwinds is stopped; the other drops still run, and
  the first panic is the one reported, with the note
  `while unwinding, a `drop` block panicked: <message> (at <file:line:col>)`.

Every backend does this the same way and in the same order. The interpreter runs the drops as the
panic returns through its frames. The C and LLVM runtimes keep a per-task stack of the variables
that own resources (registered when a resource is bound, removed when its scope ends); before a
panic jumps to its catcher (or ends the program) the runtime drops the entries above the catcher,
each under its own catcher so a panicking drop cannot skip the others. wasm cannot unwind: there a
panic ends the program, so the runtime drops every entry before it prints the panic, and a `drop`
block that panics during that is never resumed; its interrupted unwinding goes on from the second
panic, so the output is the same as elsewhere.

## Channels

A resource sent on a channel belongs to the channel until it is received. When the last end of the
channel goes away (every `Sender` and the `Receiver`, wherever they were copied to), what is still
buffered drops, first sent first. `close` drops nothing: what is buffered can still be received. A
channel that is only reachable through itself (a resource in its buffer holds one of its ends) is
never dropped.

## Closures and tasks

A closure copies what it captures, so a closure that captures a resource is `M0483`, except a
closure passed to `spawn` or `spawn_isolated`: it moves the named resources into the task, which drops them when it
ends. A second task naming the same resource, or a use after the spawn, is `M0480`. A borrowed
binding (a parameter without `sink`) cannot move into a task (`M0481`).

Cancellation: when a scope fails (a task or the body panicked, or the deadline passed), it cancels
its unfinished tasks. A cancelled task fails where it waits, or at its next blocking point
(`recv`, a `send` to a full channel, `select`, `join`, `sleep`,
[and others](parallel.md#what-ends-a-wait)); that failure unwinds the task like a panic,
so the resources it owns drop there, once, last declared first, before the scope re-raises the first
failure. A task that never blocks again runs to its end and drops normally. A task cancelled before
it started does not run, but the resources moved into it drop (`332_*`).
`tests/conformance/254_*`, `255_*` and `259_*` show a failing sibling, a deadline and channel
traffic.

## Errors

| Code | Meaning |
|---|---|
| `M0480` | use after move (also: a second move, a capture after a move, moved and borrowed in one call, a store into a moved record) |
| `M0481` | moving out of a borrow: a parameter or `self` without `sink`, an `inout` parameter, a `for` variable, a field in `drop` |
| `M0482` | moving a resource field out of its record, or indexing a list of resources |
| `M0483` | a non-`spawn` closure captures a resource |
| `M0484` | borrowing a temporary resource that has no owner (bind it with `let` first) |
| `M0485` | a `_` or `..` pattern that would silently discard a resource |
| `M0486` | a type that may not hold a resource (see above), or a generic function whose body does not use the type parameter as a resource |
| `M0487` | an operation that would copy a resource: `with`, built-in methods other than `len`, `is_empty`, `is_some`, `is_none`, `is_ok`, `is_err`, `indices`, `push`, `pop`, `send`, `recv`, `close`, `insert`/`remove` on lists |
| `M0488` | a `drop` block on a plain record |

## Backends

The interpreter, the C backend, the LLVM backend and the wasm32-wasi target (from the C backend)
implement moves, drops, stores into fields and elements, generic functions over resources and drops
on panic and cancellation, with the same order. On wasm32-wasi, where tasks run on WebAssembly
continuations and a panic does not unwind the C stack (docs/wasm.md), the drops of the frames a
panic leaves run before its catcher (a task, a scope body or an actor handler) handles it. In the
parallel schedule of native builds (docs/parallel.md) each task's drops keep this order; drops in
different tasks interleave as their other output does, and a failed task's siblings are cancelled
at once, so which values a cancelled task still holds (and drops) can differ from run to run. The
resource programs `tests/conformance/180_*`-`190_*` and `250_*`-`259_*` are checked by the
conformance suite and by the native, LLVM and wasm differential tests (the native ones in the
deterministic schedule), and the parallel tests run 250-259 in the parallel schedule.

## Not done yet

- A channel end that a panic passes is not released in native builds (see the last point), so
  what such a channel buffers does not drop, except inside a `spawn_isolated` task, whose memory is
  freed when it fails.
- A value moved into a store whose index check fails (`xs[9] = r` on a short list) is lost with the
  panic rather than dropped.
- Generic user types (`record Box[T]`) cannot hold resources, and `Map`/`Set` never can.
- The standard library's handles (`TcpStream`, `TcpListener`, `UdpSocket`, foreign pointers) and the
  `System` capabilities (DESIGN.md) are not resource types yet; retrofitting them is future work.
- Objects left live by a caught panic in the native runtimes are leaked (their `drop` blocks have
  run; their memory is not freed).
