# Changelog

What each version added. The current state of every area is the [Status](README.md#status) table in
the README.

## Unreleased

- Platforms ([docs/platforms.md](docs/platforms.md)). The whole test suite now also runs for AArch64 Linux,
  cross-compiled and run under qemu-user by `tools/test-aarch64-qemu.sh`, with the native and LLVM
  differential tests building real AArch64 executables. GitHub Actions CI (`.github/workflows/ci.yml`) builds,
  runs clippy and runs the tests on Linux x86-64, Linux AArch64, macOS arm64 and Windows x86-64 (macOS and
  Windows are allowed to fail until they have passed once), plus the site checks and the Lean proof and link
  tests. `.github/workflows/pages.yml` deploys `site/` to GitHub Pages, replacing the `gh-pages` branch once
  Pages is set to "GitHub Actions".
- Native task switches use a small assembly routine on x86-64 and AArch64 instead of `ucontext` (deprecated
  on macOS, and a signal-mask system call per switch); other Unix systems keep `ucontext`.
- The LLVM backend's module carries clang's `target datalayout` and `target triple`, and the backend refuses
  hosts whose C convention does not match its by-value lowering of runtime values (Windows, architectures
  other than x86-64 and AArch64).
- Windows and macOS: the workspace compiles and passes clippy for `x86_64-pc-windows-msvc`,
  `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`, and `mizan.exe` links with MinGW-w64. Random bytes come
  from `BCryptGenRandom` on Windows; interpreter FFI opens `lib<name>.dylib` on macOS and is refused on
  Windows; native builds skip `-lm` on Windows hosts. The C runtime defines `_DARWIN_C_SOURCE` on macOS.
- The TLS system trust store is also looked for at FreeBSD's and Homebrew OpenSSL's bundle paths.
- Tests: the native, FFI and parallel tests skip on Windows; the wasm differential test skips when
  `clang --target=wasm32-wasi` cannot link (no `wasm-ld`); `tests/stdlib/91_tls_loopback.mz` no longer
  depends on whether the CPU has AES instructions.

- Sized integers are machine types ([docs/integers.md](docs/integers.md)). `Int8` .. `UInt64` are no longer
  prelude refinements of `Int`: each has its own width and signedness, `UInt64` covers 0..=2^64-1, and
  arithmetic is checked at the type's width (`integer overflow: 127 + 1 (Int8)`). The C and wasm backends give
  each type a run-time tag and compute on the C fixed-width types; the LLVM backend keeps them unboxed as
  `i8`..`i64`. Integer types never mix implicitly (M0304, which used to cover only `Int`/`Float64`); a literal
  takes its expected type and is range-checked (M0301).
- Saturating operators `+|`, `-|`, `*|` on `Int` and the sized types; the wrapping operators `+%`, `-%`, `*%`
  and `wrapping_add`/`sub`/`mul` now work on the sized types too.
- Conversions `T.from` (only when every value fits, M0302), `T.narrow` (panics), `T.try_from` (a `Result`),
  `T.wrapping_from`, `T.saturating_from`; `T.parse`, `T.MIN`, `T.MAX` for every integer type; `bit_not`; bit
  operations and shifts at the type's width, with an out-of-range shift amount panicking.
- Hexadecimal, binary and octal integer literals (`0xFF`, `0b1010`, `0o17`).
- `mizan prove` models the sized types with their bounds: overflow obligations at the type's width, exact
  saturating and wrapping arithmetic and conversions, bit operations through bit vectors
  (`tests/verify/ints_*`).
- FFI: the sized types are the C fixed-width types in `foreign` signatures and `@export("C")` functions.
- `@derive(Ord, Json)` support sized fields. Trait law tests generate sized values.
- Breaking: sized arithmetic no longer runs in `Int` (`Int8.try_from(a + b)` with `a, b: Int8` now panics when
  the sum overflows `Int8`; convert first with `Int.from`), and assigning across integer types
  (`let c: Int32 = n * 1000` with `n: Int16`) needs an explicit conversion. `Int64` now reaches
  `-9223372036854775808`.
- TLS 1.3 clients and servers in the interpreter: `std.tls` with `net.tls_connect`,
  `net.tls_connect_with` and `net.tls_listen`, `TlsStream`, `TlsListener`, `TlsError`, certificate
  chain and host name verification against the system trust store or a given CA bundle; and
  `https://` in `std.http` (`http_request_with`, `http_get_with`, `https_serve`, `https_serve_on`,
  `HttpError.HttpTls`). The new crate `mizan-tls` implements TLS 1.3 and its cryptography (X25519,
  P-256/P-384, AES-GCM, ChaCha20-Poly1305, SHA-2, HKDF, RSA and ECDSA, X.509) with the standard
  library only. It is checked against published test vectors and OpenSSL but has not been
  independently audited. TLS 1.2 is not supported ([docs/tls.md](docs/tls.md)).
- `std.http` URLs that are neither `http://` nor `https://` are reported as
  ``bad URL `...` (expected http:// or https://host[:port]/path)``.
- Macro repetition in `quote`: `$( ... )*` and `$( ... )+` with an optional one-token separator,
  over `List[Code]` values walked in lockstep, nested; errors M1110 (lengths differ), M1111
  (nothing to repeat) and M1112 (`+` over empty lists) ([docs/macros.md](docs/macros.md)).
- Macros returning `Type` and `Pattern`, used as `name!(...)` in type and pattern position;
  binders a pattern macro's own quote writes are hygienic.
- `pub macro fn` exports a macro to other modules of a project and to depending packages,
  imported with `import m.{name}`; private macros are M0110.
- The language server's hover on a macro use shows its expansion, and go-to-definition jumps to
  the `macro fn`.
- `mizan fmt` no longer prints `pub` twice on `pub macro fn`.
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
