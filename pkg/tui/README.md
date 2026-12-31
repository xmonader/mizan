# pkg/tui: full-screen programs in a terminal

A screen is a `Buffer` of cells. A program draws all of it each time and `Tui.show` writes only
what differs from what the terminal shows. There is no widget tree and no callback: the loop is the
program's.

```mizan
module main

import terminal.style.{Style}
import tui.event.{Event, Code}
import tui.session.{Tui}

fn main(sys: System) -> Unit {
  var tui = match Tui.open(sys.stdin, out: sys.out) {
    Some(t) => t
    None => return
  }
  while true {
    var screen = tui.screen()
    let _ = screen.put(0, y: 0, text: "q quits", style: Style.plain(), width: screen.width)
    tui.show(screen)
    match tui.next(within: 500.millis) {
      Some(Key(press: press)) => if press.code == Code.Char(text: "q") { break }
      Some(Closed) => break
      _ => ()
    }
  }
  tui.close()
}
```

| Module | What is in it |
|---|---|
| `tui.session` | `Tui`: takes over the terminal and gives it back, `screen()`, `show(screen)`, `next(within:)`, `suspend()` |
| `tui.buffer` | `Buffer`: `put`, `fill`, `restyle`, `lines()` for tests, `changes(before)` |
| `tui.layout` | `Rect.rows` and `Rect.columns` with fixed and shared sizes, `inner()`, `contains` |
| `tui.widgets` | `frame`, `line`, `list` and `table` with a `Scroll`, the text field `Input` |
| `tui.event` | `Event`: keys with Ctrl, Alt and Shift, the mouse, pastes, changes of size; `decode` |

- Styles are those of [`pkg/terminal`](../terminal). Wide characters take two columns and combining
  marks none; text that is drawn has its escape sequences and control characters removed, so that a
  file or a network peer cannot act on the terminal.
- The terminal is put back when the program ends in any way, a panic, `sys.process.exit`, SIGINT,
  SIGTERM or SIGHUP included, and while it is stopped (`Out.set_screen`, [docs/stdlib.md](../../docs/stdlib.md#output)).
  Ctrl-C and Ctrl-Z arrive as keys: the program decides, with `suspend()` for the second.
- A change of size is noticed by `next`, within the time it was told to wait.
- To test a screen, draw into a `Buffer.new(width, height: h, columns: Columns.new())` and look at
  `lines()` and `style_at`; to test what keys do, give `Event`s to the widgets.
- Unix only, as `Out.set_screen` is.

[`example`](example) is a log viewer that follows a file, filters it and shows a line in full:
`mizan pkg lock pkg/tui/example && mizan run pkg/tui/example -- app.log`.
The tests are in [`tests`](tests): `mizan pkg lock pkg/tui/tests && mizan run pkg/tui/tests`.
