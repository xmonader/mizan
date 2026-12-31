# Where time goes: `mizan profile`

```sh
mizan profile prog.mz [args...]        # or a project folder
mizan profile -o out prog.mz           # folded stacks in out/ instead of .mizan-cache/profile
```

The program runs as with `mizan run`; afterwards, on stderr, the functions by the time spent in
their own code:

```text
profile (interpreter): 2464.7 ms in Mizan functions, 2770.6 ms from start to end
   self ms    self   total ms   total      calls  function
    2165.7   87.9%     2165.7   87.9%          1  hot (h.mz:3)
     214.3    8.7%      214.3    8.7%          1  cold (h.mz:11)
      81.7    3.3%       81.7    3.3%       8361  fib (h.mz:19)
```

- **self** is the function's own code, built-in methods included; **total** adds what it called.
  Recursion counts once. Lambdas are listed as `closure (file:line)`.
- **Waiting is left out:** channels, `join`, sockets, `sleep`. That is why the sum can be less than
  the time from start to end.
- **Tasks** count only while they run. `par_map` workers run side by side, so their times add up to
  more than the time that passed.
- `profile.folded` has one line per call stack, `main;work;hot 1234` in microseconds, for flame
  graphs: `flamegraph.pl profile.folded > flame.svg`, or open it in speedscope. Direct recursion is
  one frame.
- Timing every call costs time: programs that make very many small calls look slower than they are,
  and the small functions a little more so.

## Compiled programs

`mizan profile` measures the interpreter. A compiled program spends its time elsewhere, so measure
it with the system's profiler. On Linux, with the development build, whose line numbers and
function names point at the Mizan source ([debugging.md](debugging.md)):

```sh
mizan build prog.mz -o prog
perf record -g ./prog
perf report --no-children            # self time; --children for total time
perf script | stackcollapse-perf.pl | flamegraph.pl > flame.svg
```

A function is called `module__name` there (`main__hot`, a method `main__Box__run`, a lambda
`main__main__closure`); names that start with `mz_` are the runtime. `mizan build --release -g`
measures the optimized program, but small functions are then part of their callers and their time is
listed there. On macOS, `sample` and Instruments read the same names; this has not been tried.
