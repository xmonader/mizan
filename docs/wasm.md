# WebAssembly: `mizan build --target wasm32-wasi`

```
mizan build --target wasm32-wasi app.mz -o app.wasm   # -O1; add --release for -O2 and a stripped module
wasmtime run app.wasm arg1 arg2
```

The wasm target reuses the native backend (`crates/mizan-codegen-c`): the program is translated to
the same C11 file as `mizan build`, then compiled with `clang --target=wasm32-wasi -nostdlib
-ffreestanding` and linked by `wasm-ld` into a WASI preview1 command module that exports `_start`.
`--cc` picks another clang; `CC` is ignored for this target because it usually names a native
compiler. Without `-o` the module is `<stem>.wasm`. `--emit-c` writes the C file. `--lib` cannot be
combined with the wasm target.

## No sysroot needed

No wasi-libc is required. The backend carries its own freestanding C library subset in
`crates/mizan-codegen-c/src/wasm/` and installs it as the `stdio.h`, `stdlib.h`, `string.h`,
`math.h`, `setjmp.h`, `errno.h` and `time.h` the runtime includes:

- **Host interface:** only the WASI preview1 imports `fd_write`, `proc_exit`, `args_sizes_get`,
  `args_get` and `clock_time_get`. stdout is buffered like the native runtime; stderr is unbuffered.
- **Memory:** `malloc`/`free`/`realloc`/`calloc` over power-of-two size classes with free lists,
  growing linear memory with `memory.grow`. Freed memory is reused, never returned to the host.
- **Float text:** `%.*e`, `%.*f`, `%g` and `strtod` are exact (big-integer arithmetic, round half
  to even), so the runtime's shortest round-trip printing and `Float64.parse` give the same bits and
  the same text as glibc, the native backend and the interpreter, subnormals included.
- **Math:** `sqrt`, `floor`, `ceil`, `trunc` and `fabs` are WebAssembly instructions; `fmod` is exact;
  `round`, `fmin` and `fmax` follow C. `pow` uses double-double arithmetic (squaring for integer
  exponents, `exp(y log x)` otherwise), so it is correctly rounded except, possibly, at exact
  halfway cases, where glibc's result can be the other neighbour: `10.0.pow(23.0)` prints
  `100000000000000000000000` here and `100000000000000010000000` natively. That is the one known
  difference.
- **Compiler support:** `__multi3` (128-bit multiply, used by clang for 64-bit overflow checks).

The shadow stack is 32 MiB (`-z stack-size`). Deep recursion is bounded by the runtime's own depth
limit, as natively; run modules with a large enough engine stack, for example
`wasmtime run -W max-wasm-stack=33554432`.

## Panics

WebAssembly without the exception-handling proposal cannot unwind, so there is no
`setjmp`/`longjmp`. A panic prints exactly what `mizan run` prints and ends the module with
`proc_exit(1)`. Every construct that has to catch a panic is rejected at compile time instead of
being miscompiled; `longjmp` itself reports an internal error and exits with status 70, so a
construct the checks missed cannot silently continue.

## What is supported

| Feature | wasm32-wasi |
|---|---|
| everything the native backend compiles that is not listed below (values, records, enums, generics, traits, closures, contracts and invariants, overflow checks, panics, `main` returning `Err`, `sys.args`, strings and Unicode, lists, maps, sets, `std` modules written in Mizan such as `bigint`, `decimal`, `json`, `regex`) | yes |
| output (`sys.out.print`, `print_line`), exit status, command-line arguments | yes |
| `dyn Trait` values (the native backend's vtables, docs/dyn.md) | yes |
| resource types and deterministic drops, also on panic (docs/resources.md) | yes (from the C backend; a panic ends the program after the drops) |
| `scope` blocks, tasks, `map_result`, deadlines | no: `M1200` (needs unwinding) |
| channels, `select`, `par_map` | no: `M1201` |
| actors | no: `M1202` (in practice reported as `M1200`, since actors run inside a `scope`) |
| `foreign "C"` functions (FFI) | no: `M1203` |
| file system (`sys.fs`, `read_text`, `read_only`) | no: `M1204`; the libc has no `path_open` or preopened directories yet |
| networking, environment, process, real clock, seeded RNG, `std.log` | no: `M1004`, as natively (`sys.*` capabilities the C runtime lacks) |
| `mizan build --lib` | no |

## Tests

`crates/mizan-cli/tests/wasm.rs` builds every conformance, `tests/stdlib`, example and
`crates/mizan-codegen-c/tests/programs` program the target accepts with `--release`. When
`wasmtime` is on PATH it runs each module and compares stdout, stderr and exit status with
`mizan run`; without it the modules are only built (the test says so). It is skipped when clang
cannot target wasm32. `crates/mizan-codegen-c/tests/programs/floats.mz` pins float formatting,
parsing, `%`, `pow` and rounding.

The test prints its counts and every rejected program. At v0.7 (wasmtime 51): **119 programs match
the interpreter, 0 mismatches, 35 rejected** (26 with an `M1200`-`M1204` code, 9 only with `M1004` like
the native backend), 50 not runnable (compile-error or `mizan test` cases). Release modules are about
17 KB for hello world, 38 KB median, 275 KB at most.

## Not yet

- catching panics (scopes, tasks, actors): needs the wasm exception-handling proposal or an
  unwinding scheme of our own;
- threads (`par_map`): needs wasi-threads;
- files through `path_open` and preopened directories; stdin;
- FFI to other wasm modules;
- returning freed memory to a coalescing allocator (the size-class allocator can waste up to half
  of each block);
- `pow` matching glibc on exact halfway cases.
