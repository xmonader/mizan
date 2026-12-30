# tar

Tar archives in memory: reading ustar, pax and GNU long names, writing, `.tar.gz` through
`std.compress`, and safe extraction.

```mizan fragment
import tar.archive.{TarArchive, TarWriter, TarLimits}

var w = TarWriter.new()
w.add_folder("docs")?
w.add("docs/a.txt", data: Bytes.from_text("alpha"))?
let packed = w.finish_gz()                       // or finish() for a plain tar

let archive = TarArchive.open_gz(packed, max_size: 100000000)?
for e in archive.entries { out.print_line("${e.name} ${e.size}") }
let content = archive.read(archive.entries[1])
TarArchive.extract_gz(packed, fs: sys.fs, dest: "unpacked", limits: TarLimits.default())?
```

A project that depends on it approves `Fs`, which only the extraction uses.

## Extraction

Every entry is checked before anything is written: no `..`, absolute paths, backslashes or drive
letters; no name twice, or both file and folder; no devices or pipes; no symbolic or hard links
(`skip_links` leaves them out instead); `max_entries` (10,000), `max_file_size` (256 MiB),
`max_total_size` (1 GiB), and for `.tar.gz` `max_ratio` (200, past 1 MiB). Files are written through
`fs.under(dest)`, so a link that is already there cannot lead outside. Existing files are kept unless
`overwrite` is set. Modes, owners and times are not applied.

## Reading

An archive that stops between two entries without the closing empty blocks is accepted, as GNU tar
and Python accept it.

## Not supported

Sparse files (refused), streaming (the whole archive is in memory), base-256 negative numbers, and
GNU format on writing (pax is written for long or non-ASCII names).

## Tests

`mizan pkg lock pkg/tar/tests && mizan run pkg/tar/tests`.
