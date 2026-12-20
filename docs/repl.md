# The REPL

`mizan repl` starts an interactive session on the reference interpreter. It reads standard
input, so it also runs scripts: `mizan repl < session.txt`. Prompts are shown only on a terminal;
there is no line editing (use `rlwrap mizan repl` for history and arrow keys).

```
mz> fn pos(x: Int) -> Int
..>   requires x > 0
..> = x * 2
mz> pos(21)
= 42 : Int
mz> let y = pos(5)
mz> :type y + 1
y + 1 : Int
```

Input continues while `(`, `[` or `{` are open, and while an item (`fn`, `record`, `enum`, `type`,
`trait`, `impl`, `import`, `@derive`, ...) is incomplete at its end; a blank line ends an item.
An expression prints its value and type; a `String` value is shown in quotes.

Commands: `:type <expr>` (type without running), `:reset` (forget everything), `:help`, `:quit`.

## How it works

The session is one program: accepted items go before a generated
`fn main(sys: System) -> Result[Unit, IoError]` and accepted statements go inside it. Each input
is type-checked as part of the whole program, with the full checker, so diagnostics carry their
usual codes (`M0300` and so on). An input that does not check, or that panics or returns `Err`
when run (a contract violation, for example), is discarded and the session goes on. When an input
is accepted the whole program runs again and only the output after the earlier inputs' output is
shown; the interpreter is deterministic, so that output is the same on every run.

## Limits

- Earlier statements re-run on every input. Effects outside the program's own output (file
  writes, environment reads, the real clock) happen again each time; output that depends on them
  can make the shown suffix wrong.
- Diagnostics point at lines of the generated program (file `<repl>`), not at input lines.
- Contracts are checked at run time, as with `mizan run`; `mizan prove` is not run.
- A value with no text form is shown as `<value>` with its type.
- No line editing, history file or tab completion.
