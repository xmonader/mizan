//! API documentation for Mizan (`mizan doc`) and doc tests (`mizan test --doc`).
//!
//! A doc comment is the run of `///` lines directly above an item, field, variant, method or
//! handler. Where an item has no `///` lines, a run of plain `//` lines directly above it (no
//! blank line in between) is used instead, as Go does, so existing commented code documents
//! itself. A module's doc comment is the run of `//!` lines at the top of the file (or, failing
//! that, the leading `//` block before the `module` line). Doc comments are Markdown; fenced code
//! blocks are Mizan examples, which `mizan test --doc` runs as tests (see [`doctest`]).
use mizan_syntax::ast::{AliasKind, FnDecl, ItemKind, Level, Module};
use mizan_syntax::{SourceMap, Span};

pub mod doctest;
pub mod hl;
pub mod html;
pub mod md;

/// What kind of declaration a [`DocItem`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Type,
    Record,
    Enum,
    Trait,
    Actor,
    Fn,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Type => "type",
            Kind::Record => "record",
            Kind::Enum => "enum",
            Kind::Trait => "trait",
            Kind::Actor => "actor",
            Kind::Fn => "fn",
        }
    }
    pub fn heading(self) -> &'static str {
        match self {
            Kind::Type => "Types",
            Kind::Record => "Records",
            Kind::Enum => "Enums",
            Kind::Trait => "Traits",
            Kind::Actor => "Actors",
            Kind::Fn => "Functions",
        }
    }
}

/// A member of an item: a field, variant, method, handler or law.
#[derive(Debug, Clone)]
pub struct Member {
    pub name: String,
    /// `field`, `variant`, `method`, `handler` or `law`.
    pub what: &'static str,
    pub signature: String,
    pub doc: String,
    pub contracts: Vec<String>,
    pub level: Option<Level>,
    pub line: u32,
}

/// One documented declaration.
#[derive(Debug, Clone)]
pub struct DocItem {
    pub kind: Kind,
    pub name: String,
    pub is_pub: bool,
    /// The declaration as written (doc comments, bodies and contracts left out).
    pub signature: String,
    pub doc: String,
    /// `requires ...`, `ensures ...`, `decreases ...`, `invariant ...` as written.
    pub contracts: Vec<String>,
    /// For `type` aliases: the refinement (`range 0..=100`, `where it % 2 == 0`) or `distinct`.
    pub refinement: Option<String>,
    pub level: Option<Level>,
    pub members: Vec<Member>,
    /// `impl Trait for Type` blocks of this type in the same module, each with its methods.
    pub impls: Vec<(String, Vec<Member>)>,
    pub line: u32,
}

impl DocItem {
    /// The anchor of this item in its module page (`fn.clamp`, `record.Account`).
    pub fn anchor(&self) -> String {
        format!("{}.{}", self.kind.label(), self.name)
    }
}

/// The documentation of one module.
#[derive(Debug, Clone)]
pub struct DocModule {
    pub name: String,
    /// The source file, as named in the source map.
    pub file: String,
    pub doc: String,
    pub level: Option<Level>,
    pub items: Vec<DocItem>,
    /// `impl` blocks whose type is not declared in this module.
    pub impls: Vec<(String, Vec<Member>)>,
}

impl DocModule {
    /// The file name of this module's page (`std.json.html`).
    pub fn page(&self) -> String {
        format!("{}.html", self.name)
    }
    pub fn summary(&self) -> String {
        summary(&self.doc)
    }
}

/// Which items to document.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Also document items that are not `pub`.
    pub private: bool,
    /// Document every method of an `impl`, `pub` or not: in the standard library, methods of
    /// public types are callable from every module.
    pub all_methods: bool,
}

/// The first sentence (or first paragraph line) of a doc comment, for index pages.
pub fn summary(doc: &str) -> String {
    let first = doc.split("\n\n").next().unwrap_or("").replace('\n', " ");
    let first = first.trim();
    match first.find(". ") {
        Some(i) => first[..=i].to_string(),
        None => first.to_string(),
    }
}

/// The lines of a file, without their line ends.
fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// The doc comment directly above the 1-based line `line`.
pub fn doc_above(text: &str, line: u32) -> String {
    let ls = lines(text);
    let mut i = line as usize - 1;
    let mut triple = Vec::new();
    while i > 0 {
        let t = ls[i - 1].trim_start();
        if t.starts_with("///") && !t.starts_with("////") {
            triple.push(strip_marker(t, "///"));
            i -= 1;
        } else {
            break;
        }
    }
    if triple.is_empty() {
        // Plain `//` lines directly above, as in Go. Attribute lines (`@derive(...)`) are skipped.
        let mut i = line as usize - 1;
        while i > 0 && ls[i - 1].trim_start().starts_with('@') {
            i -= 1;
        }
        while i > 0 {
            let t = ls[i - 1].trim_start();
            if t.starts_with("//") && !t.starts_with("//!") {
                triple.push(strip_marker(t, "//"));
                i -= 1;
            } else {
                break;
            }
        }
    }
    triple.reverse();
    triple.join("\n").trim_matches('\n').to_string()
}

fn strip_marker<'t>(t: &'t str, m: &str) -> &'t str {
    let r = &t[m.len()..];
    r.strip_prefix(' ').unwrap_or(r)
}

/// The module doc: `//!` lines anywhere before the first item, or else the leading `//` block of
/// the file when it comes before the `module` line.
pub fn module_doc(text: &str) -> String {
    let ls = lines(text);
    let bang: Vec<&str> = ls
        .iter()
        .take_while(|l| {
            let t = l.trim_start();
            t.is_empty() || t.starts_with("//") || t.starts_with("module ") || t.starts_with("import ") || t.starts_with('@')
        })
        .filter_map(|l| l.trim_start().strip_prefix("//!"))
        .map(|r| r.strip_prefix(' ').unwrap_or(r))
        .collect();
    if !bang.is_empty() {
        return bang.join("\n").trim_matches('\n').to_string();
    }
    let lead: Vec<&str> = ls.iter().take_while(|l| l.trim_start().starts_with("//")).map(|l| strip_marker(l.trim_start(), "//")).collect();
    let rest_has_module = ls.iter().skip(lead.len()).find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim_start().starts_with("module ") || l.trim_start().starts_with('@'));
    if rest_has_module {
        // Conformance-test headers (`// expect-output: ...`) are not documentation.
        let lead: Vec<&str> = lead.into_iter().filter(|l| !is_directive(l)).collect();
        return lead.join("\n").trim_matches('\n').to_string();
    }
    String::new()
}

fn is_directive(l: &str) -> bool {
    ["expect-", "mode:", "args:"].iter().any(|p| l.starts_with(p))
}

/// Source text from `start` to `end`, with doc-comment lines removed and the declaration's own
/// indentation stripped from its later lines.
fn source(text: &str, start: usize, end: usize) -> String {
    let start = start.min(text.len());
    let end = end.clamp(start, text.len());
    let ls = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let ind = start - ls;
    let mut out = Vec::new();
    for (i, l) in text[start..end].lines().enumerate() {
        if l.trim_start().starts_with("///") {
            continue;
        }
        if i == 0 {
            out.push(l.to_string());
        } else {
            let lead = l.len() - l.trim_start().len();
            out.push(l[lead.min(ind)..].to_string());
        }
    }
    out.join("\n").trim_end().to_string()
}

fn level_name(l: Option<Level>) -> Option<&'static str> {
    l.map(|l| match l {
        Level::Total => "@total",
        Level::Proved => "@proved",
    })
}

/// The `@total`/`@proved` badge text of a level.
pub fn level_text(l: Option<Level>) -> Option<&'static str> {
    level_name(l)
}

struct Ctx<'s> {
    text: &'s str,
}

impl Ctx<'_> {
    fn snip(&self, sp: Span) -> String {
        self.text[(sp.start as usize).min(self.text.len())..(sp.end as usize).min(self.text.len())].trim().to_string()
    }

    /// Start offset of the declaration that `sp` belongs to: the start of its line's code, so
    /// that `pub` and `@total` are included.
    fn line_start(&self, sp: Span) -> usize {
        let s = sp.start as usize;
        let ls = self.text[..s].rfind('\n').map(|i| i + 1).unwrap_or(0);
        ls + (self.text[ls..s].len() - self.text[ls..s].trim_start().len())
    }

    /// The signature of a function: everything before its contracts and body.
    fn fn_sig(&self, f: &FnDecl, start: usize) -> (String, Vec<String>) {
        let mut cut = f.body.as_ref().map(|b| b.span.start as usize).unwrap_or(f.span.end as usize);
        let mut contracts = Vec::new();
        let kw = |e: &mizan_syntax::ast::Expr, k: &str| -> usize {
            let s = e.span.start as usize;
            let before = self.text[..s].trim_end();
            if before.ends_with(k) {
                before.len() - k.len()
            } else {
                s
            }
        };
        for (k, es) in [("requires", &f.requires), ("ensures", &f.ensures)] {
            for e in es.iter() {
                cut = cut.min(kw(e, k));
                contracts.push(format!("{k} {}", self.snip(e.span)));
            }
        }
        if let Some(d) = &f.decreases {
            cut = cut.min(kw(d, "decreases"));
            contracts.push(format!("decreases {}", self.snip(d.span)));
        }
        let mut sig = source(self.text, start, cut);
        for suffix in ["=", "{"] {
            if let Some(s) = sig.strip_suffix(suffix) {
                sig = s.trim_end().to_string();
            }
        }
        (sig, contracts)
    }

    fn method(&self, f: &FnDecl, what: &'static str) -> Member {
        let start = self.line_start(f.span);
        let (signature, contracts) = self.fn_sig(f, start);
        Member { name: f.name.clone(), what, signature, doc: doc_above(self.text, f.span.line), contracts, level: f.level, line: f.span.line }
    }
}

/// Document `modules` (as the checker loaded them: the prelude first, which is skipped).
/// `keep(i)` says whether module `i` is documented (for example, only the user's modules).
pub fn document(modules: &[Module], sm: &SourceMap, opts: Options, keep: &dyn Fn(usize, &Module) -> bool) -> Vec<DocModule> {
    let mut out = Vec::new();
    for (i, m) in modules.iter().enumerate() {
        if !keep(i, m) {
            continue;
        }
        let file = match m.items.first().map(|it| it.span.file).or_else(|| (m.name_span != Span::default()).then_some(m.name_span.file)) {
            Some(f) => f,
            None => continue,
        };
        out.push(document_module(m, file, sm, opts));
    }
    out
}

/// Document one module whose items are in the source file `file_id`.
pub fn document_module(m: &Module, file_id: u16, sm: &SourceMap, opts: Options) -> DocModule {
    let sf = sm.file(file_id);
    let (file, text) = (sf.name.as_str(), sf.text.as_str());
    let c = Ctx { text };
    let name = m.name.as_ref().map(|n| n.join(".")).unwrap_or_else(|| {
        std::path::Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "main".into())
    });
    let mut items: Vec<DocItem> = Vec::new();
    let mut impls: Vec<(String, String, Vec<Member>)> = Vec::new();
    let mut flat: Vec<(&mizan_syntax::ast::Item, &ItemKind)> = Vec::new();
    for it in &m.items {
        match &it.kind {
            ItemKind::Attr { item, .. } => flat.push((it, &item.kind)),
            k => flat.push((it, k)),
        }
    }
    for (it, kind) in flat {
        if it.span.file != file_id || (it.span.end as usize) > text.len() {
            // Items made by macro expansion point into other text; they have no doc comments.
            continue;
        }
        let start = c.line_start(it.span);
        let doc = doc_above(text, line_of(text, start));
        let line = line_of(text, start);
        let base = |kind: Kind, name: &str, signature: String| DocItem {
            kind,
            name: name.to_string(),
            is_pub: it.is_pub,
            signature,
            doc: doc.clone(),
            contracts: Vec::new(),
            refinement: None,
            level: None,
            members: Vec::new(),
            impls: Vec::new(),
            line,
        };
        match kind {
            ItemKind::Fn(f) => {
                if f.kind != mizan_syntax::ast::FnKind::Normal && !opts.private {
                    continue;
                }
                let (sig, contracts) = c.fn_sig(f, start);
                let mut d = base(Kind::Fn, &f.name, sig);
                d.contracts = contracts;
                d.level = f.level;
                items.push(d);
            }
            ItemKind::Record(r) => {
                let head = source(text, start, text[start..].find('{').map(|i| start + i + 1).unwrap_or(it.span.end as usize));
                let mut sig = head;
                for f in &r.fields {
                    sig += &format!("\n  {}: {}", f.name, c.snip(f.ty.span));
                }
                for inv in &r.invariants {
                    sig += &format!("\n  invariant {}", c.snip(inv.span));
                }
                if r.drop.is_some() {
                    sig += "\n  drop { ... }";
                }
                sig += "\n}";
                let mut d = base(Kind::Record, &r.name, sig);
                d.contracts = r.invariants.iter().map(|e| format!("invariant {}", c.snip(e.span))).collect();
                d.members = r
                    .fields
                    .iter()
                    .map(|f| Member { name: f.name.clone(), what: "field", signature: format!("{}: {}", f.name, c.snip(f.ty.span)), doc: doc_above(text, f.span.line), contracts: vec![], level: None, line: f.span.line })
                    .collect();
                items.push(d);
            }
            ItemKind::Enum(e) => {
                let head = source(text, start, text[start..].find('{').map(|i| start + i + 1).unwrap_or(it.span.end as usize));
                let mut sig = head;
                for v in &e.variants {
                    sig += &format!("\n  {}", c.snip(v.span));
                }
                sig += "\n}";
                let mut d = base(Kind::Enum, &e.name, sig);
                d.members = e
                    .variants
                    .iter()
                    .map(|v| Member { name: v.name.clone(), what: "variant", signature: c.snip(v.span), doc: doc_above(text, v.span.line), contracts: vec![], level: None, line: v.span.line })
                    .collect();
                items.push(d);
            }
            ItemKind::Alias(a) => {
                let mut d = base(Kind::Type, &a.name, source(text, start, it.span.end as usize));
                d.refinement = match &a.kind {
                    AliasKind::Plain(_) => None,
                    AliasKind::Distinct(t) => Some(format!("distinct {}", c.snip(t.span))),
                    AliasKind::Refined { base, lo, hi, pred } => {
                        let mut s = c.snip(base.span);
                        if lo.is_some() || hi.is_some() {
                            s += &format!(" range {}..={}", lo.map(|n| n.to_string()).unwrap_or_default(), hi.map(|n| n.to_string()).unwrap_or_default());
                        }
                        if let Some(p) = pred {
                            s += &format!(" where {}", c.snip(p.span));
                        }
                        Some(s)
                    }
                };
                items.push(d);
            }
            ItemKind::Trait(t) => {
                let head = source(text, start, text[start..].find('{').map(|i| start + i + 1).unwrap_or(it.span.end as usize));
                let mut sig = head;
                for (a, _) in &t.assoc {
                    sig += &format!("\n  type {a}");
                }
                let mut members = Vec::new();
                for f in &t.methods {
                    let mm = c.method(f, "method");
                    sig += &format!("\n  {}", mm.signature.replace('\n', "\n  "));
                    members.push(mm);
                }
                for l in &t.laws {
                    let s = source(text, c.line_start(l.span), l.span.end as usize);
                    sig += &format!("\n  {}", s.replace('\n', "\n  "));
                    members.push(Member { name: l.name.clone(), what: "law", signature: s, doc: doc_above(text, l.span.line), contracts: vec![], level: None, line: l.span.line });
                }
                sig += "\n}";
                let mut d = base(Kind::Trait, &t.name, sig);
                d.members = members;
                items.push(d);
            }
            ItemKind::Actor(a) => {
                let head = source(text, start, text[start..].find('{').map(|i| start + i + 1).unwrap_or(it.span.end as usize));
                let mut sig = head;
                for f in &a.fields {
                    sig += &format!("\n  {}", c.snip(f.span));
                }
                for inv in &a.invariants {
                    sig += &format!("\n  invariant {}", c.snip(inv.span));
                }
                let mut members = Vec::new();
                for h in &a.handlers {
                    let mm = c.method(h, "handler");
                    sig += &format!("\n  {}", mm.signature.replace('\n', "\n  "));
                    members.push(mm);
                }
                sig += "\n}";
                let mut d = base(Kind::Actor, &a.name, sig);
                d.contracts = a.invariants.iter().map(|e| format!("invariant {}", c.snip(e.span))).collect();
                d.members = members;
                items.push(d);
            }
            ItemKind::Impl(im) => {
                let target = c.snip(im.target.span);
                let tname = target.split(['[', ' ']).next().unwrap_or("").to_string();
                let head = source(text, start, text[start..].find('{').map(|i| start + i).unwrap_or(it.span.end as usize));
                let trait_impl = im.trait_name.is_some();
                let ms: Vec<Member> = im.methods.iter().filter(|f| trait_impl || f.is_pub || opts.private || opts.all_methods).map(|f| c.method(f, "method")).collect();
                if !ms.is_empty() || trait_impl {
                    impls.push((tname, head, ms));
                }
            }
            ItemKind::Test(_) | ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
        }
    }
    items.retain(|d| d.is_pub || opts.private);
    let mut loose = Vec::new();
    for (t, head, ms) in impls {
        match items.iter_mut().find(|d| d.name == t && d.kind != Kind::Fn) {
            Some(d) => d.impls.push((head, ms)),
            None => loose.push((head, ms)),
        }
    }
    DocModule { name, file: file.to_string(), doc: module_doc(text), level: m.level, items, impls: loose }
}

/// The 1-based line of byte offset `off`.
pub fn line_of(text: &str, off: usize) -> u32 {
    text[..off.min(text.len())].bytes().filter(|&b| b == b'\n').count() as u32 + 1
}

/// Markdown for a set of modules: one document, modules in order.
pub fn markdown(mods: &[DocModule]) -> String {
    let mut s = String::new();
    for m in mods {
        s += &format!("# Module `{}`\n\n", m.name);
        if let Some(l) = level_name(m.level) {
            s += &format!("Verified: `{l}`\n\n");
        }
        if !m.doc.is_empty() {
            s += &format!("{}\n\n", m.doc);
        }
        let mut kinds: Vec<Kind> = m.items.iter().map(|d| d.kind).collect();
        kinds.sort();
        kinds.dedup();
        for k in kinds {
            s += &format!("## {}\n\n", k.heading());
            for d in m.items.iter().filter(|d| d.kind == k) {
                s += &format!("### `{}`\n\n```mizan\n{}\n```\n\n", d.name, d.signature);
                if let Some(l) = level_name(d.level) {
                    s += &format!("Verified: `{l}`\n\n");
                }
                if let Some(r) = &d.refinement {
                    s += &format!("Refinement: `{r}`\n\n");
                }
                for c in &d.contracts {
                    s += &format!("- `{c}`\n");
                }
                if !d.contracts.is_empty() {
                    s += "\n";
                }
                if !d.doc.is_empty() {
                    s += &format!("{}\n\n", d.doc);
                }
                for mm in d.members.iter().filter(|mm| !mm.doc.is_empty() || mm.what == "method" || mm.what == "handler") {
                    s += &format!("- {} `{}`", mm.what, mm.signature.replace('\n', " "));
                    for c in &mm.contracts {
                        s += &format!(" `{c}`");
                    }
                    if !mm.doc.is_empty() {
                        s += &format!(": {}", mm.doc.replace('\n', " "));
                    }
                    s += "\n";
                }
                if !d.members.is_empty() {
                    s += "\n";
                }
                for (head, ms) in &d.impls {
                    s += &format!("`{head}`\n\n");
                    for mm in ms {
                        s += &format!("- `{}`{}\n", mm.signature.replace('\n', " "), if mm.doc.is_empty() { String::new() } else { format!(": {}", summary(&mm.doc)) });
                    }
                    s += "\n";
                }
            }
        }
        if !m.impls.is_empty() {
            s += "## Implementations\n\n";
            for (head, ms) in &m.impls {
                s += &format!("`{head}`\n\n");
                for mm in ms {
                    s += &format!("- `{}`\n", mm.signature.replace('\n', " "));
                }
                s += "\n";
            }
        }
    }
    s
}
