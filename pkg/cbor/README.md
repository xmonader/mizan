# cbor

CBOR (RFC 8949): a value type, an encoder and a decoder, in Mizan.

```toml
[dependencies]
cbor = { path = "../cbor" }
```

```mizan
module main

import cbor.codec.{Cbor}

fn main(sys: System) {
  let value = CborMap(entries: [(CborText(s: "n"), CborInt(n: 1000))])
  let wire = value.encode()
  match Cbor.decode(wire) {
    Ok(back) => sys.out.print_line("${wire} ${back.get("n").and_then(fn(n) => n.as_int()).or(0)}")
    Err(e) => sys.out.print_line("byte ${e.offset}: ${e.message}")
  }
}
```

## Values

`Cbor` is `CborInt`, `CborHuge` (the integers of the wire that an `Int` cannot hold, down to
-2^64 and up to 2^64-1), `CborBytes`, `CborText`, `CborArray`, `CborMap` (pairs, in the order of
the wire), `CborTag`, `CborBool`, `CborNull`, `CborUndefined`, `CborSimple` and `CborFloat`. Tags
are kept as they are and not interpreted: a bignum is `CborTag(tag: 2, item: CborBytes(..))`.

`get(key)` reads a text key of a map; `as_int`, `as_text`, `as_bytes`, `as_list`, `as_float` and
`as_bool` read one kind. `Cbor.from_json` and `to_json` convert; `to_json` writes byte strings as
base64url, leaves tags out and is `Err` for what JSON cannot say.

## Encoding

`encode()` writes the preferred serialization: integers, lengths and floats as short as they can
be without changing the value, one NaN, definite lengths. `encode(deterministic: true)` also sorts
map entries by the bytes of their keys (section 4.2.1), so that equal values give equal bytes.

## Decoding

`Cbor.decode` takes exactly one item; `Cbor.decode_sequence` a CBOR sequence (RFC 8742). Every
well-formed input is read, indefinite lengths included. The input is taken to be hostile:

- `CborLimits(max_depth: 64, max_items: 1048576)`; nothing is allocated from a length that the
  input only claims.
- Text must be UTF-8, in each piece of a string.
- A map with the same key twice is refused, however the key was written; `duplicate_keys: true`
  allows it.
- Every error is a `CborError` with the byte where the wrong item begins.

## Tests

`mizan pkg lock pkg/cbor/tests && mizan run pkg/cbor/tests`: all 81 examples of RFC 8949
appendix A (generated from the text of the RFC), the rules above, all 65536 half floats, random
doubles and damaged input. `example/` writes and reads a sensor reading.
