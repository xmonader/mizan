//! Multi-file projects: `mizan.toml`, module loading from `src/`, import validation, cycle
//! detection and cross-module visibility.
//!
//! A project is a directory with a `mizan.toml` manifest and a `src/` directory. Module `a.b.c`
//! lives in `src/a/b/c.mz` and must start with `module a.b.c`; the entry point is `src/main.mz`
//! (`module main`). Every `.mz` file under `src/` is loaded and checked, dependencies before
//! dependents. Imports name `pub` items explicitly (no globs).
//!
//! After loading, the modules are checked together as one program, so top-level names are unique
//! across a project (as variant names already are in a single file). Visibility is enforced on
//! top of that: a module may use only its own items, the prelude, and items it imports; using
//! another module's item without importing it is M0113, importing or calling a private item is
//! M0110.
use crate::{check, CheckOutput, Res, PRELUDE};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The `[package]` table of `mizan.toml`.
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
}

/// A loaded project: the prelude (index 0) followed by user modules, dependencies first.
pub struct Project {
    pub manifest: Manifest,
    pub modules: Vec<Module>,
    /// Dotted module path of each entry of `modules` (`prelude` for index 0).
    pub names: Vec<String>,
}

fn line_span(file: u16, text: &str, line: usize) -> Span {
    let start: usize = text.lines().take(line).map(|l| l.len() + 1).sum();
    let len = text.lines().nth(line).map(|l| l.len()).unwrap_or(0);
    Span { file, start: start as u32, end: (start + len) as u32, line: line as u32 + 1, col: 1 }
}

fn parse_str(v: &str) -> Option<(String, &str)> {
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

fn rest_is_empty(r: &str) -> bool {
    let r = r.trim();
    r.is_empty() || r.starts_with('#')
}

/// Parse the subset of TOML a manifest uses: one `[package]` table with string keys `name`,
/// `version`, `license` and the string array `authors`. Anything else is an error, so a typo
/// never goes unnoticed.
pub fn parse_manifest(file: u16, text: &str) -> Result<Manifest, Diagnostic> {
    let mut m = Manifest::default();
    let mut section: Option<String> = None;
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
            if name.trim() != "package" {
                return Err(err(i, format!("table `[{}]` is not supported: v0.2 projects have no dependencies; only `[package]` is allowed", name.trim())));
            }
            section = Some("package".into());
            continue;
        }
        if section.is_none() {
            return Err(err(i, "keys must be inside the `[package]` table".into()));
        }
        let Some((k, v)) = line.split_once('=') else { return Err(err(i, "expected `key = value`".into())) };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "name" | "version" | "license" => {
                let Some((s, r)) = parse_str(v).filter(|(_, r)| rest_is_empty(r)) else {
                    return Err(err(i, format!("`{k}` must be a string")));
                };
                let _ = r;
                match k {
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
                        let parts: Vec<&str> = s.split('.').collect();
                        if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
                            return Err(err(i, format!("version `{s}` must be `MAJOR.MINOR.PATCH`")));
                        }
                        m.version = s;
                        has_version = true;
                    }
                    _ => m.license = Some(s),
                }
            }
            "authors" => {
                let Some(mut r) = v.strip_prefix('[') else { return Err(err(i, "`authors` must be an array of strings".into())) };
                loop {
                    r = r.trim_start();
                    if let Some(after) = r.strip_prefix(']') {
                        if !rest_is_empty(after) {
                            return Err(err(i, "unexpected text after `authors`".into()));
                        }
                        break;
                    }
                    let Some((s, after)) = parse_str(r) else { return Err(err(i, "`authors` must be an array of strings on one line".into())) };
                    m.authors.push(s);
                    r = after.trim_start();
                    r = r.strip_prefix(',').unwrap_or(r);
                }
            }
            _ => return Err(err(i, format!("unknown key `{k}` in `[package]` (expected name, version, authors, license)"))),
        }
    }
    if !has_name || !has_version {
        let missing = if !has_name { "name" } else { "version" };
        return Err(Diagnostic::new("M0114", line_span(file, text, 0), format!("`mizan.toml` must set `{missing}` in `[package]`")));
    }
    Ok(m)
}

fn is_std(imp: &Import) -> bool {
    imp.path.first().map(|s| s == "std").unwrap_or(false)
}

struct Loader<'s> {
    sm: &'s mut SourceMap,
    overlay: &'s HashMap<PathBuf, String>,
    root: PathBuf,
    next_id: u32,
    modules: Vec<Module>,
    names: Vec<String>,
    index: HashMap<String, usize>,
    stack: Vec<String>,
    failed: HashSet<String>,
    diags: Vec<Diagnostic>,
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

    fn visit(&mut self, path: &str, from: Option<Span>) {
        if self.index.contains_key(path) || self.failed.contains(path) {
            return;
        }
        if let Some(pos) = self.stack.iter().position(|p| p == path) {
            let mut cycle: Vec<&str> = self.stack[pos..].iter().map(|s| s.as_str()).collect();
            cycle.push(path);
            let sp = from.unwrap_or_default();
            self.diags.push(
                Diagnostic::new("M0111", sp, format!("import cycle: {}", cycle.join(" -> ")))
                    .with_note("modules must form a directed acyclic graph; move the shared items into a module both can import"),
            );
            return;
        }
        let rel = Self::rel(path);
        let full = self.root.join(&rel);
        let Some(text) = self.overlay.get(&full).cloned().or_else(|| std::fs::read_to_string(&full).ok()) else {
            self.failed.insert(path.to_string());
            let sp = from.unwrap_or_default();
            self.diags.push(Diagnostic::new("M0103", sp, format!("module `{path}` not found: expected the file `{}`", rel.display())));
            return;
        };
        let fid = self.sm.add(&full.display().to_string(), &text);
        let (mut m, mut d) = mizan_syntax::parse_file(fid, &text, &mut self.next_id);
        if d.is_empty() {
            d = crate::expand(fid, &text, &mut m, &mut self.next_id);
        }
        self.diags.extend(d);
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
        self.stack.push(path.to_string());
        for imp in m.imports.iter().filter(|i| !is_std(i)) {
            self.visit(&imp.path.join("."), Some(imp.span));
        }
        self.stack.pop();
        self.index.insert(path.to_string(), self.modules.len());
        self.modules.push(m);
        self.names.push(path.to_string());
    }
}

fn mz_files(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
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

fn item_name(it: &Item) -> Option<&str> {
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
    let mut next_id = 0;
    crate::clear_expansions();
    let p = sm.add("<prelude>", PRELUDE);
    let (pm, mut diags) = mizan_syntax::parse_file(p, PRELUDE, &mut next_id);
    let mut project = Project { manifest: Manifest::default(), modules: vec![pm], names: vec!["prelude".into()] };
    let mpath = dir.join("mizan.toml");
    match std::fs::read_to_string(&mpath) {
        Ok(text) => {
            let f = sm.add(&mpath.display().to_string(), &text);
            match parse_manifest(f, &text) {
                Ok(m) => project.manifest = m,
                Err(d) => diags.push(d),
            }
        }
        Err(_) => {
            let f = sm.add(&mpath.display().to_string(), "");
            diags.push(Diagnostic::new("M0114", Span { file: f, line: 1, col: 1, ..Span::default() }, format!("`{}` is not a project: `mizan.toml` is missing (create one with `mizan new`)", dir.display())));
            return (project, diags);
        }
    }
    if !dir.join("src").join("main.mz").is_file() {
        let f = sm.add(&dir.join("src").join("main.mz").display().to_string(), "");
        diags.push(Diagnostic::new("M0114", Span { file: f, line: 1, col: 1, ..Span::default() }, "a project needs `src/main.mz` with `module main`"));
        return (project, diags);
    }
    let mut ld = Loader {
        sm,
        overlay,
        root: dir.to_path_buf(),
        next_id,
        modules: Vec::new(),
        names: Vec::new(),
        index: HashMap::new(),
        stack: Vec::new(),
        failed: HashSet::new(),
        diags: Vec::new(),
    };
    ld.visit("main", None);
    let src = dir.join("src");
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
            let fid = ld.sm.add(&src.join(&f).display().to_string(), "");
            ld.diags.push(Diagnostic::new("M0112", Span { file: fid, line: 1, col: 1, ..Span::default() }, format!("`src/{}` is not a valid module path: each part must be a lowercase identifier", f.display())));
            continue;
        }
        ld.visit(&segs.join("."), None);
    }
    diags.append(&mut ld.diags);
    // Imports name existing `pub` items.
    for m in &ld.modules {
        for imp in m.imports.iter().filter(|i| !is_std(i)) {
            let path = imp.path.join(".");
            let Some(&t) = ld.index.get(&path) else { continue };
            for (n, sp) in &imp.names {
                match ld.modules[t].items.iter().find(|it| item_name(it) == Some(n.as_str())) {
                    Some(it) if it.is_pub => {}
                    Some(_) => diags.push(
                        Diagnostic::new("M0110", *sp, format!("`{n}` is private to module `{path}`"))
                            .with_note(format!("mark it `pub` in `{path}` to import it")),
                    ),
                    None => diags.push(Diagnostic::new("M0103", *sp, format!("module `{path}` has no item `{n}`"))),
                }
            }
        }
    }
    project.modules.append(&mut ld.modules);
    project.names.append(&mut ld.names);
    (project, diags)
}

/// Load and check a project. Returns the modules (prelude first), check results and diagnostics.
pub fn analyze(sm: &mut SourceMap, dir: &Path) -> (Project, CheckOutput, Vec<Diagnostic>) {
    let (project, mut diags) = load(sm, dir);
    if !diags.is_empty() {
        return (project, CheckOutput::default(), diags);
    }
    let (out, d) = check_project(&project);
    diags.extend(d);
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
    owner: HashMap<&'p str, (usize, bool)>,
    variant_enum: HashMap<&'p str, &'p str>,
    methods: HashMap<(&'p str, &'p str), (usize, bool)>,
    out: &'p CheckOutput,
    cur: usize,
    visible: HashSet<&'p str>,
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
        }
    }

    fn pat(&mut self, p: &Pattern) {
        match &p.kind {
            PatKind::Tuple(ps) => ps.iter().for_each(|x| self.pat(x)),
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
        for (r, sp) in found {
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

    fn func(&mut self, f: &FnDecl) {
        self.params(&f.params);
        if let Some(r) = &f.ret {
            self.ty(r);
        }
        for e in f.requires.iter().chain(&f.ensures).chain(&f.decreases).chain(&f.body) {
            self.expr(e);
        }
    }
}

/// Cross-module visibility of a checked project.
pub fn visibility(p: &Project, out: &CheckOutput) -> Vec<Diagnostic> {
    let mut v = Vis {
        p,
        owner: HashMap::new(),
        variant_enum: HashMap::new(),
        methods: HashMap::new(),
        out,
        cur: 0,
        visible: HashSet::new(),
        reported: HashSet::new(),
        diags: Vec::new(),
    };
    for (i, m) in p.modules.iter().enumerate() {
        for it in &m.items {
            if let Some(n) = item_name(it) {
                v.owner.entry(n).or_insert((i, it.is_pub));
            }
            match &it.kind {
                ItemKind::Enum(e) => {
                    for var in &e.variants {
                        v.variant_enum.insert(&var.name, &e.name);
                    }
                }
                ItemKind::Impl(im) if im.trait_name.is_none() => {
                    if let TypeKind::Named(t, _) = &im.target.kind {
                        for f in &im.methods {
                            v.methods.insert((t.as_str(), f.name.as_str()), (i, f.is_pub));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for (i, m) in p.modules.iter().enumerate().skip(1) {
        v.cur = i;
        v.reported.clear();
        v.visible = m.items.iter().filter_map(item_name).collect();
        for imp in &m.imports {
            v.visible.extend(imp.names.iter().map(|(n, _)| n.as_str()));
        }
        for it in &m.items {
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
                    im.methods.iter().for_each(|f| v.func(f));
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
