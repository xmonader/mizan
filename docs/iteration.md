# Iteration

`for x in v` runs over a list, a range, a map, `Bytes`, or a value whose type implements `Iter` of
`std.iter`. There is this one trait:

```mizan fragment
pub trait Iter {
  type Item

  fn next(inout self) -> Option[Self.Item]   // the next value, or `None` at the end
}
```

`next` is all an impl writes; `map`, `filter`, `take`, `fold` and the others come with it.

```mizan
import std.iter.{Iter}

record Countdown {
  left: Int
}

impl Iter for Countdown {
  type Item = Int

  fn next(inout self) -> Option[Int] {
    if self.left == 0 { return None }
    self.left -= 1
    Some(self.left + 1)
  }
}

fn main(sys: System) -> Unit {
  let c = Countdown(left: 3)
  for x in c {
    sys.out.print_line("${x}")
  }
  sys.out.print_line("${c.map(fn(x) => x * x).to_list()}")
}
```

**The loop works on its own copy.** `c` above is still at 3 after the loop, as with any value that is
passed on. A `resource record` cannot be copied: the loop takes it over, and its `drop` runs when
the loop is left. To stop and go on later, call `next` on a `var`.

**A collection has a method that returns an iterator**, by convention `iter`: `for x in tree.iter()`.
There can be more than one (`tree.keys()`, `tree.from(k)`). There is no second trait for "can be
iterated".

After `None` an iterator should go on giving `None`; the ones in the library do.

## Lazy methods

`xs.map(f)` on a list makes a list at once. The same method on an iterator makes none: each value goes
through the whole chain before the next is asked for. `xs.iter()` is the way from a list, a range
or a map to an iterator, `to_list()` the way back.

```mizan
import std.iter.{Iter}

fn main(sys: System) -> Unit {
  let found = (0..<1000000000000).iter()
    .filter(fn(x) => x % 7 == 3)
    .map(fn(x) => x * x)
    .take(3)
  sys.out.print_line("${found.to_list()}")
}
```

| Method | Gives |
| --- | --- |
| `map(f)`, `flat_map(f)` | `f` of each value; the values of the lists that `f` gives |
| `filter(keep)`, `take_while(keep)` | the values for which `keep` holds; those before the first for which it does not |
| `take(n)`, `skip(n)` | the first `n` values; the others |
| `zip(other)`, `enumerate()`, `chain(other)` | pairs; positions and values; one after the other |
| `to_list()`, `fold(start, f: f)`, `len()`, `count(f)`, `find(f)`, `any(f)`, `all(f)` | a result, by running the iterator (the last three stop as soon as they know) |

The names are those of the methods of `List`. An iterator has the type of its chain, so that
compiled programs call `f` and `next` directly: `Mapped[Countdown, Int, Int]`. Functions take any
iterator with a bound, `fn total[I: Iter[Item = Int]](it: I)`. Where one type is needed for
different iterators, `AnyIter.from(it)` is an `AnyIter[Int]`, at the price of a dynamic call for each value.

### What a chain costs

A chain written in one expression, or as what a `for` loop runs over, is compiled into the loop that one
would write by hand:

```mizan fragment
xs.iter().filter(fn(x) => x > 1).map(fn(y) => y * 2).fold(0, f: fn(a, b) => a + b)
// runs as
{
  var acc = 0
  for x in xs {
    if x > 1 {
      let y = x * 2
      acc = acc + y
    }
  }
  acc
}
```

Over 30 million integers it takes as many instructions as the loop, in the C and in the LLVM backend; with
the iterators it took 17 times as many. No list is made on the way. The values, the order of the effects
and the place that a panic names are those of the iterators. A backtrace and `mizan profile` show the loop, so
the functions in it count as part of the function around them.

This holds for `map`, `filter`, `take_while`, `flat_map`, `enumerate`, `take` and `skip`, on a list, range,
map or iterator, and for all methods that end a chain. These keep an iterator, whose `next` is called
for each value, at about ten times the price of a loop with a small body:

- a chain kept in a variable, passed to a function or returned;
- what comes before a `zip` or a `chain`, and their other side (what comes after is part of the loop);
- `enumerate`, `take` and `skip` directly on an iterator of your own, and `take` or `take_while` after
  `flat_map`;
- `take(n)` and `skip(n)` whose `n` is more than a name, a field or a number;
- a chain in a program where its values may be resources.

A function that is not written in the chain, that uses `return` or `?`, or whose values have a refinement
type is called for each value; the rest is still a loop.

The prover sees the loop too, so `@total` and `@proved` functions may use such a chain
([verify.md](verify.md)).

## Large files and streams

`file.lines()` and `file.chunks(size)` of [`std.file`](stdlib.md), and `sys.stdin.lines()` read as they
go, so the memory in use does not depend on the size of the input. Every value is a `Result`; after
an error comes the end.

```mizan
import std.file.{File}
import std.fs.{FsError}
import std.iter.{Iter}
import std.path.{Path}

fn errors(fs: FsRead, path: Path) -> Result[Int, FsError] {
  let log = File.open_read(fs, path: path)?
  var n = 0
  for line in log.lines() {
    if line?.starts_with("ERROR") { n += 1 }
  }
  Ok(n)
}

fn main(sys: System) -> Unit {
  sys.out.print_line("${errors(sys.fs.read_only(), path: Path.from("no-such-file")).is_err()}")
}
```

## Refused

A type without the trait:

```mizan fragment
for x in account { ... }   // M0305: cannot iterate over `Account`
```

A `File` in the adapters, which copy what they hold. A generic type cannot hold a resource
(`M0486`); the lines of a file borrow it instead, as above:

```mizan fragment
Mapped(it: file, f: f)   // M0486
```

An iterator that holds a capability behind a type that does not show it, as with every `dyn`:

```mizan fragment
AnyIter.from(sys.stdin.lines())   // M0724
```

## What the loop means

```mizan fragment
for x in v { body }
// is
{
  var it = v
  loop {
    match it.next() {
      Some(x) => { body }
      None => break
    }
  }
}
```

(A chain of iterators is one loop instead: see [What a chain costs](#what-a-chain-costs).) So `break`, `continue`, `return` and `?` do what they do in a `loop`. Loops over lists, ranges, maps
and `Bytes` are compiled as before and cost nothing extra. `forall` and `exists` take only those.

## Compared with other languages

- **Rust** has the same trait, and `IntoIterator` besides: `for x in v` may take `v` apart, borrow it, or
  change it in place, and the choice shows as `v`, `&v`, `&mut v`. With value semantics the first
  two are one, so one trait is enough. A list is changed in place by index.
- **Go** iterates over functions, `func(yield func(T) bool)`: easy to write for a tree, but two of them
  cannot be zipped without a coroutine. The convention of a method for each order (`All`, `Keys`)
  is Go's.
- Rust also makes a loop of a chain, by inlining, and does so for chains kept in variables too. Mizan
  rewrites the chains it sees whole.
- **Haskell** has lazy lists: every list is one. Memory use then depends on who else holds the list.
  Here laziness shows in the type.
