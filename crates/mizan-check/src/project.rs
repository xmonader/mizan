//! Multi-file projects and packages: `mizan.toml`, module loading from `src/`, dependencies,
//! import validation, cycle detection and cross-module visibility.
//!
//! A project is a directory with a `mizan.toml` manifest and a `src/` directory. Module `a.b.c`
//! lives in `src/a/b/c.mz` and must start with `module a.b.c`; the entry point is `src/main.mz`
//! (a library has none)
//! (`module main`). Every `.mz` file under `src/` is loaded and checked, dependencies before
//! dependents. Imports name `pub` items explicitly (no globs).
//!
//! Dependencies (see [`crate::pkg`]) are packages with the same layout. Inside a package its
//! modules are imported as before; from a depending package, module `m` of dependency `foo` is
//! `foo.m`, so `import foo.m.{X}`. Every module of every package is loaded and checked together.
//!
//! Within one package top-level names are unique (as variant names are in a single file). Names
//! defined in more than one package are kept apart by renaming the dependency's item to
//! `pkg::Name` before checking (see [`crate::rename`]); the root package keeps its names.
//! Visibility is enforced on top of that: a module may use only its own items, the prelude, and
//! items it imports; using another module's item without importing it is M0113, importing or
//! calling a private item is M0110.
use crate::pkg::{self, Graph, Mode, Package};
use crate::{check, CheckOutput, Res, Ty, PRELUDE};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Capability kinds a package may declare in `[capabilities] uses` and a depending package may
/// approve in `allow`. `FsRead` counts as `Fs`; kinds without a type yet are accepted so
/// manifests can state intent ahead of the standard library.
pub const CAPABILITY_KINDS: &[&str] = &["System", "Out", "In", "Fs", "Args", "Net", "Clock", "Rng", "SecureRandom", "Signals", "Spawn", "Foreign"];

/// Where a dependency comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepSource {
    /// A directory, relative to the depending package.
    Path(String),
    /// A git repository (absolute path or URL) at a commit id; `dir` is the package's folder
    /// inside the repository when it is not the root.
    Git { url: String, rev: String, dir: Option<String> },
    /// A package registry (`http://` URL) and a version requirement such as `^1.2`.
    Registry { url: String, req: String },
}

/// One entry of `[dependencies]`.
#[derive(Debug, Clone)]
pub struct Dependency {
    pub name: String,
    pub source: DepSource,
    /// Capability kinds this package approves for the dependency.
    pub allow: Vec<String>,
    /// Zero-based line of the entry in `mizan.toml`.
    pub line: usize,
}

/// `mizan.toml`: `[package]`, `[dependencies]` and `[capabilities]`.
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
    pub dependencies: Vec<Dependency>,
    /// `[capabilities] uses`: capability kinds the package's public API accepts.
    pub uses: Vec<String>,
    /// `trusted = true` in `[package]`: the package may contain `@trusted` modules (FFI).
    /// A trusted package implicitly uses `Foreign`, so dependents must approve it.
    pub trusted: bool,
}

/// A loaded project: the prelude (index 0) followed by user modules, dependencies first.
pub struct Project {
    pub manifest: Manifest,
    pub modules: Vec<Module>,
    /// Dotted module path of each entry of `modules` (`prelude` for index 0). Modules of a
    /// dependency `foo` are `foo.<module>`.
    pub names: Vec<String>,
    /// Package of each entry of `modules` (empty for the prelude).
    pub packages: Vec<String>,
}

pub(crate) fn line_span(file: u16, text: &str, line: usize) -> Span {
    let start: usize = text.lines().take(line).map(|l| l.len() + 1).sum();
    let len = text.lines().nth(line).map(|l| l.len()).unwrap_or(0);
    Span { file, start: start as u32, end: (start + len) as u32, line: line as u32 + 1, col: 1 }
}

pub(crate) fn parse_str(v: &str) -> Option<(String, &str)> {
    let rest = v.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &rest[i + 1..])),
            '\\' => match chars.next()?.1 {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                _ => return None,
            },
            c => out.push(c),
        }
    }
    None
}

pub(crate) fn rest_is_empty(r: &str) -> bool {
    let r = r.trim();
    r.is_empty() || r.starts_with('#')
}

/// A TOML value of the subset manifests and lockfiles use.
#[derive(Debug)]
pub(crate) enum Val {
    Str(String),
    Arr(Vec<String>),
    Table(Vec<(String, Val)>),
}

/// Parse a string, an array of strings, or an inline table of those (one line).
pub(crate) fn parse_val(s: &str, tables: bool) -> Option<(Val, &str)> {
    let s = s.trim_start();
    if s.starts_with('"') {
        let (v, r) = parse_str(s)?;
        return Some((Val::Str(v), r));
    }
    if let Some(mut r) = s.strip_prefix('[') {
        let mut out = Vec::new();
        loop {
            r = r.trim_start();
            if let Some(after) = r.strip_prefix(']') {
                return Some((Val::Arr(out), after));
            }
            let (v, after) = parse_str(r)?;
            out.push(v);
            r = after.trim_start();
            if let Some(a) = r.strip_prefix(',') {
                r = a;
            } else if !r.starts_with(']') {
                return None;
            }
        }
    }
    let mut r = s.strip_prefix('{').filter(|_| tables)?;
    let mut out = Vec::new();
    loop {
        r = r.trim_start();
        if let Some(after) = r.strip_prefix('}') {
            return Some((Val::Table(out), after));
        }
        let end = r.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(r.len());
        if end == 0 {
            return None;
        }
        let key = r[..end].to_string();
        r = r[end..].trim_start().strip_prefix('=')?;
        let (v, after) = parse_val(r, false)?;
        out.push((key, v));
        r = after.trim_start();
        if let Some(a) = r.strip_prefix(',') {
            r = a;
        } else if !r.starts_with('}') {
            return None;
        }
    }
}

/// Is `s` usable as the first segment of a module path (a dependency name)?
pub(crate) fn is_ident(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !mizan_syntax::lexer::KEYWORDS.iter().any(|(k, _)| *k == s)
}

fn check_kinds(kinds: &[String]) -> Result<(), String> {
    match kinds.iter().find(|k| !CAPABILITY_KINDS.contains(&k.as_str())) {
        Some(k) => Err(format!("`{k}` is not a capability kind (expected one of {})", CAPABILITY_KINDS.join(", "))),
        None => Ok(()),
    }
}

/// Parse the subset of TOML a manifest uses: a `[package]` table with string keys `name`,
/// `version`, `license` and the string array `authors`; an optional `[dependencies]` table of
/// inline tables (`path`, or `git` with `rev`; optional `allow`); an optional `[capabilities]`
/// table with `uses`. Anything else is an error, so a typo never goes unnoticed.
pub fn parse_manifest(file: u16, text: &str) -> Result<Manifest, Diagnostic> {
    let mut m = Manifest::default();
    let mut section: Option<String> = None;
    let mut seen: HashSet<String> = HashSet::new();
    let (mut has_name, mut has_version) = (false, false);
    let err = |i: usize, msg: String| Diagnostic::new("M0114", line_span(file, text, i), msg);
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(s) = line.strip_prefix('[') {
            let Some((name, r)) = s.split_once(']') else { return Err(err(i, "unterminated table header".into())) };
            if !rest_is_empty(r) {
                return Err(err(i, "unexpected text after table header".into()));
            }
            let name = name.trim();
            if !matches!(name, "package" | "dependencies" | "capabilities") {
                return Err(err(i, format!("table `[{name}]` is not supported (expected `[package]`, `[dependencies]` or `[capabilities]`)")));
            }
            if !seen.insert(name.to_string()) {
                return Err(err(i, format!("table `[{name}]` appears twice")));
            }
            section = Some(name.to_string());
            continue;
        }
        let Some(sec) = section.as_deref() else { return Err(err(i, "keys must be inside the `[package]` table".into())) };
        let Some((k, v)) = line.split_once('=') else { return Err(err(i, "expected `key = value`".into())) };
        let k = k.trim();
        if sec == "package" && k == "trusted" {
            match v.split('#').next().unwrap_or("").trim() {
                "true" => m.trusted = true,
                "false" => m.trusted = false,
                _ => return Err(err(i, "`trusted` must be `true` or `false`".into())),
            }
            continue;
        }
        let Some(val) = parse_val(v, sec == "dependencies").filter(|(_, r)| rest_is_empty(r)).map(|(v, _)| v) else {
            let what = match sec {
                "dependencies" => "an inline table such as `{ path = \"../lib\" }`",
                _ if k == "authors" || k == "uses" => "an array of strings on one line",
                _ => "a string",
            };
            return Err(err(i, format!("`{k}` must be {what}")));
        };
        match (sec, k, val) {
            ("package", "name" | "version" | "license", Val::Str(s)) => match k {
                "name" => {
                    let ok = s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
                    if !ok {
                        return Err(err(i, format!("package name `{s}` must be lowercase letters, digits, `-` or `_`, starting with a letter")));
                    }
                    m.name = s;
                    has_name = true;
                }
                "version" => {
                    if parse_version(&s).is_none() {
                        return Err(err(i, format!("version `{s}` must be `MAJOR.MINOR.PATCH`")));
                    }
                    m.version = s;
                    has_version = true;
                }
                _ => m.license = Some(s),
            },
            ("package", "authors", Val::Arr(a)) => m.authors = a,
            ("package", "name" | "version" | "license", _) => return Err(err(i, format!("`{k}` must be a string"))),
            ("package", "authors", _) => return Err(err(i, "`authors` must be an array of strings".into())),
            ("package", _, _) => return Err(err(i, format!("unknown key `{k}` in `[package]` (expected name, version, authors, license, trusted)"))),
            ("capabilities", "uses", Val::Arr(a)) => {
                check_kinds(&a).map_err(|e| err(i, e))?;
                m.uses = a;
            }
            ("capabilities", "uses", _) => return Err(err(i, "`uses` must be an array of strings".into())),
            ("capabilities", _, _) => return Err(err(i, format!("unknown key `{k}` in `[capabilities]` (expected uses)"))),
            (_, _, val) => {
                if !is_ident(k) {
                    return Err(err(i, format!("dependency name `{k}` must be a lowercase identifier (letters, digits, `_`), since it is the first segment of its module paths")));
                }
                if m.dependencies.iter().any(|d| d.name == k) {
                    return Err(err(i, format!("dependency `{k}` is listed twice")));
                }
                let Val::Table(fields) = val else { return Err(err(i, format!("dependency `{k}` must be an inline table such as `{{ path = \"../{k}\" }}`"))) };
                let (mut path, mut git, mut rev, mut allow, mut registry, mut version) = (None, None, None, Vec::new(), None, None);
                let mut dir: Option<String> = None;
                for (fk, fv) in fields {
                    match (fk.as_str(), fv) {
                        ("path", Val::Str(s)) if path.is_none() => path = Some(s),
                        ("git", Val::Str(s)) if git.is_none() => git = Some(s),
                        ("rev", Val::Str(s)) if rev.is_none() => rev = Some(s),
                        ("dir", Val::Str(s)) if dir.is_none() => dir = Some(s),
                        ("allow", Val::Arr(a)) => allow = a,
                        ("registry", Val::Str(s)) if registry.is_none() => registry = Some(s),
                        ("version", Val::Str(s)) if version.is_none() => version = Some(s),
                        ("path" | "git" | "rev" | "dir" | "allow" | "registry" | "version", _) => return Err(err(i, format!("dependency `{k}`: `{fk}` is repeated or has the wrong type"))),
                        _ => return Err(err(i, format!("unknown key `{fk}` in dependency `{k}` (expected path, git, rev, dir, registry, version, allow)"))),
                    }
                }
                check_kinds(&allow).map_err(|e| err(i, format!("dependency `{k}`: {e}")))?;
                if let Some(d) = &dir {
                    if git.is_none() {
                        return Err(err(i, format!("dependency `{k}`: `dir` goes with `git`")));
                    }
                    if !is_repo_dir(d) {
                        return Err(err(i, format!("dependency `{k}`: `dir` must be a folder inside the repository, written as `a/b` without `.`, `..`, `.git` or a leading or trailing `/`, not `{d}`")));
                    }
                }
                let source = match (path, git, rev, registry, version) {
                    (None, None, None, Some(url), Some(req)) => {
                        if !url.starts_with("http://") {
                            return Err(err(i, format!("dependency `{k}`: `registry` must be an `http://` URL, not `{url}`")));
                        }
                        crate::semver::Req::parse(&req).map_err(|e| err(i, format!("dependency `{k}`: {e}")))?;
                        DepSource::Registry { url, req }
                    }
                    (None, None, None, Some(_), None) => return Err(err(i, format!("dependency `{k}`: a `registry` dependency needs `version = \"^1.0\"` (a version requirement)"))),
                    (_, _, _, None, Some(_)) => return Err(err(i, format!("dependency `{k}`: `version` goes with `registry`"))),
                    (Some(p), None, None, None, None) => DepSource::Path(p),
                    (None, Some(url), Some(rev), None, None) => {
                        if !(url.starts_with('/') || url.contains("://") || Path::new(&url).is_absolute()) {
                            return Err(err(i, format!("dependency `{k}`: `git` must be an absolute path or a URL, not `{url}`")));
                        }
                        if !(7..=40).contains(&rev.len()) || !rev.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
                            return Err(err(i, format!("dependency `{k}`: `rev` must be a commit id (7 to 40 lowercase hex digits), not `{rev}`; branches and tags move, so they are not accepted")));
                        }
                        if url.contains("#dir=") {
                            return Err(err(i, format!("dependency `{k}`: a `git` URL cannot contain `#dir=`; name the folder with `dir = \"...\"`")));
                        }
                        DepSource::Git { url, rev, dir }
                    }
                    (None, Some(_), None, None, None) => return Err(err(i, format!("dependency `{k}`: a `git` dependency needs `rev = \"<commit>\"`"))),
                    (None, None, _, None, None) => return Err(err(i, format!("dependency `{k}` needs `path`, `git` or `registry`"))),
                    _ => return Err(err(i, format!("dependency `{k}`: use one of `path`, `git` with `rev`, or `registry` with `version`"))),
                };
                m.dependencies.push(Dependency { name: k.to_string(), source, allow, line: i });
            }
        }
    }
    if m.trusted && !m.uses.iter().any(|u| u == "Foreign") {
        m.uses.push("Foreign".into());
    }
    if !has_name || !has_version {
        let missing = if !has_name { "name" } else { "version" };
        return Err(Diagnostic::new("M0114", line_span(file, text, 0), format!("`mizan.toml` must set `{missing}` in `[package]`")));
    }
    Ok(m)
}

/// Whether `dir` names a folder below a repository root, in the one accepted spelling.
fn is_repo_dir(dir: &str) -> bool {
    !dir.contains(['\\', ':']) && dir.split('/').all(|p| !matches!(p, "" | "." | "..") && !p.eq_ignore_ascii_case(".git"))
}

/// `MAJOR.MINOR.PATCH` as numbers.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some((parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?))
}

fn is_std(imp: &Import) -> bool {
    imp.path.first().map(|s| s == "std").unwrap_or(false)
}

struct Loader<'s> {
    sm: &'s mut SourceMap,
    overlay: &'s HashMap<PathBuf, String>,
    pkgs: &'s [Package],
    pkg_index: HashMap<&'s str, usize>,
    root: usize,
    next_id: u32,
    modules: Vec<Module>,
    names: Vec<String>,
    owner: Vec<usize>,
    index: HashMap<String, usize>,
    stack: Vec<String>,
    failed: HashSet<String>,
    diags: Vec<Diagnostic>,
    /// The macros each loaded module declares (module key -> declarations).
    macros: HashMap<String, Vec<crate::MacroDef>>,
}

impl Loader<'_> {
    fn rel(path: &str) -> PathBuf {
        let mut p: PathBuf = ["src"].iter().collect();
        for s in path.split('.') {
            p.push(s);
        }
        p.set_extension("mz");
        p
    }

    fn key(&self, pkg: usize, local: &str) -> String {
        if pkg == self.root {
            local.to_string()
        } else {
            format!("{}.{local}", self.pkgs[pkg].name)
        }
    }

    /// The package and package-local module path an import of package `pkg` refers to.
    fn target(&mut self, pkg: usize, path: &[String], sp: Span) -> Option<(usize, String)> {
        let first = path.first()?;
        if let Some(&q) = self.pkg_index.get(first.as_str()) {
            if q != pkg {
                if !self.pkgs[pkg].deps.contains(first) {
                    let p = &self.pkgs[pkg];
                    self.diags.push(
                        Diagnostic::new("M0115", sp, format!("package `{first}` is not a dependency of `{}`", p.name))
                            .with_note(format!("add it to `[dependencies]` in `{}`", p.dir.join("mizan.toml").display())),
                    );
                    return None;
                }
                if path.len() < 2 {
                    self.diags.push(Diagnostic::new("M0103", sp, format!("`{first}` is a package, not a module: import from one of its modules, as in `import {first}.<module>.{{...}}`")));
                    return None;
                }
                return Some((q, path[1..].join(".")));
            }
        }
        Some((pkg, path.join(".")))
    }

    fn visit(&mut self, pkg: usize, path: &str, from: Option<Span>) {
        let key = self.key(pkg, path);
        if self.index.contains_key(&key) || self.failed.contains(&key) {
            return;
        }
        if let Some(pos) = self.stack.iter().position(|p| *p == key) {
            let mut cycle: Vec<&str> = self.stack[pos..].iter().map(|s| s.as_str()).collect();
            cycle.push(&key);
            let sp = from.unwrap_or_default();
            self.diags.push(
                Diagnostic::new("M0111", sp, format!("import cycle: {}", cycle.join(" -> ")))
                    .with_note("modules must form a directed acyclic graph; move the shared items into a module both can import"),
            );
            return;
        }
        let rel = Self::rel(path);
        let full = self.pkgs[pkg].dir.join(&rel);
        let Some(text) = self.overlay.get(&full).cloned().or_else(|| std::fs::read_to_string(&full).ok()) else {
            self.failed.insert(key.clone());
            let sp = from.unwrap_or_default();
            let shown = if pkg == self.root { rel.display().to_string() } else { full.display().to_string() };
            self.diags.push(Diagnostic::new("M0103", sp, format!("module `{key}` not found: expected the file `{shown}`")));
            return;
        };
        let fid = self.sm.add(&full.display().to_string(), &text);
        let (mut m, d) = mizan_syntax::parse_file(fid, &text, &mut self.next_id);
        let parsed = d.is_empty();
        self.diags.extend(d);
        // Macro declarations are known before the imports are loaded, so a module's macros
        // are available to the modules it imports even when the imports form a cycle (M0111).
        self.macros.insert(key.clone(), crate::macro_defs(&key, fid, &text, &m));
        match &m.name {
            None => {
                let sp = Span { file: fid, start: 0, end: 0, line: 1, col: 1 };
                self.diags.push(Diagnostic::new("M0112", sp, format!("`{}` must start with `module {path}`", rel.display())));
            }
            Some(n) if n.join(".") != path => {
                self.diags.push(Diagnostic::new(
                    "M0112",
                    m.name_span,
                    format!("this file is `{}`, so it must be declared `module {path}`, not `module {}`", rel.display(), n.join(".")),
                ));
            }
            _ => {}
        }
        if pkg == self.root {
            let first = path.split('.').next().unwrap_or_default();
            if self.pkg_index.get(first).is_some_and(|&q| q != self.root) {
                self.diags.push(Diagnostic::new("M0123", m.name_span, format!("module `{path}` starts with `{first}`, the name of a package in the dependency graph; rename the module")));
            }
        } else if m.name.is_some() {
            m.name = Some(key.split('.').map(String::from).collect());
        }
        let mut todo = Vec::new();
        for i in 0..m.imports.len() {
            if is_std(&m.imports[i]) {
                continue;
            }
            let (p, sp) = (m.imports[i].path.clone(), m.imports[i].span);
            if let Some((q, local)) = self.target(pkg, &p, sp) {
                m.imports[i].path = self.key(q, &local).split('.').map(String::from).collect();
                todo.push((q, local, sp));
            }
        }
        self.stack.push(key.clone());
        for (q, local, sp) in todo {
            self.visit(q, &local, Some(sp));
        }
        self.stack.pop();
        if parsed {
            // Expand after the imported modules are loaded: `import m.{name}` brings in `pub macro fn name`.
            let mut imported = Vec::new();
            for imp in m.imports.iter().filter(|i| !is_std(i)) {
                let Some(defs) = self.macros.get(&imp.path.join(".")) else { continue };
                for (n, _) in &imp.names {
                    imported.extend(defs.iter().filter(|d| d.is_pub && d.decl.name == *n).cloned());
                }
            }
            let d = crate::expand(fid, &text, &mut m, &mut self.next_id, &imported);
            for x in d {
                // A diagnostic in an imported macro's body is reported once, by its own module.
                if !self.diags.iter().any(|y| y.code == x.code && y.span == x.span && y.message == x.message) {
                    self.diags.push(x);
                }
            }
        }
        self.index.insert(key.clone(), self.modules.len());
        self.modules.push(m);
        self.names.push(key);
        self.owner.push(pkg);
    }

    fn visit_all(&mut self, pkg: usize) {
        let src = self.pkgs[pkg].dir.join("src");
        let mut files = Vec::new();
        mz_files(&src, &src, &mut files);
        for f in files {
            let segs: Vec<String> = f.with_extension("").iter().map(|s| s.to_string_lossy().into_owned()).collect();
            let valid = segs.iter().all(|s| {
                s.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
                    && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && !mizan_syntax::lexer::KEYWORDS.iter().any(|(k, _)| k == s)
            });
            if !valid {
                let fid = self.sm.add(&src.join(&f).display().to_string(), "");
                self.diags.push(Diagnostic::new("M0112", Span { file: fid, line: 1, col: 1, ..Span::default() }, format!("`src/{}` is not a valid module path: each part must be a lowercase identifier", f.display())));
                continue;
            }
            self.visit(pkg, &segs.join("."), None);
        }
    }
}

pub(crate) fn mz_files(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            mz_files(&p, base, out);
        } else if p.extension().map(|e| e == "mz").unwrap_or(false) {
            out.push(p.strip_prefix(base).unwrap_or(&p).to_path_buf());
        }
    }
}

pub(crate) fn item_name(it: &Item) -> Option<&str> {
    Some(match &it.kind {
        ItemKind::Fn(f) => &f.name,
        ItemKind::Record(r) => &r.name,
        ItemKind::Enum(e) => &e.name,
        ItemKind::Alias(a) => &a.name,
        ItemKind::Trait(t) => &t.name,
        ItemKind::Actor(a) => &a.name,
        ItemKind::Impl(_) | ItemKind::Test(_) | ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => return None,
    })
}

/// Load every module of the project in `dir`. Parse, manifest, path and import errors are
/// returned as diagnostics; checking is left to [`analyze`].
pub fn load(sm: &mut SourceMap, dir: &Path) -> (Project, Vec<Diagnostic>) {
    load_with(sm, dir, &HashMap::new())
}

/// [`load`], reading a module from `overlay` (keyed by `dir/src/...` paths) instead of the disk
/// when it is there, as an editor does for unsaved buffers.
pub fn load_with(sm: &mut SourceMap, dir: &Path, overlay: &HashMap<PathBuf, String>) -> (Project, Vec<Diagnostic>) {
    load_opts(sm, dir, overlay, true)
}

/// [`load_with`]; with `verify_lock`, dependencies are checked against `mizan.lock`.
pub fn load_opts(sm: &mut SourceMap, dir: &Path, overlay: &HashMap<PathBuf, String>, verify_lock: bool) -> (Project, Vec<Diagnostic>) {
    let mut next_id = 0;
    crate::clear_expansions();
    let p = sm.add("<prelude>", PRELUDE);
    let (pm, mut diags) = mizan_syntax::parse_file(p, PRELUDE, &mut next_id);
    let mut project = Project { manifest: Manifest::default(), modules: vec![pm], names: vec!["prelude".into()], packages: vec![String::new()] };
    let mpath = dir.join("mizan.toml");
    if !mpath.is_file() {
        let f = sm.add(&mpath.display().to_string(), "");
        diags.push(Diagnostic::new("M0114", Span { file: f, line: 1, col: 1, ..Span::default() }, format!("`{}` is not a project: `mizan.toml` is missing (create one with `mizan new`)", dir.display())));
        return (project, diags);
    }
    let mut graph: Graph = match pkg::resolve(sm, dir, Mode::Auto) {
        Ok(g) => g,
        Err(d) => {
            diags.extend(d);
            return (project, diags);
        }
    };
    project.manifest = graph.root().manifest.clone();
    // Without `src/main.mz` the project is a library: it is checked and tested, not run.
    let program = dir.join("src").join("main.mz").is_file();
    let mut sources = Vec::new();
    mz_files(&dir.join("src"), &dir.join("src"), &mut sources);
    if sources.is_empty() {
        let f = sm.add(&dir.join("src").join("main.mz").display().to_string(), "");
        diags.push(Diagnostic::new("M0114", Span { file: f, line: 1, col: 1, ..Span::default() }, "a project needs modules under `src/`: `src/main.mz` with `module main` for a program"));
        return (project, diags);
    }
    if verify_lock && (graph.packages.len() > 1 || dir.join("mizan.lock").exists()) {
        let d = pkg::verify_lock(sm, dir, &graph);
        if !d.is_empty() {
            diags.extend(d);
            return (project, diags);
        }
    }
    let root = graph.packages.len() - 1;
    // The root package's modules are named by an absolute `dir` as given. An editor knows its
    // documents and unsaved buffers by those paths, and `canonicalize` changes them: it follows
    // links (macOS `/var`) and writes `\\?\C:\` on Windows.
    if dir.is_absolute() {
        graph.packages[root].dir = dir.to_path_buf();
    }
    let mut ld = Loader {
        sm,
        overlay,
        pkgs: &graph.packages,
        pkg_index: graph.packages.iter().enumerate().map(|(i, p)| (p.name.as_str(), i)).collect(),
        root,
        next_id,
        modules: Vec::new(),
        names: Vec::new(),
        owner: Vec::new(),
        index: HashMap::new(),
        stack: Vec::new(),
        failed: HashSet::new(),
        diags: Vec::new(),
        macros: HashMap::new(),
    };
    if program {
        ld.visit(root, "main", None);
    }
    ld.visit_all(root);
    for i in 0..root {
        ld.visit_all(i);
    }
    diags.append(&mut ld.diags);
    for (m, &o) in ld.modules.iter().zip(&ld.owner) {
        if m.trusted && !graph.packages[o].manifest.trusted {
            diags.push(crate::ffi::untrusted_package(m, &format!("package `{}` does not set `trusted = true` in `[package]` of its mizan.toml", graph.packages[o].name)));
        }
    }
    // Imports name existing `pub` items.
    for m in &ld.modules {
        for imp in m.imports.iter().filter(|i| !is_std(i)) {
            let path = imp.path.join(".");
            let Some(&t) = ld.index.get(&path) else { continue };
            for (n, sp) in &imp.names {
                let mac = ld.macros.get(&path).and_then(|ds| ds.iter().find(|d| d.decl.name == *n));
                match ld.modules[t].items.iter().find(|it| item_name(it) == Some(n.as_str())) {
                    Some(it) if it.is_pub => {}
                    Some(_) => diags.push(
                        Diagnostic::new("M0110", *sp, format!("`{n}` is private to module `{path}`"))
                            .with_note(format!("mark it `pub` in `{path}` to import it")),
                    ),
                    None => match mac {
                        Some(d) if d.is_pub => {}
                        Some(_) => diags.push(
                            Diagnostic::new("M0110", *sp, format!("macro `{n}` is private to module `{path}`"))
                                .with_note(format!("declare it `pub macro fn {n}` in `{path}` to import it")),
                        ),
                        None => diags.push(Diagnostic::new("M0103", *sp, format!("module `{path}` has no item `{n}`"))),
                    },
                }
            }
        }
    }
    // Imported macros are expanded away: drop their names from the imports (and an import
    // left with no names), so the expanded program reads as plain Mizan.
    for i in 0..ld.modules.len() {
        let mut imports = std::mem::take(&mut ld.modules[i].imports);
        imports.retain_mut(|imp| {
            if is_std(imp) || imp.names.is_empty() {
                return true;
            }
            let path = imp.path.join(".");
            let Some(&t) = ld.index.get(&path) else { return true };
            let Some(defs) = ld.macros.get(&path) else { return true };
            let target = &ld.modules[t];
            imp.names.retain(|(n, _)| !defs.iter().any(|d| d.decl.name == *n) || target.items.iter().any(|it| item_name(it) == Some(n.as_str())));
            !imp.names.is_empty()
        });
        ld.modules[i].imports = imports;
    }
    let (mut modules, names, owner, index) = (std::mem::take(&mut ld.modules), std::mem::take(&mut ld.names), std::mem::take(&mut ld.owner), std::mem::take(&mut ld.index));
    if graph.packages.len() > 1 {
        let prelude: HashSet<&str> = project.modules[0].items.iter().filter_map(item_name).collect();
        diags.extend(namespace(&mut modules, &owner, &index, &graph.packages, root, &prelude));
        diags.extend(pkg::check_capabilities(&graph, &modules, &owner));
    }
    project.packages.extend(owner.iter().map(|&o| graph.packages[o].name.clone()));
    project.modules.append(&mut modules);
    project.names.extend(names);
    let (extra, d) = crate::std_modules(&mut *ld.sm, &project.modules, &mut ld.next_id);
    diags.extend(d);
    for m in extra {
        project.names.push(m.name.as_ref().map(|n| n.join(".")).unwrap_or_default());
        project.packages.push(String::new());
        project.modules.push(m);
    }
    if diags.is_empty() {
        diags.extend(crate::desugar::desugar(&mut project.modules, &mut ld.next_id));
    }
    (project, diags)
}

/// Rename top-level names defined in more than one package: the item of dependency `p` becomes
/// `p::Name` in every module of `p` and in every module that imports it. The root keeps its names.
fn namespace(mods: &mut [Module], owner: &[usize], index: &HashMap<String, usize>, pkgs: &[Package], root: usize, prelude: &HashSet<&str>) -> Vec<Diagnostic> {
    let mut defs: HashMap<String, BTreeSet<usize>> = HashMap::new();
    for (m, &p) in mods.iter().zip(owner) {
        for it in &m.items {
            if let Some(n) = item_name(it) {
                defs.entry(n.to_string()).or_default().insert(p);
            }
            if let ItemKind::Enum(e) = &it.kind {
                for v in &e.variants {
                    defs.entry(v.name.clone()).or_default().insert(p);
                }
            }
        }
    }
    let collide: HashSet<String> = defs.into_iter().filter(|(n, s)| s.len() > 1 && !prelude.contains(n.as_str())).map(|(n, _)| n).collect();
    let mut diags = Vec::new();
    if collide.is_empty() {
        return diags;
    }
    let mangle = |p: usize, n: &str| if p == root { n.to_string() } else { format!("{}::{n}", pkgs[p].name) };
    let pkg_defines = |p: usize, n: &str| {
        mods.iter().zip(owner).any(|(m, &o)| {
            o == p && m.items.iter().any(|it| item_name(it) == Some(n) || matches!(&it.kind, ItemKind::Enum(e) if e.variants.iter().any(|v| v.name == n)))
        })
    };
    let mut maps = Vec::new();
    for (i, m) in mods.iter().enumerate() {
        let p = owner[i];
        let mut map: HashMap<String, String> = HashMap::new();
        if p != root {
            for n in collide.iter().filter(|n| pkg_defines(p, n)) {
                map.insert(n.clone(), mangle(p, n));
            }
        }
        let own: HashSet<&str> = m.items.iter().filter_map(item_name).collect();
        for imp in m.imports.iter().filter(|i| !is_std(i)) {
            let Some(&t) = index.get(&imp.path.join(".")) else { continue };
            let q = owner[t];
            if q == p {
                continue;
            }
            for (n, sp) in &imp.names {
                if collide.contains(n) {
                    if own.contains(n.as_str()) {
                        diags.push(Diagnostic::new("M0123", *sp, format!("`{n}` is imported from `{}` but this module also defines `{n}`", imp.path.join("."))));
                    }
                    map.insert(n.clone(), mangle(q, n));
                }
                for it in &mods[t].items {
                    if let ItemKind::Enum(e) = &it.kind {
                        if e.name == *n {
                            for v in e.variants.iter().filter(|v| collide.contains(&v.name)) {
                                map.insert(v.name.clone(), mangle(q, &v.name));
                            }
                        }
                    }
                }
            }
        }
        maps.push(map);
    }
    for (m, map) in mods.iter_mut().zip(&maps) {
        if !map.is_empty() {
            crate::rename::module(m, map);
        }
    }
    diags
}

/// Load and check a project. Returns the modules (prelude first), check results and diagnostics.
pub fn analyze(sm: &mut SourceMap, dir: &Path) -> (Project, CheckOutput, Vec<Diagnostic>) {
    let (mut project, mut diags) = load(sm, dir);
    if !diags.is_empty() {
        return (project, CheckOutput::default(), diags);
    }
    let (mut out, d) = check_project(&project);
    diags.extend(d);
    crate::fill_defaults(&mut project.modules, &mut out);
    (project, out, diags)
}

/// Check a project that [`load`] returned without diagnostics, visibility rules included.
pub fn check_project(project: &Project) -> (CheckOutput, Vec<Diagnostic>) {
    let users: HashSet<String> = project.names[1..].iter().cloned().collect();
    let (out, mut diags) = check::run(&project.modules, users);
    diags.extend(visibility(project, &out));
    (out, diags)
}

struct Vis<'p> {
    p: &'p Project,
    records: HashMap<&'p str, (usize, &'p RecordDecl)>,
    /// Refinement and plain aliases, which have the fields of the record they name.
    aliases: HashMap<&'p str, &'p str>,
    owner: HashMap<&'p str, (usize, bool)>,
    variant_enum: HashMap<&'p str, &'p str>,
    methods: HashMap<(&'p str, &'p str), (usize, bool)>,
    out: &'p CheckOutput,
    cur: usize,
    visible: HashSet<&'p str>,
    /// Type parameters in scope: they hide items of the same name.
    generics: Vec<String>,
    reported: HashSet<String>,
    diags: Vec<Diagnostic>,
}

impl<'p> Vis<'p> {
    fn need(&mut self, name: &str, shown: &str, sp: Span) {
        let Some(&(o, _)) = self.owner.get(name) else { return };
        if o == 0 || o == self.cur || self.visible.contains(name) || !self.reported.insert(name.to_string()) {
            return;
        }
        let m = &self.p.names[o];
        self.diags.push(
            Diagnostic::new("M0113", sp, format!("{shown} is defined in module `{m}` and is not imported here"))
                .with_note(format!("add `import {m}.{{{name}}}`")),
        );
    }

    fn ty(&mut self, t: &TypeExpr) {
        match &t.kind {
            TypeKind::Named(n, args) => {
                if self.generics.contains(n) {
                    return;
                }
                self.need(n, &format!("`{n}`"), t.span);
                for a in args {
                    self.ty(a);
                }
            }
            TypeKind::Tuple(ts) => ts.iter().for_each(|x| self.ty(x)),
            TypeKind::Fn(ps, r) => {
                ps.iter().for_each(|x| self.ty(x));
                self.ty(r);
            }
            TypeKind::Dyn(tr) => self.need(tr, &format!("`{tr}`"), t.span),
            TypeKind::Macro(_) => {}
        }
    }

    fn pat(&mut self, p: &Pattern) {
        match &p.kind {
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|x| self.pat(x)),
            PatKind::Variant { name, fields, positional, .. } => {
                if let Some(e) = self.variant_enum.get(name.as_str()).copied() {
                    self.need(e, &format!("`{name}` (a variant of `{e}`)"), p.span);
                }
                fields.iter().for_each(|f| self.pat(&f.pat));
                positional.iter().for_each(|x| self.pat(x));
            }
            _ => {}
        }
    }

    fn params(&mut self, ps: &[Param]) {
        for p in ps {
            if let Some(t) = &p.ty {
                self.ty(t);
            }
        }
    }

    fn expr(&mut self, e: &Expr) {
        let mut found: Vec<(Res, Span)> = Vec::new();
        let mut tys: Vec<TypeExpr> = Vec::new();
        let mut pats: Vec<Pattern> = Vec::new();
        let mut used: Vec<(NodeId, String, Span)> = Vec::new();
        visit(e, &mut |x| {
            if let Some(r) = self.out.ann.res.get(&x.id) {
                found.push((r.clone(), x.span));
            }
            match &x.kind {
                ExprKind::Block(stmts) => {
                    for s in stmts {
                        if let StmtKind::Let { pat, ty, .. } = &s.kind {
                            pats.push(pat.clone());
                            tys.extend(ty.clone());
                        }
                    }
                }
                ExprKind::Field { recv, name, .. } => used.push((recv.id, name.clone(), x.span)),
                // A function in a field: `r.f(x)`.
                ExprKind::MethodCall { recv, name, .. } if matches!(self.out.ann.res.get(&x.id), Some(Res::Closure)) => used.push((recv.id, name.clone(), x.span)),
                ExprKind::With { recv, updates } => {
                    for u in updates {
                        if let Update::Field(f, sp, _) = u {
                            used.push((recv.id, f.clone(), *sp));
                        }
                    }
                }
                ExprKind::Lambda { params, ret, .. } => {
                    tys.extend(params.iter().filter_map(|p| p.ty.clone()));
                    tys.extend(ret.clone());
                }
                ExprKind::Match { arms, .. } => pats.extend(arms.iter().map(|a| a.pat.clone())),
                ExprKind::For { pat, .. } => pats.push(pat.clone()),
                ExprKind::Channel { elem, .. } => tys.push(elem.clone()),
                ExprKind::Select { arms } => {
                    for a in arms {
                        if let SelectKind::Recv { pat, .. } = &a.kind {
                            pats.push(pat.clone());
                        }
                    }
                }
                _ => {}
            }
        });
        for (recv, name, sp) in used {
            self.field_use(recv, &name, sp);
        }
        for (r, sp) in found {
            if let Res::Record(n) = &r {
                if let Some((o, d)) = self.foreign_record(n) {
                    if let Some(f) = d.fields.iter().find(|f| !f.is_pub) {
                        self.private_field(o, d, &f.name, sp, "this record cannot be constructed here: ");
                    }
                }
            }
            match r {
                Res::Fn { name, .. } => self.need(&name, &format!("`{name}`"), sp),
                Res::Record(n) | Res::ActorNew(n) | Res::Check { alias: n, .. } | Res::Parse { alias: Some(n) } => self.need(&n, &format!("`{n}`"), sp),
                Res::Variant { enum_name, variant } => self.need(&enum_name, &format!("`{variant}` (a variant of `{enum_name}`)"), sp),
                Res::Method { self_ty: crate::Ty::Named(t, _), trait_name: None, name, .. } => {
                    if let Some(&(o, false)) = self.methods.get(&(t.as_str(), name.as_str())) {
                        if o != self.cur && self.reported.insert(format!("{t}.{name}")) {
                            let m = &self.p.names[o];
                            self.diags.push(
                                Diagnostic::new("M0110", sp, format!("method `{t}.{name}` is private to module `{m}`"))
                                    .with_note(format!("mark it `pub` in `{m}` to call it from other modules")),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        tys.iter().for_each(|t| self.ty(t));
        pats.iter().for_each(|p| self.pat(p));
    }

    /// The record that `t` names, when another package than the current one declares it.
    fn foreign_record<'a>(&self, mut t: &'a str) -> Option<(usize, &'p RecordDecl)>
    where
        'p: 'a,
    {
        for _ in 0..self.aliases.len() {
            match self.aliases.get(t).copied() {
                Some(base) => t = base,
                None => break,
            }
        }
        let &(o, r) = self.records.get(t)?;
        (self.p.packages[o] != self.p.packages[self.cur]).then_some((o, r))
    }

    /// M0140: a field without `pub` is for the package that declares the record.
    fn private_field(&mut self, o: usize, r: &RecordDecl, field: &str, sp: Span, what: &str) {
        if self.reported.insert(format!("{what}{}.{field}", r.name)) {
            let (pkg, m, name) = (&self.p.packages[o], &self.p.names[o], r.name.rsplit("::").next().unwrap_or(&r.name));
            self.diags.push(
                Diagnostic::new("M0140", sp, format!("{what}field `{field}` of `{name}` is private to package `{pkg}`"))
                    .with_note(format!("mark it `pub {field}: ...` in module `{m}` to use it from other packages")),
            );
        }
    }

    fn field_use(&mut self, recv: NodeId, field: &str, sp: Span) {
        let Some(Ty::Named(t, _)) = self.out.ann.types.get(&recv) else { return };
        if let Some((o, r)) = self.foreign_record(t) {
            if r.fields.iter().any(|f| f.name == field && !f.is_pub) {
                self.private_field(o, r, field, sp, "");
            }
        }
    }

    /// The module of trait `t`, when `f` is its default method copied into an `impl`.
    fn default_of(&self, t: &str, f: &FnDecl) -> Option<usize> {
        let &(home, _) = self.owner.get(t)?;
        let copied = self.p.modules[home].items.iter().any(|it| matches!(&it.kind, ItemKind::Trait(d) if d.name == t && d.methods.iter().any(|m| m.name == f.name && m.span == f.span)));
        (home != self.cur && home != 0 && copied).then_some(home)
    }

    /// Run `check` with the names that module `m` sees.
    fn within(&mut self, m: usize, check: impl FnOnce(&mut Self)) {
        let scope = self.scope(m);
        let visible = std::mem::replace(&mut self.visible, scope);
        let cur = std::mem::replace(&mut self.cur, m);
        check(self);
        self.visible = visible;
        self.cur = cur;
    }

    /// The items module `m` declares or imports.
    fn scope(&self, m: usize) -> HashSet<&'p str> {
        let module = &self.p.modules[m];
        let mut names: HashSet<&'p str> = module.items.iter().filter_map(item_name).collect();
        names.extend(module.imports.iter().flat_map(|i| i.names.iter().map(|(n, _)| n.as_str())));
        names
    }

    fn func(&mut self, f: &FnDecl) {
        let outer = self.generics.len();
        self.generics.extend(f.generics.iter().map(|g| g.name.clone()));
        self.params(&f.params);
        if let Some(r) = &f.ret {
            self.ty(r);
        }
        for e in f.requires.iter().chain(&f.ensures).chain(&f.decreases).chain(&f.body) {
            self.expr(e);
        }
        self.generics.truncate(outer);
    }
}

/// Cross-module visibility of a checked project.
pub fn visibility(p: &Project, out: &CheckOutput) -> Vec<Diagnostic> {
    let mut v = Vis {
        p,
        owner: HashMap::new(),
        variant_enum: HashMap::new(),
        methods: HashMap::new(),
        records: HashMap::new(),
        aliases: HashMap::new(),
        out,
        cur: 0,
        visible: HashSet::new(),
        generics: Vec::new(),
        reported: HashSet::new(),
        diags: Vec::new(),
    };
    // The library is written without `pub` on methods, and is not the user's to fix.
    let library = |i: usize| p.names[i].starts_with("std.") || p.names[i].starts_with("prelude");
    for (i, m) in p.modules.iter().enumerate() {
        for it in &m.items {
            if let Some(n) = item_name(it) {
                v.owner.entry(n).or_insert((i, it.is_pub));
            }
            match &it.kind {
                // The fields of library records are all public.
                ItemKind::Record(r) if !library(i) => {
                    v.records.insert(&r.name, (i, r));
                }
                ItemKind::Alias(a) => {
                    let base = match &a.kind {
                        AliasKind::Plain(t) | AliasKind::Distinct(t) => t,
                        AliasKind::Refined { base, .. } => base,
                    };
                    if let TypeKind::Named(t, _) = &base.kind {
                        v.aliases.insert(&a.name, t);
                    }
                }
                ItemKind::Enum(e) => {
                    for var in &e.variants {
                        v.variant_enum.insert(&var.name, &e.name);
                    }
                }
                ItemKind::Impl(im) if im.trait_name.is_none() => {
                    if let TypeKind::Named(t, _) = &im.target.kind {
                        for f in &im.methods {
                            v.methods.insert((t.as_str(), f.name.as_str()), (i, f.is_pub || library(i)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for (i, m) in p.modules.iter().enumerate().filter(|(i, _)| !library(*i)) {
        v.cur = i;
        v.reported.clear();
        v.visible = v.scope(i);
        for it in &m.items {
            let generics = match &it.kind {
                ItemKind::Record(r) => &r.generics[..],
                ItemKind::Enum(e) => &e.generics,
                ItemKind::Alias(a) => &a.generics,
                ItemKind::Impl(im) => &im.generics,
                _ => &[],
            };
            v.generics = generics.iter().map(|g| g.name.clone()).collect();
            match &it.kind {
                ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
                ItemKind::Fn(f) => v.func(f),
                ItemKind::Record(r) => {
                    r.fields.iter().for_each(|f| v.ty(&f.ty));
                    r.invariants.iter().for_each(|e| v.expr(e));
                }
                ItemKind::Enum(e) => e.variants.iter().flat_map(|x| &x.fields).for_each(|f| v.ty(&f.ty)),
                ItemKind::Alias(a) => match &a.kind {
                    AliasKind::Plain(t) | AliasKind::Distinct(t) => v.ty(t),
                    AliasKind::Refined { base, pred, .. } => {
                        v.ty(base);
                        if let Some(e) = pred {
                            v.expr(e);
                        }
                    }
                },
                ItemKind::Trait(t) => {
                    t.methods.iter().for_each(|f| v.func(f));
                    for l in &t.laws {
                        v.params(&l.params);
                        v.expr(&l.body);
                    }
                }
                ItemKind::Impl(im) => {
                    if let Some((t, sp)) = &im.trait_name {
                        v.need(t, &format!("trait `{t}`"), *sp);
                    }
                    v.ty(&im.target);
                    for f in &im.methods {
                        // A copy of a trait's default method means what it means in the module
                        // of the trait.
                        match im.trait_name.as_ref().and_then(|(t, _)| v.default_of(t, f)) {
                            Some(home) => v.within(home, |v| v.func(f)),
                            None => v.func(f),
                        }
                    }
                }
                ItemKind::Test(t) => v.expr(&t.body),
                ItemKind::Actor(a) => {
                    for f in &a.fields {
                        if let Some(t) = &f.ty {
                            v.ty(t);
                        }
                        v.expr(&f.init);
                    }
                    a.invariants.iter().for_each(|e| v.expr(e));
                    a.handlers.iter().for_each(|f| v.func(f));
                }
            }
        }
    }
    v.diags
}

#[cfg(test)]
mod tests {
    use super::parse_manifest;

    #[test]
    fn manifest() {
        let m = parse_manifest(0, "# demo\n[package]\nname = \"demo-app\"\nversion = \"1.2.3\"\nauthors = [\"a <a@x.org>\", \"b\"]  # two\nlicense = \"MIT\"\n").unwrap();
        assert_eq!((m.name.as_str(), m.version.as_str(), m.authors.len(), m.license.as_deref()), ("demo-app", "1.2.3", 2, Some("MIT")));
        for bad in ["[package]\nversion = \"1.0.0\"\n", "[package]\nname = \"Demo\"\nversion = \"1.0.0\"\n", "[package]\nname = \"d\"\nversion = \"1.0\"\n", "[dependencies]\n", "name = \"d\"\n", "[package]\nname = d\nversion = \"1.0.0\"\n"] {
            assert_eq!(parse_manifest(0, bad).unwrap_err().code, "M0114", "{bad}");
        }
    }
}
