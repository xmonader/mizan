//! Top-level names of different modules are kept apart.
//!
//! A name is visible in the module that declares it and in the modules that import it, so two
//! modules may declare the same one. The later phases know a program as one flat list of
//! declarations; [`separate`] makes the names in that list unique: where a name is declared more
//! than once, the declaration in a module of the program becomes `module::Name`, and every use
//! that means it is rewritten with it (`rename.rs`). The prelude, the built-in types and the
//! library keep their names, which the compiler and the run-time libraries refer to.
//!
//! A `::` never reaches the user: [`shown`] and [`plain`] take it off again in messages and
//! displayed values.
use crate::project::item_name;
use crate::rename::{self, Scope};
use mizan_syntax::ast::*;
use mizan_syntax::Diagnostic;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

/// Built-in types that belong to a std module: a program may declare a type of the same name.
const LIBRARY_TYPES: &[&str] = &[
    "Args", "Clock", "Env", "FileHandle", "Fs", "FsRead", "In", "Net", "Out", "Process", "Rng", "SecureRandom", "Signals", "TcpListener", "TcpStream",
    "TlsListener", "TlsStream", "UdpSocket",
];

/// The name as declared: without the module that [`separate`] put before it.
pub fn plain(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// What a module declares: its items, and the variants of its enums.
#[derive(Default)]
struct Decls {
    items: HashSet<String>,
    variants: HashSet<String>,
}

impl Decls {
    fn of(m: &Module) -> Self {
        let mut d = Decls::default();
        for it in &m.items {
            d.items.extend(item_name(it).map(String::from));
            if let ItemKind::Enum(e) = &it.kind {
                d.variants.extend(e.variants.iter().map(|v| v.name.clone()));
            }
        }
        d
    }

    fn has(&self, n: &str) -> bool {
        self.items.contains(n) || self.variants.contains(n)
    }
}

/// The variants of the enum `name` of `m`.
fn variants_of<'m>(m: &'m Module, name: &str) -> &'m [Variant] {
    let found = m.items.iter().find_map(|it| match &it.kind {
        ItemKind::Enum(e) if e.name == name => Some(&e.variants[..]),
        _ => None,
    });
    found.unwrap_or_default()
}

fn dotted(m: &Module) -> String {
    m.name.as_ref().map_or_else(|| "main".into(), |n| n.join("."))
}

/// Give every declaration of the modules `mods` a name of its own. `mods[0]` is the prelude,
/// `users` are the modules of the program, and the rest is the library.
pub(crate) fn separate(mods: &mut [Module], users: Range<usize>) -> Vec<Diagnostic> {
    let decls: Vec<Decls> = mods.iter().map(Decls::of).collect();
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, d) in decls.iter().enumerate() {
        for n in d.items.union(&d.variants) {
            by_name.entry(n).or_default().push(i);
        }
    }
    let mut diags = Vec::new();
    // (module, name) -> the name it gets.
    let mut new: HashMap<(usize, &str), String> = HashMap::new();
    for (&n, at) in &by_name {
        for &i in at {
            let own = &decls[i];
            // A variant does not hide a type that every module sees.
            let clash = |&j: &usize| j != i && (j != 0 || own.items.contains(n) || decls[0].variants.contains(n));
            let library_type = own.items.contains(n) && LIBRARY_TYPES.contains(&n);
            let keeps = if users.contains(&i) {
                // The program starts at `main` of its first module.
                n == "main" && (users.len() == 1 || dotted(&mods[i]) == "main")
            } else {
                // Of two library modules the first keeps the name.
                i == 0 || !at.iter().any(|&j| j < i && !users.contains(&j) && clash(&j))
            };
            if !keeps && (library_type || at.iter().any(clash)) {
                let path = dotted(&mods[i]).replace('-', "_").replace('.', "::");
                // `core::` marks the built-ins written in Mizan.
                let path = if path == "core" || path.starts_with("core::") { path.replacen("core", "core_", 1) } else { path };
                new.insert((i, n), format!("{path}::{n}"));
            }
        }
    }
    let name_of = |i: usize, n: &str| new.get(&(i, n)).cloned().unwrap_or_else(|| n.to_string());
    let index: HashMap<String, usize> = mods.iter().enumerate().skip(1).map(|(i, m)| (dotted(m), i)).collect();
    // A name used where it is not visible: the checker reports the module to import it from.
    let mut stray: HashMap<String, String> = HashMap::new();
    for (&n, at) in &by_name {
        if at.iter().all(|&i| new.contains_key(&(i, n))) && !LIBRARY_TYPES.contains(&n) {
            stray.insert(n.to_string(), name_of(at[0], n));
        }
    }
    let mut scopes = Vec::new();
    for (i, m) in mods.iter().enumerate() {
        let own = &decls[i];
        let mut s = Scope { stray: stray.clone(), own_variants: own.variants.clone(), ..Scope::default() };
        let mut enums: Vec<(usize, String)> = decls[0].items.iter().chain(&own.items).map(|n| (if own.items.contains(n) { i } else { 0 }, n.clone())).collect();
        // Where each imported name comes from; `None` for a built-in type.
        let mut from: HashMap<&str, (Option<usize>, String)> = HashMap::new();
        for imp in &m.imports {
            let path = imp.path.join(".");
            let t = index.get(&path).copied();
            for (n, sp) in &imp.names {
                let home = t.filter(|&t| decls[t].items.contains(n));
                if own.has(n) {
                    diags.push(
                        Diagnostic::new("M0123", *sp, format!("`{n}` is imported from `{path}` but this module also defines `{n}`"))
                            .with_note("rename the one in this module, or do not import the other"),
                    );
                    continue;
                }
                match from.get(n.as_str()) {
                    Some((other, p)) if *other != home => {
                        diags.push(
                            Diagnostic::new("M0123", *sp, format!("`{n}` is imported from both `{p}` and `{path}`"))
                                .with_note(format!("import only one of them, and move the code that needs the other `{n}` to a module of its own")),
                        );
                        continue;
                    }
                    _ => {}
                }
                from.insert(n, (home, path.clone()));
                if let Some(t) = home {
                    s.items.insert(n.clone(), name_of(t, n));
                    enums.push((t, n.clone()));
                }
            }
        }
        let mut variant_from: HashMap<String, (usize, String)> = HashMap::new();
        for (t, e) in enums {
            let mut vs = HashMap::new();
            for v in variants_of(&mods[t], &e) {
                let new = name_of(t, &v.name);
                vs.insert(v.name.clone(), new.clone());
                // The variants of this module go before imported ones, and those before the
                // variants of the prelude.
                if own.variants.contains(&v.name) && t != i {
                    continue;
                }
                match variant_from.get(&v.name) {
                    Some((o, other)) if *o != t && *o != 0 && t != 0 => {
                        s.unclear.insert(v.name.clone(), [other.clone(), e.clone()]);
                    }
                    Some((o, _)) if *o != 0 => {}
                    _ => {
                        variant_from.insert(v.name.clone(), (t, e.clone()));
                        s.variants.insert(v.name.clone(), new);
                    }
                }
            }
            s.enums.insert(e, vs);
        }
        s.items.extend(own.items.iter().map(|n| (n.clone(), name_of(i, n))));
        scopes.push(s);
    }
    drop(by_name);
    if new.is_empty() && scopes.iter().all(|s| s.unclear.is_empty()) {
        return diags;
    }
    for (m, s) in mods.iter_mut().zip(&scopes) {
        rename::module(m, s, &mut diags);
    }
    diags
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `text` split into words (`a::b` is one) and what is between them, each with whether it is a
/// word outside of a string literal.
fn words(text: &str) -> Vec<(&str, bool)> {
    let (mut out, mut quoted, mut rest) = (Vec::new(), false, text);
    while let Some(c) = rest.chars().next() {
        let is_word = word(c);
        let mut end = rest.find(|x| word(x) != is_word).unwrap_or(rest.len());
        if is_word {
            while let Some(more) = rest[end..].strip_prefix("::").filter(|m| m.starts_with(word)) {
                end = rest.len() - more.len() + more.find(|x| !word(x)).unwrap_or(more.len());
            }
        } else if rest[..end].matches('"').count() % 2 == 1 {
            quoted = !quoted;
        }
        out.push((&rest[..end], is_word && !quoted));
        rest = &rest[end..];
    }
    out
}

/// The std module that declares `name`.
fn std_home(name: &str) -> Option<&'static str> {
    let declares = |line: &str| {
        let line = line.strip_prefix("pub ").unwrap_or(line);
        let line = line.strip_prefix("resource ").unwrap_or(line);
        let after = ["record ", "enum ", "type ", "trait ", "fn "].iter().find_map(|k| line.strip_prefix(k)).and_then(|l| l.strip_prefix(name));
        after.is_some_and(|r| !r.starts_with(word))
    };
    crate::STD_SOURCES.iter().find(|(_, src)| src.lines().any(declares)).map(|(m, _)| *m)
}

/// `text` with the names that the user wrote. Where it speaks of two declarations of one name,
/// each has its module: "expected `std.file.TempDir`, found `main.TempDir`".
pub fn shown(text: &str) -> String {
    if !text.contains("::") {
        return text.to_string();
    }
    let parts = words(text);
    let mut full: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
    for (w, _) in parts.iter().filter(|(w, name)| *name && w.contains("::")) {
        full.entry(plain(w)).or_default().insert(w);
    }
    for (w, _) in parts.iter().filter(|(_, name)| *name) {
        if let Some(all) = full.get_mut(w) {
            all.insert(w);
        }
    }
    let mut out = String::new();
    for (w, name) in parts {
        match full.get(plain(w)).filter(|_| name) {
            Some(all) if all.len() > 1 => match std_home(w).filter(|_| !w.contains("::")) {
                Some(m) => out += &format!("{m}.{w}"),
                None => out += &w.replace("::", "."),
            },
            Some(_) => out += plain(w),
            None => out += w,
        }
    }
    out
}

/// `text`, the source of a module of `mods`, with every declaration under the name it has there.
pub fn as_declared(text: &str, mods: &[Module]) -> String {
    let mut new: Vec<String> = mods.iter().map(Decls::of).flat_map(|d| d.items.into_iter().chain(d.variants)).filter(|n| n.contains("::")).collect();
    // `a::b::X` before `b::X`.
    new.sort_by_key(|n| std::cmp::Reverse(n.len()));
    new.iter().fold(text.to_string(), |t, n| t.replace(n.as_str(), plain(n)))
}

/// [`shown`] for the text of diagnostics.
pub fn show_all(diags: &mut [Diagnostic]) {
    for d in diags {
        d.message = shown(&d.message);
        d.notes.iter_mut().for_each(|n| *n = shown(n));
    }
}

#[cfg(test)]
mod tests {
    use super::shown;

    #[test]
    fn messages_have_the_names_of_the_source() {
        assert_eq!(shown("no field `x` on `main::Url`"), "no field `x` on `Url`");
        assert_eq!(shown("expected `TempDir`, found `kv::util::TempDir`"), "expected `std.file.TempDir`, found `kv.util.TempDir`");
        assert_eq!(shown("expected `List[a::P]`, found `List[b::P]`"), "expected `List[a.P]`, found `List[b.P]`");
        assert_eq!(shown("no arm for \"std::vec\" of `a::P`"), "no arm for \"std::vec\" of `P`");
    }
}
