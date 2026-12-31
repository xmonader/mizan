# readline

Lines typed at a terminal, with editing, history and completion. From anything else (a pipe, a
file, a terminal that cannot) it reads plain lines, so a program needs no second path.

```mizan fragment
import readline.reader.{Reader, Read}

var reader = Reader.new()
reader.completes_with(fn(before) => ["help", "quit"])
let loaded = reader.keep_history(sys.fs, path: Path.from(".app_history"))
while true {
  match reader.read(sys.stdin, out: sys.out, prompt: "> ")? {
    Line(text: text) => run(text)
    Interrupted => continue
    EndOfInput => break
  }
}
```

Depend on it with `readline = { path = "...", allow = ["Fs", "In", "Out"] }`. A full program is in
`example/`.

| Keys | |
| --- | --- |
| Left, Right, Ctrl-B, Ctrl-F | by character, as a reader sees it (an accent or a flag is one) |
| Ctrl-Left, Ctrl-Right, Alt-B, Alt-F | by word |
| Home, End, Ctrl-A, Ctrl-E | to the ends of the line |
| Backspace, Delete, Ctrl-D | delete a character |
| Ctrl-W, Alt-D | cut a word to the left, to the right |
| Ctrl-U, Ctrl-K | cut to the start, to the end of the line |
| Ctrl-Y | put back what was cut |
| Up, Down, Ctrl-P, Ctrl-N | the lines of the input, then the history |
| Tab | complete; a list when there are several ways |
| Enter | submit, if the input is complete; else a new line |
| Alt-Enter, Ctrl-J | a new line |
| Ctrl-C, Ctrl-D on nothing, Ctrl-L | drop the input, end, clear the screen |

- `completes_when(fn(text) -> Bool)` says when Enter submits, such as when the brackets are closed.
- Pasted text is inserted as it is (bracketed paste): a line end in it does not submit, and control
  characters are left out.
- `keep_history` reads the file and adds each new entry, keeping the last 1000. The file is made
  readable by its owner only; do not keep a history of passwords.
- `Editor` (`readline.editor`) and `decode` (`readline.keys`) work without a terminal, for tests.

Limits: an input taller than the screen redraws badly, since a terminal cannot move above its top;
a change of the window size is seen at the next key; output of other tasks during a read is not
redrawn around; native Windows reads plain lines only, as `sys.stdin` does not work there yet.
`mizan repl` has its own editor, written in Rust.

## Tests

`mizan pkg lock pkg/readline/tests && mizan run pkg/readline/tests`.
