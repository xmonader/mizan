//! Running the front end for an editor and indexing the result: every definition (items,
//! members, parameters, locals) with its name span, and every use resolved to one, so the
//! server can answer hover, definition, references, symbols, completion and rename.
use mizan_check::names::plain;
use mizan_check::{Annotations, CheckOutput, Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fn,
    Method,
    Handler,
    Record,
    Enum,
    Variant,
    Field,
    Alias,
    Trait,
    Actor,
    Impl,
    Test,
    Local,
    Param,
}

impl Kind {
    pub fn is_type(self) -> bool {
        matches!(self, Kind::Record | Kind::Enum | Kind::Alias | Kind::Trait | Kind::Actor)
    }
}

/// A byte range in one file of the analysis' source map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Loc {
    pub file: u16,
    pub start: u32,
    pub end: u32,
}

impl Loc {
    pub fn of(s: Span) -> Loc {
        Loc { file: s.file, start: s.start, end: s.end.max(s.start) }
    }
    pub fn contains(&self, file: u16, off: usize) -> bool {
        self.file == file && self.start as usize <= off && off <= self.end as usize
    }
    pub fn width(&self) -> u32 {
        self.end - self.start
    }
}

#[derive(Clone, Debug)]
pub struct Sym {
    pub name: String,
    pub kind: Kind,
    /// The name at the definition.
    pub def: Loc,
    /// The whole definition.
    pub full: Loc,
    /// Signature or definition text shown on hover.
    pub detail: String,
    /// Owning type, trait or actor of a member.
    pub container: Option<String>,
    pub parent: Option<usize>,
    pub module: usize,
    /// For locals and parameters: the byte range of their file where they are in scope.
    pub scope: Option<(u32, u32)>,
    pub ty: Option<Ty>,
}

#[derive(Default)]
pub struct Index {
    pub syms: Vec<Sym>,
    /// Every use and definition site, resolved to a symbol.
    pub refs: Vec<(Loc, usize)>,
    /// Every expression, for types under the cursor.
    pub exprs: Vec<(Loc, NodeId)>,
    /// The other names that each module gives to what it imports, by internal name.
    pub aliases: Vec<HashMap<String, String>>,
    /// Items each module can name: the prelude, its imports and its own items.
    pub visible: Vec<HashMap<String, usize>>,
    /// Members keyed by (type, trait or actor name; or `Enum.Variant`) and member name.
    pub members: HashMap<(String, String), usize>,
    pub mod_files: Vec<u16>,
}

pub struct Analysis {
    pub sm: SourceMap,
    pub mods: Vec<Module>,
    pub out: CheckOutput,
    pub diags: Vec<Diagnostic>,
    /// Whether the type checker ran (no parse, manifest or import errors).
    pub checked: bool,
    pub root: Option<PathBuf>,
    pub index: Index,
    /// Every macro use that expanded, with its expansion.
    pub expansions: Vec<mizan_check::Expansion>,
}

/// Analyze one file that is not part of a project. `name` becomes its source-map name.
pub fn analyze_file(name: &str, text: &str) -> Analysis {
    let mut sm = SourceMap::default();
    let (mods, mut diags) = mizan_check::parse_program(&mut sm, name, text);
    let expansions = mizan_check::expansions();
    let checked = diags.is_empty();
    let mut out = CheckOutput::default();
    if checked {
        let (o, d) = mizan_check::check(&mods);
        out = o;
        diags.extend(d);
    }
    let names = vec!["prelude".to_string(), mods[1].name.as_ref().map(|n| n.join(".")).unwrap_or_default()];
    Analysis { expansions, ..build(sm, mods, names, out, diags, checked, None) }
}

/// Analyze the project in `root`, with open buffers in `overlay` replacing files on disk.
pub fn analyze_project(root: &Path, overlay: &HashMap<PathBuf, String>) -> Analysis {
    let mut sm = SourceMap::default();
    let (p, mut diags) = mizan_check::project::load_with(&mut sm, root, overlay);
    let expansions = mizan_check::expansions();
    let checked = diags.is_empty();
    let mut out = CheckOutput::default();
    if checked {
        let (o, d) = mizan_check::project::check_project(&p);
        out = o;
        diags.extend(d);
    }
    Analysis { expansions, ..build(sm, p.modules, p.names, out, diags, checked, Some(root.to_path_buf())) }
}

impl Analysis {
    /// The innermost macro use at `off`, and whether `off` is on its name (`name!` or `@name`).
    pub fn expansion_at(&self, file: u16, off: usize) -> Option<(&mizan_check::Expansion, bool)> {
        let e = self.expansions.iter().filter(|e| Loc::of(e.span).contains(file, off)).min_by_key(|e| e.span.end - e.span.start)?;
        let on_name = e.name_span.file == file && (e.span.start as usize) <= off && off <= e.name_span.end as usize + 1;
        Some((e, on_name))
    }

    pub fn file_id(&self, name: &str) -> Option<u16> {
        self.sm.files.iter().rposition(|f| f.name == name).map(|i| i as u16)
    }

    /// Module index of a file.
    pub fn module_of(&self, file: u16) -> Option<usize> {
        self.index.mod_files.iter().position(|&f| f == file)
    }

    /// Whether any user module has `@total`/`@proved` code. Imported std modules (loaded as
    /// `<std.name>`) do not count: a file that only uses them does not start the verifier.
    pub fn has_verified(&self) -> bool {
        let imported_std = |i: usize| self.index.mod_files.get(i).and_then(|&f| self.sm.files.get(f as usize)).is_some_and(|f| f.name.starts_with("<std."));
        self.mods.iter().enumerate().skip(1).any(|(i, m)| !imported_std(i) && (
            m.level.is_some()
                || m.items.iter().any(|it| match &it.kind {
                    ItemKind::Fn(f) => f.level.is_some(),
                    ItemKind::Impl(im) => im.methods.iter().any(|f| f.level.is_some()),
                    _ => false,
                })
        ))
    }

    /// The innermost resolved name at `off`.
    pub fn ref_at(&self, file: u16, off: usize) -> Option<(Loc, usize)> {
        let mut best: Option<(Loc, usize)> = None;
        for &(l, s) in &self.index.refs {
            if l.contains(file, off) && best.is_none_or(|(b, _)| l.width() <= b.width()) {
                best = Some((l, s));
            }
        }
        best
    }

    /// The innermost typed expression at `off`.
    pub fn expr_at(&self, file: u16, off: usize) -> Option<(Loc, &Ty)> {
        let mut best: Option<(Loc, &Ty)> = None;
        for (l, id) in &self.index.exprs {
            if let Some(t) = self.out.ann.types.get(id) {
                if l.contains(file, off) && best.is_none_or(|(b, _)| l.width() <= b.width()) {
                    best = Some((*l, t));
                }
            }
        }
        best
    }

    /// The innermost typed expression ending exactly at `off` (the receiver before a `.`).
    pub fn expr_ending_at(&self, file: u16, off: usize) -> Option<(Loc, NodeId)> {
        let mut best: Option<(Loc, NodeId)> = None;
        for &(l, id) in &self.index.exprs {
            if l.file == file && l.end as usize == off && self.out.ann.types.contains_key(&id) && best.is_none_or(|(b, _)| l.width() < b.width()) {
                best = Some((l, id));
            }
        }
        best
    }

    /// Whether the module of `file` gave `name` to something that it imports.
    pub fn is_alias(&self, file: u16, name: &str) -> bool {
        self.module_of(file).and_then(|m| self.index.aliases.get(m)).is_some_and(|x| x.values().any(|n| n == name))
    }

    /// Members of the named type, trait, actor or enum.
    pub fn members_of(&self, owner: &str) -> Vec<usize> {
        let mut v: Vec<usize> = self.index.members.iter().filter(|((o, _), _)| o == owner).map(|(_, &s)| s).collect();
        v.sort_unstable();
        v
    }

    pub fn text(&self, file: u16) -> &str {
        &self.sm.file(file).text
    }
}

pub fn type_name(t: &Ty) -> Option<&str> {
    match t {
        Ty::Named(n, _) | Ty::ActorInit(n) => Some(n),
        _ => None,
    }
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The first whole-word occurrence of `name` inside `s`, or the start of `s`.
/// The declaration of `name`, which stands in the text without its module.
fn find_word(text: &str, s: Span, name: &str) -> Loc {
    let name = plain(name);
    let (a, b) = (s.start as usize, (s.end as usize).min(text.len()));
    let hay = text.get(a..b).unwrap_or("");
    let bytes = hay.as_bytes();
    let mut from = 0;
    while let Some(i) = hay.get(from..).and_then(|h| h.find(name)) {
        let i = from + i;
        let j = i + name.len();
        if (i == 0 || !is_ident(bytes[i - 1])) && (j >= bytes.len() || !is_ident(bytes[j])) {
            return Loc { file: s.file, start: (a + i) as u32, end: (a + j) as u32 };
        }
        from = j;
    }
    Loc { file: s.file, start: s.start, end: s.start }
}

fn snippet(text: &str, s: Span, max_lines: usize) -> String {
    let t = text.get(s.start as usize..(s.end as usize).min(text.len())).unwrap_or("");
    let lines: Vec<&str> = t.lines().collect();
    if lines.len() > max_lines {
        format!("{}\n  ...", lines[..max_lines].join("\n"))
    } else {
        t.trim_end().to_string()
    }
}

/// `fn name(params) -> Ret` with its level and contract clauses: the text before the body.
fn fn_sig(text: &str, f: &FnDecl) -> String {
    let end = f.body.as_ref().map(|b| b.span.start).unwrap_or(f.span.end);
    let s = text.get(f.span.start as usize..end as usize).map(|s| s.trim_end().trim_end_matches('=').trim_end().to_string());
    let s = s.filter(|s| !s.is_empty()).unwrap_or_else(|| format!("fn {}", f.name));
    if f.is_pub && !s.starts_with("pub") {
        format!("pub {s}")
    } else {
        s
    }
}

fn module_file(m: &Module, fallback: u16) -> u16 {
    if m.name.is_some() {
        return m.name_span.file;
    }
    m.items.first().map(|it| it.span.file).or_else(|| m.imports.first().map(|i| i.span.file)).unwrap_or(fallback)
}

struct Builder<'a> {
    ix: Index,
    sm: &'a SourceMap,
    tables: Vec<HashMap<String, usize>>,
}

impl Builder<'_> {
    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, name: &str, kind: Kind, def: Loc, full: Span, detail: String, container: Option<&str>, parent: Option<usize>, module: usize) -> usize {
        self.ix.syms.push(Sym {
            name: name.to_string(),
            kind,
            def,
            full: Loc::of(full),
            detail,
            container: container.map(str::to_string),
            parent,
            module,
            scope: None,
            ty: None,
        });
        let i = self.ix.syms.len() - 1;
        if def.end > def.start {
            self.ix.refs.push((def, i));
        }
        if let Some(c) = container {
            self.ix.members.entry((c.to_string(), name.to_string())).or_insert(i);
        }
        i
    }

    fn top(&mut self, mi: usize, name: &str, i: usize) {
        self.tables[mi].entry(name.to_string()).or_insert(i);
    }

    fn fields(&mut self, text: &str, fs: &[Field], owner: &str, parent: usize, mi: usize) {
        for f in fs {
            let def = find_word(text, f.span, &f.name);
            let detail = format!("{owner}.{}", snippet(text, f.span, 1));
            self.add(&f.name, Kind::Field, def, f.span, detail, Some(owner), Some(parent), mi);
        }
    }

    fn declare(&mut self, mi: usize, m: &Module) {
        let text: &str = &self.sm.file(self.ix.mod_files[mi]).text;
        for it in &m.items {
            match &it.kind {
                ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
                // The value of a parameter or field, which nothing names.
                ItemKind::Fn(f) if mizan_check::is_default(&f.name) => {}
                ItemKind::Fn(f) => {
                    let i = self.add(&f.name, Kind::Fn, Loc::of(f.name_span), it.span, fn_sig(text, f), None, None, mi);
                    self.top(mi, &f.name, i);
                }
                ItemKind::Record(r) => {
                    let i = self.add(&r.name, Kind::Record, find_word(text, it.span, &r.name), it.span, snippet(text, it.span, 30), None, None, mi);
                    self.top(mi, &r.name, i);
                    self.fields(text, &r.fields, &r.name, i, mi);
                }
                ItemKind::Enum(e) => {
                    let i = self.add(&e.name, Kind::Enum, find_word(text, it.span, &e.name), it.span, snippet(text, it.span, 30), None, None, mi);
                    self.top(mi, &e.name, i);
                    for v in &e.variants {
                        let detail = format!("{}.{}", e.name, snippet(text, v.span, 3));
                        let vi = self.add(&v.name, Kind::Variant, find_word(text, v.span, &v.name), v.span, detail, Some(&e.name), Some(i), mi);
                        self.fields(text, &v.fields, &format!("{}.{}", e.name, v.name), vi, mi);
                    }
                }
                ItemKind::Alias(a) => {
                    let i = self.add(&a.name, Kind::Alias, find_word(text, it.span, &a.name), it.span, snippet(text, it.span, 10), None, None, mi);
                    self.top(mi, &a.name, i);
                }
                ItemKind::Trait(t) => {
                    let i = self.add(&t.name, Kind::Trait, find_word(text, it.span, &t.name), it.span, snippet(text, it.span, 30), None, None, mi);
                    self.top(mi, &t.name, i);
                    for f in &t.methods {
                        self.add(&f.name, Kind::Method, Loc::of(f.name_span), f.span, fn_sig(text, f), Some(&t.name), Some(i), mi);
                    }
                }
                ItemKind::Impl(im) => {
                    let tn = match &im.target.kind {
                        TypeKind::Named(n, _) => n.clone(),
                        _ => "?".to_string(),
                    };
                    let label = match &im.trait_name {
                        Some((t, _)) => {
                            let args: Vec<&str> = im.trait_args.iter().map(|a| &text[a.span.start as usize..a.span.end as usize]).collect();
                            let args = if args.is_empty() { String::new() } else { format!("[{}]", args.join(", ")) };
                            format!("impl {t}{args} for {tn}")
                        }
                        None => format!("impl {tn}"),
                    };
                    let head = Loc { file: it.span.file, start: it.span.start, end: it.span.start };
                    let i = self.add(&label, Kind::Impl, head, it.span, label.clone(), None, None, mi);
                    for f in &im.methods {
                        self.add(&f.name, Kind::Method, Loc::of(f.name_span), f.span, fn_sig(text, f), Some(&tn), Some(i), mi);
                    }
                }
                ItemKind::Test(t) => {
                    let head = Loc { file: it.span.file, start: it.span.start, end: it.span.start };
                    self.add(&t.name, Kind::Test, head, it.span, format!("test \"{}\"", t.name), None, None, mi);
                }
                ItemKind::Actor(a) => {
                    let i = self.add(&a.name, Kind::Actor, find_word(text, it.span, &a.name), it.span, snippet(text, it.span, 12), None, None, mi);
                    self.top(mi, &a.name, i);
                    for f in &a.fields {
                        let detail = format!("{}.{}", a.name, snippet(text, f.span, 1));
                        self.add(&f.name, Kind::Field, find_word(text, f.span, &f.name), f.span, detail, Some(&a.name), Some(i), mi);
                    }
                    for h in &a.handlers {
                        self.add(&h.name, Kind::Handler, Loc::of(h.name_span), h.span, fn_sig(text, h), Some(&a.name), Some(i), mi);
                    }
                }
            }
        }
    }

    /// Own items, plus variants of own enums where no item has the name.
    fn own_variants(&mut self, mi: usize) {
        let vs: Vec<(String, usize)> = self.ix.syms.iter().enumerate().filter(|(_, s)| s.module == mi && s.kind == Kind::Variant).map(|(i, s)| (s.name.clone(), i)).collect();
        for (n, i) in vs {
            self.top(mi, &n, i);
        }
    }

    fn variants_of(&self, enum_name: &str) -> Vec<(String, usize)> {
        self.ix.syms.iter().enumerate().filter(|(_, s)| s.kind == Kind::Variant && s.container.as_deref() == Some(enum_name)).map(|(i, s)| (s.name.clone(), i)).collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn build(sm: SourceMap, mods: Vec<Module>, names: Vec<String>, out: CheckOutput, diags: Vec<Diagnostic>, checked: bool, root: Option<PathBuf>) -> Analysis {
    let mut b = Builder { ix: Index::default(), sm: &sm, tables: vec![HashMap::new(); mods.len()] };
    b.ix.mod_files = mods.iter().enumerate().map(|(i, m)| module_file(m, i as u16)).collect();
    for (mi, m) in mods.iter().enumerate() {
        b.declare(mi, m);
    }
    for mi in 0..mods.len() {
        b.own_variants(mi);
    }
    let mod_index: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    // Visible names per module, and references from import lists.
    for (mi, m) in mods.iter().enumerate() {
        let mut vis = if mi == 0 { HashMap::new() } else { b.tables[0].clone() };
        let mut aliases = HashMap::new();
        for imp in &m.imports {
            let Some(&t) = mod_index.get(imp.path.join(".").as_str()) else { continue };
            for ImportName { name: n, span: sp, alias } in &imp.names {
                if let Some(&s) = b.tables[t].get(n) {
                    b.ix.refs.push((Loc::of(*sp), s));
                    if let Some((new, sp)) = alias {
                        b.ix.refs.push((Loc::of(*sp), s));
                        aliases.insert(n.clone(), new.clone());
                    }
                    vis.insert(n.clone(), s);
                    if b.ix.syms[s].kind == Kind::Enum {
                        for (vn, vi) in b.variants_of(n) {
                            vis.entry(vn).or_insert(vi);
                        }
                    }
                }
            }
        }
        for (k, v) in &b.tables[mi] {
            vis.insert(k.clone(), *v);
        }
        b.ix.visible.push(vis);
        b.ix.aliases.push(aliases);
    }
    let mut ix = b.ix;
    for (mi, m) in mods.iter().enumerate() {
        let file = ix.mod_files[mi];
        let (vis, aliases) = (ix.visible[mi].clone(), ix.aliases[mi].clone());
        let mut w = Walker { ix: &mut ix, ann: &out.ann, text: &sm.file(file).text, vis, aliases, scopes: Vec::new(), module: mi, let_end: None };
        w.module(m);
    }
    Analysis { sm, mods, out, diags, checked, root, index: ix, expansions: Vec::new() }
}

struct Walker<'a> {
    ix: &'a mut Index,
    ann: &'a Annotations,
    text: &'a str,
    vis: HashMap<String, usize>,
    aliases: HashMap<String, String>,
    scopes: Vec<Vec<(String, usize)>>,
    module: usize,
    let_end: Option<u32>,
}

impl Walker<'_> {
    fn lookup(&self, n: &str) -> Option<usize> {
        for s in self.scopes.iter().rev() {
            if let Some((_, i)) = s.iter().rev().find(|(k, _)| k == n) {
                return Some(*i);
            }
        }
        self.vis.get(n).copied()
    }

    /// Where `name` stands in `area`, under the name that this module gave it when it imported it.
    fn word(&self, area: Span, name: &str) -> Loc {
        let alias = self.aliases.get(name).map(|a| find_word(self.text, area, a)).filter(|l| l.width() > 0);
        alias.unwrap_or_else(|| find_word(self.text, area, name))
    }

    fn r(&mut self, l: Loc, s: usize) {
        self.ix.refs.push((l, s));
    }

    fn member(&self, owner: &str, name: &str) -> Option<usize> {
        self.ix.members.get(&(owner.to_string(), name.to_string())).copied()
    }

    fn bind(&mut self, name: &str, area: Span, scope: Span, ty: Option<Ty>, kind: Kind, detail: String) {
        // The hidden local of `e as dyn Trait` is not a name the user wrote.
        if name == mizan_syntax::ast::AS_DYN {
            return;
        }
        let def = find_word(self.text, area, name);
        // A `let` binding is in scope after its statement.
        let from = self.let_end.unwrap_or(def.start);
        self.ix.syms.push(Sym {
            name: name.to_string(),
            kind,
            def,
            full: Loc::of(area),
            detail,
            container: None,
            parent: None,
            module: self.module,
            scope: Some((from.max(def.start), scope.end)),
            ty,
        });
        let i = self.ix.syms.len() - 1;
        self.r(def, i);
        if let Some(s) = self.scopes.last_mut() {
            s.push((name.to_string(), i));
        }
    }

    fn param(&mut self, p: &Param, scope: Span) {
        let detail = snippet(self.text, p.span, 1);
        let ty = p.ty.as_ref().and_then(|t| self.vis.get(type_head(t)).map(|_| Ty::named(type_head(t))));
        self.bind(&p.name, p.span, scope, ty, Kind::Param, detail);
        if let Some(t) = &p.ty {
            self.ty(t);
        }
    }

    fn ty(&mut self, t: &TypeExpr) {
        match &t.kind {
            TypeKind::Named(n, args) => {
                if let Some(&s) = self.vis.get(n) {
                    if self.ix.syms[s].kind.is_type() {
                        let l = self.word(t.span, n);
                        if l.width() > 0 {
                            self.r(l, s);
                        }
                    }
                }
                for a in args {
                    self.ty(a);
                }
            }
            TypeKind::Tuple(ts) => ts.iter().for_each(|x| self.ty(x)),
            TypeKind::Fn(ps, r) => {
                ps.iter().for_each(|x| self.ty(x));
                self.ty(r);
            }
            TypeKind::Dyn(tr) => self.trait_ref(tr),
            TypeKind::Macro(_) => {}
        }
    }

    fn trait_ref(&mut self, tr: &TraitRef) {
        if let Some(&s) = self.vis.get(&tr.name) {
            let l = self.word(tr.span, &tr.name);
            if l.width() > 0 {
                self.r(l, s);
            }
        }
        tr.types().for_each(|t| self.ty(t));
    }

    fn generics(&mut self, gs: &[Generic]) {
        gs.iter().flat_map(|g| &g.bounds).for_each(|b| self.trait_ref(b));
    }

    fn pat(&mut self, p: &Pattern, scope: Span) {
        self.pat_in(p, scope, false);
    }

    /// `again`: a later alternative of an or-pattern, whose names are the first one's.
    fn pat_in(&mut self, p: &Pattern, scope: Span, again: bool) {
        match &p.kind {
            PatKind::Or(ps) => {
                for (i, x) in ps.iter().enumerate() {
                    self.pat_in(x, scope, again || i > 0);
                }
            }
            PatKind::Bind(n) if again => {
                if let Some(i) = self.lookup(n) {
                    let l = find_word(self.text, p.span, n);
                    self.r(l, i);
                }
            }
            PatKind::Bind(n) => {
                let ty = self.ann.types.get(&p.id).cloned();
                self.bind(n, p.span, scope, ty, Kind::Local, String::new());
            }
            PatKind::Tuple(ps) => ps.iter().for_each(|x| self.pat_in(x, scope, again)),
            PatKind::Variant { qual, name, fields, positional, .. } => {
                let s = match qual {
                    Some(q) => self.member(q, name),
                    None => self.vis.get(name).copied(),
                };
                let dot = |t: &str| t.find('.').map_or(0, |i| i as u32 + 1);
                let skip = if qual.is_some() { self.text.get(p.span.start as usize..).map_or(0, dot) } else { 0 };
                let area = Span { start: (p.span.start + skip).min(p.span.end), ..p.span };
                if let Some(s) = s {
                    let l = self.word(area, name);
                    if l.width() > 0 {
                        self.r(l, s);
                    }
                }
                let owner = s.map(|s| {
                    let sy = &self.ix.syms[s];
                    match &sy.container {
                        Some(c) if sy.kind == Kind::Variant => format!("{c}.{}", sy.name),
                        _ => sy.name.clone(),
                    }
                });
                for f in fields {
                    if let Some(fs) = owner.as_ref().and_then(|o| self.member(o, &f.name)) {
                        let l = find_word(self.text, f.span, &f.name);
                        if l.width() > 0 {
                            self.r(l, fs);
                        }
                    }
                    self.pat_in(&f.pat, scope, again);
                }
                positional.iter().for_each(|x| self.pat_in(x, scope, again));
            }
            PatKind::Wild | PatKind::Int(_) | PatKind::Str(_) | PatKind::Bool(_) | PatKind::Range(..) | PatKind::Macro(_) => {}
        }
    }

    /// The member `name` of the value or type named by `recv`.
    fn member_of(&self, recv: &Expr, name: &str) -> Option<usize> {
        if let ExprKind::Ident(n) = &recv.applied().kind {
            if let Some(i) = self.lookup(n) {
                let s = &self.ix.syms[i];
                if s.kind.is_type() {
                    if let Some(m) = self.member(&s.name, name) {
                        return Some(m);
                    }
                }
            }
        }
        let tn = type_name(self.ann.types.get(&recv.id)?)?;
        self.member(tn, name)
    }

    fn args(&mut self, args: &[Arg]) {
        for a in args {
            self.expr(&a.value);
        }
    }

    fn expr(&mut self, e: &Expr) {
        self.ix.exprs.push((Loc::of(e.span), e.id));
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Continue | ExprKind::MacroCall(_) | ExprKind::Quote(_) => {}
            ExprKind::Ident(n) => {
                if let Some(s) = self.lookup(n) {
                    let l = self.word(e.span, n);
                    if l.width() > 0 {
                        self.r(l, s);
                    }
                }
            }
            ExprKind::Str(segs) => {
                for s in segs {
                    if let StrSeg::Expr(x) = s {
                        self.expr(x);
                    }
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().for_each(|x| self.expr(x)),
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Loop(x) | ExprKind::TypeArgs { callee: x, .. } => self.expr(x),
            ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } | ExprKind::Index { recv: a, index: b } => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Field { recv, name, name_span } => {
                self.expr(recv);
                if let Some(s) = self.member_of(recv, name) {
                    self.r(Loc::of(*name_span), s);
                }
            }
            ExprKind::MethodCall { recv, name, name_span, args } => {
                self.expr(recv);
                let target = match self.ann.res.get(&e.id) {
                    Some(Res::Method { self_ty, name, .. }) => type_name(self_ty).and_then(|t| self.member(t, name)),
                    Some(Res::Send(h) | Res::Ask(h)) => {
                        let actor = self.ann.types.get(&recv.id).and_then(type_name).map(str::to_string);
                        if let (Some(a), Some(Arg { value: Expr { kind: ExprKind::Call { callee, args: inner, .. }, id, span }, .. })) = (actor, args.first()) {
                            self.ix.exprs.push((Loc::of(*span), *id));
                            if let Some(hs) = self.member(&a, h) {
                                self.r(Loc::of(callee.span), hs);
                            }
                            self.args(inner);
                            self.args(&args[1..]);
                            return;
                        }
                        None
                    }
                    _ => self.member_of(recv, name),
                };
                if let Some(s) = target {
                    self.r(Loc::of(*name_span), s);
                }
                self.args(args);
            }
            ExprKind::Call { callee, args, .. } => {
                self.expr(callee);
                let owner = match &callee.kind {
                    ExprKind::Ident(n) => self.lookup(n).and_then(|s| {
                        let sy = &self.ix.syms[s];
                        match sy.kind {
                            Kind::Record => Some(sy.name.clone()),
                            Kind::Variant => sy.container.as_ref().map(|c| format!("{c}.{}", sy.name)),
                            _ => None,
                        }
                    }),
                    _ => None,
                };
                for a in args {
                    if let (Some(o), Some((n, sp))) = (&owner, &a.name) {
                        if let Some(fs) = self.member(o, n) {
                            self.r(Loc::of(*sp), fs);
                        }
                    }
                    self.expr(&a.value);
                }
            }
            ExprKind::With { recv, updates } => {
                self.expr(recv);
                let tn = self.ann.types.get(&recv.id).and_then(type_name).map(str::to_string);
                for u in updates {
                    match u {
                        Update::Field(n, sp, v) => {
                            if let Some(fs) = tn.as_ref().and_then(|t| self.member(t, n)) {
                                self.r(Loc::of(*sp), fs);
                            }
                            self.expr(v);
                        }
                        Update::Key(k, v) => {
                            self.expr(k);
                            self.expr(v);
                        }
                    }
                }
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.expr(then);
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut);
                for a in arms {
                    self.scopes.push(Vec::new());
                    self.pat(&a.pat, a.span);
                    if let Some(g) = &a.guard {
                        self.expr(g);
                    }
                    self.expr(&a.body);
                    self.scopes.pop();
                }
            }
            ExprKind::Block(stmts) => {
                self.scopes.push(Vec::new());
                for s in stmts {
                    match &s.kind {
                        StmtKind::Let { pat, ty, value, .. } => {
                            if let Some(v) = value {
                                self.expr(v);
                            }
                            if let Some(t) = ty {
                                self.ty(t);
                            }
                            self.let_end = Some(s.span.end);
                            self.pat(pat, e.span);
                            self.let_end = None;
                        }
                        StmtKind::Assign { target, value, .. } => {
                            self.expr(target);
                            self.expr(value);
                        }
                        StmtKind::Expr(x) | StmtKind::Assert(x) => self.expr(x),
                    }
                }
                self.scopes.pop();
            }
            ExprKind::Lambda { params, ret, body } => {
                self.scopes.push(Vec::new());
                for p in params {
                    self.param(p, e.span);
                }
                if let Some(r) = ret {
                    self.ty(r);
                }
                self.expr(body);
                self.scopes.pop();
            }
            ExprKind::While { cond, invariants, decreases, body } => {
                self.expr(cond);
                invariants.iter().for_each(|x| self.expr(x));
                if let Some(d) = decreases {
                    self.expr(d);
                }
                self.expr(body);
            }
            ExprKind::For { pat, iter, body } => {
                self.expr(iter);
                self.scopes.push(Vec::new());
                self.pat(pat, e.span);
                self.expr(body);
                self.scopes.pop();
            }
            ExprKind::Break(x) | ExprKind::Return(x) => {
                if let Some(x) = x {
                    self.expr(x);
                }
            }
            ExprKind::Scope { deadline, param, body } => {
                if let Some(d) = deadline {
                    self.expr(d);
                }
                self.scopes.push(Vec::new());
                self.bind(&param.0, param.1, e.span, None, Kind::Local, String::new());
                self.expr(body);
                self.scopes.pop();
            }
            ExprKind::Quant { var, iter, body, .. } => {
                self.expr(iter);
                self.scopes.push(Vec::new());
                self.bind(&var.0, var.1, e.span, None, Kind::Local, String::new());
                self.expr(body);
                self.scopes.pop();
            }
            ExprKind::Channel { elem, capacity } => {
                self.ty(elem);
                self.expr(capacity);
            }
            ExprKind::Select { arms } => {
                for a in arms {
                    match &a.kind {
                        SelectKind::Recv { pat, chan } => {
                            self.expr(chan);
                            self.scopes.push(Vec::new());
                            self.pat(pat, a.span);
                            self.expr(&a.body);
                            self.scopes.pop();
                        }
                        SelectKind::After(d) => {
                            self.expr(d);
                            self.expr(&a.body);
                        }
                        SelectKind::Closed => self.expr(&a.body),
                    }
                }
            }
        }
    }

    fn func(&mut self, f: &FnDecl) {
        self.generics(&f.generics);
        self.scopes.push(Vec::new());
        for p in &f.params {
            self.param(p, f.span);
        }
        if let Some(r) = &f.ret {
            self.ty(r);
        }
        f.requires.iter().chain(&f.ensures).for_each(|x| self.expr(x));
        if let Some(d) = &f.decreases {
            self.expr(d);
        }
        if let Some(b) = &f.body {
            self.expr(b);
        }
        self.scopes.pop();
    }

    /// Bring the members of `owner` into scope as plain names (record invariants, actor bodies).
    fn member_scope(&mut self, owner: &str) {
        let ms: Vec<(String, usize)> = self.ix.members.iter().filter(|((o, _), &s)| o == owner && self.ix.syms[s].kind == Kind::Field).map(|((_, n), &s)| (n.clone(), s)).collect();
        self.scopes.push(ms);
    }

    fn module(&mut self, m: &Module) {
        for it in &m.items {
            match &it.kind {
                ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
                ItemKind::Fn(f) => self.func(f),
                ItemKind::Record(r) => {
                    self.generics(&r.generics);
                    r.fields.iter().for_each(|f| self.ty(&f.ty));
                    self.member_scope(&r.name);
                    r.invariants.iter().for_each(|x| self.expr(x));
                    self.scopes.pop();
                }
                ItemKind::Enum(e) => e.variants.iter().flat_map(|v| &v.fields).for_each(|f| self.ty(&f.ty)),
                ItemKind::Alias(a) => match &a.kind {
                    AliasKind::Plain(t) | AliasKind::Distinct(t) => self.ty(t),
                    AliasKind::Refined { base, pred, .. } => {
                        self.ty(base);
                        if let Some(p) = pred {
                            self.expr(p);
                        }
                    }
                },
                ItemKind::Trait(t) => {
                    self.generics(&t.generics);
                    t.methods.iter().for_each(|f| self.func(f));
                    for l in &t.laws {
                        self.scopes.push(Vec::new());
                        for p in &l.params {
                            self.param(p, l.span);
                        }
                        self.expr(&l.body);
                        self.scopes.pop();
                    }
                }
                ItemKind::Impl(im) => {
                    self.generics(&im.generics);
                    if let Some((t, sp)) = &im.trait_name {
                        if let Some(&s) = self.vis.get(t) {
                            self.r(self.word(*sp, t), s);
                        }
                    }
                    im.trait_args.iter().chain(im.assoc.iter().map(|a| &a.1)).for_each(|t| self.ty(t));
                    self.ty(&im.target);
                    im.methods.iter().for_each(|f| self.func(f));
                }
                ItemKind::Test(t) => self.expr(&t.body),
                ItemKind::Actor(a) => {
                    self.member_scope(&a.name);
                    for f in &a.fields {
                        if let Some(t) = &f.ty {
                            self.ty(t);
                        }
                        self.expr(&f.init);
                    }
                    a.invariants.iter().for_each(|x| self.expr(x));
                    a.handlers.iter().for_each(|h| self.func(h));
                    self.scopes.pop();
                }
            }
        }
    }
}

fn type_head(t: &TypeExpr) -> &str {
    match &t.kind {
        TypeKind::Named(n, _) => n,
        _ => "",
    }
}

#[cfg(test)]
mod std_proof_tests {
    use super::analyze_file;

    #[test]
    fn importing_a_proved_std_module_does_not_start_the_verifier() {
        let uses = "import std.bigint.{BigInt}\n\nfn f() -> BigInt = BigInt.from(1)\n";
        let a = analyze_file("/nonexistent/uses.mz", uses);
        assert!(a.checked && !a.has_verified());
        let own = "@total fn g() -> Int = 1\n";
        assert!(analyze_file("/nonexistent/own.mz", own).has_verified());
    }
}
