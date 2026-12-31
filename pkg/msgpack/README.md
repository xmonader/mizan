# msgpack

MessagePack: a value type, an encoder and a decoder, in Mizan.

```toml
[dependencies]
msgpack = { path = "../msgpack" }
```

```mizan
module main

import msgpack.codec.{Msgpack}

fn main(sys: System) {
  let value = MpMap(entries: [(MpStr(s: "n"), MpInt(n: 1000))])
  let wire = value.encode()
  match Msgpack.decode(wire) {
    Ok(back) => sys.out.print_line("${wire} ${back.get("n").and_then(fn(n) => n.as_int()).or(0)}")
    Err(e) => sys.out.print_line("byte ${e.offset}: ${e.message}")
  }
}
```

## Values

`Msgpack` is `MpNil`, `MpBool`, `MpInt`, `MpUint` (the unsigned integers past `Int`), `MpFloat`
(float 64), `MpFloat32`, `MpStr`, `MpBin`, `MpArray`, `MpMap` (pairs, in the order of the wire)
and `MpExt`. `Msgpack.timestamp` and `as_time` write and read the timestamp extension in its three
forms. `get(key)`, `as_int`, `as_text`, `as_bytes`, `as_list`, `as_float` and `as_bool` read;
`from_json` and `to_json` convert, binary data as base64.

`encode()` writes integers and lengths in their shortest form, as the Python library `msgpack`
does with `use_bin_type`.

## Decoding

`Msgpack.decode` takes exactly one object, `decode_all` any number one after another. Every format
is read, longer forms than needed included. The input is taken to be hostile:

- `MsgpackLimits(max_depth: 64, max_items: 1048576)`; nothing is allocated from a length that the
  input only claims.
- Strings must be UTF-8.
- A map with the same key twice is refused, however the key was written; `duplicate_keys: true`
  allows it.
- Every error is a `MsgpackError` with the byte where the wrong object begins.

## Tests

`mizan pkg lock pkg/msgpack/tests && mizan run pkg/msgpack/tests`: byte for byte against what the
Python library `msgpack` packs (`tests/src/vectors.mz` is written from it), the rules above and
damaged input.
