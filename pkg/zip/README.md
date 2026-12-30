# zip

Zip archives in memory: reading (stored and deflate, ZIP64), writing and safe extraction.

```mizan fragment
import zip.archive.{ZipArchive, ZipWriter, ZipLimits}

var w = ZipWriter.new()
w.add_folder("docs")?
w.add("docs/a.txt", data: Bytes.from_text("alpha"))?
let bytes = w.finish()

let archive = ZipArchive.open(bytes)?
for e in archive.entries { out.print_line("${e.name} ${e.size}") }
let content = archive.read(archive.entries[1], max_size: 1000000)?
archive.extract(sys.fs, dest: "unpacked", limits: ZipLimits.default())?
```

A project that depends on it approves `Fs`, which only `extract` uses.

## Checks

- `open` reads the whole directory and every local header. It refuses names that differ between the
  two, data outside the archive and entries that share bytes (overlapping-entry bombs).
- `read` bounds the output, and checks the size and the CRC-32.
- `extract` checks every entry before writing: no `..`, absolute paths, backslashes or drive
  letters; no symbolic links; no name twice, or both file and folder; `max_entries` (10,000),
  `max_file_size` (256 MiB), `max_total_size` (1 GiB), `max_ratio` (200, past 1 MiB of output). It
  writes through `fs.under(dest)`, so a link that is already in `dest` cannot lead outside it.
  Existing files are kept unless `overwrite` is set. A failure while writing leaves the files
  written so far. Permissions and dates are not applied.

## Not supported

Encryption, other compression methods (listed, not read), split archives, data descriptors without a
central directory (streaming reads), writing ZIP64 (the writer refuses more than 65,534 entries or
4 GiB), links.

## Tests

`mizan pkg lock pkg/zip/tests && mizan run pkg/zip/tests`.
