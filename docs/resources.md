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
    let _ = out.print_line("closing ${path}")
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
on lookup and rehash); function types cannot take or return one; a task cannot return one (send it
over a channel instead); generic user types, type parameters of generic functions, actor state,
actor messages and foreign functions cannot carry one; and a resource cannot be coerced to `dyn Trait`
(`dyn` values are shared boxes, so it could drop twice).

## Moves

A value moves when it flows into a new owner: `let b = a`, an argument to a `sink` parameter or
`sink self`, a constructor field, a list literal element, `return`/the function result,
`xs.push(r)`, `tx.send(r)`, and a capture by a closure passed to `spawn`. After a move the old
name is empty, on every path that may have moved it.

Taking a resource out of a container is explicit: `xs.pop()`, `match`, `rx.recv()`. Indexing
(`xs[i]`) copies, so it is rejected for resource elements.

## Drops

- At the end of the scope that owns it, last declared first. The same holds for every scope left by
  `return`, `?`, `break` and `continue`.
- A local moved on only some paths is dropped at scope end exactly when it still holds its value
  (the backends keep a moved local as `Unit`, and dropping `Unit` does nothing).
- `let _ = e` and an expression statement drop the value at once; assigning to a `var` or `inout`
  parameter drops the old value first.
- Nested: a resource's own `drop` block runs first, then its fields last to first. List elements drop
  first to last; `Option`/`Result` drop their payload.
- A `for` loop over a list of resources borrows each element; the list drops with its owner.
- A panic stops the program where it is: resources still owned are not dropped.

## Closures and tasks

A closure copies what it captures, so a closure that captures a resource is `M0483`, except a
closure passed to `spawn`: it moves the named resources into the task, which drops them when it
ends. A second task naming the same resource, or a use after the spawn, is `M0480`. A borrowed
binding (a parameter without `sink`) cannot move into a task (`M0481`).

## Errors

| Code | Meaning |
|---|---|
| `M0480` | use after move (also: a second move, a capture after a move, moved and borrowed in one call) |
| `M0481` | moving out of a borrow: a parameter or `self` without `sink`, an `inout` parameter, a `for` variable, a field in `drop` |
| `M0482` | moving a resource field out of its record, or indexing a list of resources |
| `M0483` | a non-`spawn` closure captures a resource |
| `M0484` | borrowing a temporary resource that has no owner (bind it with `let` first) |
| `M0485` | a `_` or `..` pattern that would silently discard a resource |
| `M0486` | a type that may not hold a resource (see above) |
| `M0487` | an operation that would copy a resource: `with`, storing into a field or element, built-in methods other than `len`, `is_empty`, `is_some`, `is_none`, `is_ok`, `is_err`, `indices`, `push`, `pop`, `send`, `recv`, `close`, `insert`/`remove` on lists |
| `M0488` | a `drop` block on a plain record |

## Backends

The interpreter and the C backend implement drops; the wasm32-wasi target inherits them from the C
backend (programs that use `scope` or channels are still rejected there, `M1200`/`M1201`). The LLVM
backend rejects any program declaring a resource type with `M1300` (docs/llvm.md); use
`--backend c`. The resource programs `tests/conformance/180_*`-`189_*` are checked by the
conformance suite and by the native and wasm differential tests.

## Not done yet

- Assigning a resource into a field or list element (`p.h = r`, `xs[0] = r`); rebuild the value or
  use `pop`/`push`.
- Generic functions over resources (`fn id[T](sink x: T)` with a resource `T`).
- Drops on panic and on task cancellation.
- The standard library's handles (`TcpStream`, `TcpListener`, `UdpSocket`, foreign pointers) and the
  `System` capabilities (DESIGN.md) are not resource types yet; retrofitting them is future work.
