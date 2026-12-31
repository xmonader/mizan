# Running programs (`std.process`)

`sys.process` runs other programs. There is no shell: a program gets its arguments as they are
written, so nothing in them is expanded or split.

`process.run(program, arguments)` waits for the program and gives its status and output as text.
For everything else there is `Command`:

```mizan
import std.process.{Process, Command, ProcessError}

fn branches(process: Process) -> Result[String, ProcessError] {
  let out = Command.new(process, program: "git")
    .args(["branch", "--list"])
    .env("LANG", value: "C")
    .timeout(10.seconds)
    .output()?
  Ok(out.text())
}

fn main(sys: System) -> Unit {
  match branches(sys.process) {
    Ok(text) => sys.out.print_line(text)
    Err(e) => sys.out.print_line(e.message())
  }
}
```

## The command

| Method | Effect |
|---|---|
| `arg`, `args` | more arguments |
| `dir(path)` | the directory it runs in |
| `env`, `env_remove`, `env_clear` | its environment; without these it is this program's |
| `stdin_text`, `stdin_bytes` | its input |
| `stdin_pipe` | its input is what `child.write` sends, until `child.close_input` |
| `stdin_inherit` | it reads this program's input (and is then `foreground`) |
| `stdout(to)`, `stderr(to)` | `Capture`, `Inherit`, `Discard`, or for errors `Merge` |
| `limit(bytes)` | the most that `output` accepts of each stream (64 MiB without it): more is the error `ProcessTooMuchOutput` and the program is killed; nothing is cut off |
| `timeout(after)` | kill it when it has not ended by then |
| `foreground` | stay in this program's process group |
| `pipe(next)` | the pipeline `self \| next` |

Three methods start it:

| Method | Waits | Output without `stdout`/`stderr` | Error output |
|---|---|---|---|
| `output` | yes | captured | captured |
| `status` | yes | inherited | inherited |
| `spawn` | no | captured | inherited |

`output` reads both streams and feeds the input at the same time, so a full pipe cannot stop the
program. A pipeline fails with the status of the last of its programs that failed.

## A running program

`spawn` gives a `Child`, a resource:

- `read_line`, `read_error_line`, `read(count)` take its output while it runs;
- `write`, `write_text`, `close_input` feed it;
- `terminate`, `kill`, `signal(n)` stop it;
- `try_wait`, `wait` and `output` give how it ended: `Exited(code:)` or `Signaled(signal:)`.

When a `Child` goes away without having been waited for, also through a panic or a cancelled
scope, the program is killed and waited for. Each program has a process group of its own, so what
it has started is killed with it, and a Ctrl-C at the terminal does not reach it. With
`foreground` (or `stdin_inherit`) it stays in this program's group: it may read from the terminal
and gets Ctrl-C, and killing it does not reach its own children.

## Narrowing and tests

`process.only(["git"])` is a `Process` that runs the programs of those names and nothing else.
The name must be written as listed (`git` does not allow `/usr/bin/git`), and such a `Process`
cannot change `PATH`, `LD_*` or `DYLD_*`, clear the environment, run a relative path in another
directory, or end this program. It restricts which program is started, not what that program does.

`Process.fake(programs)` starts nothing. Each `FakeProgram` says what one program writes and how
it ends; with `echo` it first copies its input. A program that is not listed does not exist, and
`process.calls()` gives what was started.

## Targets

Interpreter and C on Linux, macOS and Windows; LLVM on Linux and macOS. A WebAssembly program
that uses `sys.process` does not build.

On Windows the program is found and its arguments are quoted as Rust's standard library does.
Nothing goes through `cmd.exe`, so a batch file (`.bat`, `.cmd`), which only `cmd.exe` runs, is
refused, by `process.run` too. Windows has no signals: `signal(2)`, `signal(9)` and `signal(15)`
end the program and it reports `Signaled` with that number, other numbers do nothing, and a
Ctrl-C at the console reaches every program there. A grouped program is in a job object: what it
has started is ended with it, and also when the `Child` is dropped or this program ends. Under
`mizan run`, a program that it starts in the instant before it is put in the job escapes; a native
build has no such instant.
