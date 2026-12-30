# terminal

Colours, tables, progress bars and spinners, and the cleaning of untrusted text.

```mizan fragment
import terminal.text.{Columns, strip}
import terminal.style.{Style, Color, Terminal}
import terminal.table.{Table, Align, Border}
import terminal.progress.{ProgressBar, Spinner, redraw}

out.print_line(strip(untrusted))                 // no escape sequences, no control characters
let term = Terminal.from_env(sys.env)
out.print_line(term.paint("done", style: Style.color(Color.Green)))

var table = Table.new(["name", "size"])
table.aligns = [AlignLeft, AlignRight]
table.border = BorderLines
table.add_row(["a.txt", "12"])
for line in table.render(term) { out.print_line(line) }

let bar = ProgressBar.new(total: 100, label: "copy")
out.print(redraw(bar.line(42)))
let flushed = out.flush()
```

| Module | Items |
| --- | --- |
| `terminal.text` | `strip`, `single_line`; `Columns.new()` with `of(s)`, `of_code(c)`, `truncate(s, width:)` |
| `terminal.style` | `Style` (`plain`, `color`, `apply`), `Color`, `Terminal` (`from_env`, `plain`, `paint`) |
| `terminal.table` | `Table` (`new`, `add_row`, `add_styled_row`, `render`), `Align`, `Border` |
| `terminal.progress` | `ProgressBar` (`new`, `line`), `Spinner` (`new`, `tick`), `redraw` |

`Terminal.from_env` turns colour off for `NO_COLOR` or `TERM=dumb` and on for `FORCE_COLOR` or
`CLICOLOR_FORCE`. Table cells and labels are cleaned, so a file name cannot move the cursor or set
the window title.

## Limits

- Mizan cannot yet ask whether the output is a terminal or how wide it is: the width is `COLUMNS` or
  80, and a program that may be piped should offer a flag to turn colour and progress off.
- No raw keyboard mode (it needs system calls).
- Widths follow Unicode 15's East Asian Width and marks. Terminals differ on emoji sequences; a
  character after a zero width joiner counts as nothing. Compared with Python's `wcwidth` 0.9.1, 683 of
  286,654 assigned code points differ: mostly spacing marks (one column here) and characters that
  Unicode 16 made wide.

## Tests

`mizan pkg lock pkg/terminal/tests && mizan run pkg/terminal/tests`.
