# proto

Protocol Buffers: the wire format, a parser of `.proto` files, a generator of Mizan records and
codecs, the JSON mapping and the well-known types.

```toml
[dependencies]
proto = { path = "../proto" }
```

## Generating

```sh
mizan run pkg/proto -- -I proto -o src/pb --module pb library.proto
```

writes one module for each file named: `src/pb/library_pb.mz`, the module `pb.library_pb`. Imports
are looked for in the `-I` directories; name every file whose module you need, imported ones
included. `google/protobuf/*.proto` needs no file: `proto.wkt` stands for it. The output is
formatted with the `mizan` on the `PATH` (`--mizan`, `--no-format`).

Given

```proto
message Book {
  string title = 1;
  repeated string authors = 2;
  oneof borrower { string member = 6; uint32 branch = 7; }
  google.protobuf.Timestamp due = 8;
}
```

a program writes

```mizan fragment
import proto.message.{ProtoMessage}
import proto.wkt.{ProtoTimestamp}
import pb.library_pb.{Book, Book_borrower}

let book = Book(title: "TAOCP", borrower: Some(Book_borrower_member(value: "m-17")))
let wire: Bytes = book.encode()
let back = Book.decode(wire)          // Result[Book, ProtoError]
let text = book.to_json()             // Result[String, String]
let read = Book.from_json(text_in)    // Result[Book, String]
```

| In `.proto` | In Mizan |
| --- | --- |
| `message Outer { message Inner }` | records `Outer`, `Outer_Inner` |
| `int32 sint32 sfixed32`, `int64 ...`, `uint32 fixed32`, `uint64 fixed64` | `Int32`, `Int64`, `UInt32`, `UInt64` |
| `float`, `double` | `Float64` (a `float` is rounded when written) |
| a field without presence | the value, its default when not set |
| `optional`, a proto2 field, a message | `Option[T]` |
| `repeated`, `map<K, V>` | `List[T]`, `Map[K, V]` |
| `oneof choice` of `M` | `choice: Option[M_choice]`, variants `M_choice_name(value: ..)` |
| `enum Color { COLOR_RED }` | variants `Color_RED`, and `Color_Unrecognized(n: ..)` if open |
| `[default = x]` of proto2 | the method `name_or_default()` |

A field named like a word of Mizan (`type`, `range`) gets a `_` after it. Two types that would get
one name are refused.

Fields that a message does not know are kept in `unknown_fields` and written again, groups and
extensions among them. A `required` field that is not set makes `decode` fail.

## Reading data from outside

`decode` takes hostile input: `ProtoLimits(max_size: 64 MiB, max_depth: 100)` (`decode_with`), no
length is believed beyond the bytes that are there, strings must be UTF-8, and every failure is a
`ProtoError` with the byte.

## JSON

`ProtoJsonOptions(emit_defaults:, proto_names:, enum_numbers:, ignore_unknown:, types:)`. 64-bit
numbers are strings, bytes Base64, the well-known types have their own forms. A
`google.protobuf.Any` needs to know the types it may hold:

```mizan fragment
var types = ProtoTypes()
types.add(Book())                    // or add_library_pb_types(inout types)
let text = proto_pack(Book()).to_json(options: ProtoJsonOptions(types: types))
```

## Schemas

`proto.schema.ProtoSchema` is the parsed form: `add(name, source:)`, `missing()`, `link()`, then
`files`, `messages`, `enums`, `services`. It reads proto2, proto3 and the editions 2023 and 2024
with the features for presence, packing, closed enums and delimited messages. `proto.gen` has
`proto_generate(schema, files:)`.

## What is not there

- Groups, delimited messages and extensions are not fields: they stay in `unknown_fields` and are
  not part of JSON. Custom options are read and dropped.
- The text format.
- A JSON number above the largest `Int` that is not in quotes is rounded, as `std.json` holds it
  in a `Float64`.
- The order of the entries of a map on the wire is that of their keys, which other libraries need
  not share.

## Tests

`mizan pkg lock pkg/proto/tests && mizan run pkg/proto/tests`: messages serialized by the Python
library `protobuf` (`tests/src/vectors.mz`, written by `tests/vectors.py`) are read and written
back byte for byte and through JSON; the rules of both formats; damaged bytes, JSON and `.proto`
files. The modules in `tests/src/pb` are generated from `tests/proto`.

`conformance/run.sh PROTOBUF_SOURCE RUNNER WORKDIR` generates the test messages of a protobuf
release and runs its conformance runner against them. With the runner of 21.12 all 2014 tests of
the binary and JSON formats pass, and the 120 of the text format, which there is none of, are skipped.
Three recommended ones give warnings: Base64 with non-zero trailing bits is refused (two tests),
and extensions have no JSON form.
