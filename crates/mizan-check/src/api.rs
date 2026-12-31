//! Public API of a package and semver classification of changes (`mizan pkg diff-api` and
//! `mizan pkg check-version`).
//!
//! The API is every `pub` item of every module under `src/`: function and method signatures
//! (parameter names, which callers use as argument labels, and types), contracts and
//! verification level, record fields and invariants, enum variants, aliases, traits and actor
//! handlers. Two APIs are compared conservatively: anything a dependent could rely on that
//! changes is breaking. Contracts are compared as text: removing a `requires` clause or adding an
//! `ensures` clause is compatible; any other contract edit is breaking, since deciding whether an
//! edited contract is weaker or stronger needs a proof.
use crate::project::{line_span, mz_files, parse_manifest, parse_version, Manifest};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// One public item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiItem {
    pub kind: &'static str,
    /// Generics and signature (functions), or the definition (aliases).
    pub head: String,
    /// The signature of a function without its parameters.
    pub frame: Option<String>,
    /// The parameters of a function, and whether a call may leave each out.
    pub params: Vec<(String, bool)>,
    pub requires: Vec<String>,
    pub ensures: Vec<String>,
    pub level: Option<Level>,
    /// Fields, variants, trait methods or actor handlers by name.
    pub members: BTreeMap<String, String>,
    pub invariants: Vec<String>,
}

/// A package's manifest and public items, keyed by `module.Name` (`module.Type.method`).
pub struct Api {
    pub manifest: Manifest,
    pub items: BTreeMap<String, ApiItem>,
}

/// How large a change is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    None,
    Compatible,
    Breaking,
}

fn text(sm: &SourceMap, sp: Span) -> String {
    sm.snippet(sp).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn generics(gs: &[Generic]) -> String {
    if gs.is_empty() {
        return String::new();
    }
    let g: Vec<String> = gs.iter().map(|g| if g.bounds.is_empty() { g.name.clone() } else { format!("{}: {}", g.name, g.bounds.iter().map(crate::trait_ref_text).collect::<Vec<_>>().join(" + ")) }).collect();
    format!("[{}]", g.join(", "))
}

fn ty(sm: &SourceMap, t: &Option<TypeExpr>) -> String {
    t.as_ref().map(|t| text(sm, t.span)).unwrap_or_else(|| "_".into())
}

fn sig(sm: &SourceMap, f: &FnDecl) -> String {
    let ps: Vec<String> = f.params.iter().map(|p| param(sm, p) + &default(sm, &p.default)).collect();
    signature(sm, f, &ps)
}

fn param(sm: &SourceMap, p: &Param) -> String {
    format!("{}{}: {}", if p.inout { "inout " } else { "" }, p.name, ty(sm, &p.ty))
}

fn default(sm: &SourceMap, d: &Option<Expr>) -> String {
    d.as_ref().map(|e| format!(" = {}", text(sm, e.span))).unwrap_or_default()
}

/// The type of a public field, and its default value.
fn field(sm: &SourceMap, f: &Field) -> String {
    text(sm, f.ty.span) + &default(sm, &f.default)
}

fn signature(sm: &SourceMap, f: &FnDecl, ps: &[String]) -> String {
    let kind = match f.kind {
        FnKind::Normal => "",
        FnKind::Ghost => "ghost ",
        FnKind::Lemma => "lemma ",
    };
    format!("{kind}{}({}) -> {}", generics(&f.generics), ps.join(", "), f.ret.as_ref().map(|t| text(sm, t.span)).unwrap_or_else(|| "Unit".into()))
}

fn func(sm: &SourceMap, kind: &'static str, f: &FnDecl) -> ApiItem {
    ApiItem {
        kind,
        head: sig(sm, f),
        frame: Some(signature(sm, f, &[])),
        params: f.params.iter().map(|p| (param(sm, p), p.default.is_some())).collect(),
        requires: f.requires.iter().map(|e| text(sm, e.span)).collect(),
        ensures: f.ensures.iter().map(|e| text(sm, e.span)).collect(),
        level: f.level,
        members: BTreeMap::new(),
        invariants: Vec::new(),
    }
}

fn plain(kind: &'static str, head: String) -> ApiItem {
    ApiItem { kind, head, frame: None, params: Vec::new(), requires: Vec::new(), ensures: Vec::new(), level: None, members: BTreeMap::new(), invariants: Vec::new() }
}

/// Read the public API of the package in `dir`.
pub fn read(sm: &mut SourceMap, dir: &Path) -> Result<Api, Vec<Diagnostic>> {
    let mpath = dir.join("mizan.toml");
    let mtext = std::fs::read_to_string(&mpath).map_err(|_| {
        let f = sm.add(&mpath.display().to_string(), "");
        vec![Diagnostic::new("M0114", Span { file: f, line: 1, col: 1, ..Span::default() }, format!("`{}` is not a package: `mizan.toml` is missing", dir.display()))]
    })?;
    let mf = sm.add(&mpath.display().to_string(), &mtext);
    let manifest = parse_manifest(mf, &mtext).map_err(|d| vec![d])?;
    let src = dir.join("src");
    let mut files = Vec::new();
    mz_files(&src, &src, &mut files);
    let (mut all, mut diags, mut next_id) = (BTreeMap::new(), Vec::new(), 0);
    let mut parsed = Vec::new();
    for f in files {
        let full = src.join(&f);
        let Ok(t) = std::fs::read_to_string(&full) else { continue };
        let fid = sm.add(&full.display().to_string(), &t);
        let (m, d) = mizan_syntax::parse_file(fid, &t, &mut next_id);
        diags.extend(d);
        let module = f.with_extension("").iter().map(|s| s.to_string_lossy().into_owned()).collect::<Vec<_>>().join(".");
        parsed.push((module, m));
    }
    if !diags.is_empty() {
        return Err(diags);
    }
    let sm = &*sm;
    for (module, m) in &parsed {
        let mut items = BTreeMap::new();
        for it in &m.items {
            let key = |n: &str| format!("{module}.{n}");
            match &it.kind {
                ItemKind::Impl(im) => {
                    let t = text(sm, im.target.span);
                    let tn = match &im.target.kind {
                        TypeKind::Named(n, _) => n.clone(),
                        _ => t.clone(),
                    };
                    let via = im.trait_name.as_ref().map(|_| format!(" (impl {})", crate::impl_trait_key(im))).unwrap_or_default();
                    if im.trait_name.is_some() {
                        let tr = crate::impl_trait_key(im);
                        items.insert(key(&format!("{tn} impl {tr}")), plain("impl", format!("impl {tr} for {t}")));
                    }
                    for f in im.methods.iter().filter(|f| f.is_pub || im.trait_name.is_some()) {
                        let mut a = func(sm, "method", f);
                        a.head += &via;
                        // A type may have several impls of a trait with type arguments.
                        let args = if im.trait_args.is_empty() { String::new() } else { format!(" of {}", crate::impl_trait_key(im)) };
                        items.insert(key(&format!("{tn}.{}{args}", f.name)), a);
                    }
                }
                _ if !it.is_pub => {}
                ItemKind::Fn(f) => {
                    items.insert(key(&f.name), func(sm, "fn", f));
                }
                ItemKind::Record(r) => {
                    let mut a = plain("record", generics(&r.generics));
                    // Other packages see the `pub` fields, and that there are others.
                    a.members = r.fields.iter().filter(|f| f.is_pub).map(|f| (f.name.clone(), field(sm, f))).collect();
                    if r.fields.iter().any(|f| !f.is_pub) {
                        a.head += " (with private fields)";
                    }
                    a.invariants = r.invariants.iter().map(|e| text(sm, e.span)).collect();
                    items.insert(key(&r.name), a);
                }
                ItemKind::Enum(e) => {
                    let mut a = plain("enum", generics(&e.generics));
                    a.members = e.variants.iter().map(|v| (v.name.clone(), v.fields.iter().map(|f| format!("{}: {}", f.name, text(sm, f.ty.span))).collect::<Vec<_>>().join(", "))).collect();
                    items.insert(key(&e.name), a);
                }
                ItemKind::Alias(a) => {
                    items.insert(key(&a.name), plain("type", format!("{}{}", generics(&a.generics), text(sm, it.span))));
                }
                ItemKind::Trait(t) => {
                    let mut a = plain("trait", generics(&t.generics));
                    a.members = t.assoc.iter().map(|(n, _)| (format!("type {n}"), String::new())).chain(t.methods.iter().map(|f| (f.name.clone(), sig(sm, f)))).chain(t.laws.iter().map(|l| (format!("law {}", l.name), text(sm, l.body.span)))).collect();
                    items.insert(key(&t.name), a);
                }
                ItemKind::Actor(ac) => {
                    let mut a = plain("actor", String::new());
                    a.members = ac.handlers.iter().map(|f| (f.name.clone(), sig(sm, f))).collect();
                    a.invariants = ac.invariants.iter().map(|e| text(sm, e.span)).collect();
                    items.insert(key(&ac.name), a);
                }
                ItemKind::Test(_) | ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
            }
        }
        all.extend(with_full_names(m, items));
    }
    Ok(Api { manifest, items: all })
}

/// `items` with the types, traits and constants that `m` imports as `std.url.Url`: whether `m`
/// writes `Url` or gives it another name is not part of the API.
fn with_full_names(m: &Module, items: BTreeMap<String, ApiItem>) -> BTreeMap<String, ApiItem> {
    let names = m.imports.iter().flat_map(|i| i.names.iter().map(move |n| (i, n)));
    // A function appears only in contracts and defaults, where its name may be a parameter's.
    let names = names.filter(|(_, n)| n.name.starts_with(|c: char| c.is_ascii_uppercase()));
    let full: HashMap<String, String> = names.map(|(i, n)| (n.local().to_string(), format!("{}.{}", i.path.join("."), n.name))).collect();
    if full.is_empty() {
        return items;
    }
    let t = |s: String| crate::names::replace_words(&s, &full);
    let ts = |v: Vec<String>| v.into_iter().map(t).collect();
    let one = |a: ApiItem| ApiItem {
        head: t(a.head),
        frame: a.frame.map(t),
        params: a.params.into_iter().map(|(p, d)| (t(p), d)).collect(),
        requires: ts(a.requires),
        ensures: ts(a.ensures),
        members: a.members.into_iter().map(|(k, v)| (k, t(v))).collect(),
        invariants: ts(a.invariants),
        ..a
    };
    items.into_iter().map(|(k, a)| (t(k), one(a))).collect()
}

/// Is every call of the function `o` a call of `n`? New parameters have a default value, the old
/// ones keep their order, and none loses its default. (A program that uses the function as a value
/// does notice a new parameter.)
fn calls_keep_working(o: &ApiItem, n: &ApiItem) -> bool {
    let is_old = |p: &&(String, bool)| o.params.iter().any(|q| q.0 == p.0);
    let mut kept = n.params.iter().filter(is_old);
    let same = o.params.iter().all(|(p, left_out)| kept.next().is_some_and(|(q, d)| p == q && (*d || !left_out)));
    let added = n.params.iter().filter(|p| !is_old(p)).all(|p| p.1);
    // The first argument of a call needs no name.
    let first = o.params.first().is_none_or(|p| n.params.first().is_some_and(|q| p.0 == q.0));
    o.frame.is_some() && o.frame == n.frame && same && added && first
}

/// Classify every difference between `old` and `new`, sorted, breaking changes first.
pub fn diff(old: &Api, new: &Api) -> Vec<(Change, String)> {
    let mut out = Vec::new();
    for (k, o) in &old.items {
        let Some(n) = new.items.get(k) else {
            out.push((Change::Breaking, format!("{} `{k}` removed", o.kind)));
            continue;
        };
        let what = format!("{} `{k}`", o.kind);
        if o.kind != n.kind {
            out.push((Change::Breaking, format!("`{k}` changed from {} to {}", o.kind, n.kind)));
            continue;
        }
        if o.head != n.head {
            let c = if calls_keep_working(o, n) { Change::Compatible } else { Change::Breaking };
            out.push((c, format!("{what}: `{}` became `{}`", o.head, n.head)));
        }
        if o.requires != n.requires {
            if n.requires.iter().all(|r| o.requires.contains(r)) {
                out.push((Change::Compatible, format!("{what}: precondition weakened (clauses removed)")));
            } else {
                out.push((Change::Breaking, format!("{what}: precondition changed from {:?} to {:?}", o.requires, n.requires)));
            }
        }
        if o.ensures != n.ensures {
            if o.ensures.iter().all(|r| n.ensures.contains(r)) {
                out.push((Change::Compatible, format!("{what}: postcondition strengthened (clauses added)")));
            } else {
                out.push((Change::Breaking, format!("{what}: postcondition changed from {:?} to {:?}", o.ensures, n.ensures)));
            }
        }
        if o.level != n.level {
            let c = if n.level > o.level { Change::Compatible } else { Change::Breaking };
            out.push((c, format!("{what}: verification level {:?} -> {:?}", o.level, n.level)));
        }
        if o.invariants != n.invariants {
            if n.invariants.iter().all(|r| o.invariants.contains(r)) {
                out.push((Change::Compatible, format!("{what}: invariant clauses removed")));
            } else {
                out.push((Change::Breaking, format!("{what}: invariant changed from {:?} to {:?}", o.invariants, n.invariants)));
            }
        }
        let member = match o.kind {
            "record" => "field",
            "enum" => "variant",
            "trait" => "member",
            _ => "handler",
        };
        for (m, ot) in &o.members {
            match n.members.get(m) {
                None => out.push((Change::Breaking, format!("{what}: {member} `{m}` removed"))),
                Some(nt) if nt != ot => {
                    // A field may get a default value, or another one.
                    let ty = |t: &str| t.split(" = ").next().unwrap_or_default().to_string();
                    let c = if o.kind == "record" && nt.contains(" = ") && ty(nt) == ty(ot) { Change::Compatible } else { Change::Breaking };
                    out.push((c, format!("{what}: {member} `{m}` changed from `{ot}` to `{nt}`")))
                }
                _ => {}
            }
        }
        for (m, t) in n.members.iter().filter(|(m, _)| !o.members.contains_key(*m)) {
            // New handlers and fields with a default value only add; other new fields, variants
            // and trait members break construction, exhaustive matches and implementations.
            let adds = o.kind == "actor" || o.kind == "record" && t.contains(" = ");
            let c = if adds { Change::Compatible } else { Change::Breaking };
            out.push((c, format!("{what}: {member} `{m}` added")));
        }
    }
    for (k, n) in new.items.iter().filter(|(k, _)| !old.items.contains_key(*k)) {
        out.push((Change::Compatible, format!("added {} `{k}`", n.kind)));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    out
}

/// The overall change.
pub fn level(changes: &[(Change, String)]) -> Change {
    changes.iter().map(|c| c.0).max().unwrap_or(Change::None)
}

/// The smallest version bump semver needs for `change` from version `old`.
pub fn required_bump(old: (u64, u64, u64), change: Change) -> &'static str {
    match (change, old.0) {
        (Change::Breaking, 0) => "minor (a breaking change in 0.x)",
        (Change::Breaking, _) => "major",
        (Change::Compatible, 0) => "patch (an addition in 0.x)",
        (Change::Compatible, _) => "minor",
        (Change::None, _) => "patch",
    }
}

/// Does going from `old` to `new` respect semver for `change`?
pub fn bump_ok(old: (u64, u64, u64), new: (u64, u64, u64), change: Change) -> bool {
    let (o, n) = (old, new);
    match change {
        _ if n < o => false,
        Change::Breaking if o.0 == 0 => (n.0, n.1) > (o.0, o.1),
        Change::Breaking => n.0 > o.0,
        Change::Compatible if o.0 == 0 => n > o,
        Change::Compatible => (n.0, n.1) > (o.0, o.1),
        Change::None => true,
    }
}

/// `mizan pkg check-version`: M0124 when the version in `new`'s manifest is too small a bump.
pub fn check_version(sm: &mut SourceMap, old: &Api, new: &Api, new_dir: &Path, changes: &[(Change, String)]) -> Result<String, Diagnostic> {
    let (ov, nv) = (parse_version(&old.manifest.version).unwrap_or_default(), parse_version(&new.manifest.version).unwrap_or_default());
    let c = level(changes);
    let what = match c {
        Change::Breaking => "a breaking change",
        Change::Compatible => "a compatible addition",
        Change::None => "no API change",
    };
    if bump_ok(ov, nv, c) {
        return Ok(format!("ok: {} -> {} fits {what}", old.manifest.version, new.manifest.version));
    }
    let mpath = new_dir.join("mizan.toml");
    let text = std::fs::read_to_string(&mpath).unwrap_or_default();
    let line = text.lines().position(|l| l.trim_start().starts_with("version")).unwrap_or(0);
    let f = sm.add(&mpath.display().to_string(), &text);
    let first = changes.iter().find(|x| x.0 == c).map(|x| x.1.clone()).unwrap_or_default();
    let msg = if nv < ov {
        format!("version {} is lower than the previous {}", new.manifest.version, old.manifest.version)
    } else {
        format!("version {} -> {} is too small for {what} ({first}): semver requires a {} bump", old.manifest.version, new.manifest.version, required_bump(ov, c))
    };
    Err(Diagnostic::new("M0124", line_span(f, &text, line), msg).with_note("`mizan pkg diff-api <old> <new>` lists every change"))
}
