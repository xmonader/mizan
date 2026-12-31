# brotli

Brotli (RFC 7932) in Mizan: the compression of `content-encoding: br`.

```mizan fragment
import brotli.codec.{Brotli}

let packed = Brotli.compress(data)
let back = Brotli.decompress(packed, max_size: 10000000)?
```

`compress_with(data, level: CompressFast)` searches less (`CompressLevel` of `std.compress`).

## What to expect

- `decompress` reads every stream of RFC 7932; large-window streams (beyond the RFC) are refused. `max_size` is the most bytes that may come out, and is checked before a block is made.
- `compress` does not use the built-in dictionary or context modelling. On text it gives about the sizes of `brotli -q 5`, smaller than `gzip -9`; on repetitive JSON about those of gzip. The `brotli` tool at its highest level is 10 to 30 per cent smaller still, and far slower.
- Natively (`--release`), about 8 MB/s to compress and 10 to 80 MB/s to decompress.

`src/*.bin` are the dictionary and tables of the RFC, written by `tools/gen_brotli_data.py`.
