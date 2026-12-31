# html

HTML as browsers read it: a parser that follows the standard's tree construction, CSS selectors,
writing, and a sanitiser for HTML from strangers.

```mizan fragment
import html.parser.{parse}
import html.sanitize.{sanitize}

let doc = parse(page)                         // any text gives a tree
for a in doc.select("article a[href^='https:']")? {
  out.print_line("${doc.attribute(a, name: "href").or("")} ${doc.text(a)}")
}
out.print_line(sanitize(comment))             // safe to put in a `div`
```

## The tree

`html.parser`: `parse(text)`, `parse_with(text, options:)` and, for what setting `innerHTML`
does, `parse_fragment(text, context: "div")`. `HtmlOptions(scripting:, max_depth:)` says whether
the page runs scripts (which decides what `noscript` holds) and how deep elements nest (512).

`html.dom`: an `HtmlDocument` is a list of nodes that are named by number; 0 is the document.
`root_element`, `head`, `body`, `name`, `kind`, `parent`, `children`, `descendants`, `text`,
`attribute`, `set_attribute`, `create_element`, `create_text`, `append`, `insert_before`,
`detach`. A document that has been parsed also has `to_html`, `inner_html(n)` and
`outer_html(n)`. The text of the source is taken as characters: decode the bytes first.

## Selectors

`doc.select(css)`, `select_first(css)` and `select_within(n, css)`: types, `*`, `#id`, `.class`,
`[a]`, `=`, `~=`, `|=`, `^=`, `$=`, `*=` (with `i`), the combinators space, `>`, `+` and `~`,
lists with `,`, `:root`, `:empty`, `:not()`, `:first-`, `:last-`, `:only-` and `:nth-` `child` and
`of-type`. Matching takes one walk of the tree, however the selector is built.

## The sanitiser

`sanitize(text)` keeps what `Policy.default()` lists: text markup, lists, tables, links and
images. `sanitize_with(text, policy:)` takes a list of your own.

- Only listed elements and attributes are written; other elements go, their text stays.
- `script`, `style`, `iframe`, `object`, `template`, `textarea`, `svg`, `math` and their like go
  with all they hold, and no policy brings them back. Nor does any bring back `on...`, `style`,
  `srcdoc` or `srcset`.
- Addresses are relative or of a listed scheme (`http`, `https`, `mailto`), judged as a browser
  reads them: after character references, ignoring spaces and control characters.
- Links get `rel="noopener noreferrer nofollow"`.
- The result is parsed again and must come out unchanged, so what was checked is what a
  browser reads.

It is for the content of an element such as `div` or `td`, not for an attribute, a `script`, a
`style` or inside `svg`. It removes what runs code; it does not judge links and images that lead
somewhere unwelcome.

It was once checked against a browser: 30,000 malicious inputs were cleaned and the results loaded
in Chromium, where nothing dangerous was left and no code ran (41 of the same inputs ran code
uncleaned, so the check could tell). This is one test with one browser, not a proof or an audit.

## Tests

`cd tests && mizan run .` runs the tree construction tests of web-platform-tests (all pass; the
ones about running scripts are left out), attacks on the sanitiser, and made-up input
(`MIZAN_HTML_FUZZ=100000` for more).
