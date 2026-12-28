# LLVM backend (`mizan build --backend llvm`)

`mizan build --backend llvm` compiles a checked Mizan program to textual LLVM IR and links it with the
native runtime of the C backend. The default backend stays `c` (docs/native.md).

```sh
mizan build --backend llvm prog.mz            # ./prog, -O1
mizan build --backend llvm -O2 prog.mz        # -O0, -O1, -O2 or -O3 (--release means -O2)
mizan build --emit-llvm prog.mz               # write prog.ll (the program) and prog.rt.c (its runtime unit)
```

It needs `clang`, `opt` and `llvm-link` (LLVM 18 is what it is tested with); `MIZAN_CLANG`, `MIZAN_OPT` and
`MIZAN_LLVM_LINK` override the tool names.

## How it works

- **Direct IR.** `crates/mizan-codegen-llvm` walks the checked, ghost-erased program (the same input as the
  C backend) and writes one IR module: one function per monomorphized function instance, lambda,
  refinement check, record invariant and actor handler. It does not go through C for the program.
- **Same runtime.** The runtime (`runtime.c`, `std.c`, `conc.c` from `mizan-codegen-c`) is compiled by clang
  in a second translation unit together with `shim.c`, a bridge of small wrappers that take every runtime
  value by pointer, and the per-program data the runtime needs (field-name table, record/variant
  descriptors, actor tables). So the value layout (16-byte tagged `V`, here `%V = { i32, i64 }`), reference
  counting, copy on write, map order, value display, panic text, contract notes and the task scheduler
  are the C backend's, byte for byte.
- **Unboxed scalars.** A local, parameter or result whose static type is `Int`, `Float64` or `Bool` (after
  monomorphization) is an `i64`, `double` or `i1` in an `alloca` that `opt` promotes to registers. Checked
  arithmetic uses `llvm.sadd/ssub/smul.with.overflow.i64`; division checks zero and `MIN / -1`; on failure
  the IR calls the runtime's panic with the interpreter's message. Float comparisons reproduce the
  runtime's total order (NaN compares false, `-0.0 < 0.0`). Everything else (strings, lists, maps,
  records, variants, closures, `Unit`, `Duration`, variables of refinement and `distinct` types) stays boxed and is
  manipulated only through the bridge. Where the static type of a list, `Bytes`, record or tuple is known, the bridge
  function is a bounds check or a uniqueness test and an address, which `opt` inlines, and a scalar
  element or field is loaded into an unboxed value. No check is dropped. Function signatures are specialised the same way, so `fib(n: Int)
  -> Int` is `i64 (i64, ptr site)` with no boxing at all.
- **Pipeline.** `-O0`: clang compiles the `.ll` and the runtime unit separately and links them. `-O1` and
  above: the runtime unit is lowered to IR by clang, `llvm-link`ed with the program, optimised as one module
  by `opt -O<n>` (so the bridge wrappers and small runtime helpers inline into the program) and built by
  clang.
- **ABI crossings.** The IR never passes a `V` by value to C. Only functions the runtime calls back are
  defined with the C ABI of a returned `V`: function values and lambdas (`MzFnPtr`) and actor handlers
  return `{i64, i64}`, record invariants take a `V` as two `i64`s. This is the System V x86-64 and
  AAPCS64 lowering of the 16-byte struct, tested on x86-64 Linux and on AArch64 Linux under qemu. On
  Windows, which passes such a struct by reference, and on other architectures the backend refuses to
  build.
- **Target.** The module starts with the `target datalayout` and `target triple` that clang emits for an
  empty C file, so `llvm-link` and `opt` use the runtime's layout; a `MIZAN_CLANG` wrapper adding
  `--target=...` selects another target. `--emit-llvm` writes the module without these lines.
- **Panics in scopes** use `_setjmp` (declared `returns_twice`) exactly where the C backend uses `setjmp`;
  the scope pointer that must survive the jump is kept in a volatile slot.
- **Never wrong code.** A construct the backend does not handle is rejected with an `M1300`-range
  diagnostic that names it, and nothing is built. (Up to v0.7 these codes were `M1100`-`M1106`, which
  clashed with the macro codes in docs/macros.md.)

## Supported / not yet

| Area | Status |
|---|---|
| everything in the C backend's "supported" table (docs/native.md): all value types, records, enums, `with`, refinements, `distinct`, generics (monomorphized), traits, closures, pipelines, `match`, loops, `?`, contracts (`requires`/`ensures`/`old`/invariants/`decreases`/`assert`/`forall`/`exists`), built-in methods, `System` capabilities, projects | supported |
| structured concurrency: `scope`, `spawn`/`join`, `map_result`, deadlines, cancellation, deadlock report, channels, `select`, actors, `par_map` on OS threads | supported (same scheduler, deterministic or parallel: it is the C runtime's) |
| `T.check` / `T.parse` / `T.from` as function values | supported |
| `dyn Trait` values: IR vtables in the runtime's layout, dynamic dispatch, default methods, `inout` arguments (docs/dyn.md) | supported |
| unboxed `Int`/`Float64`/`Bool` locals, parameters, results and arithmetic | supported |
| sized integers `Int8` .. `UInt64` as unboxed `i8`/`i16`/`i32`/`i64`, with `llvm.{s,u}*.with.overflow`, unsigned comparison and division, `.sat` intrinsics for `+|` `-|` `*|` ([integers.md](integers.md)) | supported |
| networking, TLS and `std.http` (the C runtime's `net.c` and `tls.c`, docs/net.md, docs/tls.md) | supported on Unix |
| `foreign "C"` functions (FFI): a C bridge per function, generated by the C backend's `foreign_call`, checks the arguments, calls the symbol through its real prototype and boxes the result; contracts are checked around it in the IR | supported |
| `mizan build --backend llvm --lib`: each `@export("C")` function is a C-ABI function defined in the IR (`zeroext`/`signext` for `Bool` and narrow integers) that initialises the runtime once and calls the unboxed instance; above `-O0` every other symbol is internalized before `opt`; the header is the C backend's | supported |
| `Clock`, `Rng`, `Env`, `Fs`, `Process`, their fakes and `std.log` (the C runtime's `os.c`) | supported on Unix |
| a built-in method the runtime lacks | `M1304` (the C backend's `M1004`) |
| a foreign function the bridge cannot build (unreachable after the checker's `M0129`) | `M1303` |
| an exported function whose parameters or result are boxed in this backend | `M1306` |
| resource types (`resource record`, docs/resources.md): moves, drops at every exit, stores into fields and elements, generic functions over resources, drops on panic and cancellation, in the C backend's order | supported (same runtime owner stack as the C backend) |
| anything the checker left unresolved, unexpanded macros, assignment to a non-place | `M1300` |
| unboxed `Duration`, unboxed storage of scalars inside lists/records/closure environments | not done: tagged in memory, unboxed when read |
| `inout` parameters and `self` of non-scalar type | always boxed |
| scalar parameters and captures of lambdas | unboxed inside the lambda, tagged across the call |
| AArch64 Linux | tested under qemu-user ([platforms.md](platforms.md)) |
| macOS | untested (needs Homebrew LLVM for `opt` and `llvm-link`) |
| Windows | refused: the bridge's by-value `V` does not fit the Windows x64 convention |

`M1302` and `M1305` are not used: they were rejection codes for channels, `select` and actors, and for `check`/`parse`/`from` values,
during development; nothing is rejected with them any more. Before v0.8, `M1303` rejected every
foreign function and `M1306` every `--lib` build.

## Differential test

`crates/mizan-cli/tests/llvm.rs` builds every program in `tests/conformance/`, `tests/stdlib/`, `examples/`
and `crates/mizan-codegen-c/tests/programs/` with `--backend llvm` at **both `-O0` and `-O2`**, runs each
binary, and requires stdout, stderr and exit status to equal `mizan run` exactly; a program the backend
rejects must be rejected with an `M1300`-range diagnostic. It is skipped with a note when clang, opt or
llvm-link is missing. It prints its counts and every rejected program. Now:

- **309 programs compiled and matched the interpreter at -O0 and -O2, 0 mismatches**, including
  every concurrent program (tasks, actors, channels, `select`, deadlines, deadlock report, `par_map`),
  every `dyn Trait` program, every runnable resource program (`tests/conformance` 180-190 and 250-259:
  moves, drops, stores into fields and elements, generic functions over resources, drops on panic and
  cancellation) and the networking and TLS programs (`examples/http_hello.mz`, `tests/stdlib/90`-`92`,
  `100`-`102`, `tests/conformance/201`) and the capability programs (`tests/stdlib/35`-`45`, `53`,
  `103`-`114`). The test fails if any `_dyn_` or `_resource_` program is
  rejected.
- **2 rejected**, with `M1300` that the C backend compiles: `162_generic_impls.mz` (a method of a generic impl)
  and `164_from_in_try.mz` (an error conversion through `From` in `?`).
- 61 programs are not run: they expect a compile error or are `mizan test` programs.

The differential test runs every binary with `MIZAN_SCHEDULE=deterministic`. At v0.7 the counts were
134 matched and 20 rejected.

`crates/mizan-cli/tests/ffi.rs` runs the libc/libm calls (`tests/ffi/calls`) at `-O0` and `-O2`,
the broken foreign `ensures` (`tests/ffi/contract`), and links `--lib` builds at `-O0` and `-O2` into
a C program (`tests/ffi/export`). `crates/mizan-cli/tests/net.rs` runs every networking program as
an LLVM executable too.

## Benchmarks

docs/native.md has the table of `bench/` for both backends, measured in one session with
`bench/run.sh`. Reading it:

- **fib, ints, lists, closures, strings**: a tie, within the noise of the machine. Both backends hold
  scalars of known type unboxed, and `opt` and gcc inline the same bounds checks and uniqueness tests.
- **bytes, compress**: LLVM is faster, by about a fifth in `compress`, though it executes as many instructions
  as the C backend's program.
- **maps, loops**: the C backend is faster; the time is the runtime's own work, compiled by gcc there
  and by clang here.
- **`bench/par_map.mz`** (1 M elements, 200 iterations each) with `MIZAN_THREADS=1`: 0.76 s of user time in C and 0.90 s
  here. The interpreter runs `par_map` sequentially (docs/parallel.md).
- `-O0` is the IR exactly as emitted: every value goes through an `alloca` and every bridge call is a
  real call. It exists for debugging the generated IR.

## Not done yet

- Some generic-impl methods and `From` conversions in `?` (`M1300`; conformance 162 and 164); both work
  with the C backend.
- `--lib` exports whose parameters are boxed in this backend (`M1306`; none of the exportable
  types is boxed today).
- Unboxed `Duration`; untagged storage of scalars in lists, records and closure environments; variables of
  refinement and `distinct` types; tagged values cross function values and most runtime calls.
- Escape analysis to avoid reference counting on temporaries; the IR mirrors the C backend's ownership
  rules (counts only ever err upward).
- Debug info (`!dbg`), a test run on macOS, and Windows (the `{i64, i64}` callback ABI is the System V
  and AArch64 lowering of `V`; Windows is refused).
