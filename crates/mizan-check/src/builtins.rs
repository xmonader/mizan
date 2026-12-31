//! The methods, fields and static functions of the built-in types, each with its signature and
//! one line of text (`builtins.txt`). The checker accepts only what is listed here, so
//! `mizan doc`, which makes its pages from the list, cannot leave one out. A test compiles every
//! signature against the checker.
use crate::types::Ty;
use std::sync::OnceLock;

const TEXT: &str = include_str!("builtins.txt");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Method,
    /// A method that changes its receiver, which must be a `var`.
    Mutating,
    Field,
    /// A function or constant written after the type's name.
    Static,
    /// A method that only a `trusted` module may call.
    Trusted,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub kind: Kind,
    pub name: String,
    /// `split(separator: String) -> List[String]`, or `seconds: Duration`.
    pub signature: String,
    /// `T: Ord` and the like.
    pub bounds: Vec<String>,
    /// The receiver, where not every instance of the type has the method: `List[String]`.
    pub only: Option<String>,
    pub doc: String,
}

#[derive(Debug, Clone)]
pub struct Builtin {
    pub name: String,
    /// The type with its parameters: `Map[K, V]`.
    pub header: String,
    /// The name the checker knows the receiver by; `Sized` for the sized integers.
    pub key: String,
    /// What a program imports to write the types of the signatures.
    pub imports: Vec<String>,
    /// The doc comment of the type, with its sample.
    pub doc: String,
    pub entries: Vec<Entry>,
}

fn parse(text: &str) -> Vec<Builtin> {
    let mut out: Vec<Builtin> = Vec::new();
    for line in text.lines() {
        if let Some(head) = line.strip_prefix("== ") {
            let (header, sized) = head.strip_suffix(" as sized").map_or((head, false), |h| (h, true));
            let name = header.split('[').next().unwrap_or(header).to_string();
            let key = if sized { "Sized".to_string() } else { name.clone() };
            out.push(Builtin { name, header: header.to_string(), key, imports: Vec::new(), doc: String::new(), entries: Vec::new() });
            continue;
        }
        let Some(b) = out.last_mut() else { continue };
        if line.starts_with("import ") {
            b.imports.push(line.to_string());
        } else if let Some(c) = line.strip_prefix("//") {
            b.doc.push_str(c.strip_prefix(' ').unwrap_or(c));
            b.doc.push('\n');
        } else if let Some((sig, doc)) = line.split_once(" | ") {
            let (kind, sig) = [("mut ", Kind::Mutating), ("field ", Kind::Field), ("static ", Kind::Static), ("trusted ", Kind::Trusted)]
                .iter()
                .find_map(|(p, k)| sig.strip_prefix(p).map(|s| (*k, s)))
                .unwrap_or((Kind::Method, sig));
            let (sig, only) = sig.split_once(" for ").map_or((sig, None), |(s, o)| (s, Some(o.to_string())));
            let (sig, bounds) = sig.split_once(" where ").map_or((sig, Vec::new()), |(s, w)| (s, w.split(", ").map(str::to_string).collect()));
            let name = sig.split(['(', ':']).next().unwrap_or(sig).to_string();
            b.entries.push(Entry { kind, name, signature: sig.to_string(), bounds, only, doc: doc.to_string() });
        }
    }
    out
}

pub fn all() -> &'static [Builtin] {
    static ALL: OnceLock<Vec<Builtin>> = OnceLock::new();
    ALL.get_or_init(|| parse(TEXT))
}

fn find(key: &str, name: &str, kinds: &[Kind]) -> bool {
    all().iter().any(|b| b.key == key && b.entries.iter().any(|e| e.name == name && kinds.contains(&e.kind)))
}

/// Whether values of type `receiver` have a listed method `name`.
pub(crate) fn has_method(receiver: &Ty, name: &str) -> bool {
    key_of(receiver).is_some_and(|key| find(key, name, &[Kind::Method, Kind::Mutating, Kind::Trusted]))
}

/// The name `builtins.txt` has for a type.
pub(crate) fn key_of(receiver: &Ty) -> Option<&str> {
    Some(match receiver {
        Ty::Str => "String",
        Ty::Int => "Int",
        Ty::Sized(_) => "Sized",
        Ty::Float => "Float64",
        Ty::Bool => "Bool",
        Ty::List(_) => "List",
        Ty::Map(..) => "Map",
        Ty::Option(_) => "Option",
        Ty::Result(..) => "Result",
        Ty::Range => "Range",
        Ty::Task(_) => "Task",
        Ty::Duration => "Duration",
        Ty::Named(n, _) => n,
        _ => return None,
    })
}

/// The names of the parameters of the method or static function `name` of the type that
/// `builtins.txt` calls `key`, in order.
pub(crate) fn params(key: &str, name: &str) -> Vec<&'static str> {
    let entry = all().iter().filter(|b| b.key == key).flat_map(|b| &b.entries).find(|e| e.name == name && e.kind != Kind::Field);
    let Some((_, rest)) = entry.and_then(|e| e.signature.split_once('(')) else { return Vec::new() };
    let (mut out, mut depth, mut at) = (Vec::new(), 0, 0);
    for (i, c) in rest.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ',' | ')' if depth == 0 => {
                out.extend(rest[at..i].split_once(':').map(|(n, _)| n.trim()));
                if c == ')' {
                    break;
                }
                at = i + 1;
            }
            ')' | ']' => depth -= 1,
            _ => {}
        }
    }
    out
}

pub(crate) fn has_field(ty: &str, name: &str) -> bool {
    find(ty, name, &[Kind::Field])
}

pub(crate) fn has_static(ty: &str, name: &str) -> bool {
    let key = if crate::types::IntKind::from_name(ty).is_some() { "Sized" } else { ty };
    find(key, name, &[Kind::Static])
}
