# Guides

Guides for learning Mizan by doing, and for moving to it from another language. The
[language reference](../reference/README.md) states the rules precisely; these pages show how to use them.
Every Mizan program in them is type-checked and run, with its output compared, by
`mizan test --doc docs/guide/`.

## Coming from another language

| Guide | What it covers |
| --- | --- |
| [Mizan for Python programmers](python.md) | variables, collections instead of comprehensions, `Option` instead of `None`, records and enums instead of classes, `Result` instead of exceptions, tasks instead of threads and asyncio, pytest-style tests |
| [Mizan for Go programmers](go.md) | records, traits and `dyn` instead of structs and interfaces, `Result` and `?` instead of `if err != nil`, scopes and channels instead of goroutines and `WaitGroup`, resources instead of `defer` |
| [Mizan for Ruby programmers](ruby.md) | lambdas instead of blocks, Enumerable methods, traits as mixins, enums instead of symbols, `Option` instead of `nil`, RSpec-style tests |

Each guide ends with what Mizan does not have yet, so you can judge whether a port makes sense today.

## Tutorials

| Tutorial | What you build |
| --- | --- |
| [A command-line tool](tutorial-cli.md) | `seek`, a small `grep`: argument parsing, regular expressions, files through a read-only capability, tests with fakes, native and wasm builds |
| [A small web service](tutorial-web.md) | a to-do JSON API on `std.http`: an actor for state, routing with `match`, route tests without sockets, a server and client in one program |

## Tools

[Tooling](../tooling.md) covers `mizan doc`, the test runner (filters, parallel jobs, table and snapshot
tests, JUnit, coverage), benchmarks, the profilers, the debugger and the Debug Adapter Protocol server.
