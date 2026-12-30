# Monkey

The language of Thorsten Ball's books *Writing an Interpreter in Go* and *Writing a Compiler in Go*,
written in Mizan from its published behaviour: integers, booleans, strings, arrays, hashes,
first-class functions and closures, and the builtins `len`, `puts`, `first`, `last`, `rest`, `push`.

It has two engines that run the same programs: a tree-walking evaluator and a compiler to
instructions for a stack machine.

```sh
mizan run . -- program.monkey                  # the VM
mizan run . -- --engine=eval program.monkey    # the evaluator
mizan run .                                    # a REPL; an unfinished line is continued
mizan build --release . -o monkey
```

## Source

| File | Contents |
| --- | --- |
| `lexer.mz`, `parser.mz` | tokens; a Pratt parser that also resolves every name to a slot |
| `ast.mz`, `value.mz` | the tree; values, operators and builtins shared by both engines |
| `eval.mz` | the evaluator |
| `compiler.mz`, `vm.mz` | instructions and the machine |
| `main.mz`, `tests.mz` | file runner and REPL; tests with random programs |

## Differences from the books

- A closure copies the values it uses when it is made. A function can call itself by the name it
  is bound to, and top-level names are looked up when used (so top-level functions can be mutually
  recursive), but two local functions cannot call each other.
- Functions print as `<function>`. `==` on arrays, hashes and functions is an error (the books
  compare addresses, and Mizan values have none).
- Integers wrap around, as in Go. Hashes print in key order.
- Errors report `line:column`.

## Limits

Source nested more than 600 levels is refused. Recursion that is too deep is the error
`stack overflow`: the VM allows 100 000 frames, the evaluator about 1 000 (it recurses in Mizan,
which stops at 10 000 calls). Strings and arrays are limited to 4 000 000 elements. Printing stops
after 40 levels or about 100 000 characters. There is no limit on running time.

## Tests

```sh
mizan test .        # expected results, and 600 random programs run by both engines
tests/run.sh        # tests/*.monkey with both engines under run, C and LLVM
```

## Speed

`bench/fib.monkey` is `fib(30)`, measured on a busy shared Linux machine (load 10 to 12) with `--release` builds:

| | C backend | LLVM backend |
| --- | --- | --- |
| VM | 4.2 to 6.1 s | 3.8 to 6.0 s |
| evaluator | 5.8 to 10 s | 4.4 to 8.6 s |

CPython runs `bench/fib.py`, the same function in Python, in about 0.2 s. Most of the difference is
memory traffic: every Mizan enum value with a field (each Monkey integer) is a heap allocation, and
so is every `Ok(..)` returned by an operation.
