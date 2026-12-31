# Mizan standard library

Status of the library described in [DESIGN.md](DESIGN.md) ("Standard library scope"). Built-in methods
are typed in `mizan-check` (`check/stdm.rs`). Some are primitives, run by the interpreter in `mizan-eval`
(`stdlib.rs`) and, where marked **both**, by the C backend (`mizan-codegen-c/src/*.c`). The others are
written once, in Mizan, in `mizan-check/src/core.mz`, which every program includes and no program can
import or override: the `Int`, `String`, `List`, `Map`, `Set` and `Bytes` helpers built on those
primitives, the draws of `Rng`, `SecureRandom.int_in` and the methods of `sys.stdin`. A program that uses an
interpreter-only item is rejected by `mizan build` with `M1004`; it is never compiled differently.
Modules marked *Mizan* are written in Mizan (`mizan-check/src/std/*.mz`) and are loaded only when a
program imports them; they run on both backends whenever the built-ins they use do.

## Rules of the library

One rule for each question, so that a name tells what it does. Code in a package does well to follow them too.

- **In place or a new value.** A verb changes the receiver, which must be a `var`: `push`, `pop`, `insert`,
  `remove`, `append`, `sort`, `sort_by`, `reverse`, `dedup`, `merge`, `update`. A participle or a noun leaves it alone and
  returns a new value: `sorted`, `sorted_by`, `reversed`, `deduped`, `merged`, `shuffled`, `concat`, `union`, `take`,
  `slice`. Where both are useful, both exist. Numbers and text have no parts to change, so their verbs
  return a value: `add`, `round`, `trim`, `replace`, as do the queries `map`, `filter` and `fold`. A
  verb on a temporary value is an error (`M0205`), and so is a new value that nobody uses (`M0211`).
- **Making a value.** `T.empty()` has nothing in it. `T.from(x)` converts from the usual source and cannot
  fail. `T.from_text(x)`, `T.from_codes(x)` and so on name the source when there are several.
  `T.parse(text)` returns a `Result`, and its opposite is `to_string()` for a number and `stringify()` for a
  document. `T.new(..)` starts something that is built up or configured: a hash, a logger, a command line.
- **What can go wrong.** A wrong call panics: an index out of range (`xs[i]`, `insert`, `remove`, `slice`), a negative
  count, an overflow. Asking for what may be absent returns an `Option`: `get`, `find`, `pop`, `min`. What
  depends on input or on the world outside the program returns a `Result`. Arithmetic that panics has a
  `checked_` form with an `Option`: `pow` and `checked_pow`, `sum` and `checked_sum`.
- **Searching.** `index_of(x)` and `index_where(f)` give a position, `find` gives the thing found,
  `contains` a `Bool`.
- **Order.** Sorting, `min`, `max`, `Heap`, `Map` and `Set` use `Ord`. Another order is given by a key (`sort_by(f)`,
  `order_key`, a tuple with the key first), never by a comparison function, so it is always total.
- **Errors.** An error that is a record has a field `message`; an error that is an enum has a method
  `message()`. A capability uses one error type for all its operations.
- **Bytes and text.** What is read from outside is `Bytes`, unless the name says text or line. Turning
  bytes into text is strict (`to_text`) unless the name says `lossy`.
- **Methods, one name each.** What works on a value is a method of its type. There are no free functions
  that repeat a method and no second names.

Built-in methods and static functions take their arguments by position, and each may also be
written with its name (`"7".pad_left(3, fill: "0")`, `fs.write_bytes(path, data: bytes)`), in its own
place; functions written in Mizan follow the named-argument rule (`re.replace(text, replacement: "$1")`). Positions and lengths of strings count characters
(Unicode scalar values). Every failure that is a caller error (bad index, negative count, overflow) is a
panic with the message shown; every failure that depends on the outside world is a `Result`.

The whole suite is `tests/stdlib/*.mz` (every program there is run by `cargo test` through the conformance harness
and by the native differential test: every program that compiles natively matches the interpreter).

## Comparing values

Three traits are built in. They can be bounds (`fn top[T: Ord](xs: List[T])`, `record Heap[T: Ord]`,
`impl[T: Ord] ...`), and cannot be redeclared (`M0104`). Using an operation on a type that lacks its trait
is an error (`M0305`, or `M0701` for a missing bound) that says which part of the type is in the way.

| Trait | Gives | Which types have it |
| --- | --- | --- |
| `Eq` | `==`, `!=`, `contains`, `index_of`, `dedup`, `deduped` | every type that holds no function, `dyn`, task or capability; a type parameter needs the bound |
| `Ord` (implies `Eq`) | `<` `<=` `>` `>=`, `a.compare(b)` (-1, 0, 1), `sort`, `sorted`, the keys of `sort_by` and `sorted_by`, `min`, `max`, `binary_search`, `Map` keys, `Set` elements | numbers, `Bool`, `String`, `Bytes`, `Duration`; `List`, `Option`, `Result`, tuples, `Map`, `Set` and `distinct` types whose parts have it; records and enums that ask for it |
| `Hash` (implies `Eq`) | `x.hash() -> Int`, stable across runs and backends; equal values hash equal | the same, except `Float64` (`0.0 == -0.0`, but they are different values) |

A record or enum asks with `@derive(Ord)` or `@derive(Hash)`, which is `impl Ord for T {}` (write that for
a generic type: `impl[A: Ord] Ord for Pair[A] {}`). The order is then structural: fields from first to
last, variants in the order they are declared, `None` before any `Some`, `Err` before any `Ok`, and a
shorter list before a longer one it begins.

For another order, give a key:

```mizan fragment
impl Ord for Job {
  fn order_key(self) -> (Int, String) = (-self.priority, self.name)
}
```

Jobs are then ordered by that key everywhere: `<`, `compare`, `sort`, `min`, `Map` and `Set`, also inside
lists, tuples and other records. There is no way to write the comparison itself: ordering by a key is
always a total order, so no program can break `sort` or `Map`. The key is any `Ord` type that does not
hold the type itself, and `order_key` has no precondition; it is called for each comparison of a `Map`
lookup, so keep it cheap. Generic types cannot have one.

- `==` always compares contents. Two values with equal keys and different contents are not `==`, but they
  are one `Map` key (the first stays, with the last value) and one `Set` element.
- `<`, `<=`, `>`, `>=` and `==` on `Float64` are false when either side is NaN, in generic code too.
  `compare`, `sort`, `min`, `max` and `Map` use a total order: `-0.0` before `0.0`, NaN after every
  number and every NaN the same. Generic code that must cope with NaN should use `compare`.
- A type with `Ord` cannot also have its own method `compare`, nor one with `Hash` its own `hash` (`M0104`).
- There is no trait for text: `"${x}"` works for every type.
- `@proved` code can compare integers, floats and strings; ordering other types, and `Map` keys with an
  `order_key`, are rejected (`M0910`).

## Core (no import needed)

### String

| Function | Description | Backends |
| --- | --- | --- |
| `s.index_of(sub) -> Option[Int]` | character index of the first occurrence (`Some(0)` for `""`) | both |
| `s.replace(from, to) -> String` | replace every occurrence; an empty `from` leaves `s` unchanged | both |
| `s.slice(lo, hi) -> String` | characters `lo..<hi`; panics `slice lo..<hi is out of range for length n` | both |
| `s.chars() -> List[String]`, `s.codes() -> List[Int]` | characters, code points | both |
| `n.to_char() -> String`, `String.from_codes(xs)` | code point to text; panics on a surrogate or out-of-range value | both |
| `s.repeat(n)` | `n` copies; panics when `n < 0` or the result passes 2^30 bytes | both |
| `s.pad_left(width, fill)`, `s.pad_right(width, fill)` | pad to `width` characters with a one-character `fill` | both |
| `s.to_upper()`, `s.to_lower()` | full Unicode case mapping (`ß` to `SS`, final sigma) | both |
| `xs.join(sep)` on `List[String]` | join | both |
| `Int.parse(s) -> Result[Int, String]` | decimal integer | both |
| `Float64.parse(s) -> Result[Float64, String]` | `[+-]digits[.digits][e[+-]digits]`; no `inf`/`nan` | both |
| `Bool.parse(s) -> Result[Bool, String]` | exactly `true` or `false` | both |
| `x.format(precision) -> String` on `Float64` | fixed decimals, 0..30, correctly rounded; `NaN`, `inf`, `-inf` | both |
| `len`, `is_empty`, `split`, `words`, `lines`, `trim`, `contains`, `starts_with`, `ends_with` | as before | both |

#### Cost of the string operations

`n` is the length of the string, `k` the length of the result. A `String` is UTF-8, and positions
count code points. A long string (512 bytes or more in native and wasm builds, 1024 in the
interpreter) keeps an index of its positions: it is built by the first operation that needs it, in
one pass, and kept up to date by appending. It takes at most about 5% of the text's size; shorter strings
have none and are scanned, which takes bounded time. So the usual loops are linear, in every
backend.

| Operation | Time |
| --- | --- |
| `s.len()`, `is_empty` | constant (`len`: O(n) the first time) |
| `s.slice(lo, hi)` | O(k) for ASCII text, O(k + log n) otherwise |
| `t += x`, `t = t + x + y` on a variable nothing else holds | amortised O(length added) |
| `a + b`, interpolation | O(length of the result) |
| `==`, `<`, `starts_with`, `ends_with` | O(length compared) |
| `contains`, `index_of`, `split`, `replace` | O(n) for ordinary text; native builds search naively, O(n * m) at worst for a pattern of length `m` |
| `chars`, `codes`, `words`, `lines`, `trim`, `to_upper`, `to_lower`, `repeat` | O(n + k) |

There is no indexing and no iteration over a `String` itself: walk `s.codes()` or `s.chars()`
(`chars` allocates a string per character; `codes` is several times cheaper), or take slices.
`t = t + x` copies `t` when something else still holds its old value, and so does
`r.field = r.field + x` in native builds: write `r.field += x`.

Final sigma in the C backend treats `' . : ^ \``, a few spacing marks and U+0300..U+036F as case-ignorable;
Rust uses the full Case_Ignorable property, so exotic punctuation next to a final `Σ` could differ.

### List

| Function | Description | Backends |
| --- | --- | --- |
| `sort()`, `sort_by(f)`, `reverse()`, `dedup()`, `append(ys)` on a `var` | change the list in place; the sorts are stable, `f` gives the key to sort by, `dedup` keeps the first of equal neighbours | both |
| `sorted()`, `sorted_by(f)`, `reversed()`, `deduped()`, `concat(ys)` | the same as a new list; `xs` is not changed | both |
| `binary_search(x) -> Result[Int, Int]` | `Ok(index)` or `Err(insertion point)` on a sorted list | both |
| `zip(ys)`, `enumerate()` | pairs (shortest length), `(index, x)` pairs | both |
| `flat_map(f)`, `find(f) -> Option[T]`, `index_where(f) -> Option[Int]`, `count(f)`, `any(f)`, `all(f)` | higher-order queries | both |
| `chunks(n)`, `windows(n)` | groups; panic when `n <= 0` | both |
| `slice(lo, hi)`, `index_of(x)`, `take`, `skip` | sublists | both |
| `sum() -> T` on Int and Float64 lists | 0 when empty; panics on Int overflow | both |
| `checked_sum() -> Option[Int]` | `None` on overflow | both |
| `min()`, `max() -> Option[T]` | first smallest / largest; `None` when empty | both |
| `xs.insert(i, x)`, `xs.remove(i) -> T` on a `var` | in place; panic outside `0..=len` / `0..<len` | both |
| `to_set() -> Set[T]` | | both |
| `group_by(key) -> Map[K, List[T]]`, `partition(f) -> (List[T], List[T])` | groups under their keys; those for which `f` holds and the rest; order is kept | all |
| `min_by(key)`, `max_by(key) -> Option[T]` | the first element with the smallest / largest key | all |
| `permutations()`, `combinations(k) -> List[List[T]]` | every order; every choice of `k`, by position. They are all built at once: n! and n-choose-k lists | all |

### Bytes

`Bytes` is a sequence of bytes stored at one byte per element. It is a value, like `List` and
`String`: `var c = b; c.push(1)` leaves `b` unchanged, and copies share storage until one side writes.
A byte is an `Int` in `0..=255`. All of it runs in the interpreter, both native backends and the C
code that the wasm target builds from.

| Function | Description |
| --- | --- |
| `Bytes.empty()`, `Bytes.zeros(n)` | no bytes, `n` zero bytes; `zeros` panics when `n` is negative or cannot be allocated |
| `Bytes.from_list(xs) -> Result[Bytes, String]` | from a `List[Int]`; `Err` names the first value outside `0..=255` and its index |
| `Bytes.from_text(s)` | the UTF-8 bytes of a `String` |
| `Bytes.from_latin1(s)` | a byte for each character, its number; panics past U+00FF |
| `len()`, `is_empty()` | size |
| `b[i] -> Int`, `get(i) -> Option[Int]` | one byte; `b[i]` panics when `i` is out of range |
| `slice(lo, hi)` | a copy of bytes `lo..<hi`; panics `slice lo..<hi is out of range for length n` |
| `take(n)`, `skip(n)`, `concat(other)` | as on `List` (`n` is clamped to the length) |
| `index_of(sub) -> Option[Int]` | first occurrence (`Some(0)` for an empty `sub`), in linear time |
| `match_length(a, b, limit) -> Int` | how many bytes from position `a` on equal those from `b` on, at most `limit`; natively eight at a time |
| `starts_with(p)`, `ends_with(p)` | prefix and suffix tests |
| `to_list() -> List[Int]`, `for x in b` | the bytes as `Int`s |
| `to_text() -> Result[String, String]` | strict UTF-8; `Err("invalid UTF-8 at byte offset n")`, `n` the start of the first bad sequence |
| `to_text_lossy() -> String` | each invalid sequence becomes U+FFFD |
| `slice_text(lo, hi) -> String` | the text of bytes `lo..<hi`, U+FFFD for what is not UTF-8; without making the slice |
| `u16_le(i)`, `u16_be(i)`, `u32_le(i)`, `u32_be(i)`, `i64_le(i)`, `i64_be(i)` `-> Option[Int]` | the integer at bytes `i..` in little or big endian; `None` unless all of it lies inside `b` |

On a `var` (or a field or element of one):

| Function | Description |
| --- | --- |
| `b.push(x)`, `b.append(other)` | amortized O(1) per byte while the storage is not shared |
| `b.append_slice(other, lo, hi)` | as `b.append(other.slice(lo, hi))`, without making the slice |
| `b.append_text(s)` | adds the UTF-8 bytes of a `String`, as `b.append(Bytes.from_text(s))` |
| `b.append_back(distance, length)` | `length` more bytes, each a copy of the one `distance` before it: the copy of LZ compression, and with `distance` 1 a fill |
| `b[i] = v`, `b[i] += 1`, ... | store a byte |
| `b.set_u32_le(at, v)` | write four bytes over those at `at`, low byte first: a table of 32-bit numbers takes a quarter of the memory of a `List[Int]` |
| `b.push_u16_le(v)`, `push_u16_be`, `push_u32_le`, `push_u32_be`, `push_i64_le`, `push_i64_be` | append an integer; `u16` and `u32` values must be unsigned and fit, `i64` takes any `Int` |

A value outside its width panics (`byte 256 is out of range 0..=255`,
`value 65536 is out of range for u16 (0..=65535)`); nothing is truncated.

`==` compares contents, `<` and `sort` order lexicographically by unsigned byte value (a prefix comes
first), and `Bytes` can be a `Map` key or a `Set` element. It displays as every byte in two lowercase
hex digits, `Bytes(48 65 6c)`, or `Bytes()` when empty; long values are not shortened. `@derive(Eq,
Show, Ord, Json)` accept `Bytes` fields; in JSON a `Bytes` is an array of numbers.

Limits:

- A byte cannot be passed as an `inout` argument (`M0305`): copy it to a `var` and store it back.
- `@total` and `@proved` code cannot use `Bytes` (`M0910`).

### Map and Set

| Function | Description | Backends |
| --- | --- | --- |
| `Map.from(pairs)` | later pairs win | both |
| `m.get_or(k, default)`, `m.merged(other)` | a new map; where both have a key, `other` wins | both |
| `m.merge(other)` on a `var` | the same, in place | both |
| `m.update(k, default, f)` on a `var` | `m[k] = f(m.get_or(k, default))` | both |
| `m.first()`, `m.last() -> Option[(K, V)]` | the pair with the smallest / largest key | all |
| `m.range(from, to)` | a map of the keys `from <= k < to`, found without looking at the others | all |
| `get`, `insert`, `remove`, `contains_key`, `keys`, `values`, `entries`, `fold`, `len` | as before | both |
| `Set.empty()`, `Set.from(xs)`; type `Set[T]` (`import std.collections.{Set}` optional) | ordered set | both |
| `s.insert(x) -> Bool`, `s.remove(x) -> Bool` on a `var` | whether the set changed | both |
| `contains`, `union`, `intersection`, `difference`, `is_subset`, `len`, `is_empty`, `to_list` (sorted) | | both |

### Numbers (`std.math` needs no import)

| Function | Description | Backends |
| --- | --- | --- |
| `abs`, `min`, `max` | Int and Float64 | both |
| `b.pow(e)` / `b.checked_pow(e) -> Option[Int]` | panics `integer overflow: b.pow(e)` / `None` | both |
| `a.gcd(b)`, `n.isqrt()`, `x.clamp(lo, hi)` | non-negative gcd; floor square root; clamp (panics when `lo > hi`) | both |
| `bit_and`, `bit_or`, `bit_xor`, `bit_not()`, `shift_left(k)`, `shift_right(k)` (on Int: logical, `k` in 0..63) | bit operations; on a sized integer at its width, `k` in 0..bits-1, `shift_right` arithmetic for signed types ([integers.md](integers.md)) | both |
| `wrapping_add`, `wrapping_sub`, `wrapping_mul` | two's-complement arithmetic, for hashes and generators; on a sized integer at its width | both |
| `T.from`, `T.narrow`, `T.try_from`, `T.wrapping_from`, `T.saturating_from`, `T.parse`, `T.MIN`, `T.MAX` | integer conversions and limits for `Int` and `Int8` .. `UInt64` ([integers.md](integers.md)) | both |
| `floor`, `ceil`, `round`, `sqrt`, `pow(y)`, `clamp`, `is_nan`, `to_int` on Float64 | `pow` is within 0.52 units in the last place, has the special cases of C (`x.pow(0.0)` is 1 for every `x`) and gives the same bits on every system and backend, as do the functions below | both |
| `x.ln()`, `x.exp()`, `x.log10()`, `x.log2()`, `x.log1p()`, `x.expm1()` on Float64 | the same bits in every backend (written in Mizan from `+ - * /`, error below 1 ulp); NaN below zero | both |
| `x.sin()`, `cos`, `tan`, `asin`, `acos`, `atan`, `sinh`, `cosh`, `tanh`, `cbrt`; `y.atan2(x)`, `x.hypot(y)`; `Float64.pi`, `Float64.e` | angles in radians; written in Mizan, so the same bits in every backend, wasm included. Outside the domain: NaN. Largest errors seen (against mpmath, about 200 000 random and special arguments): `sin`, `cos`, `tan`, `atan`, `cbrt` 0.75, `asin`, `acos` 0.86, `hypot` 0.5, `atan2` 1.5, `sinh`, `cosh` 1.6, `tanh` 2.1 units in the last place | both |
| `d.to_millis()`, `d.add(e)`, `d.sub(e)` on Duration; `n.seconds`, `n.millis`, `n.minutes` | checked | both |

## Capabilities

A capability is a value from `sys` (or a fake); functions that do not receive one cannot do the effect,
and contracts cannot use one (`M0501`).

| Capability | Functions | Backends |
| --- | --- | --- |
| `Out` (`sys.out`, `sys.err`) | `print_line(s)`, `print(s)`, `write_bytes(data)`, `flush() -> Result[Unit, IoError]`, `is_terminal()`, `width()`, `height() -> Option[Int]`, `set_screen(enter, leave)`, `resumes()`, `suspend()`; see [Output](#output) | all (the last three not on wasm; on Windows they do nothing) |
| `In` (`sys.stdin`) | `read_line() -> Result[Option[String], IoError]`, `read_text() -> Result[String, IoError]`, `read_bytes() -> Result[Bytes, IoError]`, `read_some()`, `set_raw(raw) -> Bool`, `ready(within) -> Bool`; see [Input](#input) | interpreter, C and LLVM backends on Unix, interpreter and C on Windows, where `set_raw` is `false` (`os.c`); not wasm (`M1004`) |
| `Clock` (`sys.clock`, `Clock.fake(unix_ms)`) | `now() -> Instant`, `ticks() -> Duration` (monotonic), `sleep(d)` (other tasks run meanwhile), `yield_now()` ([parallel.md](parallel.md#sleeping-and-yielding)), `advance(d)` (fake clocks only; `sleep` on a fake clock advances it) | interpreter, C and LLVM backends on Unix (`os.c`); not wasm (`M1004`) |
| `Rng` (`sys.rng` seeded from the time, `Rng.seeded(n)` deterministic PCG32; fast and predictable, **not for secrets**: use `SecureRandom`) | `int_in(lo, hi)` (inclusive, unbiased), `float()` in `[0, 1)`, `next_u32()`, `shuffled(xs)`, `choice(xs) -> Option[T]`; copies share one stream | interpreter, C and LLVM backends on Unix (`os.c`); not wasm (`M1004`) |
| `SecureRandom` (`sys.random`; `SecureRandom.fake(seed)` is predictable, for tests) | `bytes(n) -> Bytes`, `int_in(lo, hi)` (inclusive, unbiased), `token_hex(n)` (`n` random bytes as `2n` hex digits); see below | interpreter; C and LLVM backends on Unix (`os.c`); not wasm (`M1004`) |
| `Fs` / `FsRead` (`sys.fs`, `Fs.fake()` in memory) | `read_text`, `read_bytes -> Bytes`, `exists`, `list_dir` (sorted), `metadata -> FileInfo`, `modified -> Instant`, `permissions -> Int`, `real_path -> String`, `under(path)`; on `Fs` also `write_text`, `append_text`, `write_bytes(path, data: Bytes)`, `append_bytes`, `create_dir`, `create_dir_all`, `remove_file`, `remove_dir`, `remove_dir_all`, `rename`, `set_permissions`, `sync_dir`, `read_only()`, and `crash()` on a fake; open files with [`std.file`](#stdfile-open-files-all-backends-but-wasm); errors are `FsError` | interpreter, C and LLVM backends on Unix and Windows (`os.c`); wasm has only `read_text` on `sys.fs.read_only()` (`M1004` for the rest) |
| `Env` (`sys.env`, `Env.fake(pairs)`) | `get(name) -> Option[String]`, `vars()` (sorted) | interpreter, C and LLVM backends on Unix (`os.c`); not wasm (`M1004`) |
| `Net` (`sys.net`) | `only(host)`, `only_port(p)`, `connect`, `listen`, `udp`, `tls_connect`, `tls_connect_with`, `tls_listen`; sockets and `std.http` are described in [net.md](net.md), TLS and HTTPS in [tls.md](tls.md) | interpreter, C and LLVM backends on Unix (`net.c`, `tls.c`); not wasm (`M1205`) |
| `Signals` (`sys.signals`, `Signals.fake()`) | `watch()`, `requested() -> Bool`, `wait(timeout) -> Bool`, `raise()` (fakes only); see [Signals](#signals) | interpreter, C and LLVM backends on Unix; not wasm (`M1004`) |
| `Process` (`sys.process`) | `run(cmd, args) -> Result[ProcessOutput, IoError]` (status, stdout, stderr), `exit(code)` | interpreter, C and LLVM backends on Unix (`os.c`); not wasm (`M1004`) |

`read_bytes`, `write_bytes` and `append_bytes` keep every byte as it is, zero bytes and invalid UTF-8
included (`read_text` refuses invalid UTF-8 with `FsOther`).
`write_bytes` replaces the file and `append_bytes` creates it when missing, like the text forms. A
native `read_bytes` reads straight into the value, so it holds a large file once.

### Output

`sys.out` (standard output) and `sys.err` (standard error) are each an `Out`, so what takes one, such as
`Logger.new`, takes either. `write_bytes(data)` writes `Bytes` as they are, and `is_terminal()` says
whether the output is a terminal (to choose colours or progress lines).

Nothing written to `sys.err` waits in a buffer. Each write to it comes after all that the program has
printed to `sys.out` before, so both into one file or pipe keep their order, also before a panic. A
failed write to it is returned by `sys.err.flush()` and is otherwise ignored.

On `sys.out`, `print_line(s)` and `print(s)` return `Unit`: printing is buffered, so a print
cannot know whether its text will reach the file or terminal. A failed write is not lost:

- `sys.out.flush() -> Result[Unit, IoError]` writes what is buffered and returns the first failure since
  the last `flush`, of this or an earlier write.
- A program that never got such an `Err` from `flush` and would exit with 0 prints `error: cannot write
  to standard output: ...` and exits with 1 instead (also through `sys.process.exit(0)`).
- When nobody reads the output any more (`mizan run x.mz | head -1`), the program stops, with SIGPIPE as
  a native program and with exit code 141 under `mizan run`.

For a program that takes over the terminal (`pkg/tui` does), `set_screen(enter, leave)` writes
`enter` (the alternate screen, a hidden cursor) and sees to it that `leave` is written however the
program ends: at its end, at a panic (before the message, so that it stays readable), at the signals
above, and while it is stopped by Ctrl-Z or SIGTSTP. When it goes on, raw mode and `enter` come back
and `resumes()` is one higher: draw everything again. `suspend()` stops the program as Ctrl-Z does,
which in raw mode arrives as a byte. `set_screen("", "")` leaves the screen. Each string has at most
256 bytes. Only SIGKILL and SIGSTOP, which no program can catch, leave the terminal as it was.

All backends agree (`crates/mizan-cli/tests/output.rs`, on Linux); wasm runs the same C code but is not
tested for failing writes.

### Input

`sys.stdin` is an `In`, the program's standard input.

- `read_line()` gives the next line without its end, and `Ok(None)` at the end of the input. A line
  ends with `\n` or `\r\n`, as on a `TcpStream`; a `\r` anywhere else belongs to the line, also at the
  end of an input with no final newline. An input that ends in a newline has no extra empty line.
- `lines()`, with `import std.iter.{Iter}`, is an [iterator](iteration.md) over the lines: `for line in sys.stdin.lines()`.
- `read_bytes()` gives everything that is left, and `read_text()` the same as text. At the end of the
  input both give nothing.
- Text must be UTF-8: otherwise the result is `Err`, and what was read for that call is gone (for
  `read_line` the one line, so the next call gives the line after it). Use `read_bytes` for other data.
- The three share one buffer for the whole program, so they can be mixed and no byte is lost. Two
  tasks that read lines each get whole lines.
- A read that has to wait first writes what `sys.out` has buffered, so a prompt is seen, and other
  tasks run meanwhile.
- `read_some()` gives what has arrived, waiting for at least one byte: for programs that answer as
  the input comes.
- `set_raw(true)` puts a terminal into raw mode (nothing is echoed or edited, and Ctrl-C arrives as
  a byte), and is `false` when the input is not a terminal. The mode is turned off when the program
  ends, by a panic too, and by SIGHUP, SIGINT, SIGQUIT or SIGTERM unless the program watches them
  ([Signals](#signals)). While the program is stopped it is off too. `pkg/readline` edits lines with it.
- `ready(within)` is whether `read_some()` would not wait, giving input up to `within` to arrive: for a
  program that also has other things to do, such as noticing that the terminal changed its size.

In the REPL a program's standard input is empty.

### File systems

`fs.under(path)` returns a capability of the same kind rooted at `path`. Every path given to it is
relative to that root; absolute paths and `..` components are refused with `FsEscapes(path)`, and on the
real file system the deepest existing ancestor of the target, symlinks resolved, must lie inside the root
(a symlink pointing out is refused too). `under` can be applied again to narrow further. An in-memory
file system has no links, and a leading `/` in a path given to it means its root. A real root that does
not exist yet and is named by a relative path with `..` in it refuses everything, also once created.
On Windows a confined path is written with `/` too, and a part of it that Windows would not read as
the name of one entry is refused with `FsEscapes`: one with `\` or `:` (drives, shares, alternate data
streams), one that ends in a dot or a space, and the device names (`NUL`, `CON`, `COM1`, ..., also
with an extension). Junctions count as symbolic links.
The check is made when the operation starts: it does not defend against another process replacing a
directory with a link in between.

A narrowed capability is the one to use with names from strangers, so it reads, writes and appends
regular files only: a named pipe, a socket or a device under the root gives
`FsOther(path, "not a regular file")` instead of making the program wait. The unnarrowed `sys.fs` takes
what the system gives, so that `/dev/stdin` and named pipes can be read through it; `std.file` handles
take regular files only, narrowed or not.

Copies of a capability share its state (a generator's stream, a fake clock's time, a fake file
system), also between tasks. `Process.run` uses no shell, gives the child an empty standard input,
waits for both outputs to close, replaces invalid UTF-8 with U+FFFD, and reports a child ended by a
signal as status `-1`.

#### Directories, permissions, times

- `create_dir(path)` makes one directory and fails with `FsExists` when the name is taken;
  `create_dir_all` makes the missing parents too and accepts an existing directory.
- `remove_dir(path)` removes an empty directory. `remove_dir_all(path)` removes a directory with all it
  holds. It never follows a symbolic link: a link inside, or given as `path`, is removed itself and
  what it names stays. Neither removes the root of a narrowed or fake file system.
- `real_path(path)` is the absolute path without symbolic links, for a library that opens the file
  itself (a database, say). The file need not exist. Under `under` it is inside the root or the call
  fails with `FsEscapes`. `Fs.fake()` has no real path.
- `permissions(path)` is the Unix mode (`0o644`), and `set_permissions(path, mode)` changes it; a mode
  outside `0..=0o7777` panics. `Fs.fake()` keeps modes but does not enforce them. On Windows a mode says no more than whether the file is read-only.
- `modified(path)` is when the contents last changed. In `Fs.fake()` it counts writes instead of
  telling the time (the first write is at 1 ms after 1970), and a directory is at 0.

`std.file` has `File.copy(fs, from: a, to: b)`, which keeps the permissions and refuses to copy a file
onto itself, and two resources that are removed when their owner goes away:
`TempFile.new(fs, dir: d, random: sys.random)` and `TempDir.new(..)`, each with `path()`. The new name is
random and made with an exclusive create, and only its owner may open it. Where `d` is, the caller says.

### Signals

A `Signals` says whether the program was asked to stop: with Ctrl-C (SIGINT) or SIGTERM.

- `watch()` catches them from now on: the first of each kind no longer ends the program, a second one
  does. Until a program calls `watch`, `requested` or `wait`, nothing is changed.
- `requested()` is true once a request arrived, and stays true.
- `wait(timeout)` waits for one while other tasks run, at most `timeout`, and returns `requested()`.
  It looks every 10 ms.

`HttpServer.with_signals(sys.signals, limit:)` shuts a server down on them ([net.md](net.md)). Other
programs look in their loop, or wait in a task and send on a channel. `Signals.fake()` receives nothing
from the system: `raise()` makes the request.

### `SecureRandom` and `Rng`

Use `SecureRandom` for anything an attacker must not guess: keys, tokens, session identifiers,
salts, nonces. `Rng` is a different thing and stays one: a fast generator whose whole future
follows from a small seed (`sys.rng` takes it from the time and the process id), good for
simulations, sampling and tests.

`sys.random` reads the operating system on every call: in native programs `getrandom` (Linux) or
`getentropy` (macOS, BSD); in the interpreter `/dev/urandom` (`BCryptGenRandom` on Windows, where
native builds do not have the capability yet). There is no weaker source to fall back on: if the
system gives no bytes, the program panics. A negative length, a length that cannot be allocated,
and `int_in` with `lo > hi` panic too.

`SecureRandom.fake(seed)` has the same type, so code under test takes it unchanged. **It is
predictable and must never protect anything**: its bytes are the high bytes of PCG32 (stream 55)
seeded with `seed`, the same in the interpreter and in native builds however they are asked for.
`println` shows which one a value is (`<SecureRandom>`, `<FakeSecureRandom(0)>`). Drawing is an
effect, so contracts cannot use either (`M0501`). Packages declare it as the capability kind
`SecureRandom`, apart from `Rng`.

## Modules written in Mizan

| Module | Items | Backends |
| --- | --- | --- |
| `std.fs` | `FsError` (`FsNotFound`, `FsDenied`, `FsExists`, `FsEscapes`, `FsOther(path, message)`) with `message()`, `FileInfo { size, is_dir, is_link }` (`is_link`: the path itself is a symbolic link; the other two describe what it names) | both |
| `std.iter` | `Iter`, the trait behind `for` loops over your own types, with lazy `map`, `filter`, `take`, `zip`, `enumerate`, `chain`, ...; `iter()` on lists, ranges and maps, `lines()` on `In`; `AnyIter` ([iteration.md](iteration.md)) | both (`In` not on wasm) |
| `std.file` | `File`, an open file; [see below](#stdfile-open-files-all-backends-but-wasm) | interpreter, C and LLVM on Unix; not wasm (`M1004`) |
| `std.process` | `Command`, `Child`, `Output`, `ExitStatus`, `ProcessError`, `FakeProgram`, `ProcessOutput` | running programs: pipelines, limits, time limits, fakes ([process.md](process.md)) |
| `std.time` | `Instant { unix_millis }` with `add`, `sub`, `since`, `to_datetime`, `format_iso`; `DateTime` (UTC civil time) with `from_unix_millis`, `from_unix_seconds`, `to_unix_millis`, `to_unix_seconds`, `to_instant`, `date`, `format_iso` (`2026-12-20T18:40:00Z`, `.mmm` when non-zero), `parse_iso` (date, or date-time with `Z` or `+hh:mm`, fractions to milliseconds); `Date` with `from_days`, `days_since_epoch`, `add_days`, `weekday` (1 = Monday), `is_leap_year`, `days_in_month`, `format_iso`, `parse_iso` | both |
| `std.json` | `Json` = `JsonNull`, `JsonBool(b)`, `JsonInt(n)`, `JsonNum(n: Float64)`, `JsonStr(s)`, `JsonArr(items)`, `JsonObj(fields: List[(String, Json)])` (ordered); `Json.parse(text) -> Result[Json, JsonError { message, offset }]` (RFC 8259: escapes, surrogate pairs, no leading zeros, depth limit 500; integers that overflow become `JsonNum`); `stringify()`, `pretty()` (2-space indent); `get(key)`, `at(i)`, `as_string`, `as_int`, `as_float`, `as_bool`, `as_list`, `is_null`; the trait `JsonData` (`to_json()`, `from_json(text)`) for typed values, see [`@derive(Json)`](macros.md#built-in-macros); `field(key)` and `field_or(key, default:)` read one field as a type | both |
| `std.toml` | `Toml` = `TomlStr(s)`, `TomlInt(n)`, `TomlFloat(x)`, `TomlBool(b)`, `TomlOffsetDateTime(date, time, offset_minutes)`, `TomlLocalDateTime(date, time)`, `TomlLocalDate(date)`, `TomlLocalTime(time)`, `TomlArr(items)`, `TomlTable(fields: List[(String, Toml)])` (ordered); `Toml.parse(text) -> Result[Toml, TomlError { message, line, column }]`, `stringify()`, `get(key)`, `at(i)`, `lookup(path)`, `as_string`, `as_int`, `as_float`, `as_bool`, `as_list`, `as_table`, `as_date`, `as_time`, `offset_minutes`; see below | both |
| `std.cli` | declarative argument parsing: `CliSpec`, `CliMatches`, `CliError`; see below | both |
| `std.regex` | `Regex.compile(pattern) -> Result[Regex, RegexError { message, offset }]`; `is_match`, `find -> Option[Match { start, end, text }]`, `find_all`, `captures -> Option[List[Option[String]]]` (group 0 first), `replace(text, replacement:)` with `$0`..`$9` and `$$`, `split`. Syntax: literals, `.`, `[a-z]`, `[^...]`, `\d \w \s \D \W \S`, `^`, `$`, `\b` and `\B` (a word is of the characters of `\w`, so letters outside ASCII are not of one), `\p{L}`, `\pL` and `\P{L}` (a general category such as `L`, `Lu`, `Nd`, or a script such as `Greek`; Unicode 17, also inside `[...]` for `\p`), groups `(...)`, `(?:...)`, `|`, `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}` (up to 1000), lazy `?` suffix. No backtracking: time is linear in the text (`(a?){30}a{30}` on 30 `a`s is instant). `compile` makes a DFA of the pattern, with a table of up to 64 states made at once and more states made during a search; a text the DFA would need too many states for is searched by a Pike VM, O(pattern x text), which also finds the groups inside a match. What every match starts with or holds is looked for first. Matches and groups are those of Go and RE2, except that `find_all`, `replace` and `split` also see an empty match right after another match, as Python does | both |
| `std.log` | `LogLevel` (`LogDebug`, `LogInfo`, `LogWarn`, `LogError`); `Logger.new(out, level:)`, `with_clock(clock)` (adds ISO timestamps), `debug`, `info`, `warn`, `error`, `log(level, message:)`, `is_enabled(level)` | interpreter, C and LLVM; not wasm (`M1004`, through `Clock`) |
| `std.csv` | `Csv.parse(text) -> Result[List[List[String]], CsvError]`, `Csv.parse_with(text, opts:)`, `Csv.parse_maps(text)` and `parse_maps_with(text, opts:)` (first row = names, `List[Map[String, String]]`; duplicate names and width mismatches are errors), `Csv.stringify(rows)` and `stringify_with(rows, opts:)`; `CsvOptions { delimiter, same_width }` (delimiter one character other than `"`, LF, CR; panics otherwise); `CsvError { message, line, column }` (1-based line and column of the character that caused it). RFC 4180: quoted fields, `""`, CRLF or LF, a missing final newline, a leading BOM. Empty text has no rows; a blank line is a row of one empty field. Writing quotes a field only when it holds the delimiter, a quote or a line break, or when it is the only field and empty; rows end with CRLF; a row with no fields cannot be written (panics). Linear in the text | both |
| `std.path` | methods on `Path` (`import std.path.{Path}` loads them): `join(other)`, `parent() -> Option[Path]`, `file_name()`, `stem()`, `extension()` (`Option[String]`), `with_extension(ext)`, `components() -> List[String]`, `is_absolute()`, `normalize()`, `relative_to(base) -> Option[Path]`; lexical POSIX, see the table below | both |
| `std.compress` | `Deflate`, `Zlib`, `Gzip`, `Zstd`: `compress`, `compress_with`, `decompress(data, max_size:)` over `Bytes`; `Gzip.header`; see below | interpreter, C, LLVM |
| `std.encoding` | `Hex`, `Base32`, `Base64`, `Base64Url`, `Percent`, `EncodingError { message, offset }`; see below | both |
| `std.bigint` | `BigInt`, integers of any size; see [below](#stdbigint-and-stddecimal-mizan-both-backends) | both |
| `std.decimal` | `Decimal` (exact decimals) and `Rounding`; in the same section as `std.bigint` | both |
| `std.heap` | `Heap[T: Ord]`, a binary heap (priority queue); see [below](#stdheap-and-stddeque-mizan-both-backends) | both |
| `std.deque` | `Deque[T]`, a double-ended queue on a ring buffer; in the same section as `std.heap` | both |
| `std.crypto` | hashes, MACs, HKDF and signature checks ([below](#stdcrypto-mizan-over-built-in-compression-functions-both-backends)); `SealKey`, `X25519Key`, `PrivateKey`, `InsecureMd5` ([crypto.md](crypto.md)) | both |
| `std.secret` | `Secret[T]`, a value kept out of logs | all |
| `std.password` | `Password`: Argon2id (RFC 9106) hashing and checking, as PHC strings; needs `SecureRandom` | all |
| `std.text` | `Text`: display width and positions by characters | both |
| `std.url` | `Url`: URLs and relative references (RFC 3986), strict parsing | all |
| `std.uuid` | `Uuid` (RFC 9562) | all |
| `std.semver` | `Semver`, `SemverReq`: versions and version requirements | all |
| `std.stats` | `Stats`: exact sums, mean, median, variance, standard deviation, quantiles | all |
| `std.ini` | `Ini.parse(text) -> Result[Map[String, Map[String, String]], IniError]`, `Ini.stringify(file) -> Result[String, IniError]`: `[section]`, `key = value` or `key: value`, `;` and `#` comment lines; values as written; keys before the first section are in `""`; a repeated section or key is an error | all |
| `std.watch` | `Watcher.new(fs, path:, recursive:)`, then `changes()` or `wait(limit)`: `Created`, `Modified`, `Removed` | native and interpreter |
| `std.binary` | `@derive(Binary)` or `impl BinaryData`; `x.to_binary() -> Bytes`, `T.from_binary(data) -> Result[T, BinaryError]`; `BinaryWriter` and `BinaryReader` for other layouts | all |
| `std.unicode` | `Unicode`: `nfc`, `nfd`, `nfkc`, `nfkd`, grapheme clusters, case folding | all |
| `std.glob` | `Glob`: shell-style patterns; walking needs a file system | all |
| `std.random` | `Random`: more draws from an `Rng`; not for secrets | all |
| `std.template` | `Template`: text templates over `std.json` values | both |
| `std.timezone` | `Timezone`, `TimeFormat`: time zones from TZif files | both |
| `std.crypto` | `Sha256`, `Sha512`, `Sha1`, `Hmac`, `Hkdf`, `Crc32`, `Crypto.constant_time_eq`, `PublicKey`, `SealKey`, `X25519Key`, `PrivateKey`, `InsecureMd5`; see below and [crypto.md](crypto.md). Not independently audited | both |
| `std.secret` | `Secret[T]`, a value that displays as `***`; see below | all |
| `std.password` | `Password.hash`, `verify`, `needs_rehash`; `Argon2`, `PasswordError`; see below. Not independently audited | interpreter, C, LLVM; not wasm (`M1004`, through `SecureRandom`) |
| `std.tls` | `TlsError` (`TlsNet`, `TlsCertificate(kind, detail)`, `TlsAlert`, `TlsProtocol`, `TlsConfig`, `TlsClientFailed`) with `code`, `message`; `TlsClientConfig` (`system()`, `trusting(ca_pem)`, `with_server_name`, `with_alpn`), `TlsServerConfig` (`new(cert_chain_pem, key_pem:)`, `with_alpn`); the streams are described in [tls.md](tls.md) | types on every backend; streams in the interpreter and native builds |
| `std.multipart` | `MultipartReader` (streamed: `new(content_type, limits:)`, `feed`, `close`, `next`), `multipart_parse(content_type, body:, limits:)`, `MultipartForm` (`field`, `file`, `body`, `content_type`), `MultipartLimits`, `MultipartError`; see [net.md](net.md#multipart-forms) | interpreter, C, LLVM |
| `std.heap` | `Heap[T: Ord]`: a binary heap of any `Ord` type, smallest or largest first; see below | both |
| `std.deque` | `Deque[T]`: a double-ended queue on a ring buffer; see below | both |

Other import tables: `std.time.{Clock, Duration}`, `std.rand.{Rng, SecureRandom}`, `std.env.{Env}`,
`std.process.{Process, Signals}`, `std.collections.{Set, Map, List}`, `std.math`, `std.test.{Fs, Clock, Rng, SecureRandom, Env}`.

## Test fakes (`std.test`)

`Fs.fake()` (an in-memory file system with directories), `Clock.fake(unix_ms)` (moves only by `advance`
or `sleep`), `Rng.seeded(n)`, `SecureRandom.fake(seed)` (predictable: tests only) and `Env.fake(pairs)` have the same types as the real capabilities, so code
under test takes them unchanged, in `test` blocks or in `main`.

## Speed against Python and Go

Milliseconds for the same work on the same input, on one shared 12-core x86-64 Linux machine (each
program repeats the work and was run several times; the best figure): `mizan build --release` (C
backend), CPython 3.12, Go 1.26. Smaller is faster. Other work ran on the machine, so read the
figures for their ratios, and not closer than about a third.

| Work | Mizan | Python | Go |
|---|--:|--:|--:|
| `Json.parse`, 3.8 MB, 30,000 records | 82 | 52 | 58 |
| `stringify` of that value | 38 | 46 | 61 |
| `Csv.parse`, 3 MB, 60,000 rows | 80 | 57 | 13 |
| `Csv.stringify` of those rows | 34 | 60 | 14 |
| `find_all` of `(GET\|POST) (/[a-z0-9/]+) (500\|404) (\d+)ms` in 4.5 MB | 63 | 50 | 449 |
| `is_match` of `[a-z0-9]+@[a-z]+\.com` on each of its 60,000 lines | 93 | 157 | 100 |
| `Sha256.hash`, 16 MiB | 54 | 35 | 37 |
| `Base64.encode`, 16 MiB | 48 | 27 | 22 |
| `Base64.decode` of the result | 55 | 50 | 15 |
| 1,000,000 times `s += "item ${i};"` | 111 | 234 | 63 |

`Regex.compile` takes 0.1 to 1 ms, more than in the other two.

Where Mizan is behind:

- **SHA-256, Base64 encoding and reading CSV** take up to twice as long as Python, and reading CSV
  and decoding Base64 four to six times as long as Go. SHA-256 is plain C against hand-written
  assembly; CSV and Base64 are Mizan code, whose numbers are 16 bytes each and checked for
  overflow.
- **Reading JSON** takes half as long again as in Python: a `Json` value is made of small
  allocations, one by one.

## Not yet

Compression of streamed bodies in `std.http` ([net.md](net.md)), TLS 1.2,
the
`Spawn` capability,
backreferences (never: they need backtracking). Of the Mizan-written modules, parts of `std.bigint`,
`std.time` and `std.decimal` are proved (see "What is proved" below); the others are not.

## std.file: open files (all backends but wasm)

`import std.file.{File}`. A `File` is a [resource](resources.md): it has one owner and is closed,
and its lock released, when that owner drops it (or by `close()`).

| Open | Gives |
| --- | --- |
| `File.open(fs, path: p)` | an existing file, to read and write |
| `File.open_or_create(fs, path: p)` | the same, made empty when there is none |
| `File.create_new(fs, path: p)` | a new file; `FsExists` when there is one |
| `File.open_read(fs_read, path: p)` | an existing file, to read only (writing it is `FsDenied`) |

The paths follow the capability as other operations do, so a narrowed `Fs` cannot open a file
outside its root, by `..` or through a link. Only regular files open.

| Method | Does |
| --- | --- |
| `read_at(offset, count: n) -> Result[Bytes, FsError]` | up to `n` bytes; fewer only where the file ends |
| `lines()`, `chunks(size)` | the contents from the start as an [iterator](iteration.md): one piece in memory at a time |
| `write_at(offset, data: bytes)` | writes all of it (short writes are retried); a gap past the end reads as zeros |
| `len()`, `set_len(n)` | the length; cut or extend with zeros |
| `sync()` | contents and metadata to the disk (`fsync`; `F_FULLFSYNC` on macOS) |
| `sync_data()` | the contents and what reading them needs (`fdatasync` on Linux) |
| `try_lock()`, `try_lock_shared()` | `Ok(false)` when another open file holds the lock |
| `lock(timeout)`, `lock_shared(timeout)` | wait up to `timeout` while other tasks run; `Ok(false)` when it passed |
| `unlock()` | releases the lock |

Negative offsets and lengths are `FsOther` errors. `sync` does not make a new name durable: after
creating or renaming a file, also call `fs.sync_dir(dir)`.
On Windows, where NTFS journals what a directory holds, `sync_dir` only checks that the path is one.

Locks are `flock` locks: advisory (they stop only those who ask), on the whole file, held by the
open file, so two `File`s of one path conflict even in one program. A lock is not converted:
`unlock` before locking the other way. A read-only file takes shared locks only. Waiting looks
again every 1 to 20 ms, so it has no queue and no fairness.
On Windows a lock is enforced: others cannot read or write what another open file has locked
exclusively.

### Testing crashes

`Fs.fake()` has all of the above in memory. `fs.crash()` then does what a power failure may do:
contents not `sync`ed are lost, names created, renamed or removed since the last `sync_dir` of
their folder are undone, locks are released and every open `File` is closed (its methods return
errors). It loses everything that was not synced, the worst case; a real disk may keep part.

## std.path: edge cases

Results of the methods on `Path` (`Path.from(s)`) for the inputs that matter most, as the program prints
them (`Some("")` is `Option` holding the empty string). `tests/stdlib/170_path_table.mz` checks every row.

| Input | `components()` | `is_absolute()` | `parent()` | `file_name()` | `stem()` | `extension()` | `normalize()` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `""` | `[]` | false | None | None | None | None | `.` |
| `"/"` | `["/"]` | true | None | None | None | None | `/` |
| `"a/"` | `["a"]` | false | `Some("")` | `Some("a")` | `Some("a")` | None | `a` |
| `"//a"` | `["/", "a"]` | true | `Some("/")` | `Some("a")` | `Some("a")` | None | `/a` |
| `".bashrc"` | `[".bashrc"]` | false | `Some("")` | `Some(".bashrc")` | `Some(".bashrc")` | None | `.bashrc` |
| `"a.tar.gz"` | `["a.tar.gz"]` | false | `Some("")` | `Some("a.tar.gz")` | `Some("a.tar")` | `Some("gz")` | `a.tar.gz` |
| `".."` | `[".."]` | false | `Some("")` | None | None | None | `..` |

Rules behind the table (`tests/stdlib/171_path_methods.mz`, `172_path_normalize.mz`):

- Paths are text: `/` separates, repeated slashes separate nothing, a leading `//` is the root, and `.`
  segments are dropped from `components()`. `..` is not resolved by `components()`; `normalize()` resolves it
  (lexically, so `a/..` is `.`, and `..` above the root is dropped; a relative path keeps the `..` it cannot resolve).
- `join(other)`: an absolute `other` replaces the path; joining onto `""` gives `other`; otherwise one `/`
  between (`"a".join("")` is `a/`).
- `file_name()` is `None` for the root, the empty path, `..` and `.`. A leading dot does not start an
  extension, and `a.` has the extension `""`.
- `with_extension(ext)` puts `.ext` on the stem (no dot for `""`); a path with no file name is unchanged;
  `ext` must not contain `/` (precondition failure).
- `parent()` is `None` for the root and the empty path; `relative_to(base)` compares normalized components
  (`.` when they are equal, `None` when `base` is not a prefix or one path is absolute and the other not).

## std.bigint and std.decimal (*Mizan*, both backends)

`import std.bigint.{BigInt}` gives arbitrary-precision integers: a sign and little-endian base-10^9
limbs, always normalized (no zero limb on top; zero has no limbs and is never negative). Every limb
product is below 10^18 and column sums keep their high and low halves apart, so no step can overflow
`Int`.

| Function | Description |
| --- | --- |
| `BigInt.from(x)`, `BigInt.parse(s) -> Result[BigInt, String]` | from an `Int` (including its minimum); `[+-]digits`, leading zeros allowed |
| `to_string()`, `to_int() -> Option[Int]` | decimal text; `None` outside `Int`'s range |
| `add`, `sub`, `mul`, `neg`, `abs` | exact; `mul` is schoolbook |
| `divmod(d) -> Result[(BigInt, BigInt), String]` | truncated like `Int` (`-7 divmod 2` is `(-3, -1)`); `Err("division by zero")` |
| `divmod_nonzero(d) -> (BigInt, BigInt)` | the same with `requires` a nonzero divisor |
| `pow(e)` | `requires e >= 0`; square and multiply |
| `compare(o) -> Int` (-1/0/1), `is_zero()` | `Ord` gives the same order: `<`, `sort`, `Map` keys |

`import std.decimal.{Decimal, Rounding}` gives exact decimals: a `BigInt` unscaled value and a
`scale` in `0..=38` (value = unscaled / 10^scale). `Rounding` is `HalfEven`, `HalfUp`, `Down`
(toward zero) or `Up` (away from zero).

| Function | Description |
| --- | --- |
| `Decimal.parse("12.340") -> Result[Decimal, String]`, `Decimal.from(x)` | `[+-][digits][.digits][(e|E)[+-]digits]`, at least one digit, e.g. `.5`, `1.2e5`, `1.25E-3`; more than 38 digits after the point, or an exponent above 1000, is an error |
| `to_string()` | keeps the scale (`"12.340"`) |
| `add`, `sub`, `neg` | exact, at the larger scale |
| `mul(o) -> Result[Decimal, String]` | exact; the scales add, and a sum above 38 is an error |
| `div(o, scale:, mode:) -> Result[Decimal, String]` | rounded to `scale` (`requires 0..=38`); `Err` on division by zero |
| `round(scale, mode:)` | to any scale `0..=38`; growing the scale is exact |
| `compare(o)`, `is_zero()` | by value: `1.5` and `1.50` compare as 0, although `==`, which compares the contents, tells them apart |

## What is proved

`mizan prove crates/mizan-check/src/std/<module>.mz` checks a module by itself. With Z3 5.5.0 at the
default `--rlimit`:

| Module | Obligations printed |
| --- | --- |
| `bigint.mz` | 375 obligations, 375 proved |
| `time.mz` | 197 obligations, 197 proved |
| `decimal.mz` | 437 obligations, 437 proved (375 of them are std.bigint's, which it imports) |

`tests/verify/std_03`, `std_05` and `std_06` import the modules, so the `verify` tests fail if an
obligation stops proving. The annotations are per function: anything not listed here is not verified.
Run-time checks stay on. The contracts mention ghost functions, so **they are not checked at run
time**: a proof holds for callers that meet the `requires`, which only other verified code is made to
do. For other callers the ordinary overflow and bounds checks still apply.

Two consequences for programs that import these modules:

- `mizan prove` on the program proves the imported modules too and counts their obligations (about
  15 s the first time on 12 cores for all three, cached afterwards).
- Verified code that calls a method with a `requires` must prove it, for example by requiring
  `bigint_wf(x)` (`import std.bigint.{BigInt, bigint_wf}`) or `decimal_wf(d)`. Verified code cannot
  call a method that has no `self` (`BigInt.from`, `Date.from_days`, ...): the verifier rejects the
  call (M0910).

### std.bigint

`bigint_wf(x)` means: every limb is in `0..<10^9`, the top limb is not zero, and zero is not
negative. `bigint_small(x)` means at most 10^9 limbs.

| Function | Level | Proved besides freedom from run-time errors and termination |
| --- | --- | --- |
| `BigInt.from` | `@proved` | the result is well formed, has at most 3 limbs and **its value is `x`** |
| `to_int` (requires `bigint_wf`) | `@proved` | `Some(v)` exactly when the value fits in an `Int`, and then `v` is the value |
| `add`, `sub` (require `bigint_wf` of both) | `@proved` | the result is well formed, with at most one limb more than the longer operand |
| `mul` (requires `bigint_wf` and `bigint_small` of both) | `@proved` | the result is well formed, with at most `len(a) + len(b) + 2` limbs |
| `neg` (requires `bigint_wf`) | `@proved` | well formed; same limbs, sign flipped unless zero |
| `abs`, `is_zero` | `@proved` | same limbs and not negative; true exactly when there are no limbs |
| `compare`, `eq` | `@proved` | -1, 0 or 1 by sign, then length, then the highest differing limb; `eq` exactly when sign and limbs agree |
| `to_string` | `@total` | |
| private: magnitude add, subtract, multiply, multiply by a limb, compare, long division, digit parsing | `@proved` | results are digits (and without a top zero where trimmed) |

**Not proved:** that `add`, `sub`, `mul`, `divmod` or `parse` compute the right number. The value of
a list of limbs needs a recursive ghost definition, and the verifier does not unfold recursive
definitions. `parse`, `divmod`, `divmod_nonzero` (tuples; `parse` uses `codes()`) and `pow` (the
length of its operands is not bounded, so `mul`'s precondition cannot be shown) are not annotated, so
verified code learns nothing about their results.

### std.time

All under `@proved` unless noted. "Valid date" means a day that exists in the proleptic Gregorian
calendar, and "day number" its days since 1970-01-01, defined by a ghost function over mathematical
integers.

| Function | Proved |
| --- | --- |
| `Date.from_days(n)` (requires `n` within ±9e18) | a valid date whose day number is `n` |
| `days_since_epoch` (requires year within ±290,000,000, month and day within ±1000) | the day number |
| the private lemma `tm_one_date_per_day` | two valid dates with one day number are equal, so date to day number to date is the identity |
| `add_days(n)` (also requires `n` within ±8e18) | a valid date exactly `n` days later |
| `weekday` | in `1..=7` |
| `is_leap_year`, `days_in_month` | the Gregorian rule; in `28..=31` |
| `DateTime.from_unix_millis(ms)`, any `Int` | a valid date, hour, minute, second and millisecond in range, and converting back gives `ms` (by the same formula as `to_unix_millis`) |
| `to_unix_millis`, `to_instant` (years within ±290,000,000, month and day within ±1000, clock fields within ±1e9) | the value of that formula, without overflow |
| `date` | the same year, month and day |
| `from_unix_seconds`, `to_unix_seconds`, `DateTime.format_iso`, `Date.format_iso` | `@total` only, under the matching bounds |

Not annotated: `Instant`'s methods, `parse_iso` (it uses `chars()` and `codes()`).

### std.decimal

`decimal_wf(d)` means: `bigint_wf(d.unscaled)`, `bigint_small(d.unscaled)` and `0 <= d.scale <= 38`.

| Function | Level | Proved |
| --- | --- | --- |
| `add`, `sub` (require `decimal_wf`) | `@proved` | a well-formed unscaled value at the larger scale |
| `mul` (requires `decimal_wf`) | `@proved` | `Ok` with the scales added exactly when the sum is at most 38 |
| `neg` (requires `decimal_wf`) | `@proved` | well formed, same scale and length |
| `compare` (requires `decimal_wf`) | `@proved` | -1, 0 or 1 |
| `eq` (requires `decimal_wf`) | `@total` | |
| `is_zero` | `@proved` | true exactly when the unscaled value has no limbs |

No numeric correctness is proved for decimals. Not annotated: `parse` (`codes()`), `from` (calls
`BigInt.from`, which verified code cannot), `to_string` (`pad_left`), `div` and `round` (their
rounding helper takes apart a tuple).

## std.heap and std.deque (*Mizan*, both backends)

`import std.heap.{Heap}` gives a binary heap (a priority queue) of any `Ord` type: `Heap[T: Ord]`. The
smallest element comes out first, or the largest in a heap from `empty_max` or `from_max`. The order is the
one `sort` uses. For another order, either give the element type an [`order_key`](#comparing-values), or
store tuples whose first item is the key: `h.push((job.due, job))`. Elements that compare equal come out in
no fixed order; add a number to the key when it matters.

| Function | Description | Cost |
| --- | --- | --- |
| `Heap.empty()`, `Heap.from(xs)` | an empty heap, a heap of the elements of `xs`; smallest first | O(1); O(n) |
| `Heap.empty_max()`, `Heap.from_max(xs)` | the same, largest first | O(1); O(n) |
| `h.push(x)` | add an element | O(log n) |
| `h.pop() -> Option[T]` | remove the element that comes out first | O(log n) |
| `h.peek() -> Option[T]`, `h.len()`, `h.is_empty()` | the first element, without removing it; size | O(1) |
| `h.sorted() -> List[T]` | all elements in pop order; `h` is not changed | O(n log n) |

A heap takes no comparison function. An order made of a key is always total, so a wrong comparison cannot
break the heap, and a heap without a function in it is a plain value: it can be displayed, kept in a
constant and given to a task. A comparison function would not be faster: 400 000 pushes and pops took
0.75 s with the order of the type and 0.72 s with a function (C backend, `--release`), 0.60 s and 0.63 s with
LLVM. `==` on heaps and deques compares how the elements are stored; compare `sorted()` or `to_list()` to
compare the elements.

`import std.deque.{Deque}` gives a double-ended queue on a ring buffer (the slots hold `Option[T]`, `None`
where nothing is stored). The buffer doubles when full (at least 8 slots).

| Function | Description | Cost |
| --- | --- | --- |
| `Deque.empty()`, `Deque.from(xs)` | empty deque; a deque of `xs` in order | O(1); O(n) |
| `d.push_back(x)`, `d.push_front(x)` | add at one end | amortized O(1) |
| `d.pop_back() -> Option[T]`, `d.pop_front() -> Option[T]` | remove at one end | O(1) |
| `d.front()`, `d.back()`, `d.get(i) -> Option[T]` | read at an end or at position `i` from the front (`None` out of range) | O(1) |
| `d.len()`, `d.is_empty()` | size | O(1) |
| `d.to_list() -> List[T]` | elements from front to back | O(capacity), at most about twice the peak length |

Both types are values: after `var b = a`, changing `b` leaves `a` unchanged. `push` and `pop`
are `inout self` methods, so `h` and `d` must be variables (or a field or element of one).

Measured on the native backend (`mizan build`, 100 000, 200 000 and 400 000 pushes followed by the same
number of pops, minimum of five runs; the machine was shared, so absolute times are rough):

| Operations | Heap | Deque |
| --- | --- | --- |
| 100 000 push + pop | 0.36 s | 0.07 s |
| 200 000 | 0.77 s | 0.15 s |
| 400 000 | 1.69 s | 0.32 s |

Doubling the count roughly doubles the time (the heap adds a log factor): no copy of the storage happens
per operation, as long as the value is not shared when it is written. A copy taken with `var b = a` costs
one copy of the storage at the first write to `b`.

The interpreter (`mizan run`) also updates the storage in place, so doubling the count roughly doubles
the time. Measured with a release build (user time, best of three, the machine was shared and busy), the same
number of pushes followed by pops:

| Operations | Heap | Deque (`push_back`, `pop_front`) |
| --- | --- | --- |
| 10 000 push + pop | 0.81 s | 0.19 s |
| 20 000 | 1.83 s | 0.37 s |
| 40 000 | 3.72 s | 0.72 s |

`Heap.from` took 0.07 s, 0.15 s and 0.32 s for 10 000, 20 000 and 40 000 elements, making the list included.

## std.toml (*Mizan*, both backends)

`import std.toml.{Toml}` reads TOML 1.0. A document is a `TomlTable`; keys keep the order of their
first appearance.

- Rejected, as the specification requires: duplicate keys, defining a table twice, extending an inline
  table or a static array, dotted keys into a table that has its own header, bad escapes, leading zeros,
  misplaced `_`, control characters, impossible dates and times, integers outside `Int`.
- Choices where the specification leaves room: a float that would overflow to infinity is an error;
  seconds may be 60 (leap second); fraction digits after the ninth are dropped; newlines in multi-line
  strings become `\n`; a leading byte order mark is skipped.
- Nesting is limited to 500 levels of tables, and 500 of arrays and inline tables in a value.
- `stringify()` of a table is a document that parses back to an equal value (NaN is never `==`, but its
  text is stable). Keys must be distinct; a table built by hand with a repeated key writes text that does
  not parse. Tables are written as `[sections]` where that keeps the key order, otherwise inline. Other
  values are written in one-line value syntax.
- `lookup("servers.\"a.b\".0.ip")` follows a path written like a TOML key; a number indexes an array.
  It returns `None` when the path leads nowhere and panics when the text is not a dotted key.
- Parsing is linear. A 1 MB document parses and prints in about 0.5 s natively and 9 to 16 s in the
  interpreter.

## std.cli (*Mizan*, both backends)

`import std.cli.{CliSpec}` parses a `List[String]`, usually `sys.args.all()`. It prints nothing and never
exits.

```mizan fragment
let add = CliSpec.new("add", about: "Add a task")
  .positional("title", help: "What to do")
  .option_or("priority", short: "p", help: "1 to 5", default_value: "3")
let spec = CliSpec.new("todo", about: "A task list")
  .flag("verbose", short: "v", help: "Say more")
  .command(add)
let matches = spec.parse(sys.args.all())  // Result[CliMatches, CliError]
```

| Builder (`short` may be `""`) | Declares |
| --- | --- |
| `flag(name, short:, help:)` | a switch, `--name` or `-s`; flags combine (`-abc`) and repeat (`-vv`) |
| `option(name, short:, help:)` | `--name v`, `--name=v`, `-s v`, `-sv`, `-s=v`; the last one counts |
| `option_or(name, short:, help:, default_value:)` | the same with a default |
| `repeated(name, short:, help:)` | an option whose every value is kept |
| `positional(name, help:)` | a required argument, filled in order |
| `trailing(name, help:)` | all arguments after the required ones |
| `command(sub)` | a subcommand; one is then required, and the parent has no positionals |

`--` ends the options. `-` and arguments such as `-5` are positionals. An option takes the next argument
as its value unless that is `--` or a declared option. A name declared twice, a short name that is not one
character, and similar mistakes in a spec panic.

`CliMatches`: `has(name)` (given), `count(name)`, `get(name) -> Option[String]` (or the default),
`value(name)` (requires a value: positionals and defaults), `get_all(name)`, `get_int(name)` and
`get_float(name) -> Result[Option[_], CliError]`, `rest()`, `command() -> Option[(String, CliMatches)]`.
Asking for an undeclared name panics.

`CliError` is `CliHelp(text)` when `--help` or `-h` was given (unless the spec declares them itself), else
`CliInvalid(message)`: unknown option or command (with "did you mean" for a likely typo), missing value
or argument, a value for a flag, or an argument too many. `message()` returns either text; `help()` on a
spec returns the help text.

## std.compress (*Mizan*, all backends)

DEFLATE (RFC 1951), zlib (RFC 1950), gzip (RFC 1952) and Zstandard (RFC 8878) over whole `Bytes`
values, written in Mizan.

| Function | Description |
| --- | --- |
| `Deflate.compress(data)`, `Zlib.compress(data)`, `Gzip.compress(data) -> Bytes` | a raw DEFLATE stream, a zlib stream, a one-member gzip file (modification time 0, no name) |
| `Deflate.compress_with(data, level:)`, `Zlib.compress_with(data, level:)` | `level` is `CompressFast` or `CompressDefault` |
| `Gzip.compress_with(data, level:, mtime:)` | `mtime` in seconds since 1970; panics outside `0..=4294967295` |
| `Deflate.decompress(data, max_size:)`, `Zlib.decompress`, `Gzip.decompress` `-> Result[Bytes, CompressError]` | `max_size` is the most bytes that may come out; panics when negative |
| `Zstd.compress(data) -> Bytes` | one frame, with the size of the data and a checksum |
| `Zstd.decompress(data, max_size:) -> Result[Bytes, CompressError]` | all frames, joined; skippable ones are passed over |
| `Gzip.header(data) -> Result[GzipHeader, CompressError]` | `name`, `comment` (`Option[String]`, ISO 8859-1), `extra: Option[Bytes]`, `mtime` of the first member; the compressed data is not looked at |

- `CompressError { message, offset }`: `offset` is a byte offset into the input, where the problem was
  noticed. Bad input is always an `Err`: an over-subscribed or incomplete Huffman code (with the
  exceptions zlib allows: one code of one bit, or no distance code), a distance before the start of
  the data, a length that does not match its complement, truncation, a wrong CRC-32, Adler-32 or
  length, a wrong header CRC or reserved gzip flag, and output past `max_size`.
- Nothing may follow a DEFLATE or zlib stream. `Gzip.decompress` reads every member (`max_size`
  bounds their total) and ignores zero bytes after the last one.
- zlib preset dictionaries and Zstandard dictionaries are not supported. There is no streaming
  interface.
- `Zstd` reads what the `zstd` tool writes, at every level and with `--long`, and checks sizes and
  checksums. Its compressor is simple and has no levels: on text its output is from a little
  smaller than that of `zstd -1` to a third larger.
- Speed natively (`--release`, 20 MB of source and headers, a busy machine): `Zstd` compresses
  5 to 10 MB/s and decompresses about 100 MB/s; `Deflate` compresses about 15 MB/s and
  decompresses about 200 MB/s. That is several to tens of times slower than the C libraries.
  Repetitive data goes faster.
- The same input and level give the same bytes. On the inputs tried (text, sources, skewed random
  data) `CompressDefault` output is within 0.1% of the size of `gzip -6` or smaller.
- The interpreter is far slower than a native build, under 1 MB/s.

## std.encoding (*Mizan*, both backends)

| Function | Description |
| --- | --- |
| `Hex.encode(b)`, `Hex.decode(s)` | two lower-case digits per byte; decoding takes either case and nothing else (no `0x`, spaces or separators) |
| `Base32.encode`, `decode`, `encode_nopad`, `decode_nopad` | RFC 4648 section 6 (`A`-`Z`, `2`-`7`); decoding takes either case and is otherwise as strict as base64 |
| `Base64.encode(b)`, `Base64.decode(s)` | RFC 4648 section 4, with `=` padding, which `decode` requires |
| `Base64.encode_nopad(b)`, `Base64.decode_nopad(s)` | the same without padding, which `decode_nopad` rejects |
| `Base64Url.encode`, `decode`, `encode_nopad`, `decode_nopad` | the same with the URL and file name alphabet (`-` and `_`, section 5) |
| `Percent.encode(s)` | one URL component: every byte of the UTF-8 except letters, digits, `-`, `.`, `_`, `~` becomes `%XX` (upper case) |
| `Percent.decode(s)` | undoes any `%XX` in either case; other characters pass through, and `+` stays `+` (this is not form decoding) |

The decoders return a `Result`: `Base64.decode` and `Hex.decode` give `Result[Bytes, EncodingError]`,
`Percent.decode` gives `Result[String, EncodingError]`. `EncodingError.offset` is a byte offset from 0
into the UTF-8 of the input. Base64 decoding is strict: no whitespace or line breaks, padding exactly as
required, and the unused bits of the last character must be zero (so each byte string has one encoding).

| Message | `offset` |
| --- | --- |
| `invalid hex character`, `invalid base64 character` | the character |
| `odd number of hex digits` | the end of the input |
| `missing padding` | the end of the input |
| `unexpected padding` | the first `=` that should not be there |
| `data after padding` | the first character after the `=`s |
| `invalid length` (one character left over) | the first `=`, or the end of the input |
| `non-zero trailing bits` | the last character before the padding |
| `malformed percent escape` | the `%` |
| `invalid UTF-8` | where the text of the first bad sequence starts in the input |

## std.crypto (*Mizan* over built-in compression functions, both backends)

**This code has not been independently audited.** It computes hashes and message authentication codes;
ciphers, signing and key exchange are in [crypto.md](crypto.md), signature checks
[below](#public-keys-and-signatures), and password hashes in
[`std.password`](#stdpassword-mizan-all-backends-with-securerandom)).

| Function | Description |
| --- | --- |
| `Sha256.hash(b)`, `Sha512.hash(b)` | the digest as `Bytes` (32 and 64 bytes), FIPS 180-4 |
| `Sha1.hash(b)` | 20 bytes. **For old formats only, not secure**: collisions can be made on purpose |
| `Sha256.new()`, `h.update(b)`, `h.finish()` (also `Sha512`, `Sha1`) | incremental hashing |
| `Hmac.sha256(key, data:)`, `Hmac.sha512(key, data:)` | HMAC (RFC 2104); any key length |
| `Hkdf.sha256(salt, ikm:, info:, length:)` | HKDF-SHA-256 (RFC 5869); `length` is in `0..=8160`, else a contract panic; an empty salt means 32 zero bytes |
| `Hkdf.extract_sha256(salt, ikm:)`, `Hkdf.expand_sha256(prk, info:, length:)` | the two steps |
| `Crc32.hash(b)`, `Crc32.new()`, `c.update(b)`, `c.finish()` | as above, but the result is an `Int`: the CRC-32 of zip, gzip and PNG. A checksum against accidents, **not cryptographic** |
| `Crypto.constant_time_eq(a, b:)` | `a == b` in a time that does not depend on the contents; use it to check a MAC or a token |

`update` adds bytes to the hash in place, so the hash is a `var`. `finish` can be called at any point and
does not end the hash. A hash in progress is a value: a copy of it goes its own way.

```
var h = Sha256.new()
for chunk in chunks {
  h.update(chunk)
}
let digest = h.finish()
```

`constant_time_eq` returns at once when the lengths differ: lengths are not secret. In native builds the
comparison reads every byte through `volatile`; the x86-64 assembly of gcc 13 and clang 18 at `-O2` and
`-O3` has no branch on the contents. Nothing wipes keys or digests from memory, and the interpreter and
wasm builds were not inspected for timing. HMAC and HKDF are written in Mizan on the hash functions.

### Public keys and signatures

**Not independently audited.** Making signatures is in [crypto.md](crypto.md#signatures).

```
import std.crypto.{PublicKey, KeyError, SignatureAlgorithm}

let key = PublicKey.from_pem(pem)?                                  // or from_der, from_jwk
if key.verify(SignatureAlgorithm.Ed25519Signature, message: body, signature: sig) { .. }
```

| Function | Description |
| --- | --- |
| `PublicKey.from_pem(text)` | a `PUBLIC KEY` or `RSA PUBLIC KEY` block, `-> Result[PublicKey, KeyError]` |
| `PublicKey.from_der(spki)` | a DER SubjectPublicKeyInfo |
| `PublicKey.from_jwk(json)` | a JSON Web Key: `RSA`, `EC` (P-256, P-384) or `OKP` (Ed25519); one with private parts is refused |
| `k.verify(alg, message:, signature:)` | `Bool`; false also when `alg` is not for this kind of key |
| `k.kind()`, `k.to_der()` | `RsaKey`, `EcP256Key`, `EcP384Key`, `Ed25519Key`; the SubjectPublicKeyInfo |

`alg` is one of `RsaPkcs1Sha256`/`384`/`512`, `RsaPssSha256`/`384`/`512` (salt as long as the
hash), `EcdsaP256Sha256` and `EcdsaP384Sha384` (DER signatures, as OpenSSL writes them),
`EcdsaP256Sha256Raw` and `EcdsaP384Sha384Raw` (`r || s`, as in JWS), and `Ed25519Signature`
(RFC 8032, checked without the cofactor). The message is given as it is; hashing is part of the
check. `KeyError` (`code()`: `key.malformed`, `key.weak`, `key.unsupported`) refuses RSA keys
under 2048 or over 8192 bits or with an exponent below 65537, points that are not on their
curve, and Ed25519 keys of small order.

The check itself is the Rust code of `mizan-tls`, the same in the interpreter and in native
builds; a native program that uses it links that library (Unix only; not wasm, `M1004`).

## std.secret (*Mizan*, all backends)

`Secret[T]` holds a value that must not get into logs: a password, a key, a token.

| Function | Description |
| --- | --- |
| `Secret.new(value)` | wrap it |
| `s.expose()` | the value; what is done with it is no longer masked |

A secret displays as `***`: alone, inside a record, list, tuple or variant, and among the values
that panic, assertion and contract messages list. `@derive(Json)` writes a `Secret` field as
`"***"` and reads a `Secret[T]` as a `T` (but refuses `"***"`). `==` compares the values, not in constant time.

This guards against printing by accident. It does not stop code that calls `expose()`, a copy made
with `expose()` prints like any value, and nothing wipes a secret from memory. `PgConfig` and
`RedisConfig` passwords, the signing keys of `web.session` and `web.cookie`, the HMAC keys of a
`jwt` verifier and the private key of a `TlsServerConfig` are secrets.

## std.password (*Mizan*, all backends with `SecureRandom`)

**This code has not been independently audited.** Password hashing with Argon2id (RFC 9106),
stored as PHC strings: `$argon2id$v=19$m=19456,t=2,p=1$<salt>$<hash>`, which other Argon2
libraries read and write.

```
import std.password.{Password}

let stored = Password.hash(password, random: sys.random)      // String
match Password.verify(attempt, hash: stored) {                 // Result[Bool, PasswordError]
  Ok(true) => { if Password.needs_rehash(stored) { /* store a new hash of `attempt` */ } }
  Ok(false) => { /* wrong password */ }
  Err(e) => { /* the stored hash is unreadable: log e.message() */ }
}
```

| Function | Description |
| --- | --- |
| `Password.hash(password, random:)` | a new hash: 16 random bytes of salt, 32 bytes of hash, 19 MiB of memory, 2 passes, 1 lane (the OWASP recommendation) |
| `Password.hash_with(password, params:, random:)` | the same with another `Argon2(memory_kib:, passes:, lanes:)`; invalid `params` are a contract panic |
| `Password.verify(password, hash:)` | `Ok(true)` or `Ok(false)`, compared in constant time; `Err` for a string that is not an argon2id version 19 hash (`password.malformed`) or that asks for too much work (`password.too_costly`) |
| `Password.needs_rehash(hash)` | the hash is unreadable, or weaker than what `hash` makes now |
| `Argon2.recommended()`, `a.is_valid()` | the default cost; are these parameters within bounds? |
| `a.derive(password, salt:, secret:, data:, length:)` | raw Argon2id over `Bytes`, for key derivation; `secret` and `data` may be empty |

Parameters read from a stored hash are bounded before anything is allocated: 1 to 16 lanes, at
most 256 MiB, at most 16 passes, memory times passes at most 512 MiB; a salt of 8 to 64 bytes, a
hash of 16 to 64 bytes, a string of at most 256 bytes.

**Speed** (one hash at the recommended cost, x86-64): about 0.3 s in a `--release` C build, 0.5 to
1 s in an LLVM or default C build, about 1 to 2 s under `mizan run` and `mizan test`, which run the
memory-filling loop as compiled code and the rest as usual. In native builds with the default
(parallel) schedule other tasks go on while one hashes; under the interpreter and
`--schedule deterministic` they wait. Lanes are computed one after another. Nothing wipes
passwords or derived keys from memory. A server should limit login attempts
(`pkg/ratelimit`), also because each one costs 19 MiB and this much time.

## std.text (*Mizan*, both backends)

Widths and positions count characters (Unicode scalar values), not display columns.

| Function | Description |
| --- | --- |
| `Text.wrap(s, width:) -> List[String]` | greedy word wrap; each line of `s` by itself, white space becomes one space, a word longer than `width >= 1` is cut |
| `Text.indent(s, prefix:)`, `Text.dedent(s)` | prefix every line that is not blank; remove the spaces and tabs all such lines start with |
| `Text.truncate(s, width:)` | at most `width` characters; a longer string ends with `…` |
| `Text.common_prefix(strings)` | |
| `Text.snake_case`, `kebab_case`, `camel_case`, `pascal_case`, `title_case` | built on `Text.case_words(s)`: split at separators, `aB`, `2B` and `HTTPServer` |
| `Text.slug(s)` | lower-case ASCII letters and digits joined by `-`; accents of U+00C0..U+017F are removed (`ß` is `ss`), apostrophes vanish, everything else separates, so text in other scripts is dropped |
| `Text.distance(a, b:, max:) -> Option[Int]` | Levenshtein distance, or `None` above `max`; O(length x max) |
| `Text.diff(before, after:) -> List[DiffLine]` | diff of two lists of lines: `DiffKeep`, `DiffDelete`, `DiffInsert` |
| `Text.unified_diff(before, after:, before_name:, after_name:, context:)` | the format of `diff -u`, which `patch` applies; `""` when the texts are equal |

A diff is a shortest one (Myers). The search stops after 2000 edits or 20 million matching lines; the
part between the common start and end is then shown as deleted and inserted whole.

```mizan run
import std.text.{Text}

fn main(sys: System) -> Unit {
  sys.out.print_line(Text.slug("Crème Brûlée, à la carte!"))
  sys.out.print(
    Text.unified_diff("a\nb\n", after: "a\nc\n", before_name: "old", after_name: "new", context: 3),
  )
}
```

## std.url (*Mizan*, all backends)

URLs and relative references (RFC 3986). `Url.parse(text) -> Result[Url, UrlError { message, offset }]`
is strict: spaces, control characters, non-ASCII text and a `%` without two hex digits are errors, as
are a port that is not a number up to 65535 and, for `http`, `https`, `ws` and `wss`, an empty host. A
`Url` has `scheme` (lower case; empty in a relative reference), `userinfo`, `host` (an IPv6 address
without brackets), `port`, `path`, `query` and `fragment`, percent-encoded as written.

- `Url.new(scheme, host:)`, `with_port(n)` and `with_path(text)` build one; `stringify()` prints it.
- `base.resolve(reference)` follows RFC 3986 section 5; `base` must have a scheme.
- `get(name)`, `get_all(name)` and `query_pairs()` read the query in order; `set(name, value:)`,
  `add(name, value:)` and `remove(name)` change it. As in HTML forms and in the `std.http` server,
  `+` is read as a space. `get` and `get_all` pass over parameters that do not decode to UTF-8;
  `query_pairs` returns an error for them.
- `port_or_default()`, `authority()`, `path_segments()`, `is_absolute()`.

Not there: non-ASCII host names (IDNA), IPv6 zone identifiers and `IPvFuture`. `std.http` still reads
its URLs itself.

```mizan run
import std.url.{Url}

fn main(sys: System) -> Unit {
  match Url.parse("https://example.com/docs/a?page=2") {
    Ok(base) => {
      var u = base
      u.set("page", value: "3")
      sys.out.print_line(u.stringify())
      match Url.parse("../b c".replace(" ", "%20")) {
        Ok(r) => sys.out.print_line(u.resolve(r).stringify())
        Err(e) => sys.out.print_line(e.message)
      }
    }
    Err(e) => sys.out.print_line(e.message)
  }
}
```

## std.uuid (*Mizan*, all backends)

`Uuid` (RFC 9562) is a record of two `UInt64` halves, ordered as its bytes and usable as a `Map` key.
`Uuid.parse(text) -> Result[Uuid, UuidError { message }]` reads `8-4-4-4-12` hex digits in either
case, also after `urn:uuid:`; `to_string()` writes lower case. `Uuid.from_bytes` and `to_bytes` use 16
bytes. `Uuid.nil()`, `Uuid.max()`, `version() -> Option[Int]`.

`Uuid.v4(random)` is 122 random bits. `Uuid.v7(clock, random:)` starts with the time in milliseconds,
which `unix_millis()` gives back; two of the same millisecond are in no particular order. Both take a
`SecureRandom`.

```mizan run
import std.uuid.{Uuid}
import std.rand.{SecureRandom}
import std.time.{Clock}

fn main(sys: System) -> Unit {
  let id = Uuid.v7(sys.clock, random: sys.random)
  sys.out.print_line("${id.to_string()} ${id.version()} ${Uuid.parse(id.to_string()) == Ok(id)}")
}
```

## std.stats (*Mizan*, all backends)

| Function | Description |
| --- | --- |
| `Stats.sum(xs)` | rounded once, as Python's `math.fsum`: no error grows with the length |
| `Stats.mean(xs)`, `Stats.median(xs)` | `None` for an empty list |
| `Stats.variance(xs)`, `Stats.stddev(xs)` | of a sample (n - 1); `None` for fewer than two values |
| `Stats.population_variance(xs)`, `Stats.population_stddev(xs)` | divided by n |
| `Stats.quantile(xs, q:)`, `Stats.quantiles(xs, qs:)` | `q` from 0 to 1, linear between neighbours (NumPy's default) |

All take a `List[Float64]`. A NaN in it makes the result NaN.

## std.semver (*Mizan*, all backends)

`Semver.parse(text) -> Result[Semver, SemverError { message }]` reads `MAJOR.MINOR.PATCH`, with
optional `-pre.release` and `+build` identifiers (semver.org 2.0.0, at most 256 characters; numbers in
the core must fit an `Int`). `Semver.new(major, minor:, patch:)`, `to_string()`. `<`, `sort`, `max` and
`compare` follow the precedence of the specification, which ignores the build identifiers; `==` does
not.

`SemverReq.parse(text)` reads the requirements of `mizan.toml` ([packages.md](packages.md)) and
`req.matches(version)` tests one. A pre-release matches no requirement, since a requirement cannot
name one.

```mizan run
import std.semver.{Semver, SemverReq}

fn main(sys: System) -> Unit {
  match (SemverReq.parse(">=1.2, <1.5"), Semver.parse("1.4.9")) {
    (Ok(req), Ok(v)) => sys.out.print_line("${req.matches(v)}")
    _ => sys.out.print_line("not a requirement or a version")
  }
}
```

## std.glob (*Mizan*, all backends; walking needs a file system)

`Glob.compile(pattern) -> Result[Glob, GlobError { message, offset }]`, then `matches(path)`.

| Pattern | Matches |
| --- | --- |
| `*`, `?` | any characters, one character; never `/` |
| `[abc]`, `[a-z]`, `[!a-z]` | one character of a set, or outside it; never `/` |
| `{a,b}` | either pattern; braces nest and may hold `/` |
| `**` as a whole segment | `**/x`: `x` at any depth; `a/**`: everything below `a` |
| `\x` | the character `x` |

No wildcard matches a `.` that begins a segment: write it (`.*`, `**/.git`). The path is taken as
written. Matching does not backtrack: its time is proportional to pattern length times path length.
Patterns are at most 4096 characters.

`Glob.walk(fs, dir:)` lists every file and directory below `dir`, and `g.expand(fs, dir:)` those that
match, reading only directories that can hold a match. Both take an `FsRead` and return sorted paths
relative to `dir`. A linked directory is listed, and entered only when it lies within the directory
that holds the link, so links to parents or elsewhere cannot make a walk go round. (A link to its own
directory is recognised by its name repeating 30 times.) More than 100000 entries or 64 levels are an
error, as is a directory that cannot be read.

```mizan run
import std.glob.{Glob}
import std.fs.{Path}

fn main(sys: System) -> Unit {
  match Glob.compile("src/**/*.{mz,toml}") {
    Ok(g) => sys.out.print_line(
      "${g.matches("src/a/b.mz")} ${g.expand(sys.fs.read_only(), dir: Path.from("."))}",
    )
    Err(e) => sys.out.print_line(e.message)
  }
}
```

## std.random (*Mizan*, all backends with `Rng`)

More draws from an `Rng`, as functions of `Random` (a module cannot add methods to `Rng`). A seed gives
the same values on every backend. Like all of `Rng`, **not for secrets**.

| Function | Gives |
| --- | --- |
| `Random.normal(rng, mean:, std_dev:)` | a normally distributed `Float64`; panics when `std_dev < 0` |
| `Random.exponential(rng, rate:)` | mean `1 / rate`; panics unless `rate > 0` |
| `Random.weighted_index(rng, weights:)`, `weighted_choice(rng, xs:, weights:)` | `Option`, in proportion to the weights; `None` when all are zero. A negative weight panics |
| `Random.sample(rng, xs:, k:)` | `k` elements from different positions, in random order |
| `Random.string(rng, len:, alphabet:)` | `len` characters of the alphabet |
| `Random.shuffle(rng, xs: inout xs)` | shuffles in place, in the order `rng.shuffled(xs)` gives |

```mizan run
import std.random.{Random}
import std.rand.{Rng}

fn main(sys: System) -> Unit {
  let rng = Rng.seeded(7)
  var deck = [1, 2, 3, 4, 5]
  Random.shuffle(rng, xs: inout deck)
  sys.out.print_line("${deck} ${Random.sample(rng, xs: deck, k: 2)}")
  sys.out.print_line("${Random.normal(rng, mean: 0.0, std_dev: 1.0)}")
}
```

## std.template (*Mizan*, both backends)

Text templates over `std.json` values. A template is parsed once (`Result[Template, TemplateError]`)
and rendered any number of times with `t.render(data) -> Result[String, TemplateError]`. Templates only
read the data: they cannot call functions, assign, or reach files.

| Function | Description |
| --- | --- |
| `Template.parse(text)` | plain text: `{{ }}` writes values as they are |
| `Template.parse_html(text)` | `{{ }}` escapes `& < > " '` |
| `Template.parse_with(text, includes:, html:)` | `includes` is a `Map[String, String]` of the templates `{% include %}` can name; all are parsed at once |

| Syntax | Meaning |
| --- | --- |
| `{{ user.name }}`, `{{ xs.0 }}`, `{{ 'lit' }}` | a field, a list element, a literal (strings, numbers, `true`, `false`, `null`) |
| `{{ x \| upper \| default('-') }}` | filters: `upper`, `lower`, `trim`, `length`, `join(sep)`, `default(v)` (for missing or null), `json`, `urlencode` (one URL component) |
| `{{ x \| raw }}` | no escaping in an HTML template; only as the last filter |
| `{% if a == 1 and not b %} {% elif c or d %} {% else %} {% end %}` | `==`, `!=`, `not`, `and`, `or`, without parentheses. `false`, `null`, `0`, `""`, `[]`, `{}` and missing values are false |
| `{% for x in xs %} {% else %} {% end %}` | a list; `else` when it is empty or null. `for i, x in xs` adds the index |
| `{% for key, value in obj %}` | an object, in its order |
| `loop.index`, `loop.number`, `loop.first`, `loop.last` | inside `for`: from 0, from 1 |
| `{% include "name" %}` | sees the same data and loop variables |
| `{# comment #}` | |
| `{%-`, `-%}` (also with `{{` and `{#`) | remove the white space before or after the tag |

Writing a value that is missing, a list or an object is an error. `TemplateError` has `message`,
`template` (the include, or `""`), `line` and `column`. Limits: blocks nest 32 deep, includes 16 (and
cannot recurse), a rendering takes at most 1,000,000 steps and writes at most 10,000,000 characters.

**What HTML mode protects.** Escaping makes a value safe as **text between tags** and inside a
**quoted attribute**. It does **not** make it safe inside `<script>` or `<style>`, in an unquoted
attribute, in an event handler (`onclick="..."`), as a whole URL (`href="{{ u }}"` accepts
`javascript:`), or in a tag or attribute name. Do not put untrusted data there. `raw` writes exactly
what the data holds.

```mizan run
import std.template.{Template}
import std.json.{Json}

fn main(sys: System) -> Unit {
  let page = "<ul>{% for n in names %}<li title=\"{{ n }}\">{{ n | upper }}</li>{% end %}</ul>"
  let data = JsonObj(fields: [("names", JsonArr(items: [JsonStr(s: "a<b")]))])
  match Template.parse_html(page) {
    Ok(t) => sys.out.print_line("${t.render(data)}")
    Err(e) => sys.out.print_line("${e.line}:${e.column} ${e.message}")
  }
}
```

## std.timezone (*Mizan*, both backends)

Time zones from TZif files (RFC 9636, version 2 and later), with the POSIX rule in the footer for
times after the last listed change. Instants are `std.time`'s `Instant`; errors are `TzError { message }`.

| Function | Description |
| --- | --- |
| `Timezone.load(fs, name:)` | `Europe/London` and so on from `/usr/share/zoneinfo`; `fs` is an `FsRead` |
| `Timezone.load_under(fs, name:)` | the same from the directory `fs` is rooted at |
| `Timezone.parse(name, data:)` | from the bytes of a TZif file |
| `Timezone.utc()`, `Timezone.fixed(seconds)` | built in, no file; `fixed` is east of Greenwich when positive, within a day |
| `z.offset_at(instant)` | `ZoneOffset { seconds, dst, abbreviation }`; `dst` is the file's flag |
| `z.at(instant)` | `ZonedTime { instant, local, offset }` with `format_iso()` and `format(pattern)` |
| `z.resolve(local)` | `LocalOnce(instant)`, `LocalTwice(earlier, later)` (clock set back) or `LocalSkipped(earlier, later)` (set forward); `single()`, and `compatible()` which takes the first of two and moves a skipped time forward. `local` must be a real date |
| `TimeFormat.parse(text, pattern:)` | `ParsedTime { local, offset_seconds }`; `instant()` when the text had an offset, else resolve `local` in a zone |
| `HttpDate.format(instant)`, `HttpDate.parse(text)` | `Sun, 06 Nov 1994 08:49:37 GMT`; parsing also takes the RFC 850 form (years 1970 to 2069) and the asctime form |

A name is made of parts of letters, digits, `_ + - .` joined by `/`, no part starting with a dot, so
it cannot leave the directory. Files over 1 MiB, version 1 files and files with leap seconds are refused.

Patterns are English and copy other characters as they are:

| Directive | Meaning | Parses |
| --- | --- | --- |
| `%Y`, `%y` | year, four digits; last two digits (read as 1970 to 2069) | yes |
| `%m`, `%d`, `%e` | month and day, two digits; `%e` pads the day with a space | yes |
| `%H`, `%M`, `%S` | 00-23, 00-59, 00-59 (no leap second) | yes |
| `%f` | milliseconds, three digits (reads 1 to 9 digits and cuts) | yes |
| `%a`, `%A`, `%b`, `%B` | `Mon`, `Monday`, `Jan`, `January`; a weekday read must fit the date | yes |
| `%z`, `%:z` | `+0530`, `+05:30` (with seconds if any); either reads both and `Z` | yes |
| `%Z`, `%j` | abbreviation; day of the year | no |
| `%%` | `%` | yes |

Fields a pattern does not name are those of 1970-01-01 00:00:00.

```mizan run
import std.timezone.{Timezone, TimeFormat}

fn main(sys: System) -> Unit {
  match Timezone.load(sys.fs.read_only(), name: "Europe/London") {
    Ok(zone) => match TimeFormat.parse("2026-10-25 01:30", pattern: "%Y-%m-%d %H:%M") {
      // 01:30 happens twice that night; `compatible` takes the first.
      Ok(p) => sys.out.print_line(zone.at(zone.resolve(p.local).compatible()).format_iso())
      Err(e) => sys.out.print_line(e.message)
    }
    Err(e) => sys.out.print_line(e.message)
  }
}
```

## std.unicode (*Mizan*, all backends)

`Unicode.nfc(text)`, `nfd`, `nfkc` and `nfkd` normalize (UAX #15), `graphemes(text)` splits text
into what a reader takes for single characters (UAX #29), and `fold_case(text)` removes the
differences of case, `ß` and `ss` included. The tables are of Unicode 17, the version `to_lower`
follows, and only programs that import the module carry them; `tools/gen_unicode.py` writes them.

```mizan
import std.unicode.{Unicode}

fn same_name(a: String, b: String) -> Bool =
  Unicode.nfc(Unicode.fold_case(Unicode.nfd(a))) == Unicode.nfc(Unicode.fold_case(Unicode.nfd(b)))

fn main(sys: System) -> Unit {
  sys.out.print_line("${same_name("Stra\u{df}e", b: "STRASSE")} ${Unicode.graphemes("e\u{301}!").len()}")
}
```

## std.watch (*Mizan*; not on wasm)

```mizan
import std.watch.{Watcher, Change}
import std.path.{Path}

fn main(sys: System) -> Unit {
  match Watcher.new(sys.fs.read_only(), path: Path.from("."), recursive: false) {
    Ok(start) => {
      var watcher = start
      for change in watcher.wait(1.seconds) {
        sys.out.print_line("${change}")
      }
    }
    Err(e) => sys.err.print_line(e.message())
  }
}
```

A watcher takes an `FsRead` and sees only what that reaches, so `fs.under(dir)` confines it, and
`Fs.fake()` serves in tests: write to it, then call `changes()`. It reports the difference from
what it saw last, which gives the rules:

| What happened | What is reported |
| --- | --- |
| a rename | `Removed` of the old path and `Created` of the new one |
| made and removed between two looks | nothing |
| renamed away and back between two looks | nothing |
| written and then written back as before, between two looks | one `Modified`: the modification time moved |
| several writes between two looks | one `Modified` |
| more changes than the system queues | all of them: nothing depends on the system's queue |
| a rewrite that keeps the size and the modification time | nothing |

`wait(limit)` lets other tasks run. On Linux it sleeps until inotify says something happened
(and looks every two seconds besides); on macOS and other systems, and on a fake, it looks every
200 ms. There is no kqueue: so on macOS a change is seen up to 200 ms late, and what is done and
undone within those 200 ms (a file made and removed, a file renamed and renamed back) is not seen
at all. Linux reports what differs when it looks too, but looks within milliseconds of a change.
Every look reads the whole tree that is watched, so watch the sources, not a directory of
build outputs.

## std.binary (*Mizan*, all backends)

A compact binary form of values, for files and messages between Mizan programs.

```mizan
import std.binary.{BinaryData, BinaryError}

@derive(Binary, Eq, Show)
record User {
  id: Int
  name: String
  admin: Bool = false
}

fn main(sys: System) -> Unit {
  let data = User(id: 7, name: "ada").to_binary()
  let back: Result[User, BinaryError] = User.from_binary(data)
  sys.out.print_line("${data.len()} bytes: ${back}")
}
```

| Value | Bytes |
| --- | --- |
| `Bool` | one |
| `Int` and the sized integers | a varint, seven bits to a byte; signed ones zig-zag |
| `Float64` | its 8 bytes, little-endian |
| `String`, `Bytes` | the length, then the bytes |
| `List[T]`, `Map[String, V]` | the count, then the elements, or keys and values |
| `Option[T]` | 0, or 1 and the value |
| a record | the length in bytes, then the fields in order |
| an `enum` value | the variant's number from 0, then its fields as a record |

The form does not describe itself: a reader has to know the type. It can still grow: add fields at
the end of a record or variant, each with a default or an `Option`, and variants at the end of an
`enum`. New code then reads old data, and old code skips what is new to it. Any other change is a
different format.

Reading data from outside is safe: a length is never believed beyond the bytes that are there,
records and variants nest 500 deep at most, and every failure is an `Err` with the place. Writing
keeps to the same limit: `to_binary` of a value nested more than 500 deep panics, so nothing is
saved that cannot be loaded (a hand-written `impl` gets this by writing its fields into
`out.nested()`). What is
decoded takes memory in proportion to the input, so limit the size of what you accept.

Compared with `@derive(Json)`, on 10,000 records of six fields in a native build: 460 KB against
1.13 MB, writing about 20 times as fast and reading about 6 times as fast. JSON is the choice for
other programs and for people.
