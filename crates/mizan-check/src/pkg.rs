//! Packages: dependency resolution, the `mizan.lock` lockfile, vendoring and capability
//! manifests.
//!
//! A dependency is a package directory (`mizan.toml` plus `src/`) named by `path` (relative to
//! the depending package) or by `git` and a commit id `rev`, with `dir` for a package in a folder
//! of the repository. Git dependencies are checked out with the system `git` into
//! `.mizan-cache/git/` of the root project; a `path` dependency of a git package stays inside that
//! checkout and counts as a git dependency at the same commit. Each package name maps to
//! exactly one source in a build. `mizan.lock` records every dependency with its source, resolved
//! commit and the SHA-256 of its normalized source tree (`mizan.toml` and `src/**/*.mz`, line
//! endings normalized to LF); `run`, `check`, `test` and `prove` refuse to build when a
//! dependency no longer matches it. With a `vendor/` directory in the root, every dependency is
//! taken from `vendor/<name>/` instead of its declared source, still checked against the lock.
//!
//! A `registry` dependency names a registry URL and a version requirement; resolution picks the
//! highest non-yanked version that satisfies every requirement on the package (preferring the
//! locked one), verifies its owner signature, its inclusion in the registry's transparency log and
//! its archive checksum, and pins the owner key and the log root in `mizan.lock` (see
//! `docs/registry.md`).
use crate::project::{item_name, line_span, mz_files, parse_manifest, parse_val, parse_version, rest_is_empty, DepSource, Manifest, Val};
use crate::registry::{self, Client, Entry};
use crate::semver::Req;
use crate::sha256;
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// One package of the dependency graph.
#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    /// `root`, `path+<dir relative to the root>`, `git+<url>` (with `#dir=<folder>` for a package
    /// below the repository root) or `vendor`.
    pub source: String,
    /// Resolved commit of a git dependency.
    pub rev: Option<String>,
    pub manifest: Manifest,
    /// Direct dependencies, in manifest order.
    pub deps: Vec<String>,
    pub manifest_file: u16,
    pub manifest_text: String,
    /// `sha256:<hex>` of the normalized source tree (empty for the root).
    pub hash: String,
    /// The package that first required this one.
    pub required_by: String,
    /// `sha256:<hex>` of the registry archive (registry dependencies only).
    pub checksum: Option<String>,
    /// `ed25519:<hex>` owner key that signed this version (registry dependencies only).
    pub key: Option<String>,
    /// What makes two requirements the same package: canonical directory, or git url, commit and
    /// folder.
    id: String,
    /// The checkout a git package comes from.
    tree: Option<GitTree>,
}

/// A repository checked out at one commit.
#[derive(Debug, Clone)]
struct GitTree {
    url: String,
    /// Full commit id.
    rev: String,
    /// Canonical directory of the checkout.
    checkout: PathBuf,
}

impl Package {
    /// The source with the commit, as shown to people.
    pub fn shown_source(&self) -> String {
        match &self.rev {
            Some(r) => format!("{}@{r}", self.source),
            None => self.source.clone(),
        }
    }
}

/// The resolved dependency graph: every package once, dependencies before dependents, the root
/// last.
#[derive(Debug, Clone)]
pub struct Graph {
    pub packages: Vec<Package>,
    /// Transparency-log state of each registry used, as verified during resolution.
    pub registries: Vec<RegState>,
}

/// The size and root (hex) of a registry's transparency log, as recorded in `mizan.lock`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegState {
    pub url: String,
    pub size: usize,
    pub root: String,
}

/// Resolution options.
#[derive(Debug, Clone, Copy, Default)]
pub struct Opts {
    /// Accept a registry package whose owner key differs from the one pinned in `mizan.lock`.
    pub accept_new_key: bool,
    /// Ignore the versions recorded in `mizan.lock` and pick the newest that fit.
    pub update: bool,
}

/// State kept across resolution passes.
#[derive(Default)]
struct Shared {
    /// Every requirement seen on a registry package: (requirement, required by).
    reqs: HashMap<String, Vec<(Req, String)>>,
    indexes: HashMap<(String, String), Vec<Entry>>,
    regs: Vec<RegState>,
    restart: bool,
}

type Located = (PathBuf, String, Option<String>, String, (Option<String>, Option<String>));

impl Graph {
    pub fn root(&self) -> &Package {
        self.packages.last().expect("graph has a root")
    }

    pub fn get(&self, name: &str) -> Option<&Package> {
        self.packages.iter().find(|p| p.name == name)
    }
}

/// Where dependencies come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The sources declared in the manifests.
    Declared,
    /// `vendor/` when the root has one, otherwise the declared sources.
    Auto,
}

fn file_span(file: u16) -> Span {
    Span { file, line: 1, col: 1, ..Span::default() }
}

/// A canonical path as people and other programs write it: without the `\\?\` that
/// `canonicalize` puts in front of a Windows drive or share.
fn plain(p: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return p;
    }
    let Some(s) = p.to_str() else { return p };
    match (s.strip_prefix(r"\\?\UNC\"), s.strip_prefix(r"\\?\")) {
        (Some(share), _) => PathBuf::from(format!(r"\\{share}")),
        (None, Some(rest)) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p,
    }
}

/// `target` relative to `base`, with `/` separators. Paths written to files (`mizan.lock`) use
/// `/` on every system.
pub fn relative(base: &Path, target: &Path) -> String {
    let b: Vec<Component> = base.components().collect();
    let t: Vec<Component> = target.components().collect();
    let common = b.iter().zip(&t).take_while(|(x, y)| x == y).count();
    // Another Windows drive: there is no relative path.
    if common == 0 {
        return target.to_string_lossy().replace('\\', "/");
    }
    let mut parts: Vec<String> = vec!["..".to_string(); b.len() - common];
    parts.extend(t[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

fn git(args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut c = Command::new("git");
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let o = c.args(args).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| format!("cannot run `git`: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

/// Check out `url` at `rev` under `<root>/.mizan-cache/git/`; returns the directory and the full
/// commit id. Packages from one repository and commit share the directory.
fn checkout(root: &Path, url: &str, rev: &str) -> Result<(PathBuf, String), String> {
    let id = &sha256::hex(&sha256::digest(url.as_bytes()))[..16];
    let dir = root.join(".mizan-cache").join("git").join(format!("{id}-{rev}"));
    if dir.join(".git").exists() {
        if let Ok(head) = git(&["rev-parse", "HEAD"], Some(&dir)) {
            if head.starts_with(rev) {
                return Ok((dir, head));
            }
        }
        std::fs::remove_dir_all(&dir).map_err(|e| format!("cannot clear `{}`: {e}", dir.display()))?;
    }
    let tmp = dir.with_extension("partial");
    let _ = std::fs::remove_dir_all(&tmp);
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create `{}`: {e}", parent.display()))?;
    }
    let tmp_s = tmp.display().to_string();
    git(&["clone", "--quiet", "--no-checkout", url, &tmp_s], None).map_err(|e| format!("cannot clone `{url}`: {e}"))?;
    git(&["-c", "advice.detachedHead=false", "checkout", "--quiet", "--detach", rev], Some(&tmp)).map_err(|e| format!("commit `{rev}` not found in `{url}`: {e}"))?;
    let head = git(&["rev-parse", "HEAD"], Some(&tmp))?;
    if !head.starts_with(rev) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("`{rev}` in `{url}` is not a commit id"));
    }
    std::fs::rename(&tmp, &dir).map_err(|e| format!("cannot move checkout into `{}`: {e}", dir.display()))?;
    Ok((dir, head))
}

/// Whether the canonical path `target` is in the working tree of `checkout`.
fn in_tree(checkout: &Path, target: &Path) -> bool {
    target.strip_prefix(checkout).is_ok_and(|r| r.components().all(|c| !c.as_os_str().eq_ignore_ascii_case(".git")))
}

/// Refuse a symbolic link at or below `path` that leads out of the checkout or to a directory.
fn confined(checkout: &Path, path: &Path) -> Result<(), String> {
    let Ok(meta) = path.symlink_metadata() else { return Ok(()) };
    if meta.is_symlink() {
        if !path.canonicalize().is_ok_and(|t| in_tree(checkout, &t) && t.is_file()) {
            return Err(format!("`{}` is a symbolic link that leaves the repository or names a directory", relative(checkout, path)));
        }
    } else if meta.is_dir() {
        let rd = std::fs::read_dir(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
        for entry in rd {
            confined(checkout, &entry.map_err(|e| format!("cannot read `{}`: {e}", path.display()))?.path())?;
        }
    }
    Ok(())
}

/// The package of `tree` at `target`, a path that has not been checked yet: it must exist and stay
/// inside the checkout, symbolic links followed. `asked` is how the manifest wrote it.
fn git_package(tree: &GitTree, target: &Path, asked: &str) -> Result<Located, String> {
    let GitTree { url, rev, checkout } = tree;
    let dir = target.canonicalize().map_err(|_| format!("`{asked}` does not exist in `{url}` at `{rev}`"))?;
    if !in_tree(checkout, &dir) {
        return Err(format!("`{asked}` leaves the repository `{url}`"));
    }
    confined(checkout, &dir.join("mizan.toml"))?;
    confined(checkout, &dir.join("src"))?;
    let sub = relative(checkout, &dir);
    let source = if sub == "." { format!("git+{url}") } else { format!("git+{url}#dir={sub}") };
    let id = format!("{source}@{rev}");
    Ok((plain(dir), source, Some(rev.clone()), id, (None, None)))
}

/// Files that make up a package's content: `mizan.toml`, `src/**/*.mz` and the files that
/// those embed, as `/` paths.
pub fn package_files(dir: &Path) -> Vec<String> {
    let src = dir.join("src");
    let mut mz = Vec::new();
    mz_files(&src, &src, &mut mz);
    let mut files: Vec<String> = mz.iter().map(|p| format!("src/{}", p.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>().join("/"))).collect();
    let mut embedded = Vec::new();
    for f in &files {
        let Ok(source) = std::fs::read_to_string(dir.join(f)) else { continue };
        embedded.extend(crate::embed::named(&source).into_iter().filter(|p| crate::embed::read(dir, p).is_ok()));
    }
    files.push("mizan.toml".into());
    files.append(&mut embedded);
    files.sort();
    files.dedup();
    files
}

/// `sha256:<hex>` over each file of [`package_files`] as `path NUL length NUL content`, with
/// CRLF normalized to LF.
pub fn tree_hash(dir: &Path) -> std::io::Result<String> {
    let mut buf = Vec::new();
    for f in package_files(dir) {
        // Sources are the same with either line ending; embedded files are taken as they are.
        let mut data = std::fs::read(dir.join(&f))?;
        if f == "mizan.toml" || f.ends_with(".mz") {
            data = String::from_utf8_lossy(&data).replace("\r\n", "\n").into_bytes();
        }
        buf.extend_from_slice(f.as_bytes());
        buf.push(0);
        buf.extend_from_slice(data.len().to_string().as_bytes());
        buf.push(0);
        buf.extend_from_slice(&data);
    }
    Ok(format!("sha256:{}", sha256::hex(&sha256::digest(&buf))))
}

struct Resolver<'a> {
    sm: &'a mut SourceMap,
    root: PathBuf,
    vendor: Option<PathBuf>,
    pkgs: Vec<Package>,
    stack: Vec<String>,
    diags: Vec<Diagnostic>,
    sh: &'a mut Shared,
    opts: Opts,
    online: bool,
    lock: &'a [LockEntry],
    lock_regs: &'a [RegState],
}

impl Resolver<'_> {
    fn all_match(&self, name: &str, v: (u64, u64, u64)) -> bool {
        self.sh.reqs.get(name).is_none_or(|rs| rs.iter().all(|(r, _)| r.matches(v)))
    }

    fn locked(&self, name: &str, source: &str) -> Option<&LockEntry> {
        self.lock.iter().find(|l| l.name == name && l.source == source)
    }

    fn index(&mut self, url: &str, name: &str, sp: Span) -> Option<Vec<Entry>> {
        let k = (url.to_string(), name.to_string());
        if let Some(ix) = self.sh.indexes.get(&k) {
            return Some(ix.clone());
        }
        match Client::new(url).index(name) {
            Ok(ix) => {
                let v = ix.map(|i| i.versions).unwrap_or_default();
                self.sh.indexes.insert(k, v.clone());
                Some(v)
            }
            Err(e) => {
                self.diags.push(Diagnostic::new("M0150", sp, format!("dependency `{name}`: {e}")));
                None
            }
        }
    }

    /// The version to use: the locked one if it still fits, else the highest non-yanked fit.
    fn choose(&mut self, name: &str, url: &str, sp: Span) -> Option<Entry> {
        let idx = self.index(url, name, sp)?;
        let reqs = self.sh.reqs.get(name).cloned().unwrap_or_default();
        let ok: Vec<&Entry> = idx.iter().filter(|e| reqs.iter().all(|(r, _)| r.matches(e.v()))).collect();
        let locked = if self.opts.update { None } else { self.locked(name, &format!("registry+{url}")).map(|l| l.version.clone()) };
        if let Some(e) = locked.and_then(|lv| ok.iter().find(|e| e.version == lv)) {
            return Some((*e).clone());
        }
        if let Some(e) = ok.iter().filter(|e| !e.yanked).max_by_key(|e| e.v()) {
            return Some((*e).clone());
        }
        let shown = reqs.iter().map(|(r, b)| format!("`{}` (by `{b}`)", r.text)).collect::<Vec<_>>().join(" and ");
        let mut avail: Vec<&Entry> = idx.iter().filter(|e| !e.yanked).collect();
        avail.sort_by_key(|e| e.v());
        let avail = if avail.is_empty() { "none".to_string() } else { avail.iter().map(|e| e.version.as_str()).collect::<Vec<_>>().join(", ") };
        let msg = if reqs.len() > 1 {
            format!("package `{name}` has conflicting requirements: {shown}; no published version satisfies all of them")
        } else {
            format!("no published version of `{name}` matches {shown}")
        };
        let yanked = if ok.is_empty() { "" } else { " (the versions that match are yanked)" };
        self.diags.push(Diagnostic::new("M0151", sp, msg).with_note(format!("versions of `{name}` at {url}: {avail}{yanked}")));
        None
    }

    fn log(&mut self, url: &str, sp: Span) -> Option<(usize, crate::merkle::Hash)> {
        if let Some(r) = self.sh.regs.iter().find(|r| r.url == url) {
            return Some((r.size, crate::ed25519::unhex::<32>(&r.root)?));
        }
        let stored = self.lock_regs.iter().find(|r| r.url == url).and_then(|r| Some((r.size, crate::ed25519::unhex::<32>(&r.root)?)));
        match registry::check_log(&Client::new(url), stored) {
            Ok((size, root)) => {
                self.sh.regs.push(RegState { url: url.to_string(), size, root: sha256::hex(&root) });
                Some((size, root))
            }
            Err((code, m)) => {
                let d = Diagnostic::new(code, sp, m);
                self.diags.push(if code == "M0156" { d.with_note("do not trust this registry until its operator explains the rewrite; the log root in `mizan.lock` is the evidence") } else { d });
                None
            }
        }
    }

    /// A locked registry package already in the local cache: no network needed.
    fn offline(&mut self, name: &str, source: &str, url: &str) -> Option<Located> {
        let l = self.locked(name, source)?.clone();
        if !self.all_match(name, parse_version(&l.version)?) {
            return None;
        }
        let short = l.checksum.as_deref()?.strip_prefix("sha256:")?.get(..16)?.to_string();
        let dir = self.root.join(".mizan-cache").join("registry").join(format!("{name}-{}-{short}", l.version));
        if !dir.join("mizan.toml").is_file() {
            return None;
        }
        if self.sh.regs.iter().all(|r| r.url != url) {
            if let Some(r) = self.lock_regs.iter().find(|r| r.url == url) {
                self.sh.regs.push(r.clone());
            }
        }
        Some((dir, source.to_string(), None, format!("{source}#{name}"), (l.checksum, l.key)))
    }

    fn registry(&mut self, by: &str, name: &str, url: &str, req_text: &str, sp: Span) -> Option<Located> {
        let req = match Req::parse(req_text) {
            Ok(r) => r,
            Err(e) => {
                self.diags.push(Diagnostic::new("M0114", sp, format!("dependency `{name}`: {e}")));
                return None;
            }
        };
        let source = format!("registry+{url}");
        let id = format!("{source}#{name}");
        let list = self.sh.reqs.entry(name.to_string()).or_default();
        if !list.iter().any(|(r, b)| r.text == req.text && b == by) {
            list.push((req, by.to_string()));
        }
        if let Some(prev) = self.pkgs.iter().find(|p| p.name == name) {
            if prev.id != id {
                let msg = format!("package `{name}` is required from two sources: `{}` (by `{}`) and `{source}` (by `{by}`)", prev.shown_source(), prev.required_by);
                self.diags.push(Diagnostic::new("M0118", sp, msg).with_note("a build uses one version of each package; point both requirements at the same source"));
            } else if !self.all_match(name, parse_version(&prev.version).unwrap_or_default()) && self.choose(name, url, sp).is_some() {
                self.sh.restart = true;
            }
            return None;
        }
        if !self.online {
            if let Some(x) = self.offline(name, &source, url) {
                return Some(x);
            }
        }
        let e = self.choose(name, url, sp)?;
        let client = Client::new(url);
        let key = format!("ed25519:{}", e.key);
        if !e.record(name).verify() {
            self.diags.push(
                Diagnostic::new("M0153", sp, format!("the index entry of `{name}` {} at {url} carries a signature that does not verify under its key {key}", e.version))
                    .with_note("the registry or the network altered the entry; it was not installed"),
            );
            return None;
        }
        if let Some(pin) = self.locked(name, &source).and_then(|l| l.key.clone()) {
            if pin != key && !self.opts.accept_new_key {
                self.diags.push(
                    Diagnostic::new("M0154", sp, format!("the owner key of `{name}` changed: `mizan.lock` pins {pin}, but {} is signed by {key}", e.version))
                        .with_note("a new key means a new owner or a stolen account; confirm the change with the publisher, then run `mizan pkg update --accept-new-key`"),
                );
                return None;
            }
        }
        let (size, root) = self.log(url, sp)?;
        if let Err((code, m)) = registry::check_inclusion(&client, name, &e, size, &root) {
            self.diags.push(Diagnostic::new(code, sp, m));
            return None;
        }
        let cache = self.root.join(".mizan-cache").join("registry");
        match registry::install(&cache, &client, name, &e) {
            Ok(dir) => Some((dir, source, None, id, (Some(format!("sha256:{}", e.sha)), Some(key)))),
            Err((code, m)) => {
                self.diags.push(Diagnostic::new(code, sp, m));
                None
            }
        }
    }

    fn read(&mut self, dir: &Path, sp: Span, name: &str) -> Option<(Manifest, u16, String)> {
        let mpath = dir.join("mizan.toml");
        let Ok(text) = std::fs::read_to_string(&mpath) else {
            self.diags.push(Diagnostic::new("M0115", sp, format!("dependency `{name}`: `{}` has no `mizan.toml`", dir.display())));
            return None;
        };
        let f = self.sm.add(&mpath.display().to_string(), &text);
        match parse_manifest(f, &text) {
            Ok(m) => Some((m, f, text)),
            Err(d) => {
                self.diags.push(d);
                None
            }
        }
    }

    fn visit(&mut self, pkg: Package) {
        self.stack.push(pkg.name.clone());
        for dep in pkg.manifest.dependencies.clone() {
            let sp = line_span(pkg.manifest_file, &pkg.manifest_text, dep.line);
            if let Some(pos) = self.stack.iter().position(|n| *n == dep.name) {
                let mut cycle = self.stack[pos..].to_vec();
                cycle.push(dep.name.clone());
                self.diags.push(
                    Diagnostic::new("M0117", sp, format!("dependency cycle: {}", cycle.join(" -> ")))
                        .with_note("packages must form a directed acyclic graph; move the shared code into a package both can depend on"),
                );
                continue;
            }
            let mut tree = None;
            let located = if let Some(v) = &self.vendor {
                let dir = v.join(&dep.name);
                if !dir.join("mizan.toml").is_file() {
                    self.diags.push(Diagnostic::new("M0123", sp, format!("`vendor/` has no copy of `{}`: expected `{}` (run `mizan pkg vendor` again, or delete `vendor/` to use the declared sources)", dep.name, dir.display())));
                    continue;
                }
                (dir, "vendor".to_string(), None, format!("vendor:{}", dep.name), (None, None))
            } else {
                match &dep.source {
                    DepSource::Path(p) if pkg.tree.is_some() => {
                        tree = pkg.tree.clone();
                        match git_package(pkg.tree.as_ref().expect("a git package"), &pkg.dir.join(p), p) {
                            Ok(x) => x,
                            Err(e) => {
                                self.diags.push(
                                    Diagnostic::new("M0115", sp, format!("dependency `{}` of the git package `{}`: {e}", dep.name, pkg.name))
                                        .with_note("a `path` dependency of a git package must name a folder of the same repository"),
                                );
                                continue;
                            }
                        }
                    }
                    DepSource::Path(p) => match pkg.dir.join(p).canonicalize() {
                        Ok(dir) => {
                            let dir = plain(dir);
                            let src = format!("path+{}", relative(&self.root, &dir));
                            let id = dir.display().to_string();
                            (dir, src, None, id, (None, None))
                        }
                        Err(_) => {
                            self.diags.push(Diagnostic::new("M0115", sp, format!("dependency `{}`: `{p}` does not exist (relative to `{}`)", dep.name, pkg.dir.display())));
                            continue;
                        }
                    },
                    DepSource::Git { url, rev, dir: folder } => {
                        let found = checkout(&self.root, url, rev).and_then(|(co, full)| {
                            let co = co.canonicalize().map_err(|e| format!("cannot open `{}`: {e}", co.display()))?;
                            let t = GitTree { url: url.clone(), rev: full, checkout: co };
                            let asked = folder.as_deref().unwrap_or(".");
                            let found = git_package(&t, &t.checkout.join(asked), asked)?;
                            tree = Some(t);
                            Ok(found)
                        });
                        match found {
                            Ok(x) => x,
                            Err(e) => {
                                self.diags.push(Diagnostic::new("M0116", sp, format!("dependency `{}`: {e}", dep.name)));
                                continue;
                            }
                        }
                    }
                    DepSource::Registry { url, req } => match self.registry(&pkg.name, &dep.name, url, req, sp) {
                        Some(x) => x,
                        None => continue,
                    },
                }
            };
            let (dir, source, rev, id, (checksum, key)) = located;
            if let Some(prev) = self.pkgs.iter().find(|p| p.name == dep.name) {
                if prev.id != id {
                    let now = match &rev {
                        Some(r) => format!("{source}@{r}"),
                        None => source.clone(),
                    };
                    self.diags.push(
                        Diagnostic::new("M0118", sp, format!("package `{}` is required from two sources: `{}` (by `{}`) and `{now}` (by `{}`)", dep.name, prev.shown_source(), prev.required_by, pkg.name))
                            .with_note("a build uses one version of each package; point both requirements at the same source"),
                    );
                }
                continue;
            }
            let Some((manifest, file, text)) = self.read(&dir, sp, &dep.name) else { continue };
            if manifest.name != dep.name {
                self.diags.push(Diagnostic::new("M0115", sp, format!("dependency `{}` points at `{}`, which is the package `{}`", dep.name, dir.display(), manifest.name)));
                continue;
            }
            let hash = match tree_hash(&dir) {
                Ok(h) => h,
                Err(e) => {
                    self.diags.push(Diagnostic::new("M0115", sp, format!("dependency `{}`: cannot read `{}`: {e}", dep.name, dir.display())));
                    continue;
                }
            };
            let deps = manifest.dependencies.iter().map(|d| d.name.clone()).collect();
            let child = Package {
                name: dep.name.clone(),
                version: manifest.version.clone(),
                dir,
                source,
                rev,
                manifest,
                deps,
                manifest_file: file,
                manifest_text: text,
                hash,
                required_by: pkg.name.clone(),
                checksum,
                key,
                id,
                tree,
            };
            self.visit(child);
        }
        self.stack.pop();
        self.pkgs.push(pkg);
    }
}

/// Resolve the dependency graph of the project in `dir`.
pub fn resolve(sm: &mut SourceMap, dir: &Path, mode: Mode) -> Result<Graph, Vec<Diagnostic>> {
    resolve_opts(sm, dir, mode, Opts::default())
}

/// [`resolve`] with options. In [`Mode::Declared`] registries are always asked (and the log
/// checked); in [`Mode::Auto`] a locked registry package already in the cache is used offline.
pub fn resolve_opts(sm: &mut SourceMap, dir: &Path, mode: Mode, opts: Opts) -> Result<Graph, Vec<Diagnostic>> {
    let mpath = dir.join("mizan.toml");
    let Ok(text) = std::fs::read_to_string(&mpath) else {
        let f = sm.add(&mpath.display().to_string(), "");
        return Err(vec![Diagnostic::new("M0114", file_span(f), format!("`{}` is not a project: `mizan.toml` is missing", dir.display()))]);
    };
    let file = sm.add(&mpath.display().to_string(), &text);
    let manifest = parse_manifest(file, &text).map_err(|d| vec![d])?;
    let root = plain(dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()));
    let vendor = Some(root.join("vendor")).filter(|v| mode == Mode::Auto && v.is_dir());
    let deps = manifest.dependencies.iter().map(|d| d.name.clone()).collect();
    let pkg = Package {
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        dir: root.clone(),
        source: "root".into(),
        rev: None,
        manifest,
        deps,
        manifest_file: file,
        manifest_text: text,
        hash: String::new(),
        required_by: String::new(),
        checksum: None,
        key: None,
        id: root.display().to_string(),
        tree: None,
    };
    let (lock, lock_regs) = std::fs::read_to_string(root.join("mizan.lock")).ok().and_then(|t| parse_lock_full(&t).ok()).unwrap_or_default();
    let mut sh = Shared::default();
    let mut pass = 0;
    loop {
        sh.restart = false;
        let mut r = Resolver { sm: &mut *sm, root: root.clone(), vendor: vendor.clone(), pkgs: Vec::new(), stack: Vec::new(), diags: Vec::new(), sh: &mut sh, opts, online: mode == Mode::Declared, lock: &lock, lock_regs: &lock_regs };
        r.visit(pkg.clone());
        let (pkgs, diags) = (r.pkgs, r.diags);
        pass += 1;
        if !diags.is_empty() {
            return Err(diags);
        }
        if sh.restart && pass < 8 {
            continue;
        }
        let used: HashSet<String> = pkgs.iter().filter_map(|p| p.source.strip_prefix("registry+").map(str::to_string)).collect();
        let mut registries: Vec<RegState> = sh.regs.iter().filter(|r| used.contains(&r.url)).cloned().collect();
        registries.sort_by(|a, b| a.url.cmp(&b.url));
        return Ok(Graph { packages: pkgs, registries });
    }
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn quote_list(xs: &[String]) -> String {
    format!("[{}]", xs.iter().map(|x| quote(x)).collect::<Vec<_>>().join(", "))
}

/// The lockfile for `g`: deterministic, one `[[package]]` per dependency, sorted by name.
pub fn render_lock(g: &Graph) -> String {
    let mut out = String::from("# mizan.lock: written by `mizan pkg lock`. Do not edit by hand.\nversion = 1\n");
    let mut pkgs: Vec<&Package> = g.packages[..g.packages.len() - 1].iter().collect();
    pkgs.sort_by(|a, b| a.name.cmp(&b.name));
    for p in pkgs {
        let mut deps = p.deps.clone();
        deps.sort();
        out += &format!("\n[[package]]\nname = {}\nversion = {}\nsource = {}\n", quote(&p.name), quote(&p.version), quote(&p.source));
        if let Some(r) = &p.rev {
            out += &format!("rev = {}\n", quote(r));
        }
        if let Some(c) = &p.checksum {
            out += &format!("checksum = {}\n", quote(c));
        }
        if let Some(k) = &p.key {
            out += &format!("key = {}\n", quote(k));
        }
        out += &format!("hash = {}\ndependencies = {}\n", quote(&p.hash), quote_list(&deps));
    }
    for r in &g.registries {
        out += &format!("\n[[registry]]\nurl = {}\nlog_size = {}\nlog_root = {}\n", quote(&r.url), quote(&r.size.to_string()), quote(&r.root));
    }
    out
}

/// One `[[package]]` of `mizan.lock`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockEntry {
    pub name: String,
    pub version: String,
    pub source: String,
    pub rev: Option<String>,
    pub hash: String,
    pub dependencies: Vec<String>,
    pub checksum: Option<String>,
    pub key: Option<String>,
    /// Zero-based line of `[[package]]`.
    pub line: usize,
}

/// Parse `mizan.lock`; errors carry the zero-based line.
pub fn parse_lock(text: &str) -> Result<Vec<LockEntry>, (usize, String)> {
    parse_lock_full(text).map(|(e, _)| e)
}

/// Parse `mizan.lock` with its `[[registry]]` tables.
pub fn parse_lock_full(text: &str) -> Result<(Vec<LockEntry>, Vec<RegState>), (usize, String)> {
    let mut out: Vec<LockEntry> = Vec::new();
    let mut regs: Vec<RegState> = Vec::new();
    let mut in_reg = false;
    let mut version_seen = false;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[package]]" {
            out.push(LockEntry { line: i, ..LockEntry::default() });
            in_reg = false;
            continue;
        }
        if line == "[[registry]]" {
            regs.push(RegState::default());
            in_reg = true;
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { return Err((i, "expected `key = value`".into())) };
        let k = k.trim();
        if out.is_empty() && regs.is_empty() && k == "version" {
            if !rest_is_empty(v.trim().strip_prefix('1').unwrap_or("x")) {
                return Err((i, "unsupported lockfile version (expected 1)".into()));
            }
            version_seen = true;
            continue;
        }
        let Some((val, _)) = parse_val(v, false).filter(|(_, r)| rest_is_empty(r)) else { return Err((i, format!("bad value for `{k}`"))) };
        if in_reg {
            let r = regs.last_mut().expect("in a registry table");
            match (k, val) {
                ("url", Val::Str(s)) => r.url = s,
                ("log_size", Val::Str(s)) => r.size = s.parse().map_err(|_| (i, "`log_size` must be a number".to_string()))?,
                ("log_root", Val::Str(s)) => r.root = s,
                _ => return Err((i, format!("unexpected key `{k}` in `[[registry]]`"))),
            }
            continue;
        }
        let Some(e) = out.last_mut() else {
            return Err((i, format!("unexpected key `{k}` before the first `[[package]]`")));
        };
        match (k, val) {
            ("name", Val::Str(s)) => e.name = s,
            ("version", Val::Str(s)) => e.version = s,
            ("source", Val::Str(s)) => e.source = s,
            ("rev", Val::Str(s)) => e.rev = Some(s),
            ("hash", Val::Str(s)) => e.hash = s,
            ("checksum", Val::Str(s)) => e.checksum = Some(s),
            ("key", Val::Str(s)) => e.key = Some(s),
            ("dependencies", Val::Arr(a)) => e.dependencies = a,
            _ => return Err((i, format!("unexpected key `{k}` in `[[package]]`"))),
        }
    }
    if !version_seen && text.lines().any(|l| !l.trim().is_empty() && !l.trim().starts_with('#')) {
        return Err((0, "missing `version = 1`".into()));
    }
    if let Some(e) = out.iter().find(|e| e.name.is_empty() || e.hash.is_empty() || e.source.is_empty()) {
        return Err((e.line, "`[[package]]` needs `name`, `source` and `hash`".into()));
    }
    if regs.iter().any(|r| r.url.is_empty() || r.root.len() != 64) {
        return Err((0, "`[[registry]]` needs `url`, `log_size` and a 64-digit `log_root`".into()));
    }
    Ok((out, regs))
}

/// Compare `g` with `<dir>/mizan.lock`.
pub fn verify_lock(sm: &mut SourceMap, dir: &Path, g: &Graph) -> Vec<Diagnostic> {
    let path = dir.join("mizan.lock");
    let root = g.root();
    let Ok(text) = std::fs::read_to_string(&path) else {
        let line = root.manifest.dependencies.first().map(|d| d.line).unwrap_or(0);
        return vec![Diagnostic::new("M0119", line_span(root.manifest_file, &root.manifest_text, line), "`mizan.lock` is missing: run `mizan pkg lock` to record the dependencies and their content hashes")];
    };
    let f = sm.add(&path.display().to_string(), &text);
    let entries = match parse_lock(&text) {
        Ok(e) => e,
        Err((line, msg)) => return vec![Diagnostic::new("M0119", line_span(f, &text, line), format!("`mizan.lock` is malformed: {msg} (regenerate it with `mizan pkg lock`)"))],
    };
    let mut diags = Vec::new();
    let stale = |sp: Span, msg: String| Diagnostic::new("M0119", sp, msg).with_note("run `mizan pkg lock` to update the lockfile, and review the change");
    for p in &g.packages[..g.packages.len() - 1] {
        let Some(e) = entries.iter().find(|e| e.name == p.name) else {
            diags.push(stale(file_span(f), format!("package `{}` is not in `mizan.lock`", p.name)));
            continue;
        };
        let sp = line_span(f, &text, e.line);
        let mut deps = p.deps.clone();
        deps.sort();
        let mut locked_deps = e.dependencies.clone();
        locked_deps.sort();
        if p.source != "vendor" && (e.source != p.source || e.rev != p.rev) {
            let locked = match &e.rev {
                Some(r) => format!("{}@{r}", e.source),
                None => e.source.clone(),
            };
            diags.push(stale(sp, format!("`mizan.lock` records `{}` from `{locked}`, but the manifests now resolve it to `{}`", p.name, p.shown_source())));
        } else if e.version != p.version || locked_deps != deps {
            diags.push(stale(sp, format!("`mizan.lock` records `{}` {} with dependencies {:?}, but it is now {} with {:?}", p.name, e.version, locked_deps, p.version, deps)));
        } else if e.hash != p.hash {
            diags.push(
                Diagnostic::new("M0120", sp, format!("the content of package `{}` does not match `mizan.lock`: the lock has {}, the sources in `{}` hash to {}", p.name, e.hash, p.dir.display(), p.hash))
                    .with_note("the dependency changed after it was locked; if the change is intended, run `mizan pkg lock` and review it"),
            );
        }
    }
    for e in entries.iter().filter(|e| g.packages[..g.packages.len() - 1].iter().all(|p| p.name != e.name)) {
        diags.push(stale(line_span(f, &text, e.line), format!("`mizan.lock` lists `{}`, which is no longer a dependency", e.name)));
    }
    diags
}

/// Copy every dependency's package files into `<dir>/vendor/<name>/`, replacing `vendor/`.
pub fn vendor(dir: &Path, g: &Graph) -> std::io::Result<usize> {
    let v = dir.join("vendor");
    if v.exists() {
        std::fs::remove_dir_all(&v)?;
    }
    let deps = &g.packages[..g.packages.len() - 1];
    for p in deps {
        for f in package_files(&p.dir) {
            let to = v.join(&p.name).join(&f);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(p.dir.join(&f), to)?;
        }
    }
    Ok(deps.len())
}

/// The dependency tree of `g`, one package per line.
pub fn render_tree(g: &Graph) -> String {
    fn go(g: &Graph, name: &str, prefix: &str, out: &mut String, seen: &mut HashSet<String>) {
        let Some(p) = g.get(name) else { return };
        for (i, d) in p.deps.iter().enumerate() {
            let last = i + 1 == p.deps.len();
            let Some(c) = g.get(d) else { continue };
            let again = !seen.insert(d.clone());
            out.push_str(&format!("{prefix}{}{} {} ({}){}\n", if last { "└── " } else { "├── " }, c.name, c.version, c.shown_source(), if again { " (*)" } else { "" }));
            if !again {
                go(g, d, &format!("{prefix}{}", if last { "    " } else { "│   " }), out, seen);
            }
        }
    }
    let r = g.root();
    let mut out = format!("{} {}\n", r.name, r.version);
    go(g, &r.name, "", &mut out, &mut HashSet::new());
    out
}

/// `text` with the entry `name = <entry>` added to `[dependencies]`.
pub fn add_dependency(text: &str, name: &str, entry: &str) -> String {
    let line = format!("{name} = {entry}");
    let lines: Vec<&str> = text.lines().collect();
    let Some(h) = lines.iter().position(|l| l.trim() == "[dependencies]") else {
        let sep = if text.ends_with('\n') || text.is_empty() { "" } else { "\n" };
        return format!("{text}{sep}\n[dependencies]\n{line}\n");
    };
    let end = lines[h + 1..].iter().position(|l| l.trim_start().starts_with('[')).map(|e| h + 1 + e).unwrap_or(lines.len());
    let mut at = end;
    while at > h + 1 && lines[at - 1].trim().is_empty() {
        at -= 1;
    }
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    out.insert(at, line);
    out.join("\n") + "\n"
}

/// An inline table for `[dependencies]`.
pub fn dependency_entry(source: &DepSource, allow: &[String]) -> String {
    let mut parts = match source {
        DepSource::Path(p) => vec![format!("path = {}", quote(p))],
        DepSource::Git { url, rev, dir } => {
            let mut v = vec![format!("git = {}", quote(url)), format!("rev = {}", quote(rev))];
            v.extend(dir.iter().map(|d| format!("dir = {}", quote(d))));
            v
        }
        DepSource::Registry { url, req } => vec![format!("registry = {}", quote(url)), format!("version = {}", quote(req))],
    };
    if !allow.is_empty() {
        parts.push(format!("allow = {}", quote_list(allow)));
    }
    format!("{{ {} }}", parts.join(", "))
}

/// Capability kind of a type name, if it is one.
fn cap_kind(n: &str) -> Option<&'static str> {
    match n {
        "Fs" | "FsRead" => Some("Fs"),
        _ => crate::project::CAPABILITY_KINDS.iter().find(|k| **k == n).copied(),
    }
}

fn kinds_of<'m>(t: &'m TypeExpr, defs: &HashMap<&'m str, Vec<&'m TypeExpr>>, seen: &mut HashSet<&'m str>, out: &mut BTreeSet<&'static str>) {
    match &t.kind {
        TypeKind::Named(n, args) => {
            if let Some(k) = cap_kind(n) {
                out.insert(k);
            } else if let Some(fields) = defs.get(n.as_str()) {
                if seen.insert(n) {
                    for f in fields {
                        kinds_of(f, defs, seen, out);
                    }
                }
            }
            args.iter().for_each(|a| kinds_of(a, defs, seen, out));
        }
        TypeKind::Tuple(ts) => ts.iter().for_each(|x| kinds_of(x, defs, seen, out)),
        TypeKind::Fn(ps, r) => {
            ps.iter().for_each(|x| kinds_of(x, defs, seen, out));
            kinds_of(r, defs, seen, out);
        }
        // A `dyn` value cannot hold a capability (M0724).
        // Its type arguments are what the methods take and give.
        TypeKind::Dyn(tr) => tr.types().for_each(|x| kinds_of(x, defs, seen, out)),
        TypeKind::Macro(_) => {}
    }
}

/// Capability manifests: every capability kind a dependency's public functions accept (directly
/// or inside a record, enum or alias) must be in its `[capabilities] uses` (M0121), and each
/// kind a dependency uses must be in the depending package's `allow` for it (M0122).
pub fn check_capabilities(g: &Graph, mods: &[Module], owner: &[usize]) -> Vec<Diagnostic> {
    let root = g.packages.len() - 1;
    let mut defs: HashMap<&str, Vec<&TypeExpr>> = HashMap::new();
    for m in mods {
        for it in &m.items {
            let Some(n) = item_name(it) else { continue };
            let tys: Vec<&TypeExpr> = match &it.kind {
                ItemKind::Record(r) => r.fields.iter().map(|f| &f.ty).collect(),
                ItemKind::Enum(e) => e.variants.iter().flat_map(|v| &v.fields).map(|f| &f.ty).collect(),
                ItemKind::Alias(a) => match &a.kind {
                    AliasKind::Plain(t) | AliasKind::Distinct(t) => vec![t],
                    AliasKind::Refined { base, .. } => vec![base],
                },
                _ => continue,
            };
            defs.insert(n, tys);
        }
    }
    let mut diags = Vec::new();
    let mut reported = HashSet::new();
    for (m, &o) in mods.iter().zip(owner) {
        if o == root {
            continue;
        }
        let p = &g.packages[o];
        let mut fns: Vec<(String, &FnDecl)> = Vec::new();
        for it in &m.items {
            match &it.kind {
                ItemKind::Fn(f) if it.is_pub => fns.push((f.name.clone(), f)),
                ItemKind::Impl(im) => {
                    let t = match &im.target.kind {
                        TypeKind::Named(n, _) => n.clone(),
                        _ => "_".into(),
                    };
                    fns.extend(im.methods.iter().filter(|f| f.is_pub).map(|f| (format!("{t}.{}", f.name), f)));
                }
                ItemKind::Actor(a) if it.is_pub => fns.extend(a.handlers.iter().map(|f| (format!("{}.{}", a.name, f.name), f))),
                _ => {}
            }
        }
        for (fname, f) in fns {
            for prm in &f.params {
                let Some(t) = &prm.ty else { continue };
                let mut ks = BTreeSet::new();
                kinds_of(t, &defs, &mut HashSet::new(), &mut ks);
                for k in ks.into_iter().filter(|k| !p.manifest.uses.iter().any(|u| u == k)) {
                    if reported.insert((fname.clone(), k)) {
                        diags.push(
                            Diagnostic::new("M0121", t.span, format!("public function `{fname}` of package `{}` accepts the capability `{k}`, which the package does not declare", p.name))
                                .with_note(format!("declare it in `{}`: `[capabilities]` with `uses = [\"{k}\"]`, so depending projects can approve it", p.dir.join("mizan.toml").display())),
                        );
                    }
                }
            }
        }
    }
    for p in &g.packages {
        for d in &p.manifest.dependencies {
            let Some(dp) = g.get(&d.name) else { continue };
            for k in dp.manifest.uses.iter().filter(|k| !d.allow.contains(k)) {
                diags.push(
                    Diagnostic::new("M0122", line_span(p.manifest_file, &p.manifest_text, d.line), format!("package `{}` uses the capability `{k}`, which `{}` does not allow for it", d.name, p.name))
                        .with_note(format!("if `{}` should receive `{k}`, approve it: `{} = {{ ..., allow = [\"{k}\"] }}`", d.name, d.name)),
                );
            }
        }
    }
    diags
}
