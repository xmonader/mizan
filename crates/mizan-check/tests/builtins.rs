//! Every entry of `builtins.txt` is what the checker accepts, with that signature.
use mizan_check::builtins::{all, Builtin, Entry, Kind};

/// `name: Type` parts of a parameter list, split at the commas outside brackets.
fn parameters(list: &str) -> Vec<String> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0, 0);
    for (i, c) in list.char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(list[from..i].trim().to_string());
                from = i + 1;
            }
            _ => {}
        }
    }
    if !list[from..].trim().is_empty() {
        out.push(list[from..].trim().to_string());
    }
    out
}

/// A function that uses the entry as its signature says, and what it needs above it.
fn function(b: &Builtin, e: &Entry, n: usize) -> (String, String) {
    let (params, result) = match e.signature.split_once('(') {
        Some((_, rest)) => {
            let mut depth = 1;
            let end = rest.char_indices().find(|(_, c)| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth == 0
            });
            let (end, _) = end.expect("a closing parenthesis");
            (parameters(&rest[..end]), rest[end + 1..].trim().strip_prefix("-> ").expect("a result").to_string())
        }
        None => (Vec::new(), e.signature.split_once(": ").expect("a type").1.to_string()),
    };
    let args: Vec<&str> = params.iter().map(|p| p.split(':').next().unwrap_or("")).collect();
    let receiver = e.only.clone().unwrap_or_else(|| b.header.replace(" as sized", ""));
    let ord = |g: &str| matches!((b.name.as_str(), g), ("Map", "K") | ("Set", "T"));
    let used = format!("{receiver} {}", e.signature);
    let generics: Vec<String> = ["T", "U", "K", "V", "E"]
        .into_iter()
        .filter(|g| used.split(|c: char| !c.is_alphanumeric()).any(|w| w == *g))
        .map(|g| {
            let mut bounds: Vec<&str> = e.bounds.iter().filter_map(|b| b.strip_prefix(&format!("{g}: "))).collect();
            if ord(g) && !bounds.contains(&"Ord") {
                bounds.push("Ord");
            }
            if bounds.is_empty() { g.to_string() } else { format!("{g}: {}", bounds.join(" + ")) }
        })
        .collect();
    let generics = if generics.is_empty() { String::new() } else { format!("[{}]", generics.join(", ")) };
    let mut list = params.clone();
    // The sized integers' page is called after one of them.
    let call = match e.kind {
        Kind::Static if e.signature.contains('(') => format!("{}.{}({})", b.name, e.name, args.join(", ")),
        Kind::Static => format!("{}.{}", b.name, e.name),
        kind => {
            let inout = if kind == Kind::Mutating { "inout " } else { "" };
            list.insert(0, format!("{inout}r: {receiver}"));
            if kind == Kind::Field { format!("r.{}", e.name) } else { format!("r.{}({})", e.name, args.join(", ")) }
        }
    };
    let mut top = String::new();
    // Two need more than a parameter: a new actor, and a function `par_map` can see is pure.
    let f = match (b.name.as_str(), e.name.as_str()) {
        ("Scope", "start") => {
            top.push_str("actor Counter {\n  var n: Int = 0\n  on add() {\n    n += 1\n  }\n}\n");
            format!("fn t{n}(r: Scope) -> Counter = r.start(Counter())\n")
        }
        ("Scope", "par_map") => {
            top.push_str("fn twice(x: Int) -> Int = x * 2\n");
            format!("fn t{n}(r: Scope) -> List[Int] = r.par_map([1], twice)\n")
        }
        _ => format!("fn t{n}{generics}({}) -> {result} {{\n  {call}\n}}\n", list.join(", ")),
    };
    (top, f)
}

fn program(b: &Builtin, functions: &[(String, String)]) -> String {
    let top: String = functions.iter().map(|f| f.0.as_str()).collect();
    let fns: String = functions.iter().map(|f| f.1.as_str()).collect();
    format!("{}\n{top}{fns}", b.imports.join("\n"))
}

#[test]
fn every_signature_is_the_checkers() {
    let mut wrong = String::new();
    // Raw pointers are for the trusted modules of a package; the FFI tests use them.
    for b in all().iter().filter(|b| b.name != "Ptr") {
        assert!(b.doc.contains("```"), "{} needs a doc comment with a sample", b.name);
        assert!(b.entries.iter().all(|e| !e.doc.is_empty()), "{}", b.name);
        let functions: Vec<(String, String)> = b.entries.iter().enumerate().map(|(n, e)| function(b, e, n)).collect();
        let source = program(b, &functions);
        let mut sm = mizan_syntax::SourceMap::default();
        let (_, _, diags) = mizan_check::analyze(&mut sm, "t.mz", &source);
        if !diags.is_empty() {
            wrong.push_str(&format!("{}:\n{source}{}\n", b.name, diags.iter().map(|d| d.render(&sm)).collect::<String>()));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn an_unlisted_method_is_unknown() {
    let mut sm = mizan_syntax::SourceMap::default();
    let (_, _, diags) = mizan_check::analyze(&mut sm, "t.mz", "fn f(s: String) -> Int = s.no_such_method()\n");
    assert!(!diags.is_empty());
}
