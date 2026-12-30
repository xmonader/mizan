# redis_cli

A small `redis-cli` on `pkg/redis`.

```sh
mizan build examples/redis_cli --release -o redis_cli
./redis_cli -p 6379 set greeting hello        # one command
./redis_cli                                   # a prompt
./redis_cli --no-prompt --raw < commands.txt  # a script
```

Options: `-h`, `-p`, `-u <url>`, `-a`, `--user`, `-n`, `-2`, `-3`, `-x`, `-e`, `--raw`,
`--no-raw`, `--json`, `--no-prompt`, `--help`. Command lines from standard input are split as
`redis-cli` splits them (`"..."` with `\n`, `\xHH` and so on, `'...'`); `quit` or `exit` ends.
Arguments on the command line are taken as they are.

Exit status: 0; 1 when the server cannot be reached or the options are wrong, and with `-e` when a
command was answered with an error.

## Where it differs from redis-cli 7.0

Compared on 187 cases (RESP2 and RESP3; formatted, `--raw`, `--json`; every reply type; scripts
from standard input) against `redis-cli` 7.0.15, the output is the same byte for byte except:

- Mizan cannot ask whether standard output is a terminal, so the formatted style is the default
  also in a pipe (`redis-cli` switches to `--raw`), and the prompt is shown unless `--no-prompt`.
- There is no standard error, so errors go to standard output, also with `-e`.
- Standard output takes text only: in `--raw` and `--json`, bytes that are not UTF-8 are printed
  as U+FFFD. The formatted style escapes them as `redis-cli` does.
- A double below 1e-14 prints in the shortest form and not as `%.17g`.
- A failed `AUTH` or `SELECT` at the start ends the program.
- Not there: subscribing and `MONITOR` (the client refuses them), `-r`, `-i`, `--scan`, `--pipe`,
  line editing and history, cluster mode, TLS options (use `-u rediss://`).

`mizan test examples/redis_cli` checks the argument splitting, quoting and number formats.
