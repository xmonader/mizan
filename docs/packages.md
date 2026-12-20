# Packages

A package is a project directory: `mizan.toml` plus `src/`. A project depends on other packages
through `[dependencies]` in its manifest; `mizan pkg` manages the graph, the lockfile and vendoring.
Everything is local: dependencies come from directories or from git repositories reached with the
system `git`. There is no registry yet.

## Manifest

```toml
[package]
name = "shop"
version = "1.4.0"
authors = ["xmonader <xmonader@gmail.com>"]
license = "Apache-2.0"

[dependencies]
geo = { path = "../geo" }
store = { path = "../store", allow = ["Fs"] }
money = { git = "/srv/git/money", rev = "3f9c2a1d7be0" }

[capabilities]
uses = ["Out"]
```

- `path` is relative to the depending package. `git` is an absolute path or a URL and needs
  `rev`, a commit id of 7 to 40 lowercase hex digits; branches and tags are refused because they move.
- A dependency's name must equal the `name` in its own manifest and be a lowercase identifier
  (letters, digits, `_`), since it is the first segment of its module paths.
- `[capabilities] uses` lists the capability kinds the package's public API accepts. `allow` in a
  dependency entry lists the kinds the depending package approves for that dependency. Kinds:
  `System`, `Out`, `Fs` (also covers `FsRead`), `Args`, `Net`, `Clock`, `Rng`, `Spawn`, `Foreign`.
  The last five have no standard-library type yet; they can be declared and approved already.
- Unknown tables and keys are errors (M0114), as before.

## Modules across packages

Inside a package, modules import each other as before (`import model.{Item}`). From a depending
package, module `m` of dependency `geo` is `geo.m`:

```mizan
module main

import geo.shapes.{Rect, area}
```

Only `pub` items and methods cross a package boundary (M0110). Only direct dependencies can be
imported: importing a module of a transitive dependency is M0115. A root module whose first segment
is the name of a package in the graph is M0123.

All modules of all packages are loaded, checked, run, tested and proved together, so contracts of
a dependency are used modularly by `mizan prove` exactly as within one package.

Top-level names stay unique within a package. Across packages they may repeat: when two packages
define the same item or variant name, the dependency's item is renamed internally to
`geo::Point` (the root keeps its names), and every reference in that package and in modules that
import it is rewritten. Local bindings and generic parameters that shadow the name are left alone.
Diagnostics about such an item show the internal name, for example `geo::Point`. A module that
defines a name and also imports the same name from another package is M0123.

## Lockfile

`mizan pkg lock` writes `mizan.lock`:

```toml
# mizan.lock: written by `mizan pkg lock`. Do not edit by hand.
version = 1

[[package]]
name = "geo"
version = "0.2.0"
source = "path+../geo"
hash = "sha256:6f1c..."
dependencies = ["util"]
```

Entries are sorted by name; `source` is `path+<dir relative to the root>` or `git+<url>` with
`rev` the full commit id. `hash` is SHA-256 over the package's normalized source tree: the files
`mizan.toml` and `src/**/*.mz` in sorted `/`-separated path order, each as
`path NUL length NUL content` with CRLF normalized to LF. SHA-256 is implemented in
`crates/mizan-check/src/sha256.rs` and tested against the FIPS 180-4 vectors.

When a project has dependencies (or a `mizan.lock`), `mizan run`, `check`, `test` and `prove`
compare the resolved graph with the lock before loading any module:

- no lockfile, a package missing from it or no longer needed, or a changed source, commit,
  version or dependency list: M0119 (stale; run `mizan pkg lock` and review the change);
- a package whose content no longer hashes to the locked value: M0120 (the dependency changed after
  it was locked, for example a hand edit or a tampered checkout or vendored copy).

The language server loads projects the same way, so it reports these as well.

## Commands

| Command | What it does |
| --- | --- |
| `mizan pkg lock [dir]` | Resolve the declared sources and write `mizan.lock` |
| `mizan pkg add <name> --path P [--allow K,..] [dir]` | Add a path dependency to `[dependencies]`, then relock; the manifest is restored if resolution fails |
| `mizan pkg add <name> --git URL --rev R [--allow K,..] [dir]` | The same for a git dependency |
| `mizan pkg tree [dir]` | Print the dependency tree with versions and sources (`(*)` marks a package shown before) |
| `mizan pkg vendor [dir]` | Relock, then copy each dependency's package files to `vendor/<name>/` |
| `mizan pkg diff-api <old-dir> <new-dir>` | List public API changes as `breaking:` or `compatible:` and the bump semver requires |
| `mizan pkg check-version <old-dir> <new-dir>` | Fail with M0124 unless the new manifest's version bump fits the change |

Git dependencies are checked out into `.mizan-cache/git/<name>-<url hash>-<rev>/` of the root
(listed in the `.gitignore` that `mizan new` writes) and reused while their `HEAD` is the pinned
commit. Uncommitted changes in the source repository never reach the build.

With a `vendor/` directory in the root, every dependency, transitive ones included, is loaded from
`vendor/<name>/` instead of its declared source, and still checked against the lock's hashes; a
missing copy is M0123. Delete `vendor/` to go back to the declared sources.

## Resolution rules

- Each package name has one source in a build. Two requirements of the same name from different
  directories or commits are M0118, naming both sources and who required each.
- A dependency cycle is M0117, for example `dependency cycle: app -> b -> app`.
- A missing directory or manifest, or a manifest whose name differs from the entry, is M0115; a
  failed clone or checkout is M0116.

## Capability manifests

- A public function, public method or handler of a public actor in a dependency that accepts a
  capability (directly, or inside a record, enum or alias it accepts) whose kind is not in the
  package's `uses` is M0121, at the parameter type.
- Each kind in a dependency's `uses` must be in the depending package's `allow` for it, at every
  edge of the graph; otherwise M0122 names the package and the capability. A new release of a
  dependency that starts using `Net` therefore stops the build until the depending project
  approves it.
- The root package declares nothing: it receives `System` in `main`.

## Semver

`diff-api` reads every `pub` item of both versions and compares them conservatively:

| Change | Classification |
| --- | --- |
| Item added; public actor handler added | compatible |
| Item removed or made private | breaking |
| Function or method signature changed (generics, parameter names, which are argument labels, `inout`, types, return type, `ghost`/`lemma`) | breaking |
| `requires` clauses only removed | compatible |
| Any other `requires` change | breaking |
| `ensures` clauses only added | compatible |
| Any other `ensures` change | breaking |
| Verification level raised (`@total` to `@proved`, or added) / lowered or removed | compatible / breaking |
| Record field added, removed or retyped | breaking (record literals name every field) |
| Record invariant clauses only removed / any other invariant change | compatible / breaking |
| Enum variant added, removed or changed | breaking (exhaustive matches) |
| Type alias, trait member or law, trait impl changed | breaking |
| Function bodies and private items | ignored |

Contracts are compared as normalized source text; whether an edited clause is weaker or stronger
is not decided by proof. The required bump is major for a breaking change and minor for an
addition; for `0.x` versions, minor for a breaking change and patch for an addition.
`check-version` also refuses a version lower than the previous one.

## Diagnostic codes

| Code | Meaning |
| --- | --- |
| M0114 | Malformed manifest or dependency entry |
| M0115 | Dependency not found, wrong name, or not a direct dependency |
| M0116 | Git clone or checkout failed |
| M0117 | Dependency cycle |
| M0118 | One package name from two sources |
| M0119 | `mizan.lock` missing, malformed or out of date |
| M0120 | Package content does not match its locked hash |
| M0121 | Capability accepted by a public API but not declared in `uses` |
| M0122 | Capability used by a dependency but not in the depending package's `allow` |
| M0123 | Module or imported name clashes with a package, or a vendored copy is missing |
| M0124 | Version bump too small for the API change |

## Supported and not yet

| Area | Supported | Not yet |
| --- | --- | --- |
| Sources | Path dependencies; git at a pinned commit through the system `git` (tested with local repositories) | A registry, version ranges and requirement solving, signed packages, a transparency log, namespace ownership, private mirrors, `mizan pkg publish` |
| Graph | Transitive dependencies, cycle detection, one version per name with a coded conflict | Several versions of one package in a build; features or optional dependencies; dev-dependencies |
| Lockfile | Deterministic `mizan.lock` with sources, commits and SHA-256 tree hashes, verified on every build and by the language server | Hashes of non-`.mz` assets; offline verification of git history |
| Vendoring | `mizan pkg vendor`; builds from `vendor/` checked against the lock | Partial vendoring |
| Names | Package-qualified module paths; cross-package `pub` visibility; colliding names across packages | Renaming or aliasing imports; re-exports |
| Capabilities | `uses` and `allow` per edge, checked on public functions, methods and actor handlers, through records, enums and aliases | Fine-grained narrowing in manifests (`Fs.under(path)`, `Net.only(host)`); checking what private code does with a capability |
| Semver | `diff-api` and `check-version` on the public API including contracts | Proving that an edited contract is weaker or stronger; detecting behavior changes in bodies |
| Builds | `run`, `check`, `test`, `prove` | A `mizan build` artifact; reproducible native binaries depend on the native backend |
