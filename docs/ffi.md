# FFI

Mizan calls C through `foreign` blocks in trusted modules, and C calls Mizan through
`@export("C")`. The rules follow the FFI section of [DESIGN.md](DESIGN.md).

```mizan fragment
@trusted
module cffi

foreign "C" lib "c" {
  fn strlen(s: CStr) -> CSize
    ensures result >= 0
  fn c_abs(x: CInt) -> CInt      // Mizan name `c_abs`, C symbol `abs`
    ensures result >= 0
    = "abs"
  fn getenv(name: CStr) -> Ptr[Unit]
}

foreign "C" lib "m" {
  fn sqrt(x: CDouble) -> CDouble
    requires x >= 0.0
}

pub fn length(ffi: Foreign, s: String) -> Int = strlen(s)
pub fn no_such_var(ffi: Foreign) -> Bool = getenv("MIZAN_UNSET").is_null()
```

`main` gets the capability as `sys.foreign`. Working examples are in `tests/ffi/`.

## Rules and diagnostics

| Rule | Code |
| --- | --- |
| A module may be `@trusted` only if its package's `mizan.toml` has `trusted = true` in `[package]`; a single file can never be trusted | M0125 |
| `foreign` blocks and the raw types `CInt`, `CLong`, `CDouble`, `CSize`, `CStr`, `Ptr[T]` only inside trusted modules | M0126 |
| Raw types never in the signature of a `pub` function or method | M0127 |
| A function that calls a foreign function needs a parameter of type `Foreign` | M0128 |
| Foreign signatures: parameters of C types only, result a C type or `Unit`, at most 6 integer/pointer and 8 `CDouble` parameters, no `inout` | M0129 |
| A trusted package implicitly `uses = ["Foreign"]`, so each package depending on it must approve it with `allow = ["Foreign"]` | M0122 |
| `@export("C")` only on `pub`, non-generic functions over `Int`, `Float64`, `Bool`, the sized integers (and `Unit` result), no `inout` parameters | M1010 |

## Types

| Mizan | C | Conversion |
| --- | --- | --- |
| `CInt` | `int` | is `Int` inside Mizan; an argument outside 32 bits panics |
| `CLong` | `long` | is `Int` |
| `CSize` | `size_t` | is `Int`; a negative argument or a result above `Int` range panics |
| `CDouble` | `double` | is `Float64` |
| `CStr` | `const char *` | is `String`; borrowed for the call, an argument with a NUL byte panics, a null result panics, a result is copied (and must be UTF-8 in the interpreter) |
| `Ptr[T]` | `void *` | opaque; `Ptr.null()`, `p.is_null()`; no arithmetic or dereference |
| `Int8` .. `Int64`, `UInt8` .. `UInt64` | `int8_t` .. `int64_t`, `uint8_t` .. `uint64_t` | the Mizan sized integer types themselves ([integers.md](integers.md)), so they may appear in `pub` signatures; the interpreter reads a result at its width |

## Contracts

`requires`/`ensures` on a foreign function are checked at run time around every call, in the
interpreter and in every backend (a broken `ensures` panics with "`f` broke its own guarantee").
`mizan prove` treats a foreign function like any function without a body: its contract is
assumed at call sites.

## Supported / not yet

| Feature | Status |
| --- | --- |
| `@trusted module`, `foreign "C" lib "name" { ... }`, `= "symbol"` renames | supported |
| Interpreter calls via `dlopen`/`dlsym` (`lib<name>.so`, `.so.6`, ..., or `lib<name>.dylib` on macOS, then the running process) | supported on x86-64 and AArch64 Linux (AArch64 tested under qemu); macOS untested; refused on Windows |
| Interpreter signatures: any mix of up to 6 integer/pointer and 8 `double` arguments; result integer-class, `double` or void | supported (one register-only trampoline per result class) |
| C backend: real prototypes (bound with `__asm__` labels, so system headers never clash) and `-l<name>` at link time | supported |
| LLVM backend: the same checks, prototype and call in a C bridge per foreign function (the C backend's `foreign_call`), called from the IR | supported |
| wasm32-wasi: a foreign function is an import from the wasm module named by `lib` (supply it with `wasmtime run --preload <lib>=<module>`); `CInt`, `CLong`, `CSize` are 32 bits there (wider arguments panic); `CStr` and `Ptr` cannot cross (`M1203`) | supported for numeric signatures ([wasm.md](wasm.md#ffi-imports-from-another-module)) |
| Run-time contract checks around foreign calls | supported, every backend |
| `@export("C")` + `mizan build --lib` → `lib<name>.a` and `<name>.h` | supported for `Int`, `Float64`, `Bool`, `Unit` and the sized integers (`int8_t` .. `uint64_t`), with the C backend and with `--backend llvm` (exports defined in the IR; other symbols internalized above `-O0`) |
| `mizan audit [project]` | supported: trusted packages and modules, foreign functions with contracts, exports, `--unchecked` (none exists yet), capabilities per dependency |
| `out` parameters (pointer out-arguments) | not yet |
| Variadic C functions (`printf`), struct arguments or results, callbacks | not yet |
| More than 6 integer or 8 `double` arguments (stack-passed) | not yet |
| fixed-width C integers (`int8_t` .. `uint64_t`) | supported, as `Int8` .. `UInt64` |
| `float`, `char`, `unsigned int`, `unsigned long` | not yet (use the fixed-width type of the same size) |
| `resource record` with `drop` calling foreign code | not yet |
| Exporting `String`, records, lists | not yet |
| `mizan fmt` on files with FFI syntax | refused with an error, the file is left unchanged |
| Interpreter on other architectures and on Windows (no `dlopen`; its x64 convention shares registers between integer and `double` arguments) | not yet |
| `CStr`/`Ptr` across wasm imports (needs an imported or shared memory), WIT, `mizan bindgen` | not yet |
