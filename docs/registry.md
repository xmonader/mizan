# The Mizan package registry

`mizan registry serve --root DIR [--addr 127.0.0.1:PORT]` runs a package registry: an HTTP/1.1
server (Rust standard library only, one request per connection) that stores signed package
archives by content address and records every change in an append-only transparency log. The
client side (`registry` dependencies, `mizan pkg publish`, `yank`, `transfer`) is described in
[packages.md](packages.md#registry-dependencies); this page is the protocol.

## Storage

```
DIR/log                 one record per line; the whole state of the registry
DIR/blobs/<sha256>      package archives, named by the SHA-256 of their bytes
```

The index of a package is a replay of `log`: the first publish of a name makes its key the
owner, a `transfer` changes the owner, a `yank` marks a version. Nothing else is stored, so the
log is both the database and the audit trail.

## Archives

An archive is deterministic: the bytes `MZPKG1\n`, then for each package file (`mizan.toml` and
`src/**/*.mz` and the files that they
[embed](macros.md#embedding-files), sorted by path) the path, a newline, the length in bytes, a newline, the bytes and
a newline. Readers reject any other path (no `..`, no absolute paths, nothing hidden, and nothing
outside `src/` but `mizan.toml` and files that a source embeds), unsorted or repeated files, truncation, and archives without `mizan.toml`.

## Records and signatures

Keys are Ed25519 (RFC 8032, implemented in `crates/mizan-check/src/ed25519.rs` with SHA-512 in
`sha512.rs`, tested against the RFC's vectors; signatures with a non-canonical `S` are
rejected). Keys and signatures are written as lowercase hex. A record is one line of
space-separated fields:

```
publish  <name> <version> <sha256> <deps> <key> <sig>
yank     <name> <version> <key> <sig>
transfer <name> <new-key> <key> <sig>
```

`<deps>` is the package's dependencies as `name=requirement@registry-url`, sorted, joined with
`;` (`-` when there are none), with spaces removed from requirements. The signature covers

```
mizan-registry-v1\n<kind>\n<field>\n...\n<key>\n
```

with the fields in the order above (everything but the signature), so a signature cannot be
moved to another record kind, package, version, archive or dependency list.

## The transparency log

The log lines are the leaves of a Merkle tree hashed as in RFC 6962: a leaf is
`SHA-256(0x00 || line)`, an interior node `SHA-256(0x01 || left || right)`, the empty tree
`SHA-256("")`. The server produces RFC 6962 audit paths and consistency proofs; the client checks
them with the algorithms of RFC 9162 (sections 2.1.3.2 and 2.1.4.2), in
`crates/mizan-check/src/merkle.rs`.

## Endpoints

| Request | Answer |
| --- | --- |
| `GET /index/<name>` | `owner <key>`, then one line per version: `version <version> <sha256> <deps> <key> <sig> <leaf> <yanked 0/1>`; 404 for an unknown name |
| `GET /blob/<sha256>` | The archive bytes |
| `GET /log/root` | `size <n>` and `root <hex>` |
| `GET /log/proof?leaf=<i>&size=<n>` | The audit path of leaf `i` in the tree of the first `n` leaves, one hash per line |
| `GET /log/consistency?old=<m>&new=<n>` | The consistency proof between the trees of `m` and `n` leaves |
| `GET /log/entries` | All log lines, for auditors and mirrors |
| `POST /publish` | Body: a `publish` record line, a newline, the archive. 200 `leaf <i>` |
| `POST /yank` | Body: a `yank` record line. 200 `leaf <i>` |
| `POST /transfer` | Body: a `transfer` record line. 200 `leaf <i>` |

Errors are a status (400 malformed, 403 bad signature or not the owner, 404 unknown, 409 already
published or already yanked) with a one-line explanation.

`POST /publish` is accepted only when the signature verifies, the archive's SHA-256 is the
signed one, the archive is well formed, its manifest has the signed name, version and
dependencies, the signer owns the name (or the name is new) and the version is not published
yet. `yank` and `transfer` must be signed by the current owner.

## What the client verifies

On an online resolution, for each registry package (see [packages.md](packages.md) for the codes):

1. the index entry's signature, over the record rebuilt from the entry (M0153);
2. the signer against the owner key pinned in `mizan.lock` (trust on first use; M0154 unless
   `--accept-new-key`);
3. the registry's log root against the size and root in `mizan.lock`: the log may not shrink,
   and a consistency proof must show the recorded tree is a prefix of the current one (M0156);
4. an inclusion proof of the publish record at its leaf (M0155), so the index cannot show a
   version the log does not commit to;
5. the archive's SHA-256 against the signed one (M0152), and its manifest against the signed
   name, version and dependencies (M0157).

The new log size and root are then written to `mizan.lock`, so the next resolution, on any
machine that shares the lock, detects a registry that rewrote or forked its history.

## Threat model and limits

A registry operator (or anyone between the client and the registry) cannot substitute an
archive, forge a version, change a package's dependencies or silently replace its owner for a
client that already pinned it, and cannot rewrite history without a client with an older lock
noticing. It can still withhold packages or yanks, show different clients different logs until
they compare roots (there is no gossip or witness cosigning yet), and the first resolution of a
package trusts whatever key it sees.

Not done yet: HTTPS (URLs must be `http://`, so use a trusted network or a TLS proxy); a signed
tree head from the registry itself; verification of yank and transfer records by inclusion
proof (the client trusts the index's yank flag and sees owner changes only through M0154);
witnesses or gossip of log roots; key revocation and multi-owner packages; rate limits,
authentication of readers, quotas; mirrors; pre-release versions; concurrent request handling
(the server answers one connection at a time).
