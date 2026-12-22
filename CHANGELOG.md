# Changelog

What each version added. The current state of every area is the [Status](README.md#status) table in
the README.

## Unreleased

- The LLVM backend's rejection codes are now `M1300`-`M1306` (they were `M1100`-`M1106`, which
  clashed with the macro codes `M1101`-`M1109`).
- REPL notes that name a location of the generated session program show `<session>`, or `<input>:L:C`
  inside the current input, instead of `<repl>:L:C`.
- `mizan --help` lists `--trust-proofs` and the `build` flags `--backend`, `--target`, `-O<n>`,
  `--emit-llvm` and `--lib`.
- `mizan prove` accepts `Float64`: IEEE binary64 in SMT (`FloatingPoint 11 53`, round to nearest-even), with the
  run-time comparison order (false with a NaN, else the total order of the bits, so `-0.0 < 0.0`) and IEEE `==`;
  obligations for `to_int`, `clamp` and `format`. `==` on structures that hold floats, and generic instantiations
  with them, are rejected (M0910) ([docs/verify.md](docs/verify.md#floats)).
- Closures in verified code: a lambda that becomes a value is proved safe for every argument of its parameter
  types; `let`-bound lambdas are read at their calls; calls through other function values are opaque
  ([docs/verify.md](docs/verify.md#closures-and-function-values)).
- Trait method signatures may carry `requires`/`ensures`, now type-checked; `mizan prove` proves every impl against
  them and uses them at static, `dyn` and generic calls. They are not checked at run time.
- `@proved(laws)` on a trait impl or a module line proves the trait's laws for the impl (M0914 with a
  counterexample when one fails).
- `--elide-proved-checks` for `run`, `test` and `build`: omits the overflow (`+ - *`), list-read bounds, refinement,
  `assert`, loop invariant and measure, `requires`/`ensures` and record-invariant checks of functions whose every
  obligation (and everything they rely on) is proved in the proof cache for exactly that source. Proof cache
  entries now also record the SHA-256 of their query, which this option requires. Benchmark:
  [bench/proved_checks.mz](bench/proved_checks.mz) ([docs/verify.md](docs/verify.md#running-proved-code-without-its-checks---elide-proved-checks)).

## v0.7

- `dyn Trait` values with object-safety checks (M0720-M0724) and dynamic dispatch in the interpreter and the
  C, wasm and LLVM backends ([docs/dyn.md](docs/dyn.md)).
- Affine `resource record` types with `sink` parameters and deterministic `drop` at every scope exit, checked by
  an ownership pass (M0480-M0488), in the interpreter, C and wasm; the LLVM backend rejects them
  ([docs/resources.md](docs/resources.md)).
- A machine-checked type-safety proof of Mizan Core in Lean 4, with no `sorry` or custom axioms: progress,
  preservation, range and contract checks, determinism and no aliasing of mutable state
  ([proof/README.md](proof/README.md)).
- The website under [site/](site/README.md).

## v0.6

- An LLVM backend: `mizan build --backend llvm`, sharing the C backend's runtime ([docs/llvm.md](docs/llvm.md)).
- A WebAssembly target: `mizan build --target wasm32-wasi`, with its own freestanding C library
  ([docs/wasm.md](docs/wasm.md)).
- A signed package registry with an append-only Merkle log and version ranges: `mizan registry serve`,
  `mizan pkg publish`, `yank`, `transfer` ([docs/registry.md](docs/registry.md)).
- Associated types, generic impls with coherence checks, `From` in `?`, explicit type arguments, sized integer
  types and LSP code actions ([docs/types-v05.md](docs/types-v05.md)).

## v0.5

- Networking: `sys.net`, TCP, UDP, an HTTP/1.1 client and server, in the interpreter ([docs/net.md](docs/net.md)).
- Native concurrency with the interpreter's schedule, and `s.par_map` on real threads in native builds
  ([docs/native.md](docs/native.md), [docs/parallel.md](docs/parallel.md)).
- `mizan prove` over strings, maps, generics, list lambdas, `for`/`break`/`continue` and `?`, and
  `--trust-proofs` ([docs/verify.md](docs/verify.md)).
- C FFI: `@trusted` modules, `foreign "C"`, `@export("C")`, `mizan build --lib`, `mizan audit`
  ([docs/ffi.md](docs/ffi.md)).
- Trait default methods, `const`, the must-use warning for `Result`, LSP signature help, workspace symbols and
  semantic tokens, and a REPL that runs each statement once, with line editing, history and completion
  ([docs/types-v05.md](docs/types-v05.md), [docs/repl.md](docs/repl.md)).

## v0.1 to v0.4

- The checker, the reference interpreter and the `mizan` CLI (`run`, `check`, `test`), with the conformance suite.
- `mizan prove` with Z3 for `@total`/`@proved` code; projects and modules with `mizan.toml`; `mizan fmt`;
  channels and `select` on a deterministic scheduler.
- The language server (`mizan lsp`) and editor setups.
- The C backend (`mizan build`), macros and `@derive`, the package manager with path and git dependencies and
  `mizan.lock`, the standard library (strings, collections, time, JSON, regex, log, fakes), `std.bigint`,
  `std.decimal`, and the first REPL.
