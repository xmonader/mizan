# The `mizan` command

This page is printed by `mizan help --markdown`; a test keeps it the same as the program's table.

Options may stand before or after the path, `--option=value` is `--option value`, and `--` ends the
options. A command that takes a file or project uses, without one, the project of the current
directory: the nearest directory upwards with a `mizan.toml`. For `run` and `profile`, mizan's
options come before the path or directly after it; everything from the first other word, or after
`--`, goes to the program unchanged.

Shell completion: `source <(mizan completion bash)` in `~/.bashrc`, `source <(mizan completion zsh)`
in `~/.zshrc` after `compinit`, or `mizan completion fish > ~/.config/fish/completions/mizan.fish`.

## Write and run

### `mizan new`

Create a project: <name>/mizan.toml and <name>/src/main.mz.

```sh
mizan new <name>
```

Example: `mizan new shop`

### `mizan run`

Check a program, then run its `main`.

```sh
mizan run [options] [file.mz|project] [program args...]
```

| Option | What it does |
|---|---|
| `--watch` | run again each time a source file of the project changes |
| `--trust-proofs` | drop the run-time `ensures` checks that an earlier `mizan prove` proved (docs/verify.md) |
| `--elide-proved-checks` | drop every run-time check that the proof cache shows proved for this source (docs/verify.md) |

Example: `mizan run wordfreq.mz --top 3 notes.txt`

### `mizan check`

Type-check without running.

```sh
mizan check [options] [file.mz|project]
```

| Option | What it does |
|---|---|
| `--format <text\|json>` | how diagnostics are written: for people, or JSON lines on stdout |

Example: `mizan check --format json`

### `mizan test`

Run `test` blocks and check the laws of traits on generated values.

```sh
mizan test [options] [file.mz|project]
```

| Option | What it does |
|---|---|
| `--backend <c\|llvm\|wasm\|all>` | compile the tests and run them natively (default: the interpreter) |
| `--coverage` | report the lines and branches that ran (docs/coverage.md) |
| `--coverage-out <dir>` | write the coverage report there (implies --coverage) |
| `--watch` | run again each time a source file of the project changes |
| `--format <text\|json>` | how diagnostics are written: for people, or JSON lines on stdout |
| `--trust-proofs` | drop the run-time `ensures` checks that an earlier `mizan prove` proved (docs/verify.md) |
| `--elide-proved-checks` | drop every run-time check that the proof cache shows proved for this source (docs/verify.md) |

Example: `mizan test --coverage`

### `mizan build`

Compile to an executable, a C library or a wasm module.

```sh
mizan build [options] [file.mz|project]
```

| Option | What it does |
|---|---|
| `-o <path>` | the file to write |
| `--release` | optimize (without it, a quick build that can be debugged) |
| `-g` | keep debugging information in an optimized build (docs/debugging.md) |
| `-O0` | no optimization |
| `-O1` | optimization level 1 |
| `-O2` | optimization level 2, that of --release |
| `-O3` | optimization level 3 |
| `--backend <c\|llvm>` | the code generator (default: c; docs/native.md, docs/llvm.md) |
| `--target <native\|wasm32-wasi>` | what to build for (docs/wasm.md) |
| `--lib` | a C static library and its header (docs/ffi.md) |
| `--emit-c` | write the C code instead of compiling it |
| `--emit-llvm` | write the LLVM IR instead of compiling it |
| `--cc <compiler>` | the C compiler (default: $CC, else one that is found) |
| `--schedule <parallel\|deterministic>` | how tasks are scheduled unless MIZAN_SCHEDULE says (docs/parallel.md) |
| `--trust-proofs` | drop the run-time `ensures` checks that an earlier `mizan prove` proved (docs/verify.md) |
| `--elide-proved-checks` | drop every run-time check that the proof cache shows proved for this source (docs/verify.md) |

Example: `mizan build --release -o shop`

### `mizan debug`

Build a program for debugging and start gdb or lldb on it (docs/debugging.md).

```sh
mizan debug [options] [file.mz|project] [program args...]
```

| Option | What it does |
|---|---|
| `--backend <c\|llvm>` | the code generator (default: c) |
| `--debugger <gdb\|lldb>` | which debugger (default: gdb, on macOS lldb; else the other) |
| `--vscode` | write .vscode/launch.json and tasks.json instead of starting a debugger |

Example: `mizan debug bank.mz -- --verbose`

### `mizan fmt`

Format in the canonical style.

```sh
mizan fmt [options] [file.mz|dir ...]
```

| Option | What it does |
|---|---|
| `--check` | change nothing; list the files that are not formatted |

Example: `mizan fmt --check`

### `mizan repl`

An interactive session (:help lists its commands).

```sh
mizan repl
```

Example: `mizan repl`

## Understand a program

### `mizan doc`

Documentation from doc comments and checked signatures (docs/doc.md).

```sh
mizan doc [options] [project|file.mz ...]
```

| Option | What it does |
|---|---|
| `-o <dir>` | write the pages there (default: .mizan-cache/doc) |
| `--std` | include the standard library |
| `--home <url>` | a link back to a website, shown on every page |
| `--private` | also what is not `pub` |
| `--no-deps` | leave out the dependencies |
| `--json` | write JSON to stdout instead of pages |
| `--check` | compile and run the samples in doc comments |
| `--missing` | list the public functions without a doc comment |
| `--show <name>` | print one declaration: `String.split`, `std.path` |

Example: `mizan doc --show String.split`

### `mizan profile`

Run a program and report the time spent in each function (docs/profile.md).

```sh
mizan profile [options] [file.mz|project] [program args...]
```

| Option | What it does |
|---|---|
| `-o <dir>` | where profile.folded is written (default: .mizan-cache/profile) |

Example: `mizan profile -o out sim.mz 1000`

### `mizan prove`

Prove @total and @proved code with an SMT solver (Z3 or cvc5).

```sh
mizan prove [options] [file.mz|project]
```

| Option | What it does |
|---|---|
| `--rlimit <steps>` | the solver's resource limit for one obligation |
| `--no-cache` | prove again what was proved before |
| `--format <text\|json>` | how diagnostics are written: for people, or JSON lines on stdout |

Example: `mizan prove bank.mz`

### `mizan audit`

List trusted modules, foreign functions and the capabilities of each dependency.

```sh
mizan audit [project]
```

Example: `mizan audit`

### `mizan bind`

Draft the `foreign` block of a C header, with clang (docs/ffi.md).

```sh
mizan bind [options] <header.h>
```

| Option | What it does |
|---|---|
| `--lib <name>` | the library to link (default: the header's name) |
| `--only <pattern>` | only what has this in its name, or matches it with `*`; may be given often |
| `-o <file>` | the file to write (default: stdout) |

Example: `mizan bind zlib.h --lib z --only 'inflate*' --only z_stream`

### `mizan expand`

Print the program after macro expansion.

```sh
mizan expand [file.mz|project]
```

Example: `mizan expand point.mz`

### `mizan core`

Print the Mizan Core term of a function without parameters, for proof/RefMain.lean.

```sh
mizan core <file.mz> [function]
```

Example: `mizan core sum.mz main`

## Packages

### `mizan pkg lock`

Resolve dependencies and write mizan.lock, keeping locked versions.

```sh
mizan pkg lock [options] [dir]
```

| Option | What it does |
|---|---|
| `--accept-new-key` | accept that a registry signs with a key other than the recorded one |

Example: `mizan pkg lock`

### `mizan pkg update`

Move registry dependencies to the newest versions that fit.

```sh
mizan pkg update [options] [dir]
```

| Option | What it does |
|---|---|
| `--accept-new-key` | accept that a registry signs with a key other than the recorded one |

Example: `mizan pkg update`

### `mizan pkg add`

Add a dependency to mizan.toml and lock it.

```sh
mizan pkg add [options] <name> [dir]
```

| Option | What it does |
|---|---|
| `--path <dir>` | a package in a directory |
| `--git <url>` | a package in a git repository, with --rev |
| `--rev <revision>` | the commit, tag or branch of --git |
| `--dir <dir>` | the folder of the package inside the repository |
| `--registry <url>` | the registry to use (default: $MIZAN_REGISTRY) |
| `--version <requirement>` | which versions of a registry package fit |
| `--allow <kinds>` | the capabilities the package may use, separated by commas |

Example: `mizan pkg add web --path ../web --allow Net`

### `mizan pkg tree`

Print the dependency tree.

```sh
mizan pkg tree [dir]
```

Example: `mizan pkg tree`

### `mizan pkg vendor`

Copy the dependencies into vendor/, which builds then use.

```sh
mizan pkg vendor [dir]
```

Example: `mizan pkg vendor`

### `mizan pkg diff-api`

Sort the changes of a public API into breaking and compatible ones.

```sh
mizan pkg diff-api <old-dir> <new-dir>
```

Example: `mizan pkg diff-api v1 v2`

### `mizan pkg check-version`

Fail unless the version number fits the API changes.

```sh
mizan pkg check-version <old-dir> <new-dir>
```

Example: `mizan pkg check-version v1 v2`

### `mizan pkg keygen`

Make a signing key.

```sh
mizan pkg keygen [options]
```

| Option | What it does |
|---|---|
| `--key-dir <dir>` | where the signing key is (default: ~/.mizan/keys) |

Example: `mizan pkg keygen`

### `mizan pkg publish`

Check, test, sign and publish the package.

```sh
mizan pkg publish [options] [dir]
```

| Option | What it does |
|---|---|
| `--registry <url>` | the registry to use (default: $MIZAN_REGISTRY) |
| `--key-dir <dir>` | where the signing key is (default: ~/.mizan/keys) |

Example: `mizan pkg publish --registry http://127.0.0.1:7878`

### `mizan pkg yank`

Withdraw a published version.

```sh
mizan pkg yank [options] <name> <version>
```

| Option | What it does |
|---|---|
| `--registry <url>` | the registry to use (default: $MIZAN_REGISTRY) |
| `--key-dir <dir>` | where the signing key is (default: ~/.mizan/keys) |

Example: `mizan pkg yank shop 0.1.0`

### `mizan pkg transfer`

Hand a package over to another signing key.

```sh
mizan pkg transfer [options] <name>
```

| Option | What it does |
|---|---|
| `--to <ed25519:HEX>` | the public key of the new owner |
| `--new-key-dir <dir>` | or the directory of the new key |
| `--registry <url>` | the registry to use (default: $MIZAN_REGISTRY) |
| `--key-dir <dir>` | where the signing key is (default: ~/.mizan/keys) |

Example: `mizan pkg transfer shop --new-key-dir keys`

### `mizan registry serve`

Serve a package registry with a transparency log (docs/registry.md).

```sh
mizan registry serve [options]
```

| Option | What it does |
|---|---|
| `--root <dir>` | where the registry keeps its packages |
| `--addr <host:port>` | where to listen (default: 127.0.0.1:7878) |

Example: `mizan registry serve --root data`

## Tools

### `mizan lsp`

The language server, over stdin and stdout (editors/README.md).

```sh
mizan lsp
```

Example: `mizan lsp`

### `mizan completion`

Print the completion script of a shell.

```sh
mizan completion <bash|zsh|fish>
```

Example: `source <(mizan completion bash)`

### `mizan help`

Explain a command; --version prints the version.

```sh
mizan help [options] [command]
```

| Option | What it does |
|---|---|
| `--markdown` | print the page docs/cli.md |

Example: `mizan help build`
