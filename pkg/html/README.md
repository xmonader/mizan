# html

HTML as browsers read it: a parser that follows the standard's tree construction, CSS selectors,
and writing.

```mizan fragment
import html.parser.{parse}

let doc = parse(page)                         // any text gives a tree
for a in doc.select("article a[href^='https:']")? {
  out.print_line("${doc.attribute(a, name: "href").or("")} ${doc.text(a)}")
}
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

## Tests

`cd tests && mizan run .` runs the tree construction tests of web-platform-tests (all pass; the
ones about running scripts are left out).
