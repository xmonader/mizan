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
| `std.csv` | `Csv.parse(text) -> Result[List[List[String]], CsvError]`, `Csv.parse_with(text, opts:)`, `Csv.parse_maps(text)` and `parse_maps_with(text, opts:)` (first row = names, `List[Map[String, String]]`; duplicate names and width mismatches are errors), `Csv.stringify(rows)` and `stringify_with(rows, opts:)`; `CsvOptions { delimiter, same_width }` (delimiter one character other than `"`, LF, CR; panics otherwise); `CsvError { message, line, column }` (1-based line and column of the character that caused it). RFC 4180: quoted fields, `""`, CRLF or LF, a missing final newline, a leading BOM. Empty text has no rows; a blank line is a row of one empty field. Writing quotes a field only when it holds the delimiter, a quote or a line break, or when it is the only field and empty; rows end with CRLF; a row with no fields cannot be written (panics). Linear in the text | both |
| `std.path` | methods on `Path` (import `std.path.{path_separator}` to load them): `join(other)`, `parent() -> Option[Path]`, `file_name()`, `stem()`, `extension()` (`Option[String]`), `with_extension(ext)`, `components() -> List[String]`, `is_absolute()`, `normalize()`, `relative_to(base) -> Option[Path]`; lexical POSIX, see the table below | both |
| `std.tls` | `TlsError` (`TlsNet`, `TlsCertificate(kind, detail)`, `TlsAlert`, `TlsProtocol`, `TlsConfig`, `TlsClientFailed`) with `code`, `message`; `TlsClientConfig` (`system()`, `trusting(ca_pem)`, `with_server_name`, `with_alpn`), `TlsServerConfig` (`new(cert_chain_pem, key_pem:)`, `with_alpn`); the streams are described in [tls.md](tls.md) | types on every backend; streams in the interpreter and native builds |

Other import tables: `std.time.{Clock, Duration}`, `std.rand.{Rng}`, `std.env.{Env}`,
`std.process.{Process}`, `std.collections.{Set, Map, List}`, `std.math`, `std.test.{Fs, Clock, Rng, Env}`.

## Test fakes (`std.test`)

`Fs.fake()` (an in-memory file system with directories), `Clock.fake(unix_ms)` (moves only by `advance`
or `sleep`), `Rng.seeded(n)` and `Env.fake(pairs)` have the same types as the real capabilities, so code
under test takes them unchanged, in `test` blocks or in `main`.

## Not yet

`Bytes`, TLS 1.2, `toml`, `unicode` normalization, `crypto`, the
`Spawn` capability, Unicode classes in regexes, word boundaries,
backreferences (never: they need backtracking). The Mizan-written modules are not yet `@proved`.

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
