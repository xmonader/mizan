//! The pages of the built-in types, made from the checker's own list of their methods
//! (`mizan_check::builtins`), so that no method can be without one.
use super::model::{tokens, Code, Decl, Kind, ModuleDoc, Part, Target};
use mizan_check::builtins::{self, Builtin, Entry};
use mizan_syntax::lexer::Tok;
use std::collections::HashMap;

/// The package that the types are listed under.
pub const PACKAGE: &str = "builtin";

fn module_of(b: &Builtin) -> String {
    format!("{PACKAGE}.{}", b.name)
}

/// What the names of the built-in types mean in any module.
pub fn scope() -> HashMap<String, Target> {
    let mut scope = HashMap::new();
    for b in builtins::all() {
        let target = Target { module: module_of(b), anchor: b.name.clone() };
        if b.key == "Sized" {
            for name in ["Int8", "Int16", "Int32", "Int64", "UInt8", "UInt16", "UInt32", "UInt64"] {
                scope.insert(name.to_string(), target.clone());
            }
        }
        scope.insert(b.name.clone(), target);
    }
    scope
}

fn link(text: &str, scope: &HashMap<String, Target>, own: &str) -> Code {
    let mut out: Code = Vec::new();
    let mut done = 0;
    for (tok, start, end) in tokens(text) {
        let Tok::Ident(n) = tok else { continue };
        let Some(t) = scope.get(&n).filter(|_| n != own) else { continue };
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

/// How the entry is written, and what its line of text must add.
fn declaration(b: &Builtin, e: &Entry) -> (String, String) {
    use builtins::Kind as K;
    let bounds = if e.bounds.is_empty() { String::new() } else { format!(" where {}", e.bounds.join(", ")) };
    let mut doc = e.doc.clone();
    let text = match e.kind {
        K::Field => e.signature.clone(),
        K::Static if e.signature.contains('(') => format!("fn {}.{}{bounds}", b.name, e.signature),
        K::Static => format!("{}.{}", b.name, e.signature),
        K::Method | K::Mutating | K::Trusted => format!("fn {}{bounds}", e.signature),
    };
    if e.kind == K::Mutating {
        doc.push_str(" Changes the value, which must be a `var`.");
    }
    if let Some(only) = &e.only {
        doc = format!("Only on `{only}`. {doc}");
    }
    (text, doc)
}

/// One module per type. `std` are the targets of the standard library's types that the
/// signatures name.
pub fn modules(std: &HashMap<String, Target>) -> Vec<ModuleDoc> {
    let own = scope();
    builtins::all()
        .iter()
        .map(|b| {
            let mut names = std.clone();
            names.extend(own.clone());
            let mut d = Decl::new(Kind::Type, &b.name, b.name.clone(), super::html::summary(&b.doc));
            d.code = link(&b.header, &names, &b.name);
            for e in &b.entries {
                let (text, doc) = declaration(b, e);
                let mut m = Decl::new(Kind::Method, &e.name, format!("{}.{}", b.name, e.name), doc);
                m.code = link(&text, &names, "");
                m.counts = true;
                d.methods.push(m);
            }
            ModuleDoc { name: module_of(b), package: PACKAGE.to_string(), local: b.name.clone(), doc: b.doc.trim_end().to_string(), decls: vec![d], scope: names }
        })
        .collect()
}
