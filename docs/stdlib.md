# Mizan standard library

Status of the library described in [DESIGN.md](DESIGN.md) ("Standard library scope"). Built-in methods
are typed in `mizan-check` (`check/stdm.rs`), run by the interpreter in `mizan-eval` (`stdlib.rs`) and,
where marked **both**, by the C backend (`mizan-codegen-c/src/std.c`). A program that uses an
interpreter-only item is rejected by `mizan build` with `M1004`; it is never compiled differently.
Modules marked *Mizan* are written in Mizan (`mizan-check/src/std/*.mz`) and are loaded only when a
program imports them; they run on both backends whenever the built-ins they use do.

Built-in methods take positional arguments; functions written in Mizan follow the named-argument rule
(`re.replace_all(text, replacement: "$1")`). Positions and lengths of strings count characters
(Unicode scalar values). Every failure that is a caller error (bad index, negative count, overflow) is a
panic with the message shown; every failure that depends on the outside world is a `Result`.

The whole suite is `tests/stdlib/*.mz` (every program there is run by `cargo test` through the conformance harness
and by the native differential test: every program that compiles natively matches the interpreter).

## Core (no import needed)

### String

| Function | Description | Backends |
| --- | --- | --- |
| `s.find(sub) -> Option[Int]` | character index of the first occurrence (`Some(0)` for `""`) | both |
| `s.replace(from, to) -> String` | replace every occurrence; an empty `from` leaves `s` unchanged | both |
| `s.slice(lo, hi) -> String` | characters `lo..<hi`; panics `slice lo..<hi is out of range for length n` | both |
| `s.chars() -> List[String]`, `s.codes() -> List[Int]` | characters, code points | both |
| `n.to_char() -> String`, `String.from_codes(xs)` | code point to text; panics on a surrogate or out-of-range value | both |
| `s.repeat(n)` | `n` copies; panics when `n < 0` or the result passes 2^30 bytes | both |
| `s.pad_left(width, fill)`, `s.pad_right(width, fill)` | pad to `width` characters with a one-character `fill` | both |
| `s.to_upper()`, `s.to_lower()` (also `uppercase`, `lowercase`) | full Unicode case mapping (`ß` to `SS`, final sigma) | both |
| `xs.join(sep)` on `List[String]` | join | both |
| `Int.parse(s) -> Result[Int, String]` | decimal integer | both |
| `Float64.parse(s) -> Result[Float64, String]` | `[+-]digits[.digits][e[+-]digits]`; no `inf`/`nan` | both |
| `Bool.parse(s) -> Result[Bool, String]` | exactly `true` or `false` | both |
| `x.format(precision) -> String` on `Float64` | fixed decimals, 0..30, correctly rounded; `NaN`, `inf`, `-inf` | both |
| `len`, `is_empty`, `split`, `words`, `lines`, `trim`, `contains`, `starts_with`, `ends_with` | as before | both |

Final sigma in the C backend treats `' . : ^ \``, a few spacing marks and U+0300..U+036F as case-ignorable;
Rust uses the full Case_Ignorable property, so exotic punctuation next to a final `Σ` could differ.

### List

| Function | Description | Backends |
| --- | --- | --- |
| `sort_by_key(f)` (= `sort_by`), `sort`, `reverse` | stable sorts | both |
| `binary_search(x) -> Result[Int, Int]` | `Ok(index)` or `Err(insertion point)` on a sorted list | both |
| `dedup()` | drop consecutive equal elements | both |
| `zip(ys)`, `enumerate()` | pairs (shortest length), `(index, x)` pairs | both |
| `flat_map(f)`, `find(f) -> Option[T]`, `position(f) -> Option[Int]`, `count(f)`, `any(f)`, `all(f)` | higher-order queries | both |
| `chunks(n)`, `windows(n)` | groups; panic when `n <= 0` | both |
| `slice(lo, hi)`, `index_of(x)`, `concat(ys)`, `take`, `skip` | sublists | both |
| `sum() -> Option[T]` | Int: `None` on overflow, `Some(0)` when empty; Float64: plain sum | both |
| `min()`, `max() -> Option[T]` | first smallest / largest; `None` when empty | both |
| `xs.insert(i, x)`, `xs.remove(i) -> T` on a `var` | in place; panic outside `0..=len` / `0..<len` | interpreter |
| `to_set() -> Set[T]` | | interpreter |

### Map and Set

| Function | Description | Backends |
| --- | --- | --- |
| `Map.from(pairs)` | later pairs win | interpreter |
| `m.get_or(k, default)`, `m.merge(other)` (other wins) | | interpreter |
| `m.update(k, default, f)` on a `var` | `m[k] = f(m.get_or(k, default))` | interpreter |
| `get`, `insert`, `remove`, `contains_key`, `keys`, `values`, `entries`, `fold`, `len` | as before | both |
| `Set.empty()`, `Set.from(xs)`; type `Set[T]` (`import std.collections.{Set}` optional) | ordered set | interpreter |
| `s.insert(x) -> Bool`, `s.remove(x) -> Bool` on a `var` | whether the set changed | interpreter |
| `contains`, `union`, `intersection`, `difference`, `is_subset`, `len`, `is_empty`, `to_list` (sorted) | | interpreter |

### Numbers (`std.math` needs no import)

| Function | Description | Backends |
| --- | --- | --- |
| `abs`, `min`, `max` | Int and Float64 | both |
| `b.pow(e)` / `b.checked_pow(e) -> Option[Int]` | panics `integer overflow: b.pow(e)` / `None` | both |
| `a.gcd(b)`, `n.isqrt()`, `x.clamp(lo, hi)` | non-negative gcd; floor square root; clamp (panics when `lo > hi`) | both |
| `bit_and`, `bit_or`, `bit_xor`, `bit_not()`, `shift_left(k)`, `shift_right(k)` (on Int: logical, `k` in 0..63) | bit operations; on a sized integer at its width, `k` in 0..bits-1, `shift_right` arithmetic for signed types ([integers.md](integers.md)) | both |
| `wrapping_add`, `wrapping_sub`, `wrapping_mul` | two's-complement arithmetic, for hashes and generators; on a sized integer at its width | both |
| `T.from`, `T.narrow`, `T.try_from`, `T.wrapping_from`, `T.saturating_from`, `T.parse`, `T.MIN`, `T.MAX` | integer conversions and limits for `Int` and `Int8` .. `UInt64` ([integers.md](integers.md)) | both |
| `floor`, `ceil`, `round`, `sqrt`, `pow(y)`, `clamp`, `is_nan`, `to_int` on Float64 | | both |
| `d.to_millis()`, `d.plus(e)`, `d.minus(e)` on Duration; `n.seconds`, `n.millis`, `n.minutes` | checked | both |

## Capabilities

A capability is a value from `sys` (or a fake); functions that do not receive one cannot do the effect,
and contracts cannot use one (`M0501`).

| Capability | Functions | Backends |
| --- | --- | --- |
| `Clock` (`sys.clock`, `Clock.fake(unix_ms)`) | `now() -> Instant`, `ticks() -> Duration` (monotonic), `sleep(d)`, `advance(d)` (fake clocks only; `sleep` on a fake clock advances it) | interpreter |
| `Rng` (`sys.rng` seeded from the OS, `Rng.seeded(n)` deterministic PCG32) | `int_in(lo, hi)` (inclusive, unbiased), `float()` in `[0, 1)`, `next_u32()`, `shuffle(xs)`, `choice(xs) -> Option[T]`; copies share one stream | interpreter |
| `Fs` / `FsRead` (`sys.fs`, `Fs.fake()` in memory) | `read_text` (`IoError`), `read_bytes`, `exists`, `list_dir` (sorted), `metadata -> FileInfo`, `under(path)`; on `Fs` also `write_text`, `append_text`, `create_dir_all`, `remove_file`, `rename`, `read_only()`; errors are `FsError` | interpreter (`read_text` on `FsRead`: both) |
| `Env` (`sys.env`, `Env.fake(pairs)`) | `get(name) -> Option[String]`, `vars()` (sorted) | interpreter |
| `Net` (`sys.net`) | `only(host)`, `only_port(p)`, `connect`, `listen`, `udp`, `tls_connect`, `tls_connect_with`, `tls_listen`; sockets and `std.http` are described in [net.md](net.md), TLS and HTTPS in [tls.md](tls.md) | interpreter, C and LLVM backends on Unix (`net.c`, `tls.c`); not wasm (`M1205`) |
| `Process` (`sys.process`) | `run(cmd, args) -> Result[ProcessOutput, IoError]` (status, stdout, stderr), `exit(code)` | interpreter |

`fs.under(path)` returns a capability of the same kind rooted at `path`. Every path given to it is
relative to that root; absolute paths and `..` components are refused with `FsEscapes(path)`, and on the
real file system the deepest existing ancestor of the target, symlinks resolved, must lie inside the root
(a symlink pointing out is refused too). `under` can be applied again to narrow further.

## Modules written in Mizan

| Module | Items | Backends |
| --- | --- | --- |
| `std.fs` | `FsError` (`FsNotFound`, `FsDenied`, `FsExists`, `FsEscapes`, `FsOther(path, message)`), `FileInfo { size, is_dir }` | types only |
| `std.process` | `ProcessOutput { status, stdout, stderr }` | types only |
| `std.time` | `Instant { unix_millis }` with `plus`, `minus`, `since`, `to_datetime`, `format_iso`; `DateTime` (UTC civil time) with `from_unix_millis`, `from_unix_seconds`, `to_unix_millis`, `to_unix_seconds`, `to_instant`, `date`, `format_iso` (`2026-12-20T18:40:00Z`, `.mmm` when non-zero), `parse_iso` (date, or date-time with `Z` or `+hh:mm`, fractions to milliseconds); `Date` with `from_days`, `days_since_epoch`, `add_days`, `weekday` (1 = Monday), `is_leap_year`, `days_in_month`, `format_iso`, `parse_iso` | both |
| `std.json` | `Json` = `JsonNull`, `JsonBool(b)`, `JsonInt(n)`, `JsonNum(n: Float64)`, `JsonStr(s)`, `JsonArr(items)`, `JsonObj(fields: List[(String, Json)])` (ordered); `Json.parse(text) -> Result[Json, JsonError { message, offset }]` (RFC 8259: escapes, surrogate pairs, no leading zeros, depth limit 500; integers that overflow become `JsonNum`); `stringify()`, `pretty()` (2-space indent); `get(key)`, `at(i)`, `as_str`, `as_int`, `as_float`, `as_bool`, `as_list`, `is_null` | both |
| `std.regex` | `Regex.compile(pattern) -> Result[Regex, RegexError { message, offset }]`; `is_match`, `find -> Option[Match { start, end, text }]`, `find_all`, `captures -> Option[List[Option[String]]]` (group 0 first), `replace_all(text, replacement:)` with `$0`..`$9` and `$$`, `split`. Syntax: literals, `.`, `[a-z]`, `[^...]`, `\d \w \s \D \W \S`, `^`, `$`, groups `(...)`, `(?:...)`, `|`, `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}` (up to 1000), lazy `?` suffix. Matching is a Pike VM: time is O(pattern x text), no backtracking (`(a?){30}a{30}` on 30 `a`s is instant) | both |
| `std.log` | `LogLevel` (`LogDebug`, `LogInfo`, `LogWarn`, `LogError`); `Logger.new(out, level:)`, `with_clock(clock)` (adds ISO timestamps), `debug`, `info`, `warn`, `error`, `log(level, message:)`, `enabled(level)` | interpreter (tested) |
| `std.tls` | `TlsError` (`TlsNet`, `TlsCertificate(kind, detail)`, `TlsAlert`, `TlsProtocol`, `TlsConfig`, `TlsClientFailed`) with `code`, `message`; `TlsClientConfig` (`system()`, `trusting(ca_pem)`, `with_server_name`, `with_alpn`), `TlsServerConfig` (`new(cert_chain_pem, key_pem:)`, `with_alpn`); the streams are described in [tls.md](tls.md) | types on every backend; streams in the interpreter and native builds |

Other import tables: `std.time.{Clock, Duration}`, `std.rand.{Rng}`, `std.env.{Env}`,
`std.process.{Process}`, `std.collections.{Set, Map, List}`, `std.math`, `std.test.{Fs, Clock, Rng, Env}`.

## Test fakes (`std.test`)

`Fs.fake()` (an in-memory file system with directories), `Clock.fake(unix_ms)` (moves only by `advance`
or `sleep`), `Rng.seeded(n)` and `Env.fake(pairs)` have the same types as the real capabilities, so code
under test takes them unchanged, in `test` blocks or in `main`.

## Not yet

`Bytes`, TLS 1.2, `toml`, `csv`, `unicode` normalization, `crypto`, the
`Spawn` capability, Unicode classes in regexes, word boundaries,
backreferences (never: they need backtracking). Of the Mizan-written modules, parts of `std.bigint`,
`std.time` and `std.decimal` are proved (see "What is proved" below); the others are not.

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
| `compare(o) -> Int` (-1/0/1), `eq(o)`, `is_zero()` | |

`import std.decimal.{Decimal, Rounding}` gives exact decimals: a `BigInt` unscaled value and a
`scale` in `0..=38` (value = unscaled / 10^scale). `Rounding` is `HalfEven`, `HalfUp`, `Down`
(toward zero) or `Up` (away from zero).

| Function | Description |
| --- | --- |
| `Decimal.parse("12.340") -> Result[Decimal, String]`, `Decimal.from_int(x)` | `[+-][digits][.digits][(e|E)[+-]digits]`, at least one digit, e.g. `.5`, `1.2e5`, `1.25E-3`; more than 38 digits after the point, or an exponent above 1000, is an error |
| `to_string()` | keeps the scale (`"12.340"`) |
| `add`, `sub`, `neg` | exact, at the larger scale |
| `mul(o) -> Result[Decimal, String]` | exact; the scales add, and a sum above 38 is an error |
| `div(o, scale:, mode:) -> Result[Decimal, String]` | rounded to `scale` (`requires 0..=38`); `Err` on division by zero |
| `round(scale, mode:)` | to any scale `0..=38`; growing the scale is exact |
| `compare(o)`, `eq(o)`, `is_zero()` | by value: `1.5` equals `1.50` |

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

No numeric correctness is proved for decimals. Not annotated: `parse` (`codes()`), `from_int` (calls
`BigInt.from`, which verified code cannot), `to_string` (`pad_left`), `div` and `round` (their
rounding helper takes apart a tuple).
