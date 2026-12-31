//! Cut a C translation unit that the backends wrote into several that can be compiled apart.
//!
//! This is not a C parser. It knows the shapes that the runtime and the generated code use: one
//! top-level declaration ends at a `;`, a function definition at the `}` of its body, and a
//! directive at the end of its line. A shape it does not know makes the C compiler fail, never
//! build something else, so the tests of development builds keep the runtime within it.

/// One top-level piece of a unit, with the comments before it.
pub struct Item<'a> {
    pub text: &'a str,
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// A preprocessor line: kept in every unit.
    Directive,
    /// A type, a prototype, an `extern` declaration or an inline function: kept in every unit.
    Shared,
    /// A function definition.
    Function,
    /// A variable definition.
    Variable,
}

/// Cut `c` into its top-level pieces. Concatenated, their texts give `c` back.
pub fn items(c: &str) -> Vec<Item<'_>> {
    let b = c.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    // Of the piece being read: its nesting, whether it has any code yet, the last significant
    // character and whether the open brace at depth 0 is a function body.
    let (mut brace, mut paren, mut code, mut last, mut body) = (0i32, 0i32, false, 0u8, false);
    // The nesting at each open `#if`: its branches each start from there.
    let mut conditions: Vec<(i32, i32)> = Vec::new();
    while i < b.len() {
        let ch = b[i];
        match ch {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                i = b[i..].iter().position(|&x| x == b'\n').map_or(b.len(), |p| i + p);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = comment_end(c, i);
                continue;
            }
            b'"' | b'\'' => {
                i += 1;
                while i < b.len() && b[i] != ch {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                (code, last) = (true, ch);
            }
            // `#line` belongs to the code it stands before, not to every unit.
            b'#' if c[i..].starts_with("#line ") => {
                i = b[i..].iter().position(|&x| x == b'\n').map_or(b.len(), |p| i + p);
                continue;
            }
            b'#' if (i == 0 || b[..i].iter().rev().find(|&&x| x != b' ' && x != b'\t').is_none_or(|&x| x == b'\n')) => {
                // A directive, with its continuation lines and the comments that start on it.
                let mut j = i;
                while j < b.len() && !(b[j] == b'\n' && b[j - 1] != b'\\') {
                    if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                        j = comment_end(c, j);
                    } else {
                        j += 1;
                    }
                }
                let end = (j + 1).min(b.len());
                let directive = c[i + 1..end].trim_start();
                if directive.starts_with("if") {
                    conditions.push((brace, paren));
                } else if directive.starts_with("el") {
                    (brace, paren) = conditions.last().copied().unwrap_or((brace, paren));
                } else if directive.starts_with("endif") {
                    conditions.pop();
                }
                if !code {
                    out.push(Item { text: &c[start..end], kind: Kind::Directive });
                    start = end;
                }
                i = end;
                continue;
            }
            b'(' | b'[' => {
                paren += 1;
                (code, last) = (true, ch);
            }
            b')' | b']' => {
                paren -= 1;
                last = ch;
                // A macro that writes whole definitions, alone on its line: no `;` ends it.
                let after = b[i + 1..].iter().position(|x| !x.is_ascii_whitespace()).map_or(b.len(), |p| i + 1 + p);
                if paren == 0 && brace == 0 && b.get(after) != Some(&b'{') && b[i + 1..after].contains(&b'\n') && is_macro_call(&c[start..i + 1]) {
                    out.push(Item { text: &c[start..i + 1], kind: Kind::Shared });
                    start = i + 1;
                    (code, last) = (false, 0);
                }
            }
            b'{' => {
                if brace == 0 && paren == 0 && last == b')' {
                    body = true;
                }
                brace += 1;
                (code, last) = (true, ch);
            }
            b'}' => {
                brace -= 1;
                last = ch;
                if brace == 0 && body {
                    let text = &c[start..i + 1];
                    out.push(Item { text, kind: classify(text, true) });
                    start = i + 1;
                    (code, last, body) = (false, 0, false);
                }
            }
            b';' if brace == 0 && paren == 0 => {
                let text = &c[start..i + 1];
                out.push(Item { text, kind: classify(text, false) });
                start = i + 1;
                (code, last) = (false, 0);
            }
            b' ' | b'\t' | b'\r' | b'\n' => {}
            _ => (code, last) = (true, ch),
        }
        i += 1;
    }
    if start < c.len() {
        out.push(Item { text: &c[start..], kind: Kind::Shared });
    }
    out
}

/// Is `text` a call of a macro and nothing else: `NAME(...)`?
fn is_macro_call(text: &str) -> bool {
    let code = code_of(text);
    code.find('(').is_some_and(|p| p > 0 && code[..p].bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
}

fn comment_end(c: &str, at: usize) -> usize {
    c[at + 2..].find("*/").map_or(c.len(), |p| at + 2 + p + 2)
}

/// `text` without the white space and comments it starts with.
fn code_of(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        if text.starts_with("/*") {
            text = &text[comment_end(text, 0)..];
        } else if text.starts_with("//") || text.starts_with("#line ") {
            text = &text[text.find('\n').map_or(text.len(), |p| p + 1)..];
        } else {
            return text;
        }
    }
}

/// `code` without its `__attribute__((...))`, whose parentheses are not those of a signature.
fn bare(code: &str) -> String {
    let mut out = String::new();
    let mut rest = code;
    while let Some(at) = rest.find("__attribute__") {
        out.push_str(&rest[..at]);
        rest = rest[at + "__attribute__".len()..].trim_start();
        if let Some(inner) = rest.strip_prefix('(') {
            let close = top_level(inner, b')').map_or(inner.len(), |p| p + 1);
            rest = &inner[close..];
        }
    }
    out.push_str(rest);
    out
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')).filter(|w| !w.is_empty())
}

fn classify(text: &str, function: bool) -> Kind {
    let code = &bare(code_of(text));
    let first = words(code).next().unwrap_or("");
    if matches!(first, "typedef" | "_Static_assert") {
        return Kind::Shared;
    }
    if is_inline(code) {
        return Kind::Shared;
    }
    if function {
        return Kind::Function;
    }
    if matches!(first, "struct" | "union" | "enum") && code.trim_end_matches([';', ' ']).ends_with('}') {
        return Kind::Shared;
    }
    if first == "extern" && top_level(code, b'=').is_none() {
        return Kind::Shared;
    }
    if matches!(first, "struct" | "union") && words(code).count() == 2 {
        return Kind::Shared; // a forward declaration
    }
    // A prototype has its first parenthesis right after a name; a variable of function pointer
    // type has `(*` there, and an initialized variable has its `=` before.
    let paren = top_level(code, b'(');
    let is_prototype = match (paren, top_level(code, b'=')) {
        (Some(p), None) => !code[p + 1..].trim_start().starts_with('*'),
        _ => false,
    };
    if is_prototype {
        Kind::Shared
    } else {
        Kind::Variable
    }
}

/// The first `want` of `s` that is outside brackets, braces, strings and comments.
fn top_level(s: &str, want: u8) -> Option<usize> {
    let b = s.as_bytes();
    let (mut depth, mut i) = (0i32, 0);
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = comment_end(s, i);
                continue;
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            x if x == want && depth == 0 => return Some(i),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_inline(code: &str) -> bool {
    let code = bare(code);
    let found = words(&code[..code.find(['(', '{', '=']).unwrap_or(code.len())]).any(|w| w == "inline" || w == "MZ_INLINE");
    found
}

/// `text` without the `static` that starts its code (or, in a macro, that starts its body).
/// An inline function keeps it: every unit has its own.
pub fn external(text: &str) -> String {
    let code = code_of(text);
    let at = text.len() - code.len();
    if let Some(rest) = code.strip_prefix("static ").filter(|_| !is_inline(code)) {
        return format!("{}{rest}", &text[..at]);
    }
    if code.starts_with("#define ") && !code.contains("inline") {
        return text.replacen(") static ", ") ", 1);
    }
    text.to_string()
}

/// The declaration that lets another unit use the definition `it`.
pub fn declaration(it: &Item) -> String {
    let code = code_of(it.text);
    let code = code.strip_prefix("static ").unwrap_or(code);
    match it.kind {
        Kind::Function => format!("{};\n", code[..top_level(code, b'{').unwrap_or(code.len())].trim_end()),
        Kind::Variable => {
            let code = code.strip_prefix("extern ").unwrap_or(code).trim_end().trim_end_matches(';');
            let mut decl = String::from("extern ");
            let mut rest = code;
            // `a = 1, b = 2` declares `a, b`.
            while let Some(eq) = top_level(rest, b'=') {
                decl.push_str(rest[..eq].trim_end());
                rest = &rest[eq..];
                rest = &rest[top_level(rest, b',').unwrap_or(rest.len())..];
            }
            decl.push_str(rest);
            decl.push_str(";\n");
            decl
        }
        _ => format!("{}\n", it.text),
    }
}

/// The name that the definition `it` gives a symbol, when it can be read off.
pub fn defined_name(it: &Item) -> Option<String> {
    let code = &bare(code_of(it.text));
    let end = match it.kind {
        Kind::Function => top_level(code, b'(')?,
        Kind::Variable => top_level(code, b'=').or_else(|| top_level(code, b';'))?,
        _ => return None,
    };
    let mut head = code[..end].trim_end();
    while head.ends_with(']') {
        head = head[..head.rfind('[')?].trim_end();
    }
    let from = head.rfind(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')).map_or(0, |p| p + 1);
    let name = &head[from..];
    // A macro that writes the signature (`BI(name)`) is all in capitals.
    (name.bytes().any(|b| b.is_ascii_lowercase())).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_and_declares() {
        let c = "#include <x.h>\n/* c; { */\ntypedef struct { int a; } T;\nstatic int n = 0, m;\nstatic const char *s[] = {\"}\", \"(\"};\nstatic void f(int);\nstatic inline int g(void) { return 1; }\nstatic void f(int x) { if (x) { f(';'); } }\nstatic void (*hook)(void);\n";
        let it = items(c);
        assert_eq!(it.iter().map(|i| i.text).collect::<String>(), c);
        use Kind::*;
        assert_eq!(it.iter().map(|i| i.kind).collect::<Vec<_>>(), [Directive, Shared, Variable, Variable, Shared, Shared, Function, Variable, Shared]);
        assert_eq!(declaration(&it[2]), "extern int n, m;\n");
        assert_eq!(declaration(&it[3]), "extern const char *s[];\n");
        assert_eq!(declaration(&it[6]), "void f(int x);\n");
        assert_eq!(declaration(&it[7]), "extern void (*hook)(void);\n");
        assert_eq!(defined_name(&it[3]), Some("s".into()));
        assert_eq!(defined_name(&it[6]), Some("f".into()));
    }
}
