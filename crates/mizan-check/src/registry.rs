//! The package registry: a content-addressed store of signed package archives with an
//! append-only transparency log, the HTTP/1.1 server (`mizan registry serve`) and the client used
//! by dependency resolution and `mizan pkg publish`. See `docs/registry.md` for the protocol.
//!
//! Every publish, yank and owner transfer is a [`Record`]: one line of text signed with Ed25519
//! by the package owner's key. The registry stores the lines in `<root>/log`, one per line; that
//! file is the whole state (the index is a replay of it) and the leaves of an RFC 6962 Merkle
//! tree. Archives are stored as `<root>/blobs/<sha256>`.
use crate::ed25519::{self, unhex};
use crate::merkle::{self, Hash};
use crate::project::{parse_manifest, parse_version, DepSource, Manifest};
use crate::semver::Req;
use crate::sha256::{digest, hex};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// First bytes of a package archive.
pub const MAGIC: &[u8] = b"MZPKG1\n";
const MAX_BODY: usize = 32 << 20;
/// Domain separation for signed payloads.
const DOMAIN: &str = "mizan-registry-v1";

/// A coded error: diagnostic code and message.
pub type Coded = (&'static str, String);

fn is_source(p: &str) -> bool {
    p.starts_with("src/") && p.ends_with(".mz")
}

/// The deterministic archive of a package: `MZPKG1\n`, then for each file of
/// [`crate::pkg::package_files`] in sorted order `path\nlength\n<bytes>\n`.
pub fn pack_dir(dir: &Path) -> std::io::Result<Vec<u8>> {
    let mut out = MAGIC.to_vec();
    for f in crate::pkg::package_files(dir) {
        let data = std::fs::read(dir.join(&f))?;
        out.extend_from_slice(format!("{f}\n{}\n", data.len()).as_bytes());
        out.extend_from_slice(&data);
        out.push(b'\n');
    }
    Ok(out)
}

fn take_line(r: &[u8]) -> Option<(String, &[u8])> {
    let i = r.iter().position(|&b| b == b'\n')?;
    Some((String::from_utf8(r[..i].to_vec()).ok()?, &r[i + 1..]))
}

/// The files of an archive, validated: known paths only, sorted, no repeats, a `mizan.toml`.
pub fn read_archive(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut rest = data.strip_prefix(MAGIC).ok_or("not a Mizan package archive")?;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    while !rest.is_empty() {
        let (path, r) = take_line(rest).ok_or("truncated archive")?;
        let (len, r) = take_line(r).ok_or("truncated archive")?;
        let len: usize = len.parse().map_err(|_| "bad file length in archive")?;
        if r.len() < len + 1 || r[len] != b'\n' {
            return Err("truncated archive".into());
        }
        if !crate::embed::allowed(&path) {
            return Err(format!("archive holds the unexpected path `{path}`"));
        }
        if files.last().is_some_and(|(p, _)| *p >= path) {
            return Err("archive files are not sorted or repeat".into());
        }
        files.push((path, r[..len].to_vec()));
        rest = &r[len + 1..];
    }
    if !files.iter().any(|(p, _)| p == "mizan.toml") {
        return Err("archive has no `mizan.toml`".into());
    }
    let embedded: std::collections::HashSet<String> = files.iter().filter(|(p, _)| is_source(p)).flat_map(|(_, d)| crate::embed::named(&String::from_utf8_lossy(d))).collect();
    if let Some((p, _)) = files.iter().find(|(p, _)| p != "mizan.toml" && !is_source(p) && !embedded.contains(p)) {
        return Err(format!("archive holds the unexpected path `{p}`"));
    }
    Ok(files)
}

/// The manifest inside an archive's files.
pub fn manifest_of(files: &[(String, Vec<u8>)]) -> Result<Manifest, String> {
    let (_, m) = files.iter().find(|(p, _)| p == "mizan.toml").ok_or("archive has no `mizan.toml`")?;
    let text = String::from_utf8(m.clone()).map_err(|_| "`mizan.toml` is not UTF-8")?;
    parse_manifest(0, &text).map_err(|d| format!("`mizan.toml`: {}", d.message))
}

/// Unpack archive files into `dir` (written to a sibling first, then renamed).
pub fn unpack(files: &[(String, Vec<u8>)], dir: &Path) -> std::io::Result<()> {
    let tmp = dir.with_extension(format!("partial{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    for (p, data) in files {
        let to = tmp.join(p);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(to, data)?;
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::rename(&tmp, dir)
}

/// The signed form of a manifest's dependencies: `name=req@url` sorted and joined by `;`, or
/// `-`. Only registry dependencies may be published.
pub fn manifest_deps(m: &Manifest) -> Result<String, String> {
    let mut v = Vec::new();
    for d in &m.dependencies {
        match &d.source {
            DepSource::Registry { url, req } => v.push(format!("{}={}@{}", d.name, Req::parse(req)?.canonical(), url)),
            _ => return Err(format!("dependency `{}` does not come from a registry; a published package may depend only on registry packages", d.name)),
        }
    }
    v.sort();
    Ok(if v.is_empty() { "-".into() } else { v.join(";") })
}

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Package names in the registry: a lowercase identifier (it is a dependency name).
pub fn valid_name(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && s.len() <= 64
}

/// One entry of the transparency log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// A new version: archive SHA-256 and signed dependency list.
    Publish { name: String, version: String, sha: String, deps: String, key: String, sig: String },
    Yank { name: String, version: String, key: String, sig: String },
    /// The owner hands the package to the key `to`.
    Transfer { name: String, to: String, key: String, sig: String },
}

impl Record {
    fn parts(&self) -> (&'static str, Vec<&str>, &str, &str) {
        match self {
            Record::Publish { name, version, sha, deps, key, sig } => ("publish", vec![name, version, sha, deps], key, sig),
            Record::Yank { name, version, key, sig } => ("yank", vec![name, version], key, sig),
            Record::Transfer { name, to, key, sig } => ("transfer", vec![name, to], key, sig),
        }
    }

    pub fn name(&self) -> &str {
        self.parts().1[0]
    }

    pub fn key(&self) -> &str {
        self.parts().2
    }

    /// The bytes the owner signs.
    pub fn payload(&self) -> Vec<u8> {
        let (kind, fields, key, _) = self.parts();
        format!("{DOMAIN}\n{kind}\n{}\n{key}\n", fields.join("\n")).into_bytes()
    }

    /// The log line (also the Merkle leaf data).
    pub fn line(&self) -> String {
        let (kind, fields, key, sig) = self.parts();
        format!("{kind} {} {key} {sig}", fields.join(" "))
    }

    pub fn parse(line: &str) -> Result<Record, String> {
        let t: Vec<String> = line.split(' ').map(str::to_string).collect();
        let r = match (t[0].as_str(), t.len()) {
            ("publish", 7) => Record::Publish { name: t[1].clone(), version: t[2].clone(), sha: t[3].clone(), deps: t[4].clone(), key: t[5].clone(), sig: t[6].clone() },
            ("yank", 5) => Record::Yank { name: t[1].clone(), version: t[2].clone(), key: t[3].clone(), sig: t[4].clone() },
            ("transfer", 5) => Record::Transfer { name: t[1].clone(), to: t[2].clone(), key: t[3].clone(), sig: t[4].clone() },
            _ => return Err(format!("malformed record `{line}`")),
        };
        let ok = valid_name(r.name())
            && is_hex(r.key(), 64)
            && is_hex(r.parts().3, 128)
            && match &r {
                Record::Publish { version, sha, deps, .. } => parse_version(version).is_some() && is_hex(sha, 64) && !deps.is_empty(),
                Record::Yank { version, .. } => parse_version(version).is_some(),
                Record::Transfer { to, .. } => is_hex(to, 64),
            };
        if ok {
            Ok(r)
        } else {
            Err(format!("malformed record `{line}`"))
        }
    }

    /// This record signed with `seed` (whose public key must be the record's key).
    pub fn signed(mut self, seed: &[u8; 32]) -> Record {
        let s = hex(&ed25519::sign(seed, &self.payload()));
        match &mut self {
            Record::Publish { sig, .. } | Record::Yank { sig, .. } | Record::Transfer { sig, .. } => *sig = s,
        }
        self
    }

    /// Whether the signature verifies under the record's key.
    pub fn verify(&self) -> bool {
        match (unhex::<32>(self.key()), unhex::<64>(self.parts().3)) {
            (Some(k), Some(s)) => ed25519::verify(&k, &self.payload(), &s),
            _ => false,
        }
    }
}

/// One version as the index shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub version: String,
    pub sha: String,
    pub deps: String,
    pub key: String,
    pub sig: String,
    /// Position of the publish record in the log.
    pub leaf: usize,
    pub yanked: bool,
}

impl Entry {
    pub fn record(&self, name: &str) -> Record {
        Record::Publish { name: name.into(), version: self.version.clone(), sha: self.sha.clone(), deps: self.deps.clone(), key: self.key.clone(), sig: self.sig.clone() }
    }

    pub fn v(&self) -> (u64, u64, u64) {
        parse_version(&self.version).unwrap_or_default()
    }
}

/// A package's state: its current owner key and its versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Index {
    pub owner: String,
    pub versions: Vec<Entry>,
}

impl Index {
    pub fn render(&self) -> String {
        let mut s = format!("owner {}\n", self.owner);
        for e in &self.versions {
            s += &format!("version {} {} {} {} {} {} {}\n", e.version, e.sha, e.deps, e.key, e.sig, e.leaf, u8::from(e.yanked));
        }
        s
    }

    pub fn parse(text: &str) -> Result<Index, String> {
        let mut ix = Index::default();
        for l in text.lines().filter(|l| !l.is_empty()) {
            let t: Vec<&str> = l.split(' ').collect();
            match (t[0], t.len()) {
                ("owner", 2) => ix.owner = t[1].into(),
                ("version", 8) => ix.versions.push(Entry {
                    version: t[1].into(),
                    sha: t[2].into(),
                    deps: t[3].into(),
                    key: t[4].into(),
                    sig: t[5].into(),
                    leaf: t[6].parse().map_err(|_| format!("bad index line `{l}`"))?,
                    yanked: t[7] == "1",
                }),
                _ => return Err(format!("bad index line `{l}`")),
            }
        }
        Ok(ix)
    }
}

/// The server's state: the log lines and their leaf hashes.
pub struct Registry {
    root: PathBuf,
    lines: Vec<String>,
    leaves: Vec<Hash>,
}

type Response = (u16, Vec<u8>);

fn text(code: u16, s: impl Into<String>) -> Response {
    let mut s = s.into();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    (code, s.into_bytes())
}

fn hashes(hs: &[Hash]) -> Response {
    text(200, hs.iter().map(|h| hex(h) + "\n").collect::<String>())
}

impl Registry {
    /// Open (or create) the registry in `root`.
    pub fn open(root: &Path) -> std::io::Result<Registry> {
        std::fs::create_dir_all(root.join("blobs"))?;
        let lines: Vec<String> = std::fs::read_to_string(root.join("log")).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(str::to_string).collect();
        let leaves = lines.iter().map(|l| merkle::leaf_hash(l.as_bytes())).collect();
        Ok(Registry { root: root.to_path_buf(), lines, leaves })
    }

    /// Replay the log for `name`.
    pub fn index(&self, name: &str) -> Option<Index> {
        let mut ix: Option<Index> = None;
        for (i, l) in self.lines.iter().enumerate() {
            let Ok(r) = Record::parse(l) else { continue };
            if r.name() != name {
                continue;
            }
            match r {
                Record::Publish { version, sha, deps, key, sig, .. } => {
                    let x = ix.get_or_insert_with(|| Index { owner: key.clone(), versions: Vec::new() });
                    x.versions.push(Entry { version, sha, deps, key, sig, leaf: i, yanked: false });
                }
                Record::Yank { version, .. } => {
                    if let Some(e) = ix.as_mut().and_then(|x| x.versions.iter_mut().find(|e| e.version == version)) {
                        e.yanked = true;
                    }
                }
                Record::Transfer { to, .. } => {
                    if let Some(x) = ix.as_mut() {
                        x.owner = to;
                    }
                }
            }
        }
        ix
    }

    fn append(&mut self, r: &Record) -> std::io::Result<usize> {
        let line = r.line();
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.root.join("log"))?;
        f.write_all(format!("{line}\n").as_bytes())?;
        f.sync_all()?;
        self.leaves.push(merkle::leaf_hash(line.as_bytes()));
        self.lines.push(line);
        Ok(self.lines.len() - 1)
    }

    fn owner_check(&self, r: &Record) -> Result<Index, Response> {
        if !r.verify() {
            return Err(text(403, "the signature does not verify under the record's key"));
        }
        let ix = self.index(r.name()).ok_or_else(|| text(404, format!("no package `{}`", r.name())))?;
        if ix.owner != r.key() {
            return Err(text(403, format!("package `{}` is owned by key ed25519:{}; this record is signed by ed25519:{}", r.name(), ix.owner, r.key())));
        }
        Ok(ix)
    }

    fn publish(&mut self, body: &[u8]) -> Response {
        let Some(i) = body.iter().position(|&b| b == b'\n') else { return text(400, "expected a record line and the archive") };
        let line = String::from_utf8_lossy(&body[..i]).into_owned();
        let archive = &body[i + 1..];
        let r = match Record::parse(&line) {
            Ok(r @ Record::Publish { .. }) => r,
            Ok(_) => return text(400, "expected a publish record"),
            Err(e) => return text(400, e),
        };
        let Record::Publish { name, version, sha, deps, key, .. } = &r else { unreachable!() };
        if !r.verify() {
            return text(403, "the signature does not verify under the record's key");
        }
        let got = hex(&digest(archive));
        if got != *sha {
            return text(400, format!("the archive has SHA-256 {got}, but the signed record says {sha}"));
        }
        let m = match read_archive(archive).and_then(|f| manifest_of(&f)) {
            Ok(m) => m,
            Err(e) => return text(400, e),
        };
        if m.name != *name || m.version != *version {
            return text(400, format!("the archive is {} {}, but the record says {name} {version}", m.name, m.version));
        }
        match manifest_deps(&m) {
            Ok(d) if d == *deps => {}
            Ok(d) => return text(400, format!("the signed dependencies `{deps}` do not match the archive's `{d}`")),
            Err(e) => return text(400, e),
        }
        if let Some(ix) = self.index(name) {
            if ix.owner != *key {
                return text(403, format!("package `{name}` is owned by key ed25519:{}; this publish is signed by ed25519:{key}", ix.owner));
            }
            if ix.versions.iter().any(|e| e.version == *version) {
                return text(409, format!("{name} {version} is already published"));
            }
        }
        let blob = self.root.join("blobs").join(sha);
        if let Err(e) = std::fs::write(&blob, archive).and_then(|_| self.append(&r)) {
            return text(500, format!("cannot store the package: {e}"));
        }
        text(200, format!("leaf {}", self.lines.len() - 1))
    }

    fn signed_change(&mut self, body: &[u8]) -> Response {
        let r = match Record::parse(String::from_utf8_lossy(body).trim()) {
            Ok(r @ (Record::Yank { .. } | Record::Transfer { .. })) => r,
            Ok(_) => return text(400, "expected a yank or transfer record"),
            Err(e) => return text(400, e),
        };
        let ix = match self.owner_check(&r) {
            Ok(ix) => ix,
            Err(resp) => return resp,
        };
        if let Record::Yank { version, .. } = &r {
            match ix.versions.iter().find(|e| e.version == *version) {
                None => return text(404, format!("{} {version} is not published", r.name())),
                Some(e) if e.yanked => return text(409, format!("{} {version} is already yanked", r.name())),
                Some(_) => {}
            }
        }
        match self.append(&r) {
            Ok(n) => text(200, format!("leaf {n}")),
            Err(e) => text(500, format!("cannot append to the log: {e}")),
        }
    }

    /// Answer one request.
    pub fn handle(&mut self, method: &str, target: &str, body: &[u8]) -> Response {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let q = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k).and_then(|v| v.strip_prefix('='))).and_then(|v| v.parse::<usize>().ok());
        let size = self.leaves.len();
        match (method, path) {
            ("GET", "/log/root") => text(200, format!("size {size}\nroot {}", hex(&merkle::root(&self.leaves)))),
            ("GET", "/log/proof") => match (q("leaf"), q("size")) {
                (Some(i), Some(n)) if i < n && n <= size => hashes(&merkle::inclusion_proof(i, &self.leaves[..n])),
                _ => text(400, "need leaf < size <= tree size"),
            },
            ("GET", "/log/consistency") => match (q("old"), q("new")) {
                (Some(m), Some(n)) if m <= n && n <= size => hashes(&merkle::consistency_proof(m, &self.leaves[..n])),
                _ => text(400, "need old <= new <= tree size"),
            },
            ("GET", "/log/entries") => text(200, self.lines.iter().map(|l| l.clone() + "\n").collect::<String>()),
            ("GET", p) if p.starts_with("/index/") => match self.index(&p["/index/".len()..]) {
                Some(ix) => text(200, ix.render()),
                None => text(404, format!("no package `{}`", &p["/index/".len()..])),
            },
            ("GET", p) if p.starts_with("/blob/") && is_hex(&p["/blob/".len()..], 64) => match std::fs::read(self.root.join("blobs").join(&p["/blob/".len()..])) {
                Ok(b) => (200, b),
                Err(_) => text(404, "no such blob"),
            },
            ("POST", "/publish") => self.publish(body),
            ("POST", "/yank" | "/transfer") => self.signed_change(body),
            _ => text(404, format!("no route for {method} {path}")),
        }
    }
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

/// Read an HTTP/1.1 message head and its `Content-Length` body. Returns the start line and body.
fn read_message(s: &mut TcpStream, to_end: bool) -> Result<(String, Vec<u8>), String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 16384];
    let end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 65536 {
            return Err("message head too large".into());
        }
        let n = s.read(&mut tmp).map_err(|e| format!("read failed: {e}"))?;
        if n == 0 {
            return Err("connection closed early".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let start = lines.next().unwrap_or("").to_string();
    let len = lines.filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok());
    if len.is_some_and(|n| n > MAX_BODY) {
        return Err("body too large".into());
    }
    let mut body = buf[end + 4..].to_vec();
    match len {
        Some(n) => {
            while body.len() < n {
                let k = s.read(&mut tmp).map_err(|e| format!("read failed: {e}"))?;
                if k == 0 {
                    return Err("connection closed early".into());
                }
                body.extend_from_slice(&tmp[..k]);
            }
            body.truncate(n);
        }
        None if to_end => {
            s.read_to_end(&mut body).map_err(|e| format!("read failed: {e}"))?;
        }
        None => body.clear(),
    }
    Ok((start, body))
}

/// Serve the registry in `root` on `addr` until the process ends; `ready` gets the bound address.
pub fn serve(root: &Path, addr: &str, ready: impl FnOnce(SocketAddr)) -> std::io::Result<()> {
    let mut reg = Registry::open(root)?;
    let l = TcpListener::bind(addr)?;
    ready(l.local_addr()?);
    for s in l.incoming() {
        let Ok(mut s) = s else { continue };
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        let (code, body) = match read_message(&mut s, false) {
            Ok((start, body)) => {
                let p: Vec<&str> = start.split(' ').collect();
                if p.len() == 3 && p[2].starts_with("HTTP/1.") {
                    reg.handle(p[0], p[1], &body)
                } else {
                    text(400, "bad request line")
                }
            }
            Err(e) => text(400, e),
        };
        let reason = match code {
            200 => "OK",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            409 => "Conflict",
            _ => "Internal Server Error",
        };
        let _ = s.write_all(format!("HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).and_then(|_| s.write_all(&body));
    }
    Ok(())
}

/// One HTTP/1.1 request to an `http://` URL; returns the status and body.
pub fn http(method: &str, url: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let rest = url.strip_prefix("http://").ok_or_else(|| format!("`{url}`: only http:// registry URLs are supported"))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let hp = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let addr = hp.to_socket_addrs().map_err(|e| format!("cannot resolve `{host}`: {e}"))?.next().ok_or_else(|| format!("cannot resolve `{host}`"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| format!("cannot connect to the registry at {host}: {e}"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
    s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: mizan\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes())
        .and_then(|_| s.write_all(body))
        .map_err(|e| format!("cannot send to {host}: {e}"))?;
    let (start, b) = read_message(&mut s, true)?;
    let code = start.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| format!("bad response from {host}: `{start}`"))?;
    Ok((code, b))
}

/// A registry client.
pub struct Client {
    pub url: String,
}

fn parse_hashes(b: &[u8]) -> Result<Vec<Hash>, String> {
    String::from_utf8_lossy(b).lines().filter(|l| !l.is_empty()).map(|l| unhex::<32>(l).ok_or_else(|| format!("bad hash `{l}`"))).collect()
}

impl Client {
    pub fn new(url: &str) -> Client {
        Client { url: url.trim_end_matches('/').to_string() }
    }

    fn get(&self, path: &str) -> Result<Vec<u8>, String> {
        let (code, b) = http("GET", &format!("{}{path}", self.url), &[])?;
        if code == 200 {
            Ok(b)
        } else {
            Err(format!("the registry at {} answered {code} for {path}: {}", self.url, String::from_utf8_lossy(&b).trim()))
        }
    }

    /// POST and return the answer text, or the registry's error.
    pub fn post(&self, path: &str, body: &[u8]) -> Result<String, String> {
        let (code, b) = http("POST", &format!("{}{path}", self.url), body)?;
        let t = String::from_utf8_lossy(&b).trim().to_string();
        if code == 200 {
            Ok(t)
        } else {
            Err(format!("the registry at {} refused it ({code}): {t}", self.url))
        }
    }

    /// The index of `name`; `None` if the registry does not have it.
    pub fn index(&self, name: &str) -> Result<Option<Index>, String> {
        let (code, b) = http("GET", &format!("{}/index/{name}", self.url), &[])?;
        match code {
            200 => Index::parse(&String::from_utf8_lossy(&b)).map(Some),
            404 => Ok(None),
            c => Err(format!("the registry at {} answered {c} for /index/{name}", self.url)),
        }
    }

    pub fn blob(&self, sha: &str) -> Result<Vec<u8>, String> {
        self.get(&format!("/blob/{sha}"))
    }

    pub fn log_root(&self) -> Result<(usize, Hash), String> {
        let t = String::from_utf8_lossy(&self.get("/log/root")?).into_owned();
        let size = t.lines().find_map(|l| l.strip_prefix("size ")).and_then(|s| s.parse().ok());
        let root = t.lines().find_map(|l| l.strip_prefix("root ")).and_then(unhex::<32>);
        size.zip(root).ok_or_else(|| format!("bad log root from {}", self.url))
    }

    pub fn inclusion(&self, leaf: usize, size: usize) -> Result<Vec<Hash>, String> {
        parse_hashes(&self.get(&format!("/log/proof?leaf={leaf}&size={size}"))?)
    }

    pub fn consistency(&self, old: usize, new: usize) -> Result<Vec<Hash>, String> {
        parse_hashes(&self.get(&format!("/log/consistency?old={old}&new={new}"))?)
    }
}

/// Check the registry's current log root against the one recorded in `mizan.lock` (if any):
/// the log may only grow, and the old tree must be a prefix of the new one.
pub fn check_log(c: &Client, stored: Option<(usize, Hash)>) -> Result<(usize, Hash), Coded> {
    let (size, root) = c.log_root().map_err(|e| ("M0150", e))?;
    if let Some((s0, r0)) = stored {
        if size < s0 {
            return Err(("M0156", format!("the transparency log of {} shrank: `mizan.lock` recorded size {s0}, the registry now reports {size}; a log only grows, so the registry rewrote its history", c.url)));
        }
        let proof = if size == s0 { Vec::new() } else { c.consistency(s0, size).map_err(|e| ("M0150", e))? };
        if !merkle::verify_consistency(s0, size, &r0, &root, &proof) {
            return Err((
                "M0156",
                format!("the transparency log of {} (size {size}, root {}) is not an extension of the one recorded in `mizan.lock` (size {s0}, root {}): the registry rewrote its history", c.url, &hex(&root)[..16], &hex(&r0)[..16]),
            ));
        }
    }
    Ok((size, root))
}

/// Check that the publish record behind `e` is in the log of `size` leaves with `root`.
pub fn check_inclusion(c: &Client, name: &str, e: &Entry, size: usize, root: &Hash) -> Result<(), Coded> {
    let leaf = merkle::leaf_hash(e.record(name).line().as_bytes());
    let proof = if e.leaf < size { c.inclusion(e.leaf, size).map_err(|m| ("M0150", m))? } else { Vec::new() };
    if merkle::verify_inclusion(e.leaf, size, &leaf, &proof, root) {
        Ok(())
    } else {
        Err(("M0155", format!("the publish record of `{name}` {} is not in the transparency log of {} (leaf {} of {size}): the index and the log disagree", e.version, c.url, e.leaf)))
    }
}

/// Download (or reuse the cached copy of) the archive of `e`, check its SHA-256, its manifest and
/// its signed dependencies, and unpack it under `cache`; returns the package directory.
pub fn install(cache: &Path, c: &Client, name: &str, e: &Entry) -> Result<PathBuf, Coded> {
    let bpath = cache.join("blobs").join(&e.sha);
    let data = match std::fs::read(&bpath) {
        Ok(d) if hex(&digest(&d)) == e.sha => d,
        _ => c.blob(&e.sha).map_err(|m| ("M0150", m))?,
    };
    let got = hex(&digest(&data));
    if got != e.sha {
        return Err(("M0152", format!("the archive of `{name}` {} from {} has SHA-256 {got}, but its signed index entry says {}: the download was altered", e.version, c.url, e.sha)));
    }
    let bad = |m: String| ("M0157", format!("the archive of `{name}` {} from {}: {m}", e.version, c.url));
    let files = read_archive(&data).map_err(bad)?;
    let m = manifest_of(&files).map_err(bad)?;
    if m.name != name || m.version != e.version {
        return Err(bad(format!("it holds {} {}", m.name, m.version)));
    }
    let deps = manifest_deps(&m).map_err(bad)?;
    if deps != e.deps {
        return Err(bad(format!("its dependencies `{deps}` differ from the signed `{}`", e.deps)));
    }
    let io = |err: std::io::Error| ("M0150", format!("cannot write the package cache `{}`: {err}", cache.display()));
    std::fs::create_dir_all(cache.join("blobs")).map_err(io)?;
    std::fs::write(&bpath, &data).map_err(io)?;
    let dir = cache.join(format!("{name}-{}-{}", e.version, &e.sha[..16]));
    if !dir.join("mizan.toml").is_file() {
        unpack(&files, &dir).map_err(io)?;
    }
    Ok(dir)
}

/// `$MIZAN_HOME/keys`, else `~/.mizan/keys`.
pub fn default_key_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("MIZAN_HOME") {
        return PathBuf::from(h).join("keys");
    }
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".mizan").join("keys")
}

/// Fill `buf` from the operating system's random source.
#[cfg(not(windows))]
fn os_random(buf: &mut [u8]) -> Result<(), String> {
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf)).map_err(|e| format!("cannot read random bytes from /dev/urandom: {e}"))
}

/// Fill `buf` from the operating system's random source.
#[cfg(windows)]
fn os_random(buf: &mut [u8]) -> Result<(), String> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(alg: *mut std::ffi::c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
    }
    // SAFETY: `buf` is a valid writable buffer (32 bytes here); a null algorithm handle is
    // allowed with BCRYPT_USE_SYSTEM_PREFERRED_RNG (2).
    let st = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, 2) };
    if st != 0 {
        return Err(format!("cannot read random bytes: BCryptGenRandom failed with status {st:#x}"));
    }
    Ok(())
}

/// Make a new signing key in `dir` (`ed25519.key`, mode 0600, and `ed25519.pub`); returns the
/// public key as hex. Refuses to overwrite an existing key.
pub fn keygen(dir: &Path) -> Result<String, String> {
    let kf = dir.join("ed25519.key");
    if kf.exists() {
        return Err(format!("`{}` already exists; refusing to overwrite a signing key", kf.display()));
    }
    let mut seed = [0u8; 32];
    os_random(&mut seed)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create `{}`: {e}", dir.display()))?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&kf).and_then(|mut f| f.write_all(format!("ed25519-seed:{}\n", hex(&seed)).as_bytes())).map_err(|e| format!("cannot write `{}`: {e}", kf.display()))?;
    let pk = hex(&ed25519::public_key(&seed));
    std::fs::write(dir.join("ed25519.pub"), format!("ed25519:{pk}\n")).map_err(|e| format!("cannot write the public key: {e}"))?;
    Ok(pk)
}

/// The secret seed and public key (hex) in `dir`.
pub fn load_key(dir: &Path) -> Result<([u8; 32], String), String> {
    let kf = dir.join("ed25519.key");
    let t = std::fs::read_to_string(&kf).map_err(|e| format!("cannot read the signing key `{}`: {e} (create one with `mizan pkg keygen`)", kf.display()))?;
    let seed = t.trim().strip_prefix("ed25519-seed:").and_then(unhex::<32>).ok_or_else(|| format!("`{}` is not a Mizan signing key", kf.display()))?;
    Ok((seed, hex(&ed25519::public_key(&seed))))
}

/// The public key (hex) in `dir`.
pub fn load_public(dir: &Path) -> Result<String, String> {
    let pf = dir.join("ed25519.pub");
    let t = std::fs::read_to_string(&pf).map_err(|e| format!("cannot read `{}`: {e}", pf.display()))?;
    t.trim().strip_prefix("ed25519:").filter(|k| is_hex(k, 64)).map(str::to_string).ok_or_else(|| format!("`{}` is not a public key", pf.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg_dir(base: &Path, name: &str, version: &str) -> PathBuf {
        let d = base.join(format!("{name}-{version}"));
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("mizan.toml"), format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n")).unwrap();
        std::fs::write(d.join("src/lib.mz"), "module lib\n\npub fn one() -> Int {\n  1\n}\n").unwrap();
        d
    }

    fn publish_body(dir: &Path, seed: &[u8; 32]) -> (Record, Vec<u8>) {
        let a = pack_dir(dir).unwrap();
        let m = manifest_of(&read_archive(&a).unwrap()).unwrap();
        let key = hex(&ed25519::public_key(seed));
        let deps = manifest_deps(&m).unwrap();
        let r = Record::Publish { name: m.name, version: m.version, sha: hex(&digest(&a)), deps, key, sig: String::new() }.signed(seed);
        let mut body = (r.line() + "\n").into_bytes();
        body.extend_from_slice(&a);
        (r, body)
    }

    fn tmp(name: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("mizan-registry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        t
    }

    #[test]
    fn archive_roundtrip_and_validation() {
        let t = tmp("archive");
        let d = pkg_dir(&t, "foo", "1.0.0");
        let a = pack_dir(&d).unwrap();
        assert_eq!(a, pack_dir(&d).unwrap(), "deterministic");
        let files = read_archive(&a).unwrap();
        assert_eq!(files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["mizan.toml", "src/lib.mz"]);
        let evil = b"MZPKG1\n../x.mz\n1\nx\nmizan.toml\n1\nx\n";
        assert!(read_archive(evil).unwrap_err().contains("unexpected path"));
        assert!(read_archive(&a[..a.len() - 3]).is_err());
    }

    #[test]
    fn server_rejects_forged_and_foreign_records() {
        let t = tmp("server");
        let mut reg = Registry::open(&t.join("reg")).unwrap();
        let (alice, mallory) = ([1u8; 32], [2u8; 32]);
        let d = pkg_dir(&t, "foo", "1.0.0");
        let (rec, body) = publish_body(&d, &alice);
        // A flipped signature byte is refused.
        let mut forged = body.clone();
        let at = rec.line().len() - 1;
        forged[at] = if forged[at] == b'0' { b'1' } else { b'0' };
        assert_eq!(reg.handle("POST", "/publish", &forged).0, 403);
        // A record signed for a different archive is refused.
        let mut swapped = body.clone();
        swapped.extend_from_slice(b"junk");
        assert_eq!(reg.handle("POST", "/publish", &swapped).0, 400);
        assert_eq!(reg.handle("POST", "/publish", &body).0, 200);
        assert_eq!(reg.handle("POST", "/publish", &body).0, 409);
        // Another key may not publish or yank foo.
        let (_, body2) = publish_body(&pkg_dir(&t, "foo", "1.1.0"), &mallory);
        assert_eq!(reg.handle("POST", "/publish", &body2).0, 403);
        let yank = Record::Yank { name: "foo".into(), version: "1.0.0".into(), key: hex(&ed25519::public_key(&mallory)), sig: String::new() }.signed(&mallory);
        assert_eq!(reg.handle("POST", "/yank", yank.line().as_bytes()).0, 403);
        let yank = Record::Yank { name: "foo".into(), version: "1.0.0".into(), key: hex(&ed25519::public_key(&alice)), sig: String::new() }.signed(&alice);
        assert_eq!(reg.handle("POST", "/yank", yank.line().as_bytes()).0, 200);
        let ix = reg.index("foo").unwrap();
        assert!(ix.versions[0].yanked && ix.versions[0].record("foo").verify());
        assert_eq!(Index::parse(&ix.render()).unwrap(), ix);
    }

    #[test]
    fn client_detects_forged_index_entry() {
        let t = tmp("forged");
        let root = t.join("reg");
        let seed = [3u8; 32];
        let (rec, _) = publish_body(&pkg_dir(&t, "foo", "1.0.0"), &seed);
        // A registry whose stored record carries a forged signature.
        let Record::Publish { name, version, sha, deps, key, sig } = rec else { unreachable!() };
        let mut bad = sig.into_bytes();
        bad[0] = if bad[0] == b'a' { b'b' } else { b'a' };
        let forged = Record::Publish { name, version, sha, deps, key, sig: String::from_utf8(bad).unwrap() };
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("log"), forged.line() + "\n").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let r2 = root.clone();
        std::thread::spawn(move || serve(&r2, "127.0.0.1:0", |a| tx.send(a).unwrap()));
        let addr = rx.recv().unwrap();
        let c = Client::new(&format!("http://{addr}"));
        let ix = c.index("foo").unwrap().unwrap();
        assert!(!ix.versions[0].record("foo").verify());
        // The log itself is consistent and includes the record: only the signature is wrong.
        let (size, root_hash) = check_log(&c, None).unwrap();
        check_inclusion(&c, "foo", &ix.versions[0], size, &root_hash).unwrap();
        assert_eq!(check_log(&c, Some((2, root_hash))).unwrap_err().0, "M0156");
    }
}
