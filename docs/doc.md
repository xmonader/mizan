# Documentation: `mizan doc`

```sh
mizan doc                          # this project, its dependencies and std, into .mizan-cache/doc
mizan doc --std pkg/web -o out     # a package and the standard library, into out/
mizan doc std.path                 # one module in the terminal
mizan doc . --show cookie.name     # one declaration of a project: <package>.<module>.<name>
mizan doc . --check                # compile and run the samples of the doc comments
mizan doc . --missing              # public functions without a doc comment
mizan doc . --json                 # for other tools
```

Open `index.html` in a browser. The pages need no server and load nothing from the network; the
search (press `/`) works from `file://`.

## Doc comments

There is no special syntax. The `//` lines directly above a declaration document it; a blank line
ends the comment. A field or variant may instead be documented at the end of its line, and a module
by the comment block at the top of its file. A rule such as `// ===== Sets =====` documents nothing.
`mizan fmt` keeps the comments where they are, and the language server shows them on hover.

```mizan
// The area of a rectangle.
//
// Sides are whole numbers, so the result is exact.
fn area(width: Nat, height: Nat) -> Int = width * height

pub fn main(sys: System) -> Unit {
  sys.out.print_line("${area(2, height: 3)}")
}
```

In the text, a blank `//` line starts a paragraph, `- ` a list item, and four spaces of indentation
a preformatted block. A name between backquotes links to its declaration when the module can name
it: `` `Item` ``, `` `Item.count` ``, `` `std.path` ``. Everything else is shown as written; there is
no HTML.

## What the pages show

For each module: its types with fields and variants, traits with their methods and laws, functions
with their signatures as written (parameters, defaults), contracts (`requires`, `ensures`,
`decreases`, record invariants), and the capabilities a call needs, including those held by a
record it is given. Types link to their declarations, across packages and into the standard
library. Only `pub` items are shown (`--private` shows all). A program that does not type-check is
not documented.

## Samples

A fenced block in a doc comment is Mizan unless its info string says otherwise. Each one is a file of
its own, written as a user of the package writes it, so it names what it imports. A sample without
declarations is the body of a test:

````mizan fragment
// The last component of a path.
//
// ```
// import std.path.{Path}
// assert Path.from("a/b.txt").file_name() == Some("b.txt")
// ```
````

`mizan doc --check` compiles every sample of the packages it is given and runs their tests; a sample
marked ` ```mizan fragment ` is skipped, and ` ```text ` is not Mizan. A `main` is compiled, and run
only in a ` ```mizan run ` sample or in one that is directly followed by an ` ```output ` block; then
what it prints must be exactly that block.
In a project the samples of private items are not looked at; in a single file all are.

## JSON

`--json` prints `{"format": 1, "modules": [...]}`. A module has `name`, `package`, `doc` and
`declarations`; a declaration has `kind`, `name`, `anchor`, `doc`, `signature`, `requires`,
`ensures`, `decreases`, `invariants`, `needs`, `members`, `methods` and `implementations`. A
`signature` or contract is `{"text", "links"}`, each link with `start` and `end` in characters and a
`target` of `module` and `anchor`. The same input gives the same bytes, for the pages too.

## Limits

- The methods of built-in types (`String`, `List`, `Map`, `Int`, ...) are part of the compiler, not of
  a module, so they have no page; [docs/stdlib.md](stdlib.md) describes them.
- Items that macros generate are not listed.

## The built-in types

`String`, `List`, `Map`, `Int`, the capabilities and the other types that are part of the language have
a page each, under `builtin`; `mizan doc String.split` prints one method. The pages are made from
`crates/mizan-check/src/builtins.txt`, which lists each method with its signature and a line of text. The
checker accepts no method that is not listed, so none can be without a page, and a test compiles every
signature. `mizan doc --std --check` runs the sample of each type.

A method of the standard library cannot be private. One whose comment begins with `Internal:` is a
helper of its module: it is left out of the pages unless `--private` is given.
