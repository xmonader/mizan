# The REPL

`mizan repl` starts an interactive session on the reference interpreter. It reads standard
input, so it also runs scripts: `mizan repl < session.txt`. The banner and prompts are shown
only on a terminal.

```
mz> fn pos(x: Int) -> Int
..>   requires x > 0
..> = x * 2
mz> pos(21)
= 42 : Int
mz> let y = pos(5)
mz> :type y + 1
y + 1 : Int
mz> pos(-1)
panic: precondition failed: `x > 0`
  --> <input>:1:1
  |
1 | pos(-1)
  | ^^^^^^^
  = note: where x = -1
  = note: the caller of `pos` must ensure it (declared at <session>)
```

Input continues while `(`, `[` or `{` are open, and while an item (`fn`, `record`, `enum`, `type`,
`trait`, `impl`, `import`, `const`, `@derive`, ...) is incomplete at its end; a blank line ends an
item. An expression prints its value and type; a `String` value is shown in quotes.

Commands: `:type <expr>` or `:t` (type without running), `:reset` (forget everything), `:help`,
`:quit` or `:q`. End of input also leaves.

## Line editing

On a Linux terminal the REPL has its own line editor (raw mode through termios, no dependency):

- Left/Right, Home/End, Ctrl-A/E/B/F, Backspace and Delete move and edit within the line.
- Up/Down and Ctrl-P/N walk the history, which is kept in `~/.mizan_history` across sessions.
- Tab completes keywords, built-in type names and the names the session has declared; with several
  matches it completes the common prefix and lists them.
- Ctrl-C drops the input being typed (including the lines of an unfinished item); Ctrl-D on an
  empty line leaves.

Piped input, and terminals on other systems, are read line by line without editing.

## How it works

The session is one program: accepted items go after a generated
`fn main(sys: System) -> Result[Unit, IoError]` and accepted statements go inside it. Each input
is type-checked as part of the whole program, with the full checker, so diagnostics carry their
usual codes (`M0300` and so on).

Each accepted statement runs once. The interpreter resumes `main` after the statements that
already ran, with the bindings they left, so output and other side effects (file writes, clock
reads) are not repeated. An input that does not check, or that panics or returns `Err` when run
(a contract violation, for example), is discarded and the bindings stay as they were.

Diagnostics and panics point at the lines of the current input (`--> <input>:2:3`). A location
outside it, such as the declaration of a function entered earlier, is shown as `<session>`.

## Limits

- Contracts are checked at run time, as with `mizan run`; `mizan prove` is not run.
- Values without a literal form are shown in angle brackets with their type (`= <fn> : fn(Int) ->
  Int`).
- Each checked program is kept in memory so that values (closures included) can outlive it; memory
  grows with the session.
- No completion of record fields or methods after `.`; a value holding a closure may misbehave
  after a later `import`.
