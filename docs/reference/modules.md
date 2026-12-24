# Modules and packages

A file is a module; a directory with `mizan.toml` and `src/` is a project (a package). This chapter covers
module names, imports, visibility, projects, dependencies and capability manifests. The multi-file rules are
exercised by the projects in `tests/projects` and `tests/packages`; the examples here that need several files
are shown as text.

## Modules

A file may start with `module a.b.c`; a single file without one is a module too. Items are referred to by
their bare names: there are no `module.item` paths.

## Imports

`import path.{name, ...}` brings named items into scope: functions, records, enums (and with them their
variants), aliases, traits and actors. There are no glob imports. The standard library's modules written in
Mizan (`std.json`, `std.regex`, `std.time`, `std.http`, ...) are imported the same way and loaded only when
imported. An unknown module or name is [M0103](errors.md#m0103); using another module's item without
importing it is [M0113](errors.md#m0113); a cycle of imports is [M0111](errors.md#m0111) and the message
prints the cycle.

```mizan
import std.json.{Json}

fn main(sys: System) -> Result[Unit, IoError] {
  let v = Json.parse("{\"n\": 3}")
  let n = match v {
    Ok(JsonObj(fields: fs)) => fs.find(fn(p) => p.0 == "n").map(fn(p) => p.1)
    _ => None
  }
  sys.out.print_line("${n}")
}
```

```output
Some(JsonInt(n: 3))
```

```mizan,error=M0103
import std.nothing.{thing}

fn main(sys: System) -> Unit {}
```

## Visibility

Items are private to their module unless marked `pub`; so are methods in an `impl`. Importing or calling a
private item of another module is [M0110](errors.md#m0110). A public function must write its return type
([M0106](errors.md#m0106)).

```text
// src/shop/store.mz
module shop.store

import shop.model.{Item}

pub record Store {
  items: List[Item]
}

impl Store {
  pub fn count(self) -> Int = self.items.len()   // callable from other modules
  fn audit(self) -> Bool = true                    // private: M0110 if called from elsewhere
}
```

## Projects

`mizan new name` creates `name/mizan.toml` and `name/src/main.mz`. Module `a.b.c` is the file `src/a/b/c.mz`,
whose `module` line must say `a.b.c` ([M0112](errors.md#m0112)). The entry point is `src/main.mz` with
`module main`. Every `.mz` file under `src/` is loaded and checked, imported or not. A missing or invalid
manifest, or a missing `src/main.mz`, is [M0114](errors.md#m0114).

```toml
[package]
name = "shop"
version = "0.1.0"
authors = ["Your Name <you@example.com>"]
license = "Apache-2.0"

[dependencies]
geo = { path = "../geo" }

[capabilities]
uses = ["Out"]
```

## Packages

Dependencies are directories (`path`), git commits (`git` and `rev`) or versions from a registry with signed
packages and a transparency log (`registry` and `version`). `mizan pkg lock` writes `mizan.lock` with a
SHA-256 hash of every package; a lock that is missing or stale is [M0119](errors.md#m0119) and content that
does not match its hash is [M0120](errors.md#m0120). Module `m` of dependency `geo` is imported as `geo.m`;
only direct dependencies can be imported ([M0115](errors.md#m0115)). Codes M0115 to M0124 and M0150 to M0158
cover resolution, git, cycles, the registry's signatures and log, and the semver gate of `mizan pkg publish`
([M0124](errors.md#m0124)); [packages](../packages.md) and [registry](../registry.md) have the details.

## Capability manifests

A function receives authority only through capability parameters, so a package's public signatures say what it
can do. `[capabilities] uses` lists the capability kinds its public API accepts, and a public function that
takes an undeclared kind is [M0121](errors.md#m0121). A depending package approves the kinds a dependency may
use with `allow` in the dependency's entry; a dependency that uses more is [M0122](errors.md#m0122).
`mizan audit` lists the capabilities each dependency uses.

```text
$ mizan run strict
error[M0122]: package `geo` uses the capability `Out`, which `strict` does not allow for it
  --> strict/mizan.toml:7:1
  = note: if `geo` should receive `Out`, approve it: `geo = { ..., allow = ["Out"] }`
```
