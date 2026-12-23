# Changelog

What each version added. The current state of every area is the [Status](README.md#status) table in
the README.

## Unreleased

- A mechanized link between the Lean model and the Rust implementation (proof/README.md, "The link to
  the Rust implementation"): `MizanCore/Exec.lean` (`step?`, fuel-bounded `eval`, proved sound and
  complete against `Step`) and `MizanCore/Check.lean` (`typeOf?`, `checkProgram`, proved sound against
  `HasType`), built as the program `mizan-core-ref`; `mizan core FILE [ENTRY]` translates the Core subset
  of a Mizan program to its input; the differential tests `lean_link_programs` (every repository program
  in the subset, plus `tests/core/*.mz`) and `lean_link_random` (3000 generated programs, a third with a
  planted type error) compare it with the Rust checker and interpreter, and skip without `lake`.
- Core now traps on `Int.min % -1`, as the interpreter and the backends do (it used to give `0`).
- `Interp::call_fn` runs a function with no parameters and returns its value.
- The LLVM backend's rejection codes are now `M1300`-`M1306` (they were `M1100`-`M1106`, which
  clashed with the macro codes `M1101`-`M1109`).
- REPL notes that name a location of the generated session program show `<session>`, or `<input>:L:C`
  inside the current input, instead of `<repl>:L:C`.
- `mizan --help` lists `--trust-proofs` and the `build` flags `--backend`, `--target`, `-O<n>`,
  `--emit-llvm` and `--lib`.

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
