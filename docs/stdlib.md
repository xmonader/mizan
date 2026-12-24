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
| `Clock` (`sys.clock`, `Clock.fake(unix_ms)`) | `now() -> Instant`, `ticks() -> Duration` (monotonic), `sleep(d)`, `advance(d)` (fake clocks only; `sleep` on a fake clock advances it) | every backend |
| `Rng` (`sys.rng` seeded from the OS, `Rng.seeded(n)` deterministic PCG32) | `int_in(lo, hi)` (inclusive, unbiased), `float()` in `[0, 1)`, `next_u32()`, `bytes(n) -> Bytes`, `shuffle(xs)`, `choice(xs) -> Option[T]`; copies share one stream; a seeded stream is the same in every backend | every backend (wasm: `random_get`) |
| `Fs` / `FsRead` (`sys.fs`, `Fs.fake()` in memory) | see [std.fs](#stdfs) | interpreter, C and LLVM; wasm reads only (`read_text`, `read_bytes`, `read_lines`; the rest is `M1206`); `Fs.fake()` interpreter only |
| `Env` (`sys.env`, `Env.fake(pairs)`) | `get(name) -> Option[String]`, `vars()` (sorted) | every backend; `sys.env` is `M1207` on wasm (a module is given no environment), `Env.fake` works there |
| `Net` (`sys.net`) | `only(host)`, `only_port(p)`, `connect`, `listen`, `udp`, `tls_connect`, `tls_connect_with`, `tls_listen`; sockets (`read`, `read_bytes`, `read_exact_bytes`, `write_bytes`, ...) and `std.http` are described in [net.md](net.md), TLS and HTTPS in [tls.md](tls.md) | interpreter, C and LLVM backends on Unix (`net.c`, `tls.c`); not wasm (`M1205`) |
| `Process` (`sys.process`) | `run(cmd, args) -> Result[ProcessOutput, IoError]` (status, stdout, stderr), `exit(code)` | `exit`: every backend; `run`: interpreter |
| `Out` (`sys.out`, `sys.err`) | `print_line(s)`, `print(s)`, `is_terminal()` (false on wasm) | every backend |
| `Stdin` (`sys.stdin`) | `read_line() -> Option[String]` (without the line ending; `None` at the end), `lines()` (the rest, split like `String.lines`), `read_all()`, `read_bytes()` | every backend |
| `Args` (`sys.args`) | `all()` (without the program name), `positional()`, `flag(name)` (`--name v` or `--name=v`), `has(name)`, `len()`; [std.cli](#stdcli) parses `all()` into flags, options and subcommands | every backend |

`fs.under(path)` returns a capability of the same kind rooted at `path`. Every path given to it is
relative to that root; absolute paths and `..` components are refused with `FsEscapes(path)`, and on the
real file system the deepest existing ancestor of the target, symlinks resolved, must lie inside the root
(a symlink pointing out is refused too). `under` can be applied again to narrow further.

## Modules written in Mizan

| Module | Items | Backends |
| --- | --- | --- |
| `std.process` | `ProcessOutput { status, stdout, stderr }` | types only |
| `std.time` | `Instant { unix_millis }` with `plus`, `minus`, `since`, `to_datetime`, `format_iso`; `DateTime` (UTC civil time) with `from_unix_millis`, `from_unix_seconds`, `to_unix_millis`, `to_unix_seconds`, `to_instant`, `date`, `format_iso` (`2026-12-20T18:40:00Z`, `.mmm` when non-zero), `parse_iso` (date, or date-time with `Z` or `+hh:mm`, fractions to milliseconds); `Date` with `from_days`, `days_since_epoch`, `add_days`, `weekday` (1 = Monday), `is_leap_year`, `days_in_month`, `format_iso`, `parse_iso` | both |
| `std.json` | `Json` = `JsonNull`, `JsonBool(b)`, `JsonInt(n)`, `JsonNum(n: Float64)`, `JsonStr(s)`, `JsonArr(items)`, `JsonObj(fields: List[(String, Json)])` (ordered); `Json.parse(text) -> Result[Json, JsonError { message, offset }]` (RFC 8259: escapes, surrogate pairs, no leading zeros, depth limit 500; integers that overflow become `JsonNum`); `stringify()`, `pretty()` (2-space indent); `get(key)`, `at(i)`, `as_str`, `as_int`, `as_float`, `as_bool`, `as_list`, `is_null` | both |
| `std.regex` | `Regex.compile(pattern) -> Result[Regex, RegexError { message, offset }]`; `is_match`, `find -> Option[Match { start, end, text }]`, `find_all`, `captures -> Option[List[Option[String]]]` (group 0 first), `replace_all(text, replacement:)` with `$0`..`$9` and `$$`, `split`. Syntax: literals, `.`, `[a-z]`, `[^...]`, `\d \w \s \D \W \S`, `^`, `$`, groups `(...)`, `(?:...)`, `|`, `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}` (up to 1000), lazy `?` suffix. Matching is a Pike VM: time is O(pattern x text), no backtracking (`(a?){30}a{30}` on 30 `a`s is instant) | both |
| `std.log` | `LogLevel` (`LogDebug`, `LogInfo`, `LogWarn`, `LogError`); `Logger.new(out, level:)`, `with_clock(clock)` (adds ISO timestamps), `debug`, `info`, `warn`, `error`, `log(level, message:)`, `enabled(level)` | interpreter (tested) |
| `std.tls` | `TlsError` (`TlsNet`, `TlsCertificate(kind, detail)`, `TlsAlert`, `TlsProtocol`, `TlsConfig`, `TlsClientFailed`) with `code`, `message`; `TlsClientConfig` (`system()`, `trusting(ca_pem)`, `with_server_name`, `with_alpn`), `TlsServerConfig` (`new(cert_chain_pem, key_pem:)`, `with_alpn`); the streams are described in [tls.md](tls.md) | types on every backend; streams in the interpreter and native builds |
| `std.bytes` | `Bytes`, loaded into every program; see [Bytes](#bytes) | every backend |
| `std.fs` | `FsError` (`FsNotFound`, `FsDenied`, `FsExists`, `FsEscapes`, `FsOther(path, message)`) with `path()` and `message()`, `FileInfo { size, is_dir, modified }`, `TempDir { path, fs }`; see [std.fs](#stdfs) | every backend |
| `std.path` | methods of `Path`; see [std.path](#stdpath) | every backend |
| `std.csv` | `Csv`, `CsvTable`, `CsvError`; see [std.csv](#stdcsv) | every backend |
| `std.toml` | `Toml`, `TomlError`; see [std.toml](#stdtoml) | every backend |
| `std.time` (zones) | `TimeZone`, `ZonedDateTime`, `format`/`parse_format`, calendar arithmetic, `format_duration`/`parse_duration`; see [Time zones](#stdtime-time-zones-formatting-calendar-arithmetic) | every backend (`TimeZone.local` needs `Env`: not on wasm) |
| `std.compress` | `deflate`, `inflate`, `zlib_compress`, `zlib_decompress`, `gzip_compress`, `gzip_decompress`; see [std.compress](#stdcompress) | every backend |
| `std.crypto` | `HashAlg`, `hash`, `sha256`, `sha512`, `hmac`, `hkdf`, `hkdf_extract`, `hkdf_expand`, `constant_time_eq`, `random_bytes`, `crc32`, `fnv1a64`; see [std.crypto](#stdcrypto) | every backend |
| `std.uuid` | `Uuid` (versions 4 and 7, parse and print); see [std.uuid](#stduuid) | every backend |
| `std.cli` | `Cli`, `CliMatches`, `CliError`; see [std.cli](#stdcli) | every backend |
| `std.term` | `Term`, `strip_ansi`, `visible_len`; see [std.term](#stdterm) | every backend |

Other import tables: `std.time.{Clock, Duration}`, `std.rand.{Rng}`, `std.env.{Env}`,
`std.process.{Process}`, `std.collections.{Set, Map, List}`, `std.math`, `std.test.{Fs, Clock, Rng, Env}`.

## Test fakes (`std.test`)

`Fs.fake()` (an in-memory file system with directories), `Clock.fake(unix_ms)` (moves only by `advance`
or `sleep`), `Rng.seeded(n)` and `Env.fake(pairs)` have the same types as the real capabilities, so code
under test takes them unchanged, in `test` blocks or in `main`.

## Not yet

TLS 1.2, Unicode normalization, the `Spawn` capability, `Float32` (see below), a streaming
file reader (`read_lines` reads the whole file), `Process.run` in compiled programs, terminal input
modes (raw keys, window size), public-key signatures in `std.crypto` (only inside `std.tls`), Unicode classes in regexes, word boundaries,
backreferences (never: they need backtracking). The Mizan-written modules are not yet `@proved`.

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

## Bytes

`Bytes` is an immutable sequence of bytes, loaded into every program like `String`. At run time it is a
`List[UInt8]`, so `Bytes.from(xs)` and `b.value` convert without copying. `b[i]` is a `UInt8` and panics
out of range.

| Item | Meaning |
| --- | --- |
| `Bytes.empty()`, `Bytes.from_ints(xs)` (panics outside 0..=255), `s.to_bytes()` (UTF-8) | build |
| `Bytes.from_hex(s)`, `Bytes.from_base64(s)`, `Bytes.from_base64_url(s)` -> `Result[Bytes, String]` | decode (hex in either case; base64 padding checked; URL form with or without padding) |
| `len`, `is_empty`, `get(i) -> Option[UInt8]`, `slice(a, b)`, `concat(other)`, `starts_with`, `ends_with`, `find(needle) -> Option[Int]` | inspect |
| `to_list` (`List[UInt8]`), `to_ints` (`List[Int]`), `to_hex`, `to_base64`, `to_base64_url` | convert |
| `to_text() -> Result[String, String]` (`invalid UTF-8 at byte n`), `to_text_lossy()` (U+FFFD for bad sequences) | text |
| `digest(alg)` (`"sha256"`, `"sha384"`, `"sha512"`, `"sha1"`, `"md5"`), `hmac(alg, key)`, `crc32`, `adler32`, `fnv1a64`, `ct_eq` (constant time) | checks; [std.crypto](#stdcrypto) wraps them with an enum |

Sockets have `read_bytes(n)`, `read_exact_bytes(n)` and `write_bytes(b)` ([net.md](net.md)); `fs.read_bytes`,
`write_bytes`, `append_bytes` and `sys.stdin.read_bytes()` use `Bytes` too. Tests: `tests/stdlib/110`-`115`.

## std.fs

Methods of `Fs` (read and write) and `FsRead` (`fs.read_only()`). Every path is a `Path`
(`Path.from("a.txt")`); errors are `FsError` unless noted.

| Method | Result |
| --- | --- |
| `read_text(p)` | `Result[String, IoError]` |
| `read_bytes(p)` | `Bytes` |
| `read_lines(p)` | `List[String]`, split like `String.lines` (`\n` or `\r\n`, no final empty line); text that is not UTF-8 is `FsOther(path, "stream did not contain valid UTF-8")`. The whole file is read first |
| `exists(p)` | `Bool` |
| `list_dir(p)` | the names in a directory, sorted |
| `walk(p)` | every path below `p`, depth first, children sorted |
| `glob(pattern)` | the paths matching `*`, `?`, `[a-z]`, `[!x]` and `**` (any number of components), sorted |
| `metadata(p)` | `FileInfo { size, is_dir, modified: Instant }` |
| `under(p)` | a capability of the same kind rooted at `p` (below) |
| `write_text(p, s)`, `append_text(p, s)`, `write_bytes(p, b)`, `append_bytes(p, b)` | `Fs` only |
| `create_dir(p)`, `create_dir_all(p)`, `remove_file(p)`, `remove_dir(p)` (empty), `remove_all(p)`, `rename(a, b)`, `copy(a, b)` | `Fs` only |
| `temp_dir(prefix) -> TempDir { path, fs }`, `temp_file(prefix) -> Path` | `Fs` only; a new directory or empty file in the system's temporary directory |

The C and LLVM backends run the same operations (`fs.c`) with the same results and messages. On wasm only
`read_text`, `read_bytes` and `read_lines` compile (through directories preopened with `wasmtime --dir`); the
rest is `M1206`. `Fs.fake()` is interpreter-only (`M1004` and `M1304` in the backends). Tests:
`tests/stdlib/40`-`43`, `116`, `117`, `128`, `129`.

## std.path

Methods of `Path` that take paths apart and put them together without touching the file system (POSIX
rules, `/` separates components): `join(child)` (an absolute child replaces the path), `parent()` (`a` ->
`.`, `/a` -> `/`), `file_name()`, `extension()` (with its dot: `.gz` of `a.tar.gz`; empty for `.bashrc`),
`stem()`, `with_extension(ext)` (`md` or `.md`; empty removes it), `normalize()` (no `.`, no empty
components, `..` folded where it can be), `is_absolute()`, `components()` (`/` first for an absolute path),
`relative_to(base) -> Result[Path, String]` (lexical; both absolute or both relative) and
`matches(pattern)` (the glob syntax of `fs.glob`). Test: `tests/stdlib/118`.

## std.csv

RFC 4180 comma-separated values. `Csv.standard()` (comma, `\n`), `Csv.tsv()`, `with_delimiter(d)` (one
character other than `"`, `\r` or `\n`; anything else breaks the contract) and `with_crlf()` (write `\r\n`)
pick the dialect; the reader accepts both line endings.

- `parse(text) -> Result[List[List[String]], CsvError { message, line, column }]`: every record; quoted
  fields may hold delimiters, quotes (`""`) and line breaks. Records may differ in length.
- `parse_table(text) -> Result[CsvTable { header, rows }, CsvError]`: the first record is the header; a row
  of another length, an empty text and a repeated column name are errors.
- `format_row(row)`, `write(rows)`, `write_table(t)`: fields are quoted only where needed; a record that
  is one empty field is written `""` so that it reads back.
- `CsvTable`: `column(name) -> Option[Int]`, `get(row, column)`, `values(column)`, `records()` (each row as
  a `Map`), `CsvTable.from_records(header, records)` (a missing column is an empty field).

Test: `tests/stdlib/119`.

## std.toml

TOML 1.0. `Toml.parse(text) -> Result[Toml, TomlError { message, line, column }]` enforces the table rules
(no key or table defined twice, inline tables closed, arrays of tables) and gives a `TomlTable`. Values are
`TomlStr(s)`, `TomlInt(n)`, `TomlFloat(x)` (with `inf` and `nan`), `TomlBool(b)`, `TomlDateTime(text)`,
`TomlArr(items)` and `TomlTable(fields)` (ordered). A date-time keeps its text, with the separator written
`T` and `z` written `Z`; `as_datetime()` converts an offset date-time to UTC `DateTime`.

Accessors: `get(key)`, `lookup(keys)` (an integer key indexes an array), `keys()`, `as_table`, `as_str`,
`as_int`, `as_float` (an integer converts), `as_bool`, `as_list`, `as_datetime`. `to_toml()` writes a table
as a document (`[table]` and `[[array]]` sections, plain values first) that parses back to an equal value;
`to_inline()` writes any value inline. `tests/formats/toml` compares 62 valid and invalid documents with
Python's `tomllib`, in the interpreter and in native builds. Test: `tests/stdlib/120`.

## std.time: time zones, formatting, calendar arithmetic

`TimeZone` holds the transitions of a TZif file (RFC 8536, versions 1 to 4) and, for later instants, its
POSIX rule.

- Making one: `TimeZone.utc()`, `fixed(offset_seconds)`, `from_posix("CET-1CEST,M3.5.0,M10.5.0/3")`,
  `from_tzif(name, bytes)`, `load(fs, "Europe/Berlin")` (reads `/usr/share/zoneinfo/<name>` through an
  `FsRead`), `local(fs, env)` (`TZ` as a zone name, `:name`, an absolute TZif path or a POSIX rule, else
  `/etc/localtime`, else UTC). All return `Result[TimeZone, String]` except `utc` and `fixed`.
- Using one: `offset_at(instant)` (seconds east of UTC), `is_dst_at`, `abbreviation_at`,
  `to_local(instant) -> ZonedDateTime { local, offset, abbreviation }`, `from_local(datetime)` (a time in a
  gap moves forward, one in an overlap takes the earlier offset, like Python's `zoneinfo` with `fold=0`),
  `now(clock)`.
- `ZonedDateTime`: `to_instant`, `to_utc`, `format_iso` (`2026-03-29T03:30:00+02:00`), `format(pattern)`,
  `ZonedDateTime.parse_iso(text)`, `ZonedDateTime.parse_format(text, pattern)`.
- `DateTime.format(pattern)`, `DateTime.parse_format(text, pattern)` and `Instant.format(pattern)` use
  `strftime` directives: `%Y %y %m %d %e %j %H %I %M %S %L` (milliseconds) `%p %a %A %b %B %u` (1 = Monday)
  `%w` (0 = Sunday) `%z` (`+hhmm`) `%:z` (`+hh:mm`) `%Z %s %F %T %%`. Names are English.
- Calendar arithmetic: `Date.add_months(n)` and `add_years(n)` clamp to the end of the month (January 31
  plus one month is February 28 or 29), `days_until(other)`, `day_of_year()`, `iso_week() -> (year, week)`,
  `at(hour, minute, second) -> DateTime`; `DateTime.plus(d)`, `minus(d)`, `add_days(n)`, `add_months(n)`,
  `with_millis(ms)`, `since(earlier) -> Duration`; `Instant.to_unix_seconds`, `Instant.from_unix_seconds`.
- Durations as text: `format_duration(d)` (`1h2m3.5s`, `250ms`, `0s`, a leading `-` when negative) and
  `parse_duration(text)` (also `d`, fractions on any unit such as `1.5h`, and several parts like `2h30m`;
  whole milliseconds).

`tests/formats/tz_offsets` compares 140 instants in ten zones with Python's `zoneinfo`. Test:
`tests/stdlib/121` (with TZif files in `tests/stdlib/data/tz`).

## std.compress

DEFLATE (RFC 1951) and its zlib (RFC 1950) and gzip (RFC 1952) wrappings, written in Mizan:
`deflate(data, level:)`, `inflate(data, max_output:)`, `zlib_compress(data, level:)`,
`zlib_decompress(data, max_output:)`, `gzip_compress(data, level:)` (one member, no name, time 0) and
`gzip_decompress(data, max_output:)` (every member, concatenated; CRC-32 and length checked). `level` is 0
(stored) to 9; the encoder uses LZ77 with hash chains and picks, per block, the smallest of a dynamic
Huffman code, the fixed code and a stored copy. `max_output` bounds what a hostile input can expand to;
the decoders return `Err(message)` for bad or truncated data. Output is checked against Python's `zlib`
and `gzip` in both directions (`tests/formats/compress_check`). It is plain Mizan code, so it is much
slower than zlib, most of all in the interpreter. Test: `tests/stdlib/122`.

## std.crypto

Hashes and keyed functions over `Bytes`, using the run time's own digests (the SHA-2 code that `std.tls`
uses). `HashAlg` is `Sha256`, `Sha384`, `Sha512`, and, for old formats only, `Sha1` and `Md5`, with
`name()` and `size()`.

`hash(alg, data:)`, `sha256(data)`, `sha512(data)`, `hmac(alg, key:, message:)`, `hkdf_extract(alg, salt:,
ikm:)`, `hkdf_expand(alg, prk:, info:, length:)` and `hkdf(alg, ikm:, salt:, info:, length:)` (RFC 5869;
`Err` when `length` exceeds 255 hash lengths), `constant_time_eq(a, b:)`, `random_bytes(rng, n:)` (pass
`sys.rng` for key material, never a seeded `Rng`), `crc32(data)` and `fnv1a64(data)` (not cryptographic).
Checked against HMAC-SHA-256 values and RFC 5869 test cases 1 and 3. No ciphers, signatures or password hashing yet. Test:
`tests/stdlib/123`.

## std.uuid

RFC 9562 UUIDs: `Uuid { bytes }` with `Uuid.nil()`, `Uuid.v4(rng)` (122 random bits),
`Uuid.v7(clock, rng:)` (48 bits of Unix milliseconds, then random bits, so later values sort later; within
one millisecond the order is random), `Uuid.from_bytes(b)`, `Uuid.parse(text)` (the `8-4-4-4-12` form in
either case, optionally in braces or after `urn:uuid:`), `to_string()` (lower case), `version()` and
`unix_millis() -> Option[Int]` (version 7). Test: `tests/stdlib/124`.

## std.cli

A command-line parser. Parsing is a pure function of a list of strings (`sys.args.all()`), so it needs no
capability and tests need no process.

```
import std.cli.{Cli, CliMatches, CliError}

fn app() -> Cli {
  Cli.new("tool", about: "A small tool.")
    .flag("verbose", short: "v", help: "say more")
    .option_default("color", short: "c", help: "auto, always or never", default: "auto")
    .command(Cli.new("add", about: "add files").option("tag", short: "t", help: "a tag").positional("file", help: "the file").rest("more", help: "more files"))
}

fn main(sys: System) {
  match app().parse(sys.args.all()) {
    Err(e) => {
      let _ = if e.is_help() { sys.out.print(e.text()) } else { sys.err.print_line(e.text()) }
      sys.process.exit(e.exit_code())
    }
    Ok(m) => {
      let _ = sys.out.print_line("${m.command_name()} ${m.arg("file")} ${m.rest} ${m.count("verbose")}")
    }
  }
}
```

- Building: `Cli.new(name, about:)`, `flag(name, short:, help:)` (no value; may repeat), `option(...)`
  (a value), `option_default(..., default:)`, `option_required(...)`, `positional(name, help:)` (required,
  in order), `rest(name, help:)` (any number more), `command(sub)` (a command with subcommands needs one).
  `short` is one character or `""`.
- Syntax accepted: `--name`, `--name value`, `--name=value`, `-n value`, `-nvalue`, grouped short flags
  (`-vvq`, `-qp 8080`), `--` (everything after it is positional), `-h`/`--help` anywhere. Options of a
  command apply to its subcommands too and may come before or after the subcommand name.
- `parse(args) -> Result[CliMatches, CliError]`. `CliMatches`: `command` (the subcommand path),
  `command_name()` (`"remote add"`), `has(name)`, `count(name)` (`-vvv` is 3), `value(name)` (the last value
  or the default), `value_or(name, fallback:)`, `values_of(name)` (every value of a repeated option),
  `arg(name)`, `rest`.
- `CliError` is `CliHelp(text)` (exit 0, print to standard output) or `CliUsage(message, usage)` (exit 2,
  print to standard error); `text()`, `exit_code()` and `is_help()` do the usual thing. Messages name the
  problem: `unknown option `--colr` (did you mean `--color`?)`, `unknown command `lst` (did you mean
  `list`?)`, `option `--port` is required`, `option `-t` (`--tag`) needs a value`, `flag `--all` does
  not take a value`, `missing argument <file>`, `unexpected argument `x``, `a command is needed`.
  Suggestions use edit distance up to 2.
- `help()` and `--help` print the about line, a usage line, the commands, arguments and options (with
  defaults and `(required)`) in aligned columns.

Not yet: typed values (parse them with `Int.parse` and friends), environment-variable fallbacks, option
groups and mutually exclusive options, shell completions. Tests: `tests/stdlib/126`, `127`.

## std.term

ANSI colors that turn themselves off when they are not wanted. `Term { color: Bool }`:

- `Term.detect(out, env:)`: off when `NO_COLOR` is set (any value), else on when `FORCE_COLOR` is set to
  anything but `0`, else off when `TERM=dumb`, else on exactly when `out.is_terminal()`.
- `Term.choose(choice, out:, env:)` for a `--color` option: `always`, `never` or `auto` (`detect`), and
  `Err` for anything else. `Term.plain()` and `Term.colored()` force it.
- Styles: `bold`, `dim`, `italic`, `underline`, `inverse`, colors `black`, `red`, `green`, `yellow`, `blue`,
  `magenta`, `cyan`, `white`, `gray`, `color256(s, n:)`, `rgb(s, r:, g:, b:)` (clamped to 0..=255) and
  `paint(s, code:)` for any SGR code (`"1;31"`). Each wraps the text and resets after it; without color it
  returns the text unchanged.
- `strip_ansi(s)` removes CSI and OSC escape sequences; `visible_len(s)` counts what is left (one column
  per character; wide characters are not measured).

`Out.is_terminal()` is `isatty` in native builds and always false on wasm. Not yet: reading keys in raw
mode, the window size, cursor movement. Test: `tests/stdlib/130`.

## Float32

Not done. `Float32` needs its own type in the checker, the interpreter's values, both code generators and
the formatting of results (shortest round-trip printing at 32 bits), which is more than this round could do
with tests across every backend. `Float64` is the only floating-point type; `Float32` in a program is an
unknown type (`M0102`).
