# hyper

Times other programs, in the manner of `hyperfine`, through the `Process` capability and the
statistics of `pkg/bench`.

```sh
mizan build examples/hyper --release -o hyper
./hyper 'sleep 0.05' 'sleep 0.1'
./hyper -r 50 --shell 'ls | wc -l'
./hyper --json 'my-program --flag'
```

```
command     median   spread    min .. max          note
sleep 0.05  51.0 ms  ± < 1 ms  50.0 ms .. 51.0 ms  2 outliers
sleep 0.1   101 ms   ± < 1 ms  100 ms .. 101 ms    2 outliers

`sleep 0.05` is the fastest
  1.98 times faster than `sleep 0.1` (1.97 .. 2.00)
```

## Accuracy

Each run is timed with `Clock.ticks()`, which counts whole **milliseconds**, around `Process.run`.
The time includes starting the process, an empty standard input, and reading all of its standard
output and error through pipes (`hyperfine` discards them by default). No start-up time is
subtracted. So:

- programs of 100 ms or more are timed to about 1%;
- programs of 10 ms are uncertain by 10% and more;
- below that the number says only "a few milliseconds"; `true` reads as `< 1 ms`.

On the machine tried, medians agreed with those of Python's `time.perf_counter` around
`subprocess.run` to the millisecond (51.0 and 101.0 ms for the sleeps).

Commands are split into words at white space, with `'..'`, `".."` and `\x`; there are no variables,
globs or redirections without `--shell`. Commands run one after another, all runs of one before
the next, so a change in the machine's load during the run shows as a difference between them.
There is no parameter scan, no preparation command and no export other than `--json`.
