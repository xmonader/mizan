# Native compilation (`mizan build`)

`mizan build` compiles a checked Mizan program (one file or a project directory) to portable C11 and
builds it with the system C compiler.

```sh
mizan build prog.mz                 # ./prog
mizan build myproject -o app        # a project: its `main` module is the entry point
mizan build prog.mz --release       # -O2 (default -O1)
mizan build prog.mz --emit-c        # write prog.c instead of building
mizan build prog.mz --cc clang      # or CC=clang mizan build prog.mz
```

The C compiler is `cc` unless `--cc` or the `CC` environment variable says otherwise. The generated file
is one translation unit: the runtime (`crates/mizan-codegen-c/src/runtime.c`, embedded with
`include_str!`) followed by the program. It needs only the C standard library, `libm`, and on Unix
`pthread` (the program runs on a thread with a 1 GiB stack, like the interpreter).

## How it works

- **Same value model as the interpreter.** A value is a 16-byte tagged word. Strings, lists, tuples,
  maps, records, variants, ranges and closures are heap objects with a reference count. Every mutation
  goes through a helper that copies a shared object first (copy on write, in place when the count is 1),
  so `var b = a; b.push(1)` never changes `a`. Literals and function values are immortal objects.
- **Generics are monomorphized.** Each function or method is compiled once per distinct substitution of
  its type parameters, so trait-static calls such as `T.empty()` and refinement checks of generic aliases
  are resolved at compile time.
- **Same checks, same messages.** Checked `Int` arithmetic (`__builtin_*_overflow` on GCC/Clang,
  portable checks elsewhere), division by zero, list bounds, missing map keys, `requires` (blaming the
  caller), `ensures`, record invariants (on construction, `with`, field writes, mutating methods and
  `inout` write-back), loop invariants and `decreases`, `assert`, refinement narrowing, exhaustive
  `match`, the call depth limit of 10 000. Panic text, `where x = ...` notes and the source snippet are
  the interpreter's, byte for byte (source locations are rendered at compile time), and the exit status
  is 1. `main` returning `Err(e)` prints `error: main returned Err(e)` and exits 1.
- **Same output.** Value display (including floats as Rust prints them), map order (maps are sorted
  vectors under the interpreter's total order), stable sorting, string splitting/trimming with Unicode
  whitespace, argument parsing (`flag`, `positional`) and `read_text` errors follow the interpreter.
- **Never wrong code.** A construct the backend does not handle is rejected with a coded diagnostic that
  names it, and nothing is built.

## Supported / not yet

| Area | Status |
|---|---|
| `Int`, `Float64`, `Bool`, `String`, `Unit`, tuples, `List`, `Map`, `Option`, `Result`, ranges | supported |
| records, enums (with named fields), `with`, field and index assignment, compound assignment | supported |
| refinement (`range`/`where`), `distinct` types, `T.check`, `T.parse`, `T.from`, `.value` | supported |
| functions, named arguments, `inout`, recursion, generics (monomorphized), traits and impls, `Self` | supported |
| closures (captured by value), functions and methods as values, `|>` pipelines | supported |
| `if`, `match` (guards, nested, literal, range and tuple patterns), `while`, `for`, `loop`/`break` value, `return`, `?` | supported |
| contracts: `requires`, `ensures`, `old`, invariants, loop invariants, `decreases`, `assert`, `forall`/`exists` | supported |
| built-in methods on strings, numbers, lists, maps, options, results, ranges, `Args` | supported (all the interpreter has) |
| `System` capabilities: `out.print`/`print_line`, `fs.read_only().read_text`, `args` | supported |
| projects (`mizan.toml`, modules, imports) | supported |
| `scope`, `spawn`/`join`, deadlines (structured concurrency) | not yet: `M1000` |
| channels | not yet: `M1001` |
| `select` | not yet: `M1002` |
| actors (`send`, `ask`) | not yet: `M1003` |
| a built-in method the runtime lacks (only concurrency ones today) | `M1004` |
| anything the checker left unresolved for this backend | `M1009` |
| `mizan test` blocks and trait-law property tests | not compiled: use `mizan test` |
| `lowercase` / `uppercase` | ASCII letters only (the interpreter maps all of Unicode) |

Known differences that cannot change output of a correct program: a temporary that is live when
`return`, `break`, `continue` or `?` leaves an expression early may be freed late or not at all (memory,
not behaviour; reference counts only ever err upward, which can cost an extra copy but never shares a
mutation). On non-Unix systems the program runs on the main thread's default stack.

## Differential test

`crates/mizan-cli/tests/native.rs` builds every program in `tests/conformance/`, `examples/` and
`crates/mizan-codegen-c/tests/programs/`, runs it, and requires stdout, stderr and exit status to equal
`mizan run` exactly; a program the backend rejects must be rejected with an `M1000`-range diagnostic.
It is skipped with a note when no C compiler is found. Current result:

- **48 programs compiled and matched the interpreter**: 44 conformance programs, `examples/proved_bank.mz`,
  and the three programs in `tests/programs` (`values.mz`: nested value semantics, `inout`, closures,
  monomorphized trait-generic code, maps, strings, `?`, `loop` values, quantifiers; `invariant_fails.mz`;
  `overflow.mz`). This includes every contract, refinement, overflow and bounds panic in the suite.
- **18 rejected as unsupported**, all for concurrency: `examples/inventory.mz`, `examples/tour.mz`,
  `examples/wordfreq.mz` and conformance 46, 47, 48, 50, 51, 53, 81 (`M1000`/`M1003`), 82, 83, 84, 85, 86,
  88, 90, 91 (channels/select, `M1001`/`M1002`).
- 32 conformance programs are not run: they expect a compile error or are `mizan test` programs.

## Benchmarks

Measured on the development machine (4 cores, GCC 13.3, `mizan` built with `cargo build --release`,
native binaries with `--release`), wall time of the whole process, three runs each:

| Program | `mizan run` | native | speed-up |
|---|---|---|---|
| `fib(30)` (naive recursion, 1.3 M checked calls) | 0.89 / 1.05 / 1.24 s | 0.012 / 0.012 / 0.013 s | ~80x |
| loop-heavy: 1 M `push`, a `for` over the list with map updates, a `map`/`with` pipeline | 0.94 / 0.97 / 1.00 s | 0.050 / 0.050 / 0.072 s | ~18x |

The loop program keeps every check (overflow, bounds, copy on write); its time is dominated by the
million map updates through the sorted-vector map.

## Not done yet

- Concurrency (`scope`, tasks, channels, `select`, actors). The interpreter runs these on a deterministic
  scheduler; the native runtime would need the same scheduler to match its behaviour.
- Unboxed, per-type layouts: values stay uniformly tagged even where the static type is known (arithmetic
  on known `Int`s skips reference counting but still checks tags).
- Unicode case mapping in `lowercase`/`uppercase`.
- A hash map; `Map` is a sorted vector (O(log n) lookup, O(n) insertion).
