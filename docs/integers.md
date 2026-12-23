# Integers

Mizan has one general integer type, `Int` (64-bit signed, checked), and eight sized machine
integer types. Each sized type has its own width and signedness in every backend.

| Type | Width | Range | C type (FFI) |
| --- | --- | --- | --- |
| `Int8` | 8 | -128..=127 | `int8_t` |
| `Int16` | 16 | -32768..=32767 | `int16_t` |
| `Int32` | 32 | -2147483648..=2147483647 | `int32_t` |
| `Int64` | 64 | -9223372036854775808..=9223372036854775807 | `int64_t` |
| `UInt8` | 8 | 0..=255 | `uint8_t` |
| `UInt16` | 16 | 0..=65535 | `uint16_t` |
| `UInt32` | 32 | 0..=4294967295 | `uint32_t` |
| `UInt64` | 64 | 0..=18446744073709551615 | `uint64_t` |
| `Int` | 64 | same as `Int64` | (`CInt`, `CLong`, `CSize` in FFI) |

`Int64` and `Int` have the same range but are different types. Until v0.7 the sized types were
prelude range refinements of `Int` (docs/types-v05.md); they are now distinct types, and
`UInt64` covers its full range.

## Literals

An integer literal takes the type it is used at: `let b: UInt8 = 200`, `f(x: 7)` where the
parameter is `Int16`, `x + 1` where `x: UInt32`, `1 + x` too, and `let a: UInt8 = 200 + 50`.
It is checked against that type's range at compile time (M0301). With no sized type in sight a
literal is an `Int`; a literal above `Int`'s range is an error unless it is used as a `UInt64`
(M0301). An integer literal argument whose parameter type is still being inferred is read after
the other arguments, so `xs.fold(0, fn(s: Int32, v: Int32) -> Int32 => s + v)` reads `0` as
`Int32`, and a sized result type fixes a generic call's type parameters
(`let x: Int8 = id(-5)`).

Literals may be written in decimal, hexadecimal (`0xFF`), binary (`0b1010`) or octal (`0o17`),
with `_` between digits. `mizan fmt` keeps the spelling.

`Int8.MIN`, `Int8.MAX`, ..., `UInt64.MAX`, and `Int.MIN` and `Int.MAX` are the limits.

## No implicit conversions

Two different integer types never mix, in operators, assignments, arguments or returns (M0304).
The message says how to convert:

```
error[M0304]: no implicit conversion from `Int16` to `Int32`; convert explicitly, for example with
`Int32.from(value)` (every `Int16` fits in `Int32`)
```

| Conversion | Result | When the value does not fit |
| --- | --- | --- |
| `T.from(x)` | `T` | not allowed: accepted only when every value of `x`'s type fits in `T` (M0302 otherwise). A refinement of `Int` counts by its range, so `UInt64.from(n)` with `n: Nat` is accepted |
| `T.narrow(x)` | `T` | panics: `300 is outside the range of Int8 (-128..=127)` |
| `T.try_from(x)` | `Result[T, String]` | `Err` with the same message |
| `T.wrapping_from(x)` | `T` | keeps the low bits (two's complement): `Int8.wrapping_from(200)` is `-56` |
| `T.saturating_from(x)` | `T` | clamps: `UInt8.saturating_from(-5)` is `0` |
| `T.parse(text)` | `Result[T, String]` | `Err("65536 is outside the range of UInt16 (0..=65535)")`, or `Err("invalid integer: ...")` |

`T` is any sized type or `Int`, and `x` any integer (`Int`, a refinement of it, or a sized type).
`x.to_float()` converts to `Float64`. Conversions are called directly; to pass one as a function
value, wrap it in a lambda (`xs.map(fn(v: Int) -> UInt8 => UInt8.narrow(v))`).

## Arithmetic

| Operators | On | Meaning |
| --- | --- | --- |
| `+ - * / %` | `Int`, sized | checked at the type's width: overflow panics, `integer overflow: 127 + 1 (Int8)` |
| `+| -| *|` | `Int`, sized | saturating: the exact result clamped to the type's range |
| `+% -% *%` | `Int`, sized | wrapping: the exact result modulo 2^bits, in the type's range |
| unary `-` | `Int`, signed sized | checked (`-Int8.MIN` panics); not defined for unsigned types (M0305) |
| `== != < <= > >=` | same type | unsigned types compare as unsigned |

Saturating operators apply to `Int` as well, clamping at `Int.MIN` and `Int.MAX`, so the
operator set is the same for every integer type.

Division and remainder truncate toward zero; the remainder has the sign of the dividend
(`-7 / 2 == -3`, `-7 % 2 == -1`). Division or remainder by zero panics
(`division by zero: 5 / 0`). For a signed type, the minimum divided by `-1` overflows, for `/` and
for `%`. Unsigned division and remainder are unsigned.

Compound assignment (`x += 1`, `x -= 1`, `x *= 2`) follows the operator.

## Methods

| Method | On | Result |
| --- | --- | --- |
| `wrapping_add(y)`, `wrapping_sub(y)`, `wrapping_mul(y)` | sized | same as `+%`, `-%`, `*%` |
| `bit_and(y)`, `bit_or(y)`, `bit_xor(y)`, `bit_not()` | sized, `Int` | on the two's complement bit pattern, at the type's width |
| `shift_left(k)`, `shift_right(k)` | sized | `k: Int` in 0..bits-1, else a panic (`shift amount 8 is out of range 0..7 (UInt8)`); bits shifted out of the left end are dropped; `shift_right` is arithmetic on signed types and logical on unsigned ones |
| `min(y)`, `max(y)`, `clamp(lo, hi)` | sized | same type |
| `abs()` | signed sized | checked (`abs(Int8.MIN)` panics) |
| `to_float()`, `to_string()` | sized | `Float64`, `String` |

`Int`'s own `shift_right` is logical (as before v0.8); the signed sized types shift arithmetically.

Sized values work everywhere other values do: record fields, lists, map keys and set elements
(ordered by value), `match` patterns with literals and ranges (checked against the type's range,
M0301), generics, trait impls (`impl Show for UInt16`), `dyn Trait`, closures, string
interpolation. Trait law tests generate sized values (the limits, zero and small values).
`@derive(Ord)` compares sized fields directly and `@derive(Json)` writes them as numbers and reads
them back with `T.try_from` (an out-of-range number is an `Err`).

## Backends

- **Interpreter.** A sized value is its type and the value's 64 bits; arithmetic is exact
  (128-bit) and then checked, wrapped or clamped to the type.
- **C backend and wasm32-wasi.** Each sized type has its own run-time tag (`T_I8` .. `T_U64`);
  values travel in the runtime's 16-byte tagged word, sign-extended (signed) or zero-extended
  (unsigned). Arithmetic is done on the C fixed-width type (`int8_t` .. `uint64_t`) with the
  compiler's overflow builtins; comparisons, division and shifts use the unsigned operations for
  unsigned types.
- **LLVM backend.** Locals, parameters and results of a sized type are unboxed `i8`/`i16`/`i32`/
  `i64`. Checked arithmetic uses `llvm.{s,u}{add,sub,mul}.with.overflow.iN`, comparisons and
  division the signed or unsigned instructions, saturating operators `llvm.{s,u}{add,sub}.sat`
  and `llvm.{s,u}mul.fix.sat`. Values in lists, records and other aggregates are boxed with the
  runtime's tags. A failed check hands the operands to the runtime, which prints the same panic
  as the C backend.
- Every positive program in `tests/conformance/210`-`219` matches the interpreter in all three
  differential harnesses (C, LLVM, wasm).

## FFI

In `foreign "C"` blocks (docs/ffi.md) the sized types are the C fixed-width types:
`fn htons(x: UInt16) -> UInt16`, `fn strtoull(s: CStr, end: Ptr[Unit], base: CInt) -> UInt64`.
The interpreter passes the value extended to 64 bits and reads a result at its width; the C
backend declares the real prototype. `@export("C")` functions take and return them too
(`uint8_t add_bytes(uint8_t p0, uint8_t p1);` in the generated header). The LLVM backend uses
the C backend's prototypes; on wasm32-wasi a foreign function is an import, and `Int8`, `Int16`,
`UInt8` and `UInt16` travel as `i32` and are narrowed on return (docs/wasm.md).

## Verification

`mizan prove` models every sized value as an SMT integer with its type's bounds as a fact.
Checked `+ - *` carry an overflow obligation for the type's range (M0901,
"`a + b` may overflow Int8"); signed `/` and `%` an obligation that the minimum is not divided by
`-1`; unary `-` and `abs` that the value is not the minimum. Saturating and wrapping operators
and `wrapping_*` methods are modelled exactly (clamp; modulo 2^bits). `T.narrow(x)` carries an
obligation that `x` is in range (M0904); `T.from`, `T.wrapping_from`, `T.saturating_from` are
exact; `T.try_from(x)` is `Ok(x)` when `x` is in range and an `Err` with an unknown message
otherwise. Bit operations and shifts are modelled through bit vectors (`int2bv`, `bv2nat`), with an
obligation that a shift amount is in range. Proof tests: `tests/verify/ints_*`.

The Lean model of Mizan Core (proof/) treats the sized types as integer range types, which
matches their checked arithmetic; wrapping, saturating and bit operations are outside the model.

## Diagnostics

| Code | Meaning |
| --- | --- |
| M0301 | literal (or pattern) outside the type's range; integer literal too large for `Int` |
| M0302 | `T.from(x)` where some value of `x`'s type does not fit |
| M0304 | two different integer types mixed, or one used where another is expected |
| M0305 | unary `-` on an unsigned type; saturating or wrapping operator on a non-integer |
| M0901, M0904 | `mizan prove`: overflow at the type's width; `narrow` out of range |

## Limits

- `range` and `where` refinements are over `Int` only; `type Port = UInt16 range 1..=65535` is
  rejected (M0300).
- Ranges (`0..n`), list indices, `len()` and `Duration` arithmetic use `Int`; convert sized values
  with `Int.from(x)`.
- `match` patterns are written as `Int` literals, so a `UInt64` pattern cannot be above
  `Int.MAX`.
- No conversion from `Float64` to a sized type (go through `to_int()` and `T.narrow`).
- `T.try_from` in a contract and `T.parse` in `@proved` code are not supported by `mizan prove`.
- `Float32` does not exist yet.
