# walk

The files of a directory tree, leaving out what its `.gitignore` files name.

```toml
[dependencies]
walk = { path = "../walk", allow = ["Fs"] }
```

```mizan
module main

import walk.walk.{walk}

fn main(sys: System) {
  match walk(sys.fs.read_only()) {
    Ok(found) => {
      for e in found.entries {
        sys.out.print_line(e.path)
      }
    }
    Err(e) => sys.out.print_line(e.message())
  }
}
```

## The walk

`walk(fs, options:)` walks the root of the file system it is given: `fs.under(folder)` for a
folder, which also keeps it from leaving that folder. It gives `Walked { entries, errors,
truncated }`, the entries `{ path, is_dir, is_link, size }` in the order of the names. What cannot
be read is in `errors` and the walk goes on. A symbolic link is given as itself and not followed.

`WalkOptions(gitignore: true, hidden: true, exclude: [], directories: false, max_depth: 64,
max_entries: 100000)`: `exclude` holds more patterns, which win over those of the files.

Which files are left out is what `git ls-files --others --exclude-standard` leaves out, from the
`.gitignore` files below the root and `.git/info/exclude`. `.git` itself is always left out. Not
read: `.gitignore` files above the root and the user's `core.excludesFile`. A link named
`.gitignore` is not read, as git does not. A `?` or a set matches a character, where git matches a
byte, so the two differ for patterns that take apart letters outside ASCII.

## The patterns alone

`walk.ignore.Ignore`: `new()`, `add(text, base:)` for the lines of a file in the directory
`base`, `ignores(path, is_dir:)`, which also asks about the directories above, and `verdict`,
which asks the rules about that one path. Matching takes time at most the product of the lengths,
however many stars there are.

## Tests

`mizan pkg lock pkg/walk/tests && mizan run pkg/walk/tests`: what `git` lists in 250 made-up trees
with made-up patterns (`tests/src/vectors.mz`), the examples of gitignore(5), the walk on a fake
file system and damaged patterns.
