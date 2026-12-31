# zlib

Compression through the system's zlib, in the zlib and gzip formats, a piece at a time.
Interpreter, C and LLVM backends on Linux and macOS; building needs `zlib.h`.

```toml
[dependencies]
zlib = { path = "../zlib", allow = ["Foreign"] }
```

```mizan
module main

import zlib.stream.{compress, decompress}

fn main(sys: System) {
  let data = Bytes.from_text("to be or not to be, to be or not to be")
  match compress(sys.foreign, data: data, gzip: true) {
    Ok(packed) => sys.out.print_line("${data.len()} bytes to ${packed.len()}")
    Err(e) => sys.out.print_line(e.message)
  }
}
```

| Call | Gives |
| --- | --- |
| `compress(ffi, data:, gzip: false)`, `decompress(ffi, data:, most: 1_073_741_824)` | all at once |
| `Compressor.new(ffi, level: -1, gzip: false)`, `push(data)`, `finish()` | compressed bytes as they become ready |
| `Decompressor.new(ffi, most: 1_073_741_824)`, `push(data)`, `finish()` | the data; `finish` fails if it was cut off |

[`src/native.mz`](src/native.mz) is an example of a C struct that a library keeps
([docs/ffi.md](../../docs/ffi.md)).
