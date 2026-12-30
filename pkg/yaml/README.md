# yaml

YAML 1.2 with the core schema: a value type, a parser for document streams and an emitter.

```toml
[dependencies]
yaml = { git = "https://...", rev = "<commit>", dir = "pkg/yaml" }
```

```mizan fragment
import yaml.codec.{Yaml, YamlLimits}

let config = Yaml.parse("port: 8080\nenabled: no\n")?
config.get("port")        // Some(YamlInt(n: 8080))
config.get("enabled")     // Some(YamlStr(s: "no")): only true and false are booleans
config.stringify()        // block style; parses back to an equal value
config.to_json()?         // std.json.Json
```

See `example/` for a program.

## Interface

| Item | |
| --- | --- |
| `Yaml` | `YamlNull`, `YamlBool`, `YamlInt`, `YamlFloat`, `YamlStr`, `YamlSeq(items)`, `YamlMap(entries: List[(Yaml, Yaml)])` in document order; `Eq` and `Ord` |
| `Yaml.parse(text)` | the one document (`YamlNull` when empty), `Err(YamlError { message, line, column })` |
| `Yaml.parse_all(text, limits:)` | every document of a stream |
| `y.stringify()`, `Yaml.stringify_all(docs)` | block style |
| `y.to_json()`, `Yaml.from_json(j)` | conversion; scalar keys become strings, collections as keys, `.inf` and `.nan` are errors |
| `get`, `at`, `as_string`, `as_int`, `as_float`, `as_bool`, `as_list`, `is_null` | access |
| `YamlLimits { max_depth, max_alias_expansion }` | `default()` is 100 and 1,000,000 |

## What is read

Block and flow collections, plain, quoted, literal and folded scalars, comments, several documents,
anchors and aliases, `%YAML 1.x`, and the tags `!`, `!!null`, `!!bool`, `!!int`, `!!float`,
`!!str`, `!!seq`, `!!map`.

Refused, with a line and a column:

- every other tag (`!local`, `!!binary`, `!!set`, `!!omap`, `!!python/...`) and `%TAG`;
- two equal keys in a mapping;
- an alias inside the node its anchor names;
- aliases that would expand to more than `max_alias_expansion` values and characters;
- nesting beyond `max_depth`.

## Core schema

`yes`, `no`, `on`, `off`, `010`, `1_000` and `1:30` are not the YAML 1.1 booleans and numbers that
PyYAML reads: they are strings, except `010`, which is ten. An integer that does not fit in an `Int`
is a `YamlFloat`, as in `std.json`. `<<` is an ordinary key. The emitter quotes
strings that YAML 1.1 readers would take for something else.

## Tests

`mizan pkg lock pkg/yaml/tests && mizan run pkg/yaml/tests`. With `MIZAN_YAML_SUITE` naming a copy of
the [YAML test suite](https://github.com/yaml/yaml-test-suite) in folders (`in.yaml`, `in.json`,
`error`), 381 of 402 cases pass (the copy of December 2026). Of the others, 19 use tags or duplicate
keys refused above, and in two a block scalar ends the input without a line break, where the suite
expects one more line feed than is read.
