# FFI

Mizan calls C through `foreign` blocks in trusted modules, and C calls Mizan through
`@export("C")`. The rules follow the FFI section of [DESIGN.md](DESIGN.md). The
[tutorial](#tutorial-bind-a-small-c-library) binds a small library from nothing.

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
| `foreign` blocks, the raw types (`CInt` .. `CStr`, `CBytes`, `CText`, `Ptr[T]`), and `Ptr.copy_bytes` and `copy_cstr` only inside trusted modules | M0126 |
| Raw types never in the signature of a `pub` function or method | M0127 |
| A function that calls a foreign function needs a parameter of type `Foreign` | M0128 |
| Foreign signatures: C types only, at most 12 integer/pointer and 8 floating parameters, no `inout`; `len(x)` names a `CBytes` or `CText` parameter; one C symbol has one signature in the whole program | M0129 |
| A trusted package implicitly `uses = ["Foreign"]`, so each package depending on it must approve it with `allow = ["Foreign"]` | M0122 |
| `@export("C")` only on `pub`, non-generic functions over `Int`, `Float64`, `Bool`, the sized integers (and `Unit` result), no `inout` parameters | M1010 |

## Types

| Mizan writes | C | Inside Mizan |
| --- | --- | --- |
| `CInt`, `CUInt` | `int`, `unsigned int` | `Int`; an argument that does not fit panics |
| `CLong` | `long` | `Int`. `long` has 32 bits on Windows and wasm32: use `Int64` for a 64-bit value |
| `CSize` | `size_t` | `Int`; a negative argument or a result above `Int` range panics |
| `CChar` | `char` | `Int`, a byte: an argument is -128 .. 255, a result 0 .. 255 |
| `CFloat`, `CDouble` | `float`, `double` | `Float64`; a `CFloat` argument is rounded |
| `Int8` .. `Int64`, `UInt8` .. `UInt64` | `int8_t` .. `uint64_t` | the Mizan sized integer types ([integers.md](integers.md)), so they may appear in `pub` signatures |
| `CStr` | `const char *` | `String`, NUL-terminated; an argument with a NUL byte panics, a null or non-UTF-8 result panics, a result is copied |
| `CBytes`, `CText` | `const void *` | `Bytes`, `String`: the address of the contents, never null, NUL bytes included. Parameters only |
| `Option[CStr]`, `Option[CBytes]`, `Option[CText]` | the same | `None` is a null pointer |
| `Ptr[T]` | `void *` | opaque and nullable: `Ptr.null()`, `p.is_null()`; no arithmetic or dereference |

Every pointer Mizan passes is **borrowed for the call**. A library that keeps it needs to be told
to copy (SQLite's `SQLITE_TRANSIENT`), or needs memory that the library itself allocates.

## Lengths, `out` parameters and copying back

```mizan fragment
foreign "C" lib "z" {
  // n is filled by the compiler with the length of data, so it cannot be wrong.
  fn crc32(start: UInt64, data: CBytes, n: CUInt = len(data)) -> UInt64
}

foreign "C" lib "sqlite3" {
  // Called as `let (status, db) = sqlite3_open_v2(path, flags: 6, vfs: None)`.
  fn sqlite3_open_v2(path: CStr, out db: Ptr[Unit], flags: CInt, vfs: Option[CStr]) -> CInt
  // Text of column i and its length: copy it before the next call changes it.
  fn sqlite3_column_blob(stmt: Ptr[Unit], i: CInt) -> Ptr[Unit]
  fn sqlite3_column_bytes(stmt: Ptr[Unit], i: CInt) -> CInt
}
```

- `out p: T` is a `T *` that C writes. It is not an argument on the Mizan side: the function
  returns its C result and the `out` values as a tuple, or the one value alone when there is only
  one. The memory starts as zero, so a function that writes nothing gives 0, a null `Ptr`, or (for
  `out s: CStr`) a panic; write `out s: Option[CStr]` when C may leave it null.
- `n: T = len(x)` passes the length in bytes of the `CBytes` or `CText` parameter `x` (0 for
  `None`), in whatever position C wants it. A length that does not fit in `T` panics.
- `p.copy_bytes(n)` copies `n` bytes from a pointer into a new `Bytes`, and `p.copy_cstr()` copies
  up to the first NUL. Both panic on a null pointer (`copy_bytes(0)` does not). For text use
  `to_text()` on the copy, which gives an error instead of a panic when it is not UTF-8.

## Variadic functions

A C function with `...` is declared once for each list of arguments that a program uses, with the
`...` where C has it. The names and types after it are fixed by the declaration.

```mizan fragment
foreign "C" lib "sqlite3" {
  // int sqlite3_db_config(sqlite3 *, int op, ...), for the options that take `int, int *`.
  fn sqlite3_db_config(db: Ptr[Unit], op: CInt, ..., on: CInt, out now: CInt) -> CInt
}
```

To use a second list, declare another Mizan name with `= "symbol"`. All declarations of one symbol
agree on what comes before `...` and on the result. There must be 1 to 6 integer or pointer
parameters before it, the result is an integer, a pointer or nothing, and `CFloat` cannot follow
it (C passes a `float` there as a `double`). C checks nothing here: a list that does not match what
the function reads (a format string, an option number) is undefined behaviour. Not available on
wasm. The interpreter on macOS AArch64 passes no `double` after `...`.

## Constants

A `foreign` block can declare the `#define`d numbers and enum values of a header. With
`header "name.h"`, `mizan build` compiles a static assertion for each with the C compiler and
fails when a value is wrong; a header that is not installed is reported as a note. `mizan run`
and `check` do not run a C compiler, so they do not check. `mizan audit` lists every constant.

```mizan fragment
foreign "C" lib "sqlite3" header "sqlite3.h" {
  const SQLITE_OK: CInt = 0
  const SQLITE_ROW: CInt = 100
}
```

A constant is an `Int` (or the sized type written) and may be `pub`. Its value is an integer
literal. Macros that are not integers (strings, casts to pointer types) cannot be declared.

## Which library file

`lib "sqlite3"` means the system's `libsqlite3`: the interpreter tries `libsqlite3.so` and then
the versioned names (`.so.6`, `.1`, `.0`, `.2`, `.3`), and `mizan build` links the same file, so a
machine with only `libsqlite3.so.0` and no development link works. A name with `.so` in it
(`lib "libfoo.so.4"`) or with a `/` is taken as written. Headers are only needed to check
constants. On macOS the names are `lib<name>.dylib` and the build links `-l<name>`.

## Resources: close exactly once

Put a handle in a `resource record` whose `drop` calls the closing function
([resources.md](resources.md)). The value cannot be copied, and `drop` runs exactly once when its
owner goes away: at the end of the scope, on `return` and `?`, on a panic, and when its task is
cancelled.

```mizan fragment
pub resource record Counter {
  raw: Ptr[Unit]     // no `pub`: other packages cannot read, change or forge it
  drop {
    counter_free(raw)
  }
}
```

## What a wrong declaration breaks

The compiler cannot see the C side. A foreign declaration is a promise, and a wrong one is
undefined behaviour in every backend:

- wrong types or a wrong number of parameters: garbage arguments, or C writing past a smaller
  `out` value (a `CInt` declared for `size_t *` overwrites 4 bytes that are not there);
- a `len(x)` naming the wrong parameter, or a byte length where C counts elements: C reads or
  writes past the end;
- `CBytes` for memory that C writes: it changes a value that Mizan treats as immutable;
- C keeping a borrowed pointer: use after free;
- `copy_bytes` with a length larger than what `p` points to, or `p` already freed;
- a result that C expects to be freed and that nobody frees: a leak.

`mizan audit` prints every foreign function with its C parameters, `out` and `len` included,
so the list to review against the headers is complete.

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
| Interpreter signatures: any mix of up to 12 integer/pointer and 8 floating arguments | supported (one trampoline per result class) |
| C backend: real prototypes (bound with `__asm__` labels, so system headers never clash), linked as above | supported |
| LLVM backend: the same checks, prototype and call in a C bridge per foreign function (the C backend's `foreign_call`), called from the IR | supported |
| wasm32-wasi: a foreign function is an import from the wasm module named by `lib` (supply it with `wasmtime run --preload <lib>=<module>`); `CInt`, `CLong`, `CSize` are 32 bits there (wider arguments panic); pointers, strings, bytes and `out` cannot cross (`M1203`) | supported for numeric signatures ([wasm.md](wasm.md#ffi-imports-from-another-module)) |
| Run-time contract checks around foreign calls | supported, every backend |
| `@export("C")` + `mizan build --lib` → `lib<name>.a` and `<name>.h` | supported for `Int`, `Float64`, `Bool`, `Unit` and the sized integers (`int8_t` .. `uint64_t`), with the C backend and with `--backend llvm` (exports defined in the IR; other symbols internalized above `-O0`) |
| `mizan audit [project]` | supported: trusted packages and modules, foreign functions with contracts, exports, `--unchecked` (none exists yet), capabilities per dependency |
| `out` parameters, `len(x)`, `CBytes`/`CText`, nullable strings, `Ptr.copy_bytes`/`copy_cstr` | supported (interpreter, C, LLVM) |
| Up to 12 integer/pointer and 8 floating parameters | supported; on macOS AArch64 the interpreter refuses a value narrower than 64 bits after the eighth (builds work) |
| `float`, `char`, `unsigned int`, fixed-width integers | supported |
| Constants checked against a header | supported by `mizan build` |
| `resource record` with `drop` calling foreign code | supported |
| Variadic C functions (`printf`, `sqlite3_db_config`), a fixed argument list per declaration | supported (interpreter, C, LLVM; not wasm) |
| Struct arguments or results, by value or by pointer | not yet. A struct needs its layout declared and checked (padding, alignment, per platform); until then C code that fills a struct the caller allocates cannot be called, only functions that allocate it themselves and return a pointer with accessor functions |
| Callbacks from C into Mizan | not yet. It would need a C calling convention for closures, a rule for how long C may keep the pointer and what it captures, calls from threads the runtime did not start, and a way to stop a panic from unwinding through C frames |
| Arrays of pointers (`char **argv`) | not yet |
| Exporting `String`, records, lists | not yet |
| Interpreter on other architectures and on Windows (no `dlopen`; its x64 convention shares registers between integer and `double` arguments) | not yet |
| `CStr`/`Ptr` across wasm imports (needs an imported or shared memory), WIT, `mizan bindgen` | not yet |

## Tutorial: bind a small C library

The library keeps running totals. Put it in `c/tally.c`:

```c
#include <stdlib.h>
#include <string.h>

#define TALLY_OK 0
typedef struct { long total; char name[32]; } tally;

int tally_new(const char *name, tally **out) {
    *out = calloc(1, sizeof **out);
    strncpy((*out)->name, name, 31);
    return TALLY_OK;
}
void tally_add(tally *t, const unsigned char *data, size_t n) {
    for (size_t i = 0; i < n; i++) t->total += data[i];
}
long tally_total(const tally *t) { return t->total; }
const char *tally_name(const tally *t) { return t->name; }
void tally_free(tally *t) { free(t); }
```

with `c/tally.h` holding the `#define` and the prototypes, and build it:

```sh
cc -shared -fPIC -o c/libtally.so c/tally.c
```

**1. A trusted package.** `mizan.toml`:

```toml
[package]
name = "tally"
version = "0.1.0"
trusted = true
```

**2. The declarations and a safe wrapper**, in `src/tally.mz`. Copy each C prototype: `T **`
that C fills becomes `out`, pointer and length become `CBytes` and `len`, and the handle goes
into a `resource record` so that it is freed once.

```mizan fragment
@trusted
module tally

foreign "C" lib "tally" header "tally.h" {
  const TALLY_OK: CInt = 0

  fn tally_new(name: CStr, out handle: Ptr[Unit]) -> CInt
  fn tally_add(handle: Ptr[Unit], data: CBytes, n: CSize = len(data))
  fn tally_total(handle: Ptr[Unit]) -> CLong
  fn tally_name(handle: Ptr[Unit]) -> CStr
  fn tally_free(handle: Ptr[Unit])
}

pub resource record Tally {
  handle: Ptr[Unit]
  ffi: Foreign
  drop {
    tally_free(handle)
  }
}

fn add_to(ffi: Foreign, handle: Ptr[Unit], data: Bytes) {
  tally_add(handle, data: data)
}

fn total_of(ffi: Foreign, handle: Ptr[Unit]) -> Int = tally_total(handle)

impl Tally {
  pub fn new(ffi: Foreign, name: String) -> Option[Tally] {
    if name.contains("\u{0}") {
      return None          // a CStr cannot hold a NUL: refuse it instead of panicking
    }
    let (status, handle) = tally_new(name)
    if status != TALLY_OK {
      return None
    }
    Some(Tally(handle: handle, ffi: ffi))
  }

  pub fn add(inout self, data: Bytes) -> Unit = add_to(self.ffi, handle: self.handle, data: data)

  pub fn total(self) -> Int = total_of(self.ffi, handle: self.handle)
}
```

**3. Use it** from `src/main.mz`, which is an ordinary module:

```mizan fragment
module main

import tally.{Tally}

fn main(sys: System) {
  match Tally.new(sys.foreign, name: "bytes") {
    Some(t) => {
      var tally = t
      tally.add(Bytes.from_text("abc"))
      sys.out.print_line("${tally.total()}")
    }
    None => sys.out.print_line("no tally")
  }
}
```

**4. Run it.** The library and header are found through the usual environment variables until
they are installed:

```sh
LD_LIBRARY_PATH=c mizan run .
LIBRARY_PATH=c C_INCLUDE_PATH=c mizan build . -o tally && LD_LIBRARY_PATH=c ./tally
mizan audit .
```

Before trusting it, read the `mizan audit` list against `tally.h`, run a test under
AddressSanitizer (`mizan build --emit-c`, then compile the C with `-fsanitize=address`), and add
`requires`/`ensures` where the C library documents them. A package that depends on this one
approves it with `tally = { path = "...", allow = ["Foreign"] }`.
