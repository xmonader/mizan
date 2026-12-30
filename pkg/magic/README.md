# magic

File type detection with libmagic, the library behind the `file` command. Linux only.

```toml
[dependencies]
magic = { path = "../magic", allow = ["Fs", "Foreign"] }
```

```mizan
module main

import magic.detect.{Magic, MagicError}
import std.path.{Path}

fn report(ffi: Foreign, fs: FsRead, out: Out) -> Result[Unit, MagicError] {
  let magic = Magic.open(ffi)?
  let t = magic.file(ffi, fs: fs, path: Path.from("logo.png"))?
  out.print_line("${t.description} (${t.mime_type}; charset=${t.encoding})")
  Ok(())
}
```

## Interface

| Call | Gives |
| --- | --- |
| `Magic.open(ffi)`, `Magic.open_database(ffi, path:)` | a `Magic`, after checking that the database loads |
| `m.identify(ffi, data:)` | `FileType { description, mime_type, encoding }` of some bytes |
| `m.description`, `m.mime_type`, `m.encoding` `(ffi, data:)` | one of the three |
| `m.identify_all(ffi, inputs:)` | one result per input, with one handle |
| `m.file(ffi, fs:, path:)` | the type of a file read through `fs`; directories and empty files answer as `file` does |
| `Magic.version(ffi)` | `545` for 5.45 |

Errors are `MagicError` values: `MagicUnavailable`, `MagicDatabase`, `MagicRead`, `MagicTooLarge`,
`MagicFailed`.

## What `Foreign` gives away

`allow = ["Foreign"]` trusts this package with everything the process can do: C code is not held
to any capability. `FsRead` limits the package only because its code, which you can read, opens no
file of yours: content goes to libmagic through an anonymous in-memory file (`memfd_create`), so
libmagic sees the bytes read through `fs` and nothing else. libmagic itself reads the database
(`open_database`'s path, or the system's, which the environment variable `MAGIC` and `~/.magic.mgc`
can change), and parses untrusted input in C: a bug there is a bug in your program.

## Handles and threads

A libmagic handle must not be used by two threads at once. No handle is ever part of a value you
hold: each call opens one, loads the database, asks and closes it (a private `resource record`, so
it is closed on every path, panics included). A `Magic` is only the choice of database: copy it and
use it from any task. There is nothing to close.

The cost: on the machine used here one query took 1.5 ms and opening and loading added 1.3 ms.
`identify_all` pays the load once.

A long-lived handle inside a public value was not used because Mizan has no private fields: code
that depends on a package can assign the fields of its records, so two values could be made to
share one handle and close it twice.

## Limits

- At most 64 MiB: `file` refuses a larger file, `identify` looks at the first 64 MiB.
- The bytes are copied to C one `memset` per run of equal bytes, since foreign functions cannot
  take `Bytes`. That is a few milliseconds per MiB natively and about a second per MiB in the
  interpreter.
- A description from a database of your own that is not UTF-8 panics in the interpreter.
- Symbolic links are followed by `Fs`, while `file` names the link by default.

## Building

The interpreter needs only the runtime library (`libmagic.so.1`). `mizan build` links `-lmagic`,
which needs the development package (`apt install libmagic-dev`, `dnf install file-devel`).
Without it, a link to the runtime library serves:

```sh
mkdir lnk && ln -s /usr/lib/x86_64-linux-gnu/libmagic.so.1 lnk/libmagic.so
LIBRARY_PATH=$PWD/lnk mizan build app -o app.bin
```

## Tests

```sh
mizan pkg lock pkg/magic/tests
mizan run pkg/magic/tests
MAGIC_LIST=names.txt mizan run pkg/magic/tests   # one tab-separated line for each file named
```

The output is the same with `run`, the C backend and the LLVM backend. Over 446 files (programs,
libraries, texts, images, archives, random bytes, directories) the description, MIME type and
encoding all equal those of `file -b` 5.45 in the C locale. The C build also ran under
AddressSanitizer with no error and no leak from the package or libmagic (the Mizan runtime itself
keeps one 1 KiB block).
