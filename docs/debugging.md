# Debugging compiled programs

A development build (`mizan build` without `--release`, on both backends) carries line numbers and
variables that point at the `.mz` source. `-g` adds them to an optimized build too: lines and
backtraces stay right, variables are often gone.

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

## gdb

```sh
mizan build prog.mz            # or --backend llvm
gdb ./prog
```

```text
(gdb) source /path/to/mizan/tools/mizan_gdb.py
(gdb) break prog.mz:10
(gdb) run
(gdb) backtrace
#0  main__total (items=[Item(name: "apple", qty: 3)], bonus=1) at /work/prog.mz:10
#1  main__main (sys=<capability>) at /work/prog.mz:17
...
(gdb) print items
$1 = [Item(name: "apple", qty: 3)]
(gdb) mz-locals
(gdb) next
```

`step`, `next`, `finish`, `up`, `watch` and conditions work as for C.

`tools/mizan_gdb.py` prints Mizan values (integers, floats, strings, lists, tuples, maps, records,
variants, ranges, `Bytes`, durations), shows parameters under their own names without the call site
the runtime passes, makes `step` pass over the runtime, and adds `mz-locals`: the variables of the
selected frame without the temporaries of the generated code (`info locals` shows those too, their
names start with `mz_`). At most 100 elements of a collection and 200 characters of a string are
printed.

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

The line numbers and names are ordinary DWARF, so `b prog.mz:10`, `run`, `bt` and `next` should work in
lldb; this has not been tested. There is no lldb printer for values yet. On macOS a development
build runs `dsymutil`, which writes `prog.dSYM` beside the program; this is untested too.
