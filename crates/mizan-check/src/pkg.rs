//! Packages: dependency resolution, the `mizan.lock` lockfile, vendoring and capability
//! manifests.
//!
//! A dependency is a package directory (`mizan.toml` plus `src/`) named by `path` (relative to
//! the depending package) or by `git` and a commit id `rev`. Git dependencies are checked out
//! with the system `git` into `.mizan-cache/git/` of the root project. Each package name maps to
//! exactly one source in a build. `mizan.lock` records every dependency with its source, resolved
//! commit and the SHA-256 of its normalized source tree (`mizan.toml` and `src/**/*.mz`, line
//! endings normalized to LF); `run`, `check`, `test` and `prove` refuse to build when a
//! dependency no longer matches it. With a `vendor/` directory in the root, every dependency is
//! taken from `vendor/<name>/` instead of its declared source, still checked against the lock.
use crate::project::{item_name, line_span, mz_files, parse_manifest, parse_val, rest_is_empty, DepSource, Manifest, Val};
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
    /// `root`, `path+<dir relative to the root>`, `git+<url>` or `vendor`.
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
    /// What makes two requirements the same package: canonical directory or git url and commit.
    id: String,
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
}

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

/// `target` relative to `base`, with `/` separators.
pub fn relative(base: &Path, target: &Path) -> String {
    let b: Vec<Component> = base.components().collect();
    let t: Vec<Component> = target.components().collect();
    let common = b.iter().zip(&t).take_while(|(x, y)| x == y).count();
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
/// commit id.
fn checkout(root: &Path, name: &str, url: &str, rev: &str) -> Result<(PathBuf, String), String> {
    let id = &sha256::hex(&sha256::digest(url.as_bytes()))[..16];
    let dir = root.join(".mizan-cache").join("git").join(format!("{name}-{id}-{rev}"));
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

/// Files that make up a package's content: `mizan.toml` and `src/**/*.mz`, as `/` paths.
pub fn package_files(dir: &Path) -> Vec<String> {
    let src = dir.join("src");
    let mut mz = Vec::new();
    mz_files(&src, &src, &mut mz);
    let mut files: Vec<String> = mz.iter().map(|p| format!("src/{}", p.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>().join("/"))).collect();
    files.push("mizan.toml".into());
    files.sort();
    files
}

/// `sha256:<hex>` over each file of [`package_files`] as `path NUL length NUL content`, with
/// CRLF normalized to LF.
pub fn tree_hash(dir: &Path) -> std::io::Result<String> {
    let mut buf = Vec::new();
    for f in package_files(dir) {
        let data = String::from_utf8_lossy(&std::fs::read(dir.join(&f))?).replace("\r\n", "\n");
        buf.extend_from_slice(f.as_bytes());
        buf.push(0);
        buf.extend_from_slice(data.len().to_string().as_bytes());
        buf.push(0);
        buf.extend_from_slice(data.as_bytes());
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
}

impl Resolver<'_> {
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
            let located = if let Some(v) = &self.vendor {
                let dir = v.join(&dep.name);
                if !dir.join("mizan.toml").is_file() {
                    self.diags.push(Diagnostic::new("M0123", sp, format!("`vendor/` has no copy of `{}`: expected `{}` (run `mizan pkg vendor` again, or delete `vendor/` to use the declared sources)", dep.name, dir.display())));
                    continue;
                }
                (dir, "vendor".to_string(), None, format!("vendor:{}", dep.name))
            } else {
                match &dep.source {
                    DepSource::Path(p) => match pkg.dir.join(p).canonicalize() {
                        Ok(dir) => {
                            let src = format!("path+{}", relative(&self.root, &dir));
                            let id = dir.display().to_string();
                            (dir, src, None, id)
                        }
                        Err(_) => {
                            self.diags.push(Diagnostic::new("M0115", sp, format!("dependency `{}`: `{p}` does not exist (relative to `{}`)", dep.name, pkg.dir.display())));
                            continue;
                        }
                    },
                    DepSource::Git { url, rev } => match checkout(&self.root, &dep.name, url, rev) {
                        Ok((dir, full)) => {
                            let id = format!("git+{url}@{full}");
                            (dir, format!("git+{url}"), Some(full), id)
                        }
                        Err(e) => {
                            self.diags.push(Diagnostic::new("M0116", sp, format!("dependency `{}`: {e}", dep.name)));
                            continue;
                        }
                    },
                }
            };
            let (dir, source, rev, id) = located;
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
                id,
            };
            self.visit(child);
        }
        self.stack.pop();
        self.pkgs.push(pkg);
    }
}

/// Resolve the dependency graph of the project in `dir`.
pub fn resolve(sm: &mut SourceMap, dir: &Path, mode: Mode) -> Result<Graph, Vec<Diagnostic>> {
    let mpath = dir.join("mizan.toml");
    let Ok(text) = std::fs::read_to_string(&mpath) else {
        let f = sm.add(&mpath.display().to_string(), "");
        return Err(vec![Diagnostic::new("M0114", file_span(f), format!("`{}` is not a project: `mizan.toml` is missing", dir.display()))]);
    };
    let file = sm.add(&mpath.display().to_string(), &text);
    let manifest = parse_manifest(file, &text).map_err(|d| vec![d])?;
    let root = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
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
        id: root.display().to_string(),
    };
    let mut r = Resolver { sm, root, vendor, pkgs: Vec::new(), stack: Vec::new(), diags: Vec::new() };
    r.visit(pkg);
    if r.diags.is_empty() {
        Ok(Graph { packages: r.pkgs })
    } else {
        Err(r.diags)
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
        out += &format!("hash = {}\ndependencies = {}\n", quote(&p.hash), quote_list(&deps));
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
    /// Zero-based line of `[[package]]`.
    pub line: usize,
}

/// Parse `mizan.lock`; errors carry the zero-based line.
pub fn parse_lock(text: &str) -> Result<Vec<LockEntry>, (usize, String)> {
    let mut out: Vec<LockEntry> = Vec::new();
    let mut version_seen = false;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[package]]" {
            out.push(LockEntry { line: i, ..LockEntry::default() });
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { return Err((i, "expected `key = value`".into())) };
        let k = k.trim();
        if out.is_empty() && k == "version" {
            if !rest_is_empty(v.trim().strip_prefix('1').unwrap_or("x")) {
                return Err((i, "unsupported lockfile version (expected 1)".into()));
            }
            version_seen = true;
            continue;
        }
        let Some((val, _)) = parse_val(v, false).filter(|(_, r)| rest_is_empty(r)) else { return Err((i, format!("bad value for `{k}`"))) };
        let Some(e) = out.last_mut() else {
            return Err((i, format!("unexpected key `{k}` before the first `[[package]]`")));
        };
        match (k, val) {
            ("name", Val::Str(s)) => e.name = s,
            ("version", Val::Str(s)) => e.version = s,
            ("source", Val::Str(s)) => e.source = s,
            ("rev", Val::Str(s)) => e.rev = Some(s),
            ("hash", Val::Str(s)) => e.hash = s,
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
    Ok(out)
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
        DepSource::Git { url, rev } => vec![format!("git = {}", quote(url)), format!("rev = {}", quote(rev))],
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
