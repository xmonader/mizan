# Packages

A package is a project directory: `mizan.toml` plus `src/`. A project depends on other packages
through `[dependencies]` in its manifest; `mizan pkg` manages the graph, the lockfile and vendoring.
Dependencies come from directories, from git repositories reached with the system `git`, or from a
package registry with signed packages and a transparency log (see [Registry dependencies](#registry-dependencies)
below and [registry.md](registry.md) for the server and its protocol).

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
redis = { git = "https://example.org/mizan.git", rev = "3f9c2a1d7be0", dir = "pkg/redis" }

[capabilities]
uses = ["Out"]
```

- `path` is relative to the depending package. `git` is an absolute path or a URL and needs
  `rev`, a commit id of 7 to 40 lowercase hex digits; branches and tags are refused because they move.
- `dir` goes with `git` and names the package's folder when it is not the repository root: `a/b`
  with `/` separators, without `.`, `..`, `.git`, `\`, `:` or a leading or trailing `/` (M0114).
- A dependency's name must equal the `name` in its own manifest and be a lowercase identifier
  (letters, digits, `_`), since it is the first segment of its module paths.
- `[capabilities] uses` lists the capability kinds the package's public API accepts. `allow` in a
  dependency entry lists the kinds the depending package approves for that dependency. Kinds:
  `System`, `Out`, `In`, `Fs` (also covers `FsRead`), `Args`, `Net`, `Clock`, `Rng`, `SecureRandom`, `Signals`, `Spawn`, `Foreign`.
  `Spawn` has no standard-library type yet; it can be declared and approved already.
- Unknown tables and keys are errors (M0114), as before.

## Modules across packages

Inside a package, modules import each other as before (`import model.{Item}`). From a depending
package, module `m` of dependency `geo` is `geo.m`:

```mizan fragment
module main

import geo.shapes.{Rect, area}
```

Only `pub` items and methods cross a package boundary (M0110). Only direct dependencies can be
imported: importing a module of a transitive dependency is M0115. A root module whose first segment
is the name of a package in the graph is M0123.

A field of a record crosses it only when the field is marked `pub`:

```mizan
pub record Cookie {
  pub name: String
  secret: Int          // for this package only
}
```

Code of another package cannot read, change or update (`with`) a field without `pub`, and cannot
construct a record that has one (M0140). A package can so keep an invariant of its values, or a
pointer it owns, to itself. Inside the package every field is open. `Eq`, `Show`, derives and
trait impls of the declaring package work on all fields. The fields of enum variants and of
standard library records are all public.

All modules of all packages are loaded, checked, run, tested and proved together, so contracts of
a dependency are used modularly by `mizan prove` exactly as within one package.

Top-level names stay unique within a package. Across packages they may repeat: when two packages
define the same item or variant name, the dependency's item is renamed internally to
`geo::Point` (the root keeps its names), and every reference in that package and in modules that
import it is rewritten. Local bindings and generic parameters that shadow the name are left alone.
Diagnostics about such an item show the internal name, for example `geo::Point`. A module that
defines a name and also imports the same name from another package is M0123.

## Packages in a folder of a repository

One repository can hold several packages, each named with its own `dir`; they share one checkout
per commit. The tree hash covers the package's folder only.

A `path` dependency of a git package, such as `sql = { path = "../sql" }` in `pkg/postgres`, is
resolved inside the same checkout. It is a git dependency at the same repository and commit, so it
is the same package as a direct `{ git = ..., rev = ..., dir = "pkg/sql" }` entry. (Spell the
URL the same way in every entry: two spellings are two sources, M0118.)

Nothing of a git package may lie outside its checkout. These are refused:

- a `dir` that does not exist, or that a symbolic link leads out of the checkout (M0116);
- a `path` dependency that leads out of the repository, by `..`, an absolute path or a symbolic
  link (M0115);
- in `mizan.toml` or `src/`, a symbolic link that leads out of the checkout or to a directory
  (M0115 for a `path` dependency, M0116 otherwise).

A symbolic link that stays inside the checkout may name a package folder; the lockfile records the
folder it points at.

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
`rev` the full commit id, followed by `#dir=<folder>` for a package below the repository root. `hash` is SHA-256 over the package's normalized source tree: the files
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
| `mizan pkg add <name> --git URL --rev R [--dir D] [--allow K,..] [dir]` | The same for a git dependency; `--dir` is its folder in the repository |
| `mizan pkg tree [dir]` | Print the dependency tree with versions and sources (`(*)` marks a package shown before) |
| `mizan pkg vendor [dir]` | Relock, then copy each dependency's package files to `vendor/<name>/` |
| `mizan pkg diff-api <old-dir> <new-dir>` | List public API changes as `breaking:` or `compatible:` and the bump semver requires |
| `mizan pkg check-version <old-dir> <new-dir>` | Fail with M0124 unless the new manifest's version bump fits the change |

Git dependencies are checked out into `.mizan-cache/git/<url hash>-<rev>/` of the root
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
| Parameter with a default value added after the first one; default value added or changed | compatible (a program that uses the function as a value needs a change) |
| Function or method signature changed otherwise (generics, parameter names, which are argument labels, `inout`, types, return type, `ghost`/`lemma`) | breaking |
| `requires` clauses only removed | compatible |
| Any other `requires` change | breaking |
| `ensures` clauses only added | compatible |
| Any other `ensures` change | breaking |
| Verification level raised (`@total` to `@proved`, or added) / lowered or removed | compatible / breaking |
| Record field with a default value added, or a default value added or changed | compatible |
| Record field otherwise added, removed or retyped | breaking (record literals name every field without a default value) |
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
| M0140 | A field without `pub` of another package's record is used, or such a record is constructed |
| M0150 | A registry cannot be reached or answered with an error |
| M0151 | No published version satisfies the requirements (a conflict lists every requirement and who made it) |
| M0152 | A downloaded archive does not match the checksum in its signed index entry |
| M0153 | A registry index entry's signature does not verify |
| M0154 | A package's owner key differs from the key pinned in `mizan.lock` (accept with `--accept-new-key`) |
| M0155 | A publish record is not included in the registry's transparency log |
| M0156 | The registry's log is not an extension of the root recorded in `mizan.lock` |
| M0157 | A downloaded archive is malformed or its manifest disagrees with the signed record |
| M0158 | `mizan pkg publish`, `yank` or `transfer` refused (by the checks or by the registry) |

## Supported and not yet

| Area | Supported | Not yet |
| --- | --- | --- |
| Sources | Path dependencies; git at a pinned commit, from the root or a folder of the repository, through the system `git` (tested with local repositories); registry dependencies with version ranges, Ed25519-signed packages, a transparency log and `mizan pkg publish` (see [registry.md](registry.md)) | HTTPS registries, private mirrors, organisations and namespaces |
| Graph | Transitive dependencies, cycle detection, one version per name with a coded conflict | Several versions of one package in a build; features or optional dependencies; dev-dependencies |
| Lockfile | Deterministic `mizan.lock` with sources, commits and SHA-256 tree hashes, verified on every build and by the language server | Hashes of non-`.mz` assets; offline verification of git history |
| Vendoring | `mizan pkg vendor`; builds from `vendor/` checked against the lock | Partial vendoring |
| Names | Package-qualified module paths; cross-package `pub` visibility; colliding names across packages | Renaming or aliasing imports; re-exports |
| Capabilities | `uses` and `allow` per edge, checked on public functions, methods and actor handlers, through records, enums and aliases | Fine-grained narrowing in manifests (`Fs.under(path)`, `Net.only(host)`); checking what private code does with a capability |
| Semver | `diff-api` and `check-version` on the public API including contracts | Proving that an edited contract is weaker or stronger; detecting behavior changes in bodies |
| Builds | `run`, `check`, `test`, `prove`, `build` | Checking that native binaries are reproducible |

## Registry dependencies

A dependency can come from a package registry (`mizan registry serve`, described with its
protocol in [registry.md](registry.md)):

```toml
[dependencies]
hello = { registry = "http://127.0.0.1:7878", version = "^1.2" }
noisy = { registry = "http://127.0.0.1:7878", version = ">=0.1, <0.3", allow = ["Out"] }
```

`version` is a requirement:

| Requirement | Means |
| --- | --- |
| `^1.2.3`, `1.2.3` | `>=1.2.3, <2.0.0`; for `0.x` the minor is the breaking part (`^0.3.1` is `>=0.3.1, <0.4.0`, `^0.0.3` is `=0.0.3`) |
| `~1.2.3`, `~1.2`, `~1` | `>=1.2.3, <1.3.0`; `>=1.2.0, <1.3.0`; `>=1.0.0, <2.0.0` |
| `=1.2.3`, `=1.2` | exactly 1.2.3; any 1.2.x |
| `>=1.2`, `>1.2`, `<2`, `<=1.4` | comparisons; a partial version is filled with zeros (`>1.2` is `>=1.3.0`, `<=1.4` is `<1.5.0`) |
| `*` | any version |
| `>=1.2, <1.5` | every comma-separated part must hold |

Resolution keeps one version of each package. It collects every requirement on a package (from
the root and from other packages' manifests), and picks the highest non-yanked version that fits
all of them; a version recorded in `mizan.lock` is kept while it still fits, even after it is
yanked, so existing builds do not break. When no version fits, M0151 names each requirement and
the package that made it, and lists the published versions. `mizan pkg update` re-resolves from
scratch to the newest fitting versions.

For each registry package the lock records the exact `version`, the archive `checksum`, the
owner `key` that signed it and the usual source tree `hash`; a `[[registry]]` table records the
size and root of the registry's transparency log at the time of the last online resolution:

```toml
[[package]]
name = "hello"
version = "1.3.0"
source = "registry+http://127.0.0.1:7878"
checksum = "sha256:7d0f..."
key = "ed25519:4a1c..."
hash = "sha256:91e2..."
dependencies = []

[[registry]]
url = "http://127.0.0.1:7878"
log_size = "3"
log_root = "c0ffee..."
```

On every online resolution (`pkg lock`, `pkg update`, `pkg add`, `pkg tree`, `pkg vendor`) the
client checks, for each registry package: the Ed25519 signature on the index entry (M0153); the
owner key against the key pinned in the lock, trust on first use (M0154 unless
`--accept-new-key`); that the registry's current log is an extension of the recorded one, by a
consistency proof (M0156); that the publish record is in the log, by an inclusion proof (M0155);
and that the downloaded archive matches the signed SHA-256 (M0152) and its manifest matches the
signed name, version and dependencies (M0157). Archives are cached under
`.mizan-cache/registry/`; `run`, `check`, `test` and `prove` use a locked package from the cache
without contacting the registry, and fall back to the online path when it is missing. Vendoring
copies registry packages like any other.

Capability approvals work the same for registry dependencies: a package that declares
`uses = ["Out"]` needs `allow = ["Out"]` on the edge (M0122).

Publishing:

| Command | Effect |
| --- | --- |
| `mizan pkg keygen [--key-dir D]` | Create an Ed25519 signing key in `D` (default `~/.mizan/keys`, or `$MIZAN_HOME/keys`): `ed25519.key` (mode 0600) and `ed25519.pub` |
| `mizan pkg publish [dir] [--registry URL] [--key-dir D]` | Run `mizan check` and `mizan test` on a scratch copy run the `check-version` semver gate against the highest version already published below this one, then sign and upload. `--registry` defaults to `$MIZAN_REGISTRY` |
| `mizan pkg yank <name> <version>` | Mark a version as yanked (signed by the owner); new resolutions skip it |
| `mizan pkg transfer <name> (--to ed25519:HEX \| --new-key-dir D)` | Hand the package to a new owner key; clients that pinned the old key stop with M0154 until they accept the new one |
| `mizan pkg update [dir] [--accept-new-key]` | Re-resolve to the newest fitting versions |
| `mizan pkg add <name> --registry URL --version REQ` | Add a registry dependency and relock |

A published package may depend only on registry packages (path and git dependencies are refused
with M0158), so that every dependency of a download can be resolved and verified.
