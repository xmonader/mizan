# Debugging compiled programs

A development build (`mizan debug`, and `mizan build` without `--release`, on both backends) carries line
numbers and variables that point at the `.mz` source. To see every variable, use `mizan debug` or
`mizan build -g`: without `-g` a small program is optimized a little, so a debugger shows some variables
as `<optimized out>`. With `--release`, `-g` keeps lines and backtraces right; variables are often gone.

## Backtraces of panics

A program built by `mizan build`, on either backend and with or without `--release`, prints the Mizan
functions it was in when `MIZAN_BACKTRACE=1` is set and it panics:

```text
panic: division by zero: 1 / 0
  --> p.mz:1:37
  ...
backtrace:
  0: divide at p.mz:1:37
  1: closure in main at p.mz:4:25
  2: main at p.mz:5:25
```

Each line has the place that function had reached. For a broken precondition, which blames the
caller, the first line is the called function at that place. A panic in a task shows the calls of
that task. Of more than 30 calls the middle is left out. Without the variable nothing changes.
`mizan run` and wasm modules have no backtrace.

## `mizan debug`

```sh
mizan debug prog.mz                  # or a project; `mizan debug` alone is the project here
mizan debug prog.mz -- --verbose     # arguments of the program
mizan debug --backend llvm prog.mz
```

It builds a development build into `.mizan-cache/debug/` and starts gdb on it, or lldb where there is
no gdb (on macOS lldb comes first; `--debugger` chooses). The printer of Mizan values is inside the
`mizan` binary and is loaded already.

```text
(gdb) break prog.mz:10
(gdb) run
(gdb) backtrace
#0  main__total (items=[Item(name: "apple", qty: 3)], bonus=1) at /work/prog.mz:10
#1  main__main (sys=<capability>) at /work/prog.mz:17
(gdb) print items
$1 = [Item(name: "apple", qty: 3)]
(gdb) info locals
(gdb) next
```

`step`, `next`, `finish`, `up`, `watch` and conditions work as for C. A backtrace, `info args` and
`info locals` show Mizan frames, parameters and variables only, not the runtime, its temporaries or the
call site it passes around; `step` passes over the runtime. Values print as Mizan writes them; at most
100 elements of a collection and 200 characters of a string. (The line "Run till exit from" of
`finish` still shows the C parameters.)

Without `mizan debug`, load the same printer in a gdb of your own: `source
/path/to/mizan/tools/mizan_gdb.py`.

## VS Code

```sh
mizan debug --vscode prog.mz
```

writes `.vscode/launch.json` and `tasks.json` (it changes neither if it exists, and prints what to add):
for gdb they use the C/C++ extension, for lldb CodeLLDB. To set breakpoints in `.mz` files, turn on the
setting `debug.allowBreakpointsEverywhere`. This has not been tried in VS Code.

## Names

- A function is `module__name`; `main__name` in a file without modules; a method
  `module__Type__name`; a closure `outer__closure`; an actor handler `module__Actor__handler`; a
  second instance of a generic function `name__2`.
- A variable keeps its name. It gets a trailing `_` where C would not allow it (`int_`, `free_`,
  `errno_`, a name that starts with a capital), and a second variable of the same name in one
  function is `name__2`.

## What a debugger does not show

- Inside an actor handler or a `drop` block, the parameters and fields have no names of their own.
- A variable that is not set yet prints as `<unreadable>` or as an old value.
- The runtime has no line numbers: its frames show only a function name.

## lldb and macOS

`tools/mizan_lldb.py` prints values, adds `mz-locals`, limits `bt` to Mizan frames and steps over the
runtime. **It has not been tested**: it was written against the documented interface of lldb, without an
lldb to run it. The line numbers and names are ordinary DWARF. On macOS a development build runs
`dsymutil`, which writes `prog.dSYM` beside the program; this is untested too.
