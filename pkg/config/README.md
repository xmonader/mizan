# config

Settings from defaults, `.env` files and the environment.

```toml
[dependencies]
config = { path = "../config", allow = ["Fs"] }
```

```mizan
module main

import config.settings.{Config, ConfigError}
import std.fs.{Path}

fn port(sys: System) -> Result[Int, ConfigError] {
  Config.new().defaults([("PORT", "8080")]).file(sys.fs.read_only(), path: Path.from(".env"))?.env(
    sys.env,
    prefix: "APP_",
  ).int("PORT")
}

fn main(sys: System) {
  match port(sys) {
    Ok(n) => sys.out.print_line("port ${n}")
    Err(e) => sys.err.print_line(e.message())
  }
}
```

## Sources

`defaults(pairs)`, `file(fs, path:)`, `env(env, prefix:)` and `set(name, value:)` each lay their
values over what is there, so the order of the calls is the order of strength. A missing file adds
nothing unless `required: true`; a file that cannot be read or parsed is an error. With a prefix,
only the variables that start with it are taken, under their names without it.

`get`, `require`, `int` and `bool` read a setting. No error repeats a value, and `Config` cannot be
printed: settings hold secrets. The file system and the environment are what you pass in, so
`Fs.fake()` and `Env.fake(pairs)` test a program's configuration.

## The `.env` format

`config.dotenv.parse_dotenv(text)` gives the pairs in order.

- `NAME=value`, with `export ` allowed before the name. A name is letters, digits, `_`, `.` and
  `-`, and does not begin with a digit, `.` or `-`.
- A bare value ends at the line end or at a `#` after a blank; blanks around it are dropped.
- In single quotes everything is as written. In double quotes `\n`, `\r`, `\t`, `\"`, `\\` and
  `\$` are escapes, and other backslashes stay. A quoted value may span lines.
- Nothing is expanded: `$HOME` and `${X}` stay as they are.
- Errors name the line.

## Tests

`mizan pkg lock pkg/config/tests && mizan run pkg/config/tests`: 250 made-up files read as
`python-dotenv` reads them without interpolation (`tests/src/vectors.mz`), the rules above, the
layers with fakes and damaged input.
