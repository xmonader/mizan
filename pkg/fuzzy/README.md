# fuzzy

Scored fuzzy search, as a file finder or a command palette does it.

```toml
[dependencies]
fuzzy = { path = "../fuzzy" }
```

```mizan
module main

import fuzzy.fuzzy.{fuzzy_search}

fn main(sys: System) {
  let files = ["src/main.mz", "docs/manual.md", "src/domain.mz"]
  for hit in fuzzy_search("main", candidates: files, limit: 10) {
    sys.out.print_line("${hit.score} ${hit.text} ${hit.positions}")
  }
}
```

A candidate matches when the characters of the query appear in it in that order. A query with no
capital letter ignores case; one with a capital asks for the case as written.

`fuzzy_match(query, text:)` gives `FuzzyMatch { score, positions }` or `None`; `positions` are
the matched characters, for highlighting. `fuzzy_search(query, candidates:, limit: 50)` gives the
matches as `FuzzyHit { index, text, score, positions }`, the best first, then the shorter, then
the earlier. An empty query matches everything.

`fuzzy_search` works out the score alone, in one row for each ASCII candidate, passes over one that
cannot be among the best `limit`, and finds the positions only for what it gives back. 100,000
paths that all match take 0.1 to 0.2 s in a C release build. Candidates outside ASCII are matched
one by one as `fuzzy_match` does, several times slower.

## The score

Each matched character earns 16, and more by its place: 10 at the start or after `/`, 8 after a
blank, `_`, `-`, `.` or `:`, 7 for a capital after a small letter or a digit after a letter. The
first one counts its place twice. A character right after the previous match earns at least 8.
Skipping costs 3 for the first character and 1 for each more. The constants are public.

The match given is the best of all ways to place the query, not the first one found. That takes
time and memory in the product of the two lengths, so queries over 128 characters match nothing
and only the first 4096 characters of a candidate are looked at.

## Tests

`mizan pkg lock pkg/fuzzy/tests && mizan run pkg/fuzzy/tests`: rankings, and 1500 random pairs
where the score is compared with trying every way.
