# markdown

[CommonMark](https://spec.commonmark.org/0.31.2/) to HTML, with tables, strikethrough and task lists.

```mizan fragment
import markdown.html.{Markdown, MarkdownOptions}

let page = Markdown.to_html(comment)                       // safe for untrusted text
let docs = Markdown.to_html_with(text, options: MarkdownOptions.default() with { raw_html: true })
let exact = Markdown.to_html_with(text, options: MarkdownOptions.commonmark())
```

| Option | `default()` | `commonmark()` |
| --- | --- | --- |
| `raw_html`: pass HTML through | off (shown as text) | on |
| `unsafe_links`: any scheme | off | on |
| `tables`, `strikethrough`, `task_lists` | on | off |

With `unsafe_links` off a link or image keeps its destination only when it is relative or its scheme is
`http`, `https`, `mailto`, `ftp`, `ftps`, `tel`, `sms`, `xmpp`, `irc` or `ircs`; otherwise it is empty.

## Limits

- Time is linear in the input. Quotes and lists nest to 100 levels; deeper markers are text.
- Link references, and table cells filled in for short rows, expand at most in proportion to the
  input. A table has at most 128 columns.

## Differences

- Named character references: those of HTML 4, `&apos;` and a few more, not all of HTML 5.
- Unicode punctuation, which decides where emphasis may open, is taken from the main blocks, not the
  full character database. Labels are case folded by lower- then upper-casing.
- No heading anchors, footnotes or bare-URL links.

## Tests

`mizan pkg lock pkg/markdown/tests && mizan run pkg/markdown/tests`. With
`MIZAN_COMMONMARK_SPEC` naming the specification's `spec.json` (version 0.31.2, not included: it is
CC BY-SA), all 652 examples pass with `MarkdownOptions.commonmark()`.
