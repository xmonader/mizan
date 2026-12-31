//! What `mizan doc` documents: the declarations of each module with their doc comments,
//! signatures as written, and the names in them resolved to other declarations.
use mizan_syntax::ast::*;
use mizan_syntax::doc::Comments;
use mizan_syntax::lexer::{self, Tok};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The types whose values give a program the right to act (the checker's list, without the
/// channel and scope handles).
const CAPABILITIES: &[&str] = &[
    "System", "Out", "In", "Fs", "FsRead", "Env", "Process", "Signals", "Clock", "Rng", "SecureRandom", "Foreign", "Net", "TcpListener", "TcpStream", "UdpSocket", "TlsStream",
    "TlsListener", "FileHandle",
];

/// A source file of one module, before it is documented.
pub struct Source {
    /// The full module name, unique across the documentation: `std.path`, `web.cookie`.
    pub name: String,
    pub package: String,
    /// The name that modules of the same package import it by.
    pub local: String,
    pub text: String,
    pub module: Module,
}

/// A declaration that a name in a signature or in a doc comment can link to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub module: String,
    pub anchor: String,
}

#[derive(Debug, Clone)]
pub struct Part {
    pub text: String,
    pub link: Option<Target>,
}

/// Source text with the names of other declarations linked.
pub type Code = Vec<Part>;

pub struct Member {
    pub name: String,
    pub anchor: String,
    pub code: Code,
    pub doc: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Type,
    Record,
    Enum,
    Actor,
    Trait,
    Impl,
    Fn,
    Method,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Type => "type",
            Kind::Record => "record",
            Kind::Enum => "enum",
            Kind::Actor => "actor",
            Kind::Trait => "trait",
            Kind::Impl => "impl",
            Kind::Fn => "fn",
            Kind::Method => "method",
        }
    }
}

pub struct Decl {
    pub kind: Kind,
    pub name: String,
    pub anchor: String,
    pub doc: String,
    pub code: Code,
    pub requires: Vec<Code>,
    pub ensures: Vec<Code>,
    pub decreases: Option<Code>,
    pub invariants: Vec<Code>,
    /// The capabilities a call needs, and the type that holds each one that is not a parameter
    /// itself.
    pub needs: Vec<(String, Option<String>)>,
    /// Fields and variants.
    pub members: Vec<Member>,
    /// Private fields are left out; say that there are some.
    pub hidden_fields: bool,
    pub methods: Vec<Decl>,
    /// Trait implementations of this type, or implementors of this trait.
    pub implemented: Vec<(String, Target)>,
    /// Is it part of the documented API, for the count of undocumented functions?
    pub counts: bool,
}

impl Decl {
    pub(super) fn new(kind: Kind, name: &str, anchor: String, doc: String) -> Decl {
        Decl {
            kind,
            name: name.to_string(),
            anchor,
            doc,
            code: Vec::new(),
            requires: Vec::new(),
            ensures: Vec::new(),
            decreases: None,
            invariants: Vec::new(),
            needs: Vec::new(),
            members: Vec::new(),
            hidden_fields: false,
            methods: Vec::new(),
            implemented: Vec::new(),
            counts: false,
        }
    }
}

pub struct ModuleDoc {
    pub name: String,
    pub package: String,
    pub local: String,
    pub doc: String,
    pub decls: Vec<Decl>,
    /// Names that a doc comment of this module may mention.
    pub scope: HashMap<String, Target>,
}

impl ModuleDoc {
    /// The declaration that `` `name` `` in a doc comment means: `Name`, `Name.member`,
    /// `name()` or a full module name.
    pub fn resolve(&self, name: &str, anchors: &Anchors) -> Option<Target> {
        let name = name.strip_suffix("()").unwrap_or(name);
        if anchors.contains_key(name) {
            return Some(Target { module: name.to_string(), anchor: String::new() });
        }
        if let Some(t) = self.scope.get(name) {
            return Some(t.clone());
        }
        if let Some((head, rest)) = name.split_once('.') {
            if let Some(t) = self.scope.get(head) {
                let anchor = format!("{}.{rest}", t.anchor);
                if anchors.get(&t.module).is_some_and(|a| a.contains(&anchor)) {
                    return Some(Target { module: t.module.clone(), anchor });
                }
            }
        }
        for (i, _) in name.rmatch_indices('.') {
            let (m, item) = (&name[..i], &name[i + 1..]);
            if anchors.get(m).is_some_and(|a| a.contains(item)) {
                return Some(Target { module: m.to_string(), anchor: item.to_string() });
            }
        }
        None
    }
}

/// The anchors of every module.
pub type Anchors = BTreeMap<String, BTreeSet<String>>;

pub struct Docs {
    pub modules: Vec<ModuleDoc>,
    pub anchors: Anchors,
}

fn type_name(t: &TypeExpr) -> Option<&str> {
    match &t.kind {
        TypeKind::Named(n, _) => Some(n),
        _ => None,
    }
}

fn item_name(k: &ItemKind) -> Option<&str> {
    Some(match k {
        ItemKind::Fn(f) => &f.name,
        ItemKind::Record(r) => &r.name,
        ItemKind::Enum(e) => &e.name,
        ItemKind::Alias(a) => &a.name,
        ItemKind::Trait(t) => &t.name,
        ItemKind::Actor(a) => &a.name,
        _ => return None,
    })
}

/// The item itself, under the attribute macros written on it.
fn inner(it: &Item) -> &Item {
    match &it.kind {
        ItemKind::Attr { item, .. } => inner(item),
        _ => it,
    }
}

/// Whether a top-level item belongs to the documentation: `pub` ones, or all with `private`.
fn shown(it: &Item, private: bool) -> bool {
    private || inner(it).is_pub
}

/// The names a module can write, each with the declaration it means.
fn scope_of(s: &Source, all: &HashMap<&str, &Source>, decls: &BTreeMap<String, BTreeSet<String>>) -> HashMap<String, Target> {
    let mut scope = HashMap::new();
    let add = |scope: &mut HashMap<String, Target>, local: &str, module: &str, name: &str| {
        if decls.get(module).is_some_and(|d| d.contains(name)) {
            scope.insert(local.to_string(), Target { module: module.to_string(), anchor: name.to_string() });
        }
    };
    for imp in &s.module.imports {
        let path = imp.path.join(".");
        // A module of the same package, or else `std.x` or `dependency.x`, which are full names.
        let own = format!("{}.{path}", s.package);
        let module = if all.contains_key(own.as_str()) && s.package != "std" { own } else { path };
        for n in &imp.names {
            add(&mut scope, n.local(), &module, &n.name);
        }
    }
    if let Some(own) = decls.get(&s.name) {
        for n in own {
            scope.insert(n.clone(), Target { module: s.name.clone(), anchor: n.clone() });
        }
    }
    scope
}

struct Builder<'a> {
    s: &'a Source,
    comments: Comments<'a>,
    scope: &'a HashMap<String, Target>,
    caps: &'a HashMap<Target, BTreeMap<String, String>>,
    private: bool,
}

/// The tokens of `text` with their byte ranges.
pub(super) fn tokens(text: &str) -> Vec<(Tok, usize, usize)> {
    lexer::lex(0, text).0.into_iter().map(|t| (t.tok, t.span.start as usize, t.span.end as usize)).collect()
}

/// Where the signature of the declaration that starts `text` ends: before its contracts and body.
fn signature_end(text: &str) -> usize {
    let mut depth = 0i32;
    for (tok, start, _) in tokens(text) {
        match tok {
            Tok::LParen | Tok::LBracket => depth += 1,
            Tok::RParen | Tok::RBracket => depth -= 1,
            Tok::LBrace | Tok::Eq | Tok::Requires | Tok::Ensures | Tok::Decreases if depth == 0 => return start,
            _ => {}
        }
    }
    text.len()
}

/// Remove the indentation that the lines after the first share.
fn dedent(text: &str) -> String {
    let indent = text.lines().skip(1).filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
    let mut out = Vec::new();
    for (i, l) in text.trim_end().lines().enumerate() {
        out.push(if i == 0 { l } else { &l[indent.min(l.len() - l.trim_start().len())..] });
    }
    out.join("\n")
}

impl Builder<'_> {
    fn snippet(&self, s: mizan_syntax::Span) -> &str {
        let t = &self.s.text;
        let a = (s.start as usize).min(t.len());
        &t[a..(s.end as usize).clamp(a, t.len())]
    }

    /// `text` with the type names it mentions linked. `generics` are names that are not.
    fn link(&self, text: &str, generics: &[&str]) -> Code {
        let text = dedent(text);
        let mut out: Code = Vec::new();
        let mut done = 0;
        for (tok, start, end) in tokens(&text) {
            let Tok::Ident(n) = tok else { continue };
            if !n.starts_with(|c: char| c.is_uppercase()) || generics.contains(&n.as_str()) {
                continue;
            }
            let Some(t) = self.scope.get(&n) else { continue };
            if start < done || end > text.len() {
                continue;
            }
            out.push(Part { text: text[done..start].to_string(), link: None });
            out.push(Part { text: text[start..end].to_string(), link: Some(t.clone()) });
            done = end;
        }
        out.push(Part { text: text[done..].to_string(), link: None });
        out.retain(|p| !p.text.is_empty());
        out
    }

    fn exprs(&self, es: &[Expr], generics: &[&str]) -> Vec<Code> {
        es.iter().map(|e| self.link(self.snippet(e.span), generics)).collect()
    }

    /// The capabilities a value of type `t` carries, each with the type that holds it.
    fn needs_of(&self, t: &TypeExpr, out: &mut BTreeMap<String, Option<String>>) {
        match &t.kind {
            TypeKind::Named(n, args) => {
                if CAPABILITIES.contains(&n.as_str()) {
                    out.insert(n.clone(), None);
                } else if let Some(held) = self.scope.get(n).and_then(|t| self.caps.get(t)) {
                    for c in held.keys() {
                        out.entry(c.clone()).or_insert_with(|| Some(n.clone()));
                    }
                }
                args.iter().for_each(|a| self.needs_of(a, out));
            }
            TypeKind::Tuple(ts) => ts.iter().for_each(|a| self.needs_of(a, out)),
            _ => {}
        }
    }

    fn function(&self, kind: Kind, f: &FnDecl, start: usize, anchor: String, self_ty: Option<&TypeExpr>, outer: &[&str]) -> Decl {
        let mut d = Decl::new(kind, &f.name, anchor, self.comments.above(start));
        let mut generics: Vec<&str> = f.generics.iter().map(|g| g.name.as_str()).collect();
        generics.extend(outer);
        let text = &self.s.text[start.min(self.s.text.len())..];
        d.code = self.link(&text[..signature_end(text)], &generics);
        d.requires = self.exprs(&f.requires, &generics);
        d.ensures = self.exprs(&f.ensures, &generics);
        d.decreases = f.decreases.as_ref().map(|e| self.link(self.snippet(e.span), &generics));
        let mut needs = BTreeMap::new();
        for p in &f.params {
            match (&p.ty, self_ty) {
                (Some(t), _) => self.needs_of(t, &mut needs),
                (None, Some(t)) if p.name == "self" => {
                    let mut held = BTreeMap::new();
                    self.needs_of(t, &mut held);
                    for (c, via) in held {
                        needs.entry(c).or_insert_with(|| via.or_else(|| Some("self".into())));
                    }
                }
                _ => {}
            }
        }
        d.needs = needs.into_iter().collect();
        d
    }

    fn field(&self, f: &Field, owner: &str, generics: &[&str]) -> Member {
        let start = f.span.start as usize;
        let end = f.default.as_ref().map_or(f.ty.span.end, |d| d.span.end) as usize;
        let text = self.s.text.get(start..end.max(start)).unwrap_or_default();
        Member { name: f.name.clone(), anchor: format!("{owner}.{}", f.name), code: self.link(text, generics), doc: self.comments.member(start) }
    }

    /// The declaration of a named item; `impl` blocks and tests are handled apart.
    fn item(&self, it: &Item) -> Option<Decl> {
        let item = inner(it);
        let start = item.span.start as usize;
        // The comment stands above the attributes, when there are any.
        let doc_at = it.span.start as usize;
        let name = item_name(&item.kind)?.to_string();
        let names = |g: &[Generic]| g.iter().map(|g| g.name.clone()).collect::<Vec<_>>();
        // A declaration does not link its own name.
        let header = |g: &[String]| {
            let text = &self.s.text[start.min(self.s.text.len())..];
            let generics: Vec<&str> = g.iter().chain([&name]).map(String::as_str).collect();
            self.link(&text[..signature_end(text)], &generics)
        };
        let mut d = match &item.kind {
            ItemKind::Fn(f) => {
                let mut d = self.function(Kind::Fn, f, start, name.clone(), None, &[]);
                d.counts = item.is_pub;
                d
            }
            ItemKind::Record(r) => {
                let g = names(&r.generics);
                let gs: Vec<&str> = g.iter().map(String::as_str).collect();
                let mut d = Decl::new(Kind::Record, &name, name.clone(), String::new());
                d.code = header(&g);
                d.members = r.fields.iter().filter(|f| self.private || f.is_pub).map(|f| self.field(f, &name, &gs)).collect();
                d.hidden_fields = d.members.len() < r.fields.len();
                d.invariants = self.exprs(&r.invariants, &gs);
                d
            }
            ItemKind::Enum(e) => {
                let g = names(&e.generics);
                let gs: Vec<&str> = g.iter().map(String::as_str).collect();
                let mut d = Decl::new(Kind::Enum, &name, name.clone(), String::new());
                d.code = header(&g);
                d.members = e
                    .variants
                    .iter()
                    .map(|v| {
                        let start = v.span.start as usize;
                        let mut text = v.name.clone();
                        if !v.fields.is_empty() {
                            let fields: Vec<String> = v.fields.iter().map(|f| format!("{}: {}", f.name, self.snippet(f.ty.span))).collect();
                            text = format!("{text}({})", fields.join(", "));
                        }
                        Member { name: v.name.clone(), anchor: format!("{name}.{}", v.name), code: self.link(&text, &gs), doc: self.comments.member(start) }
                    })
                    .collect();
                d
            }
            ItemKind::Alias(a) => {
                let g = names(&a.generics);
                let gs: Vec<&str> = g.iter().map(String::as_str).collect();
                let mut d = Decl::new(Kind::Type, &name, name.clone(), String::new());
                let text = self.snippet(item.span);
                d.code = self.link(text.strip_prefix("pub ").unwrap_or(text), &gs);
                d
            }
            ItemKind::Trait(t) => {
                let mut d = Decl::new(Kind::Trait, &name, name.clone(), String::new());
                let g = names(&t.generics);
                let gs: Vec<&str> = g.iter().map(String::as_str).collect();
                d.code = header(&g);
                for (a, _) in &t.assoc {
                    d.members.push(Member { name: a.clone(), anchor: format!("{name}.{a}"), code: vec![Part { text: format!("type {a}"), link: None }], doc: String::new() });
                }
                for m in &t.methods {
                    let mut md = self.function(Kind::Method, m, m.span.start as usize, format!("{name}.{}", m.name), None, &gs);
                    md.counts = item.is_pub;
                    d.methods.push(md);
                }
                for l in &t.laws {
                    let start = l.span.start as usize;
                    d.members.push(Member { name: l.name.clone(), anchor: format!("{name}.law.{}", l.name), code: self.link(self.snippet(l.span), &gs), doc: self.comments.above(start) });
                }
                d
            }
            ItemKind::Actor(a) => {
                let mut d = Decl::new(Kind::Actor, &name, name.clone(), String::new());
                d.code = header(&[]);
                d.invariants = self.exprs(&a.invariants, &[]);
                for m in &a.handlers {
                    let mut md = self.function(Kind::Method, m, m.span.start as usize, format!("{name}.{}", m.name), None, &[]);
                    md.counts = item.is_pub;
                    d.methods.push(md);
                }
                d
            }
            _ => return None,
        };
        if d.doc.is_empty() {
            d.doc = self.comments.above(doc_at);
        }
        Some(d)
    }

    /// The trait of an `impl` block with its type arguments: as text, and as a part of an anchor.
    fn trait_of(&self, im: &ImplDecl) -> Option<(String, String)> {
        let (name, _) = im.trait_name.as_ref()?;
        let args: Vec<&str> = im.trait_args.iter().map(|a| self.snippet(a.span)).collect();
        if args.is_empty() {
            return Some((name.clone(), name.clone()));
        }
        let anchor: Vec<String> = args.iter().map(|a| a.replace(|c: char| !c.is_alphanumeric(), "-")).collect();
        Some((format!("{name}[{}]", args.join(", ")), format!("{name}-{}", anchor.join("-"))))
    }

    /// The documented methods of an `impl` block.
    fn methods(&self, im: &ImplDecl, ty: &str) -> Vec<Decl> {
        let outer: Vec<&str> = im.generics.iter().map(|g| g.name.as_str()).collect();
        // The methods of the standard library's types are all for its users.
        let public = |f: &FnDecl| self.private || im.trait_name.is_some() || f.is_pub || self.s.package == "std";
        im.methods
            .iter()
            // A method of the standard library cannot be private; a comment that begins
            // `Internal:` leaves a helper off the pages.
            .filter(|f| public(f) && (self.private || !self.comments.above(f.span.start as usize).starts_with("Internal:")))
            .map(|f| {
                let anchor = match self.trait_of(im) {
                    Some((_, t)) => format!("{ty}.{t}.{}", f.name),
                    None => format!("{ty}.{}", f.name),
                };
                let mut d = self.function(Kind::Method, f, f.span.start as usize, anchor, Some(&im.target), &outer);
                // A trait method is documented where the trait declares it.
                d.counts = im.trait_name.is_none();
                d
            })
            .collect()
    }
}

/// The capabilities that each record, enum and alias holds, following the types inside it.
fn held_capabilities(sources: &[Source], scopes: &[HashMap<String, Target>]) -> HashMap<Target, BTreeMap<String, String>> {
    fn names<'a>(t: &'a TypeExpr, out: &mut Vec<&'a str>) {
        match &t.kind {
            TypeKind::Named(n, args) => {
                out.push(n);
                args.iter().for_each(|a| names(a, out));
            }
            TypeKind::Tuple(ts) => ts.iter().for_each(|a| names(a, out)),
            _ => {}
        }
    }
    let mut uses: Vec<(Target, usize, Vec<&str>)> = Vec::new();
    for (i, s) in sources.iter().enumerate() {
        for it in &s.module.items {
            let item = inner(it);
            let mut ns = Vec::new();
            match &item.kind {
                ItemKind::Record(r) => r.fields.iter().for_each(|f| names(&f.ty, &mut ns)),
                ItemKind::Enum(e) => e.variants.iter().flat_map(|v| &v.fields).for_each(|f| names(&f.ty, &mut ns)),
                ItemKind::Alias(a) => match &a.kind {
                    AliasKind::Plain(t) | AliasKind::Distinct(t) | AliasKind::Refined { base: t, .. } => names(t, &mut ns),
                },
                _ => continue,
            }
            let name = item_name(&item.kind).unwrap_or_default().to_string();
            uses.push((Target { module: s.name.clone(), anchor: name }, i, ns));
        }
    }
    let mut held: HashMap<Target, BTreeMap<String, String>> = HashMap::new();
    loop {
        let mut changed = false;
        for (t, i, ns) in &uses {
            for n in ns {
                let mut add: Vec<String> = Vec::new();
                if CAPABILITIES.contains(n) {
                    add.push(n.to_string());
                } else if let Some(inside) = scopes[*i].get(*n).and_then(|t| held.get(t)) {
                    add.extend(inside.keys().cloned());
                }
                for c in add {
                    changed |= held.entry(t.clone()).or_default().insert(c, n.to_string()).is_none();
                }
            }
        }
        if !changed {
            return held;
        }
    }
}

/// Document `sources`. With `private`, everything; else the public API.
pub fn build(mut sources: Vec<Source>, private: bool) -> Docs {
    // The signatures of the built-in types name types of the standard library, so the two go
    // together.
    let with_builtins = sources.iter().any(|s| s.package == "std");
    sources.sort_by(|a, b| a.name.cmp(&b.name));
    let all: HashMap<&str, &Source> = sources.iter().map(|s| (s.name.as_str(), s)).collect();
    // What each module declares, and the types of other modules that it gives methods.
    let mut declared: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for s in &sources {
        let own = declared.entry(s.name.clone()).or_default();
        own.extend(s.module.items.iter().filter(|it| shown(it, private)).filter_map(|it| item_name(&inner(it).kind)).map(str::to_string));
    }
    for s in &sources {
        // `impl Path` in `std.path`: the module is where `Path` is described.
        for it in &s.module.items {
            let ItemKind::Impl(im) = &inner(it).kind else { continue };
            let Some(t) = type_name(&im.target) else { continue };
            let declares = s.module.items.iter().any(|i| item_name(&inner(i).kind) == Some(t));
            let imports = s.module.imports.iter().any(|i| i.names.iter().any(|n| n.local() == t));
            if im.trait_name.is_none() && !declares && !imports {
                declared.entry(s.name.clone()).or_default().insert(t.to_string());
            }
        }
    }
    let mut scopes: Vec<HashMap<String, Target>> = sources.iter().map(|s| scope_of(s, &all, &declared)).collect();
    // The built-in types need no import; a module's own names come first.
    let built_in = with_builtins.then(super::builtins::scope).unwrap_or_default();
    for scope in &mut scopes {
        for (name, target) in &built_in {
            scope.entry(name.clone()).or_insert_with(|| target.clone());
        }
    }
    let caps = held_capabilities(&sources, &scopes);
    let mut modules = Vec::new();
    let mut implemented: HashMap<Target, BTreeSet<(String, String, String)>> = HashMap::new();
    for (s, scope) in sources.iter().zip(&scopes) {
        let b = Builder { s, comments: Comments::new(&s.text), scope, caps: &caps, private };
        let mut decls: Vec<Decl> = s.module.items.iter().filter(|it| shown(it, private)).filter_map(|it| b.item(it)).collect();
        for it in &s.module.items {
            let item = inner(it);
            let ItemKind::Impl(im) = &item.kind else { continue };
            let ty = type_name(&im.target).map(str::to_string).unwrap_or_else(|| b.snippet(im.target.span).to_string());
            // Methods of a type that is not documented are not part of the API.
            let private_type = s.module.items.iter().any(|i| item_name(&inner(i).kind) == Some(ty.as_str()) && !shown(i, private));
            if private_type {
                continue;
            }
            let methods = b.methods(im, &ty);
            let text = &s.text[(item.span.start as usize).min(s.text.len())..];
            let header = b.link(&text[..signature_end(text)], &im.generics.iter().map(|g| g.name.as_str()).collect::<Vec<_>>());
            if let (Some((name, _)), Some((tr, id))) = (&im.trait_name, b.trait_of(im)) {
                let title = format!("impl {tr} for {ty}");
                let anchor = format!("impl.{id}.{ty}");
                for n in [name.as_str(), ty.as_str()] {
                    if let Some(t) = scope.get(n) {
                        implemented.entry(t.clone()).or_default().insert((title.clone(), s.name.clone(), anchor.clone()));
                    }
                }
                let mut d = Decl::new(Kind::Impl, &title, anchor, b.comments.above(it.span.start as usize));
                d.code = header;
                d.methods = methods;
                decls.push(d);
            } else if let Some(d) = decls.iter_mut().find(|d| d.name == ty && d.kind != Kind::Impl) {
                d.methods.extend(methods);
            } else if !methods.is_empty() {
                let mut d = Decl::new(Kind::Impl, &ty, ty.clone(), b.comments.above(it.span.start as usize));
                d.code = header;
                d.methods = methods;
                decls.push(d);
            }
        }
        modules.push(ModuleDoc { name: s.name.clone(), package: s.package.clone(), local: s.local.clone(), doc: b.comments.module(), decls, scope: scope.clone() });
    }
    if with_builtins {
        // The declarations of the standard library, by name, for the signatures of the built-ins.
        let std: HashMap<String, Target> = declared
            .iter()
            .filter(|(module, _)| module.starts_with("std."))
            .flat_map(|(module, names)| names.iter().map(|n| (n.clone(), Target { module: module.clone(), anchor: n.clone() })))
            .collect();
        modules.extend(super::builtins::modules(&std));
        modules.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let mut anchors: Anchors = BTreeMap::new();
    for m in &mut modules {
        let set = anchors.entry(m.name.clone()).or_default();
        for d in &mut m.decls {
            let t = Target { module: m.name.clone(), anchor: d.anchor.clone() };
            if let Some(list) = implemented.get(&t) {
                d.implemented = list.iter().map(|(title, module, anchor)| (title.clone(), Target { module: module.clone(), anchor: anchor.clone() })).collect();
            }
            set.insert(d.anchor.clone());
            set.extend(d.members.iter().map(|m| m.anchor.clone()));
            set.extend(d.methods.iter().map(|m| m.anchor.clone()));
        }
    }
    Docs { modules, anchors }
}

/// The public functions and methods of a package without a doc comment, as `module.anchor`, and
/// how many there are in all.
pub fn missing(docs: &Docs, package: &str) -> (Vec<String>, usize) {
    fn walk(module: &str, d: &Decl, missing: &mut Vec<String>, total: &mut usize) {
        if d.counts && matches!(d.kind, Kind::Fn | Kind::Method) {
            *total += 1;
            if d.doc.is_empty() {
                missing.push(format!("{module}.{}", d.anchor));
            }
        }
        d.methods.iter().for_each(|m| walk(module, m, missing, total));
    }
    let (mut out, mut total) = (Vec::new(), 0);
    for m in docs.modules.iter().filter(|m| m.package == package) {
        m.decls.iter().for_each(|d| walk(&m.name, d, &mut out, &mut total));
    }
    (out, total)
}
