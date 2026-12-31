# WebAssembly: `mizan build --target wasm32-wasi`

```
mizan build --target wasm32-wasi app.mz -o app.wasm   # -O1; add --release for -O2 and a stripped module
wasmtime run app.wasm arg1 arg2
wasmtime run --dir . app.wasm data.txt                # files: grant directories with --dir
wasmtime run -W stack-switching=y app.wasm            # a module that uses tasks (see below)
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

- **Host interface:** only WASI preview1 imports: `fd_write`, `proc_exit`, `args_sizes_get`,
  `args_get`, `clock_time_get` and `poll_oneoff` (for sleeping), and for files `fd_prestat_get`,
  `fd_prestat_dir_name`, `path_open`, `fd_fdstat_get`, `fd_read` and `fd_close`. stdout is
  buffered like the native runtime; stderr is unbuffered.
- **Memory:** `malloc`/`free`/`realloc`/`calloc` over power-of-two size classes with free lists,
  growing linear memory with `memory.grow`. Freed memory is reused, never returned to the host.
- **Float text:** `%.*e`, `%.*f`, `%g` and `strtod` are exact (big-integer arithmetic, round half
  to even), so the runtime's shortest round-trip printing and `Float64.parse` give the same bits and
  the same text as glibc, the native backend and the interpreter, subnormals included.
- **Math:** `sqrt`, `floor`, `ceil`, `trunc` and `fabs` are WebAssembly instructions; `fmod` is exact;
  `round`, `fmin` and `fmax` follow C. `pow` is the runtime's own, the same on every backend
  ([stdlib.md](stdlib.md#numbers-stdmath-needs-no-import)); nothing comes from a platform's maths library.
- **Compiler support:** `__multi3` (128-bit multiply, used by clang for 64-bit overflow checks).

The shadow stack is 32 MiB (`-z stack-size`). Deep recursion is bounded by the runtime's own depth
limit, as natively; run modules with a large enough engine stack, for example
`wasmtime run -W max-wasm-stack=33554432`.

## Panics

WebAssembly cannot unwind (the exception-handling proposal that wasmtime 51 implements is not the
one clang 18 emits), so there is no `setjmp`/`longjmp`. A panic outside any task or scope prints
exactly what `mizan run` prints and ends the module with `proc_exit(1)`. Inside tasks, scopes and
actor handlers, panics are handled without unwinding, as the next section describes. `longjmp`
itself reports an internal error and exits with status 70, so a construct the runtime missed
cannot silently continue.

## Tasks, channels and actors: stack switching

A native build runs each task as a coroutine (a stack switched by a small assembly routine, or
`ucontext`) and catches panics with `longjmp`.
Neither exists in WebAssembly: the C stack lives partly in the engine (wasm locals and return
addresses) where code cannot reach it. A module that uses `scope`, `spawn`, `map_result`,
channels, `select`, actors or `par_map` is therefore built with the WebAssembly
[stack-switching proposal](https://github.com/WebAssembly/stack-switching) (typed continuations),
which wasmtime 51 implements behind `-W stack-switching=y`:

```
mizan build --target wasm32-wasi workers.mz -o workers.wasm
wasmtime run -W stack-switching=y workers.wasm
```

How it works (`crates/mizan-codegen-c/src/wasm_tasks.c` and `src/wasm_ss.rs`):

- **Continuations from C.** clang 18 cannot emit `cont.new`, `resume` or `suspend`, so
  `src/wasm/switch.c` (its own translation unit, so the compiler cannot fold them) defines four
  exported placeholder functions. After `wasm-ld` links the module, a small binary rewrite in
  `wasm_ss.rs` appends a continuation type, a table of continuations and a tag, and replaces the
  placeholders' bodies with the stack-switching instructions. Nothing else in the module moves,
  and a module without tasks is not rewritten at all (it runs without the flag).
- **The same scheduler.** The scheduler (`conc.c`, a port of the interpreter's) is unchanged;
  only its context switch differs. `main` keeps the module's own stack. Every spawned task runs
  on a continuation with a shadow stack of its own (the part of the C stack that lives in linear
  memory, 8 MiB per task). When `main` hands the baton on, it resumes the task that holds it,
  and every task that hands the baton on suspends back to `main`, which resumes the next one. So
  the interleaving, the wake order, deadlines and the deadlock report are those of `mizan run`.
- **Panics without unwinding.** A panic is handled by the innermost catcher where it happens. A
  task's catcher records the panic and finishes the task; its continuation is never resumed
  again and is dropped. A scope's catcher ends the scope exactly as the native runtime does after
  a `longjmp` (cancels and waits for its tasks, then raises the body's panic again outwards). An
  actor handler runs on a continuation of its own, which a panic abandons, so the actor is marked
  failed and the sender goes on. Before a catcher handles a panic, the resources owned by the
  frames it leaves are dropped, innermost first, as natively (docs/resources.md). Other objects
  held by abandoned frames leak, as natively, except in an isolated task and the tasks below it,
  whose region frees it (docs/parallel.md; built, but not measured on wasm).
- **`par_map`** runs its function sequentially, in order, on the caller's stack (there are no
  threads); its result and the panic it raises are those of the native and interpreted runs.

Limits: the engine stack of a continuation is bounded by wasmtime's `-W max-wasm-stack` like the
main stack; a task's shadow stack is 8 MiB (the call depth limit of 10 000 fits; see
`tests/conformance/241_task_deep_recursion.mz`), and its overflow is not detected. wasmtime's
stack switching is an implementation of a proposal still in progress; other engines may not
run these modules yet.

## Files

`fs.read_only()` and `read_text` work through the directories the host preopens. The libc finds
the preopens (fd 3 and up) and opens a path relative to the one whose name is its longest prefix,
`.` for a relative path:

```
wasmtime run --dir . app.wasm notes.txt          # relative paths under the current directory
wasmtime run --dir /data app.wasm /data/x.txt    # absolute paths under /data
```

WASI error numbers are mapped to the Linux ones, so `read_text` gives the `FsError` it gives natively
(`FsNotFound(path: "notes.txt")`, `FsOther` with `Is a directory (os error 21)`). Two
differences remain, both from the WASI sandbox: a path that no preopened directory covers fails
with `FsOther` and `Capabilities insufficient (os error 76)`, and a path that climbs out of its preopen
with `..` fails with `FsDenied`, where the interpreter would read the file.
The `std.fs` operations of the `Fs` capability beyond `read_text` (`read_bytes`, `exists`,
`list_dir`, `metadata`, `under`, writes, fakes) and open files (`std.file`) are rejected with `M1004`;
native builds have them.

## FFI: imports from another module

A `foreign "C" lib "name"` function compiles to an import of `name`'s export from the wasm module
`name`; supply that module when you run, for example with wasmtime's `--preload`:

```
mizan build --target wasm32-wasi tests/ffi/wasm_import -o m.wasm
wasmtime run --preload mathx=tests/ffi/wasm_import/mathx.wat m.wasm     # 42 2.5 44
```

The contracts are checked around each call as natively. Only numeric types cross: `CInt`,
`CLong` and `CSize` are 32 bits on wasm32 (an argument outside that range panics), `CDouble` is
`f64`, and the sized integers keep their widths (`Int8`/`Int16`/`UInt8`/`UInt16` travel as `i32`
and the result is narrowed on this side). A function with a `CStr` or `Ptr` parameter or result
is rejected with `M1203`: the other module cannot read this module's memory. `mizan build --lib`
cannot be combined with the wasm target.

## Networking

WASI preview1 has no way to open a socket: it only reads, writes and accepts on sockets the host
passes in (`sock_accept`, `sock_recv`, `sock_send`, as with wasmtime's `--tcplisten`), with no
`connect`, `bind`, name resolution or UDP. `std.net`, `std.tls` and `std.http` cannot be mapped
onto that, so the wasm target rejects `sys.net` and every socket method with `M1205`
(networking needs a native build; WASI preview2 sockets would make it possible).

## What is supported

| Feature | wasm32-wasi |
|---|---|
| everything the native backend compiles that is not listed below (values, records, enums, generics, traits, closures, contracts and invariants, overflow checks, panics, `main` returning `Err`, `sys.args`, strings and Unicode, lists, maps, sets, `std` modules written in Mizan such as `bigint`, `decimal`, `json`, `regex`) | yes |
| output (`sys.out.print`, `print_line`), exit status, command-line arguments | yes |
| `dyn Trait` values (the native backend's vtables, docs/dyn.md) | yes |
| resource types and deterministic drops, also on panic and cancellation (docs/resources.md) | yes (from the C backend; the drops run before the catcher handles the panic) |
| `scope` blocks, tasks, `map_result`, deadlines, cancellation, deadlock reports | yes, with stack switching (`-W stack-switching=y`) |
| channels, `select` (with `after` and `closed` arms) | yes, with stack switching |
| actors, their invariants and failures | yes, with stack switching |
| `par_map` | yes, sequentially (no threads) |
| `fs.read_only().read_text` | yes, through preopened directories (`--dir`) |
| `foreign "C"` functions over numeric types | yes, as imports from another wasm module |
| `foreign "C"` functions with `CStr` or `Ptr` | no: `M1203` |
| networking (`sys.net`, sockets, TLS, HTTP) | no: `M1205` |
| `sys.stdin`, `Clock`, `Rng`, `SecureRandom`, `Env`, `Process`, their fakes, `std.log`, `std.fs` beyond `read_text` | no: `M1004` (native builds have them) |
| `mizan build --lib` | no |

`M1200`-`M1202` and `M1204` are no longer used: they rejected scopes, tasks, channels, actors and
files before stack switching and preopened directories.

## `mizan test --backend wasm`

The `test` blocks and laws of a project are built into one module, which `wasmtime` (on `PATH`, or
named by `WASMTIME`) runs once for each, with the current directory and the environment. A test
that needs something wasm does not have (a process, `Rng`, `Clock`) stops the build, so none runs.

## Tests

`crates/mizan-cli/tests/wasm.rs` builds every conformance, `tests/stdlib`, example and
`crates/mizan-codegen-c/tests/programs` program the target accepts with `--release`. When
`wasmtime` is on PATH it runs each module (`-W stack-switching=y --dir .` from the program's
directory) and compares stdout, stderr and exit status with `mizan run`; without it the modules
are only built (the test says so). It is skipped when clang cannot target wasm32.
`crates/mizan-codegen-c/tests/programs/floats.mz` pins float formatting, parsing, `%`, `pow` and
rounding. `wasm_rejections_are_coded` checks `M1205`, that a module with tasks fails without
stack switching and runs with it, and that a module without tasks needs no flag.
`crates/mizan-cli/tests/ffi.rs` runs `tests/ffi/wasm_import` against `mathx.wat` and checks
`M1203`.

The test prints its counts and every rejected program. Now (wasmtime 51): **178 programs match
the interpreter, 0 mismatches, 17 rejected** (6 with `M1205` for networking, 11 with `M1004` like
the native backend), 55 not runnable (compile-error or `mizan test` cases). Every concurrent
program matches, including task panics, actor failures, deadlines, the deadlock report,
`tests/conformance/240_task_panics_everywhere.mz` and the resource programs whose tasks drop what
they own when they panic or are cancelled (`tests/conformance/254`, `255`, `259`). Since then the
capability programs `tests/stdlib/103`-`114` were added; they are rejected with `M1004`.

## Not yet

- threads: `par_map` runs sequentially; wasi-threads is not used;
- networking (needs WASI preview2 sockets) and `CStr`/`Ptr` across imports (needs a shared or
  imported memory);
- the `std.fs` operations beyond `read_text`, and stdin;
- returning freed memory to a coalescing allocator (the size-class allocator can waste up to half
  of each block);
- detecting a task's shadow-stack overflow.
