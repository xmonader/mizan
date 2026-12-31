# Platforms

What runs where, and how each claim was checked. "Run here" means the test suite was run on the
development machine (an x86-64 Ubuntu 24.04 host), on real hardware or under qemu-user as stated.
"CI" means the GitHub Actions workflow `.github/workflows/ci.yml` runs it; until that workflow has
had a passing run on a platform, the platform is listed as not yet confirmed.

## Summary

| Platform | Toolchain (`check`, `run`, `prove`, `fmt`, `lsp`, `repl`) | Native C backend | LLVM backend | wasm32-wasi | Interpreter FFI | How it was checked |
| --- | --- | --- | --- | --- | --- | --- |
| Linux x86-64 | yes | yes | yes | yes | yes | full suite run here; CI job `linux-x86_64` |
| Linux AArch64 | yes | yes | yes | yes | yes | full suite run here under qemu-user (see below); CI job `linux-aarch64` on an Arm runner |
| macOS arm64 (Apple silicon) | expected | expected | expected (Homebrew LLVM) | expected (Homebrew LLVM and lld) | expected | `cargo clippy --target aarch64-apple-darwin` here (compiles, no link, no run); CI job `macos-arm64`, allowed to fail until it passes |
| macOS x86-64 | expected | expected | expected | expected | expected | not checked; same code paths as Linux x86-64 and macOS arm64 |
| Windows x86-64 | expected | only programs without OS features (see below) | no (refused) | expected | no (refused) | `cargo clippy --target x86_64-pc-windows-msvc` and a MinGW-w64 cross build and link of `mizan.exe` here, not run; CI job `windows-x86_64`, allowed to fail until it passes |
| Other Unix (FreeBSD, other architectures) | expected | expected (ucontext task switches) | no (refused on other architectures) | expected | no | not checked |

"Expected" means the code has no known obstacle on that platform and compiles for it, but no test
has run there yet.

Networking and TLS in native builds, and the parallel schedule (worker threads), need a Unix
system. wasm modules are the same on every host; one that uses tasks needs an engine with the
WebAssembly stack-switching proposal (wasmtime 51 with `-W stack-switching=y`, docs/wasm.md).

## What was run here

On x86-64 Linux, natively:

- `cargo test --workspace` (every suite, with z3, clang 18, opt, llvm-link, wasmtime, OpenSSL and
  Lean 4.26 present) and `cargo clippy --workspace --all-targets -- -D warnings`.
- `STRICT=1 site/tools/check_samples.sh` and `site/tools/check_site.py`.
- The native, LLVM, parallel and networking tests again with `-DMZ_UCONTEXT` (a `CC` and a
  `MIZAN_CLANG` wrapper that add it).

On AArch64 Linux, with `tools/test-aarch64-qemu.sh`:

- The workspace is cross-compiled for `aarch64-unknown-linux-gnu` (rustup target, linker
  `aarch64-linux-gnu-gcc`) and `cargo test --workspace` runs every test binary under
  `qemu-aarch64-static`. The `mizan` binary the tests start is the AArch64 one.
- `cc` is the AArch64 cross GCC and `clang` is clang 18 with `--target=aarch64-linux-gnu`, so the
  native differential tests (C backend and LLVM backend, every conformance, stdlib and example
  program) build real AArch64 executables of the runtime and the program, which qemu runs. The native
  and parallel tests were run a second time with clang 18 (`--target=aarch64-linux-gnu`) as the C
  compiler (`AARCH64_TEST_CC=clang`), and a third time with the cross GCC and `-DMZ_UCONTEXT`.
- Build scripts run on the host, so the script links them with the host's `cc`; the native TLS
  library is compiled for AArch64 by the build script's `rustc --target`.
- z3, wasmtime and openssl are the host's x86-64 binaries, started as subprocesses; the wasm
  modules are the same on every host.
- Lean was left off `PATH`, so the Lean link tests skipped there.

Result, last run on the v0.8 tree with networking, TLS, FFI and the parallel schedule in native
builds, resource drops on panic, and wasm tasks (`--release`): every suite passes except
`45_process_run.mz` in the stdlib suite (below); the native differential test matches 184 programs,
the LLVM one 182 and the wasm one 178 (the same counts as on x86-64), the networking tests run as
AArch64 C and LLVM executables, and the parallel tests pass with 1 to 16 threads (the
ThreadSanitizer test skips: the cross toolchains have no TSan runtime). Two programs of the stdlib
suite failed at first, both understood:

- `tests/stdlib/91_tls_loopback.mz` printed the negotiated cipher suite, which is AES-128-GCM with
  x86-64 AES-NI and ChaCha20-Poly1305 without it (`docs/tls.md`). The program now checks that the
  suite is one of the two.
- `tests/stdlib/45_process_run.mz` expects starting `/no/such/program` to fail. Under qemu-user it
  appears to succeed with exit status 127, because qemu emulates the `vfork` that glibc's
  `posix_spawn` uses as a plain fork, so the parent never sees the `exec` error. A C program
  calling `posix_spawnp` directly shows the same under qemu and not natively. This is a qemu
  artifact; the CI job on an Arm runner is the real test.

`tools/test-aarch64-qemu.sh` documents the packages it needs (Ubuntu: `qemu-user-static
gcc-aarch64-linux-gnu libc6-dev-arm64-cross`) and the binfmt_misc registration the tests rely on.

For Windows and macOS, only compilation was checked here:

- `cargo clippy --workspace --all-targets -- -D warnings` for `x86_64-pc-windows-msvc`,
  `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`.
- `cargo build --release --target x86_64-pc-windows-gnu` with the MinGW-w64 linker links
  `mizan.exe`. Running it under Wine was attempted and failed inside Wine itself (a plain MinGW
  hello world crashed the same way), so nothing was run on Windows.
- A program without tasks, built by the C backend with `x86_64-w64-mingw32-gcc`, compiles and links
  as a Windows executable (not run).

## Per-platform notes

### Task switching in native builds

Tasks are coroutines. On x86-64 and AArch64 (Linux, macOS, the BSDs) a switch is a short assembly
routine in `crates/mizan-codegen-c/src/conc.c` that saves the callee-saved registers of the
platform convention (x86-64: `rbx`, `rbp`, `r12`-`r15`, MXCSR and the x87 control word; AArch64:
`x19`-`x30` and `d8`-`d15`) and swaps stack pointers. It is emitted as ELF or Mach-O assembly as
needed, as weak hidden symbols, so several Mizan libraries can be linked together. Other Unix
architectures use `ucontext`; compiling the runtime with `-DMZ_UCONTEXT` forces that path
everywhere (the native differential test passes with it on x86-64). The routine was tested on x86-64 natively and on AArch64
under qemu; the Mach-O variant is untested until the macOS CI job runs.

The routine swaps only registers and stacks. The runtime's per-task state (the innermost panic
catcher, the call depth, the actor handler depth and the resource owner stack) lives in
thread-local variables, which the deterministic schedule's `mz_switch` and the parallel schedule's
`mz_park` save into the task and restore, so it is the same with either switch. Both schedules
use the routine; the parallel one also uses it for each worker's scheduler context. The
ThreadSanitizer fiber annotations (docs/parallel.md) wrap every switch and work with both: the
ThreadSanitizer test passes with the routine and with `-DMZ_UCONTEXT`.

### macOS

- The C compiler is `cc` (Apple clang); `-lm` and `-lpthread` resolve to libSystem.
- The runtime defines `_POSIX_C_SOURCE` only; `clock_gettime`, `nanosleep` and `sysconf` are
  declared by macOS headers in that mode as far as we know, but this has not been compiled on a Mac.
- The LLVM backend and wasm builds need Homebrew's `llvm` (for `opt`, `llvm-link` and a clang with
  the wasm32 target) and `lld` (for `wasm-ld`); Apple's toolchain has neither.
- TLS reads `/etc/ssl/cert.pem` (or Homebrew's OpenSSL bundle, or `$SSL_CERT_FILE`). Certificates
  added only to the macOS keychain are not trusted.
- Interpreter FFI opens `lib<name>.dylib`. Whether every libc symbol the FFI tests call (for
  example `htons`, a macro on macOS) exists as a function in libSystem is not known yet.

### Windows

- The interpreter, checker, verifier, formatter, language server and REPL (without line editing,
  which uses Linux termios) are plain Rust and build there. Random bytes for TLS and registry keys
  come from `BCryptGenRandom`.
- Paths: what Mizan writes into files (`mizan.lock`, package file lists) uses `/`, and programs may
  use `/` everywhere. Diagnostics and other messages show a path as the system writes it, which can
  mix `\` and `/`; they never show the `\\?\` prefix. Environment variable names are compared
  without regard to case by `sys.env.get` (`Env.fake` compares them exactly), and `vars()` gives
  each name as the system spells it (`Path`).
- File system confinement (`fs.under`) refuses the Windows spellings of a way out; see
  [stdlib.md](stdlib.md), "File systems".
- TLS without `SSL_CERT_FILE` trusts the certificates of the `ROOT` system store (interpreter).
- Native builds are supported on Linux and macOS only. On Windows the C backend compiles a
  program that uses neither networking, TLS nor the OS capabilities (`Fs` beyond
  `FsRead.read_text`, `Env`, `Clock`, `Rng`, `SecureRandom`, `Process`, `Signals`, stdin, open
  files); any of those is refused with `M1004` when the program is built. The differential test
  skips there; `windows_native_builds` (tests/native.rs) builds a few programs.
- The LLVM backend refuses to build (`mizan build --backend llvm` reports that it needs the SysV
  x86-64 or AAPCS64 convention): the bridge passes the 16-byte runtime value in two registers,
  which Windows x64 does not.
- Interpreter FFI is refused at the call: there is no `dlopen`, and the Windows x64 convention
  numbers integer and floating-point argument registers together, which the trampolines do not.
- Test programs that need Unix (`sh`, `ln`, errno texts) carry `// only: unix`; package
  scenarios run what follows `# only: unix below` on Unix only.

### Tasks in native Windows builds

`win.c`, the first part of the runtime, gives Windows the few pthreads calls the runtime uses
(`SRWLOCK`, `CONDITION_VARIABLE`, `_beginthreadex`) and the monotonic clock. A task is a fiber
(`CreateFiberEx`), so its stack is reserved, grows behind guard pages and is known to the system
while the task runs; the deterministic and parallel schedules are the ones of the other systems.
A stack overflow prints `fatal: stack overflow` before Windows ends the program. `setjmp` is told
not to unwind through the system's exception tables, so a panic restores registers as it does
on Unix. The compiler is MinGW-w64's (`cc`, posix thread model), and the program is linked
statically.

### What a native Windows build refuses

| What | Refused | Why |
| --- | --- | --- |
| Networking: all of `sys.net`, `std.net`, the HTTP client and server | `M1004` | `net.c` and the poller are written over BSD sockets, `epoll` and `poll` |
| TLS: `std.tls`, `https://` | `M1004` | `build.rs` builds the TLS library on Unix only, and it needs the sockets above |
| Signature verification, ciphers and private keys of `std.crypto` | `M1004` | they are in the TLS library |
| `sys.random` (`SecureRandom`: keys, password salts, tokens) | `M1004` | the runtime reads randomness with `getrandom`/`getentropy` |
| `sys.clock`, `sys.rng` | `M1004` | they are part of `os.c`, which is compiled on Unix only |
| `sys.env` | `M1004` | the same; Windows names are UTF-16 and compare without regard to case |
| `Fs` beyond `FsRead.read_text`, open files (`std.file`), `std.watch` | `M1004` | POSIX descriptors, `openat`-style confinement, `fcntl` locks and `fsync` |
| `sys.process` | `M1004` | `posix_spawn`, process groups and Unix signals |
| `sys.signals` | `M1004` | `sigaction` |
| `sys.stdin` | `M1004` | read with `poll`, so that a task that waits for input lets others run |
| `--lib` with TLS | `M1004` | on every system |
| `--backend llvm` | refused | the bridge needs the System V x86-64 or AAPCS64 calling convention |
| FFI in the interpreter | refused at the call | no `dlopen`, and the trampolines follow System V |

Program arguments are read in the system's code page, not as UTF-8.

### A full Windows port of native builds (not started)

The work is in the C runtime (`crates/mizan-codegen-c/src`, sizes in lines); in order:

1. `conc.c` (2000), `runtime.c` (2600): tasks on fibers (`CreateFiberEx`, `SwitchToFiber`, with
   `FIBER_FLAG_FLOAT_SWITCH`) instead of the assembly switch, which follows the SysV and AAPCS64
   conventions; `SRWLOCK`, `CONDITION_VARIABLE` and `_beginthreadex` behind the `pthread_*` calls;
   `WSAPoll` for `poll`/`epoll`, with a loopback socket pair where a pipe wakes it. `WSAPoll` first:
   IOCP is completion-based and would change the scheduler's model.
2. `net.c` (900), `tls.c` (400): Winsock (`WSAStartup`, `closesocket`, `ioctlsocket`,
   `WSAGetLastError` and its messages, `recv`/`send` for `read`/`write`), and UDP truncation and
   `WSAECONNRESET` as the interpreter handles them. `mizan-codegen-c/build.rs` must build the
   `mizan-tls` library there, and `lib.rs` link `ws2_32`, `bcrypt` and `crypt32`.
3. `os.c` (1300), `file.c` (400): the largest part, mostly new code: `CreateProcessW` with
   argument quoting, the `W` file functions from UTF-8, `LockFileEx`, `FlushFileBuffers`,
   `SetConsoleCtrlHandler`. Confinement needs the name rules above and
   `GetFinalPathNameByHandleW`, with their own tests.
4. `main` must read the arguments with `wmain` to get them as UTF-8. `crypto.c` and `std.c` are
   plain C and should not change.

Separately, the interpreter's `iowait.rs` has no `poll` outside Unix and retries every millisecond;
`WSAPoll` would replace that.

### LLVM target

The generated module starts with the `target datalayout` and `target triple` lines that the clang
named by `MIZAN_CLANG` (default `clang`) emits for an empty C file, so `llvm-link` and `opt` work
with the same layout as the runtime. To build for another target, point `MIZAN_CLANG` at a clang
wrapper that adds `--target=...` (as `tools/test-aarch64-qemu.sh` does). `--emit-llvm` writes the
module without these lines.

### AES

AES-GCM uses AES-NI on x86-64 when the CPU has it and a constant-time software implementation
elsewhere, including AArch64 (the ARMv8 crypto extensions are not used). On machines without AES-NI
both TLS ends prefer ChaCha20-Poly1305.

## CI

`.github/workflows/ci.yml` runs on pushes to `main`, pull requests and by hand:

| Job | Runner | Installs | Runs |
| --- | --- | --- | --- |
| `test (linux-x86_64)` | `ubuntu-latest` | Rust stable with clippy, z3 (pip `z3-solver`), clang, LLVM, lld, OpenSSL, wasmtime | build, `cargo clippy -D warnings`, `cargo test --workspace` |
| `test (linux-aarch64)` | `ubuntu-24.04-arm` | the same | the same |
| `test (macos-arm64)` | `macos-latest` | Rust, z3, Homebrew `llvm` and `lld`, wasmtime | the same; allowed to fail |
| `test (windows-x86_64)` | `windows-latest` | Rust, z3, wasmtime (the runner's LLVM provides clang) | the same; allowed to fail |
| `site checks` | `ubuntu-latest` | as Linux | `STRICT=1 site/tools/check_samples.sh`, `site/tools/check_site.py` |
| `Lean proof and link` | `ubuntu-latest` | elan, then the toolchain in `proof/lean-toolchain` | `proof/check.sh`, the `lean_proof`, `lean_link_programs` and `lean_link_random` tests |

The macOS and Windows jobs have `continue-on-error` set: their results show on every run but do not
fail the workflow. Once a job passes, remove its `experimental: true` to make it required.
`.github/workflows/pages.yml` publishes `site/` to GitHub Pages (site/README.md). Neither workflow
has been run yet; the YAML was only checked for syntax here.
