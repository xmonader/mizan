//! A small Mizan highlighter producing the same classes as `site/tools/highlight.py`.

const KEYWORDS: &[&str] = &[
    "module", "import", "pub", "fn", "let", "var", "if", "else", "match", "while", "for", "in", "loop", "break", "continue", "return", "record", "enum", "type", "trait", "impl", "law", "requires",
    "ensures", "invariant", "decreases", "test", "actor", "on", "scope", "with", "and", "or", "not", "inout", "assert", "forall", "exists", "distinct", "range", "where", "select", "after", "closed",
    "from", "ghost", "lemma", "macro", "quote", "resource", "sink", "drop", "channel", "as", "dyn", "const", "foreign", "bench",
];
const CONSTANTS: &[&str] = &["true", "false", "self", "result", "none"];
const OPS: &[&str] = &["|>", "=>", "->", "..=", "..<", "..", "+%", "-%", "*%", "+|", "-|", "*|", "==", "!=", "<=", ">=", "+=", "-=", "*=", "-", "+", "*", "/", "%", "<", ">", "=", "|", "?"];

/// Escape text for HTML element content.
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            _ => o.push(c),
        }
    }
    o
}

/// Escape text for an attribute value in double quotes.
pub fn attr(s: &str) -> String {
    esc(s).replace('"', "&quot;")
}

fn span(cls: &str, t: &str) -> String {
    format!("<span class=\"{cls}\">{}</span>", esc(t))
}

struct H<'s> {
    s: &'s [char],
    i: usize,
    out: String,
    prev: String,
}

/// Highlight Mizan source as HTML.
pub fn mizan(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut h = H { s: &chars, i: 0, out: String::new(), prev: String::new() };
    h.code(false);
    h.out
}

impl H<'_> {
    fn at(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }
    fn starts(&self, p: &str) -> bool {
        p.chars().enumerate().all(|(k, c)| self.at(k) == Some(c))
    }
    fn ident_end(&self, from: usize) -> usize {
        let mut j = from;
        if j < self.s.len() && (self.s[j].is_alphabetic() || self.s[j] == '_') {
            while j < self.s.len() && (self.s[j].is_alphanumeric() || self.s[j] == '_') {
                j += 1;
            }
        }
        j
    }
    fn text(&self, a: usize, b: usize) -> String {
        self.s[a..b].iter().collect()
    }
    fn code(&mut self, stop_at_brace: bool) {
        let mut depth = 0i32;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if self.starts("//") {
                let mut e = self.i;
                while e < self.s.len() && self.s[e] != '\n' {
                    e += 1;
                }
                let t = self.text(self.i, e);
                self.out += &span("c-com", &t);
                self.i = e;
            } else if c == '"' {
                self.string();
            } else if c == '{' {
                depth += 1;
                self.out.push('{');
                self.i += 1;
            } else if c == '}' {
                if stop_at_brace && depth == 0 {
                    return;
                }
                depth -= 1;
                self.out.push('}');
                self.i += 1;
            } else if c == '@' || c == '$' {
                let e = self.ident_end(self.i + 1);
                if e > self.i + 1 {
                    let t = self.text(self.i, e);
                    self.out += &span("c-at", &t);
                    self.i = e;
                } else {
                    self.out += &esc(&c.to_string());
                    self.i += 1;
                }
            } else if c.is_ascii_digit() {
                let mut e = self.i;
                while e < self.s.len() && (self.s[e].is_ascii_alphanumeric() || self.s[e] == '_' || (self.s[e] == '.' && self.s.get(e + 1).is_some_and(|d| d.is_ascii_digit()))) {
                    e += 1;
                }
                let t = self.text(self.i, e);
                self.out += &span("c-num", &t);
                self.i = e;
            } else if c.is_alphabetic() || c == '_' {
                self.word();
            } else if let Some(op) = OPS.iter().find(|o| self.starts(o)) {
                self.out += &span("c-op", op);
                self.i += op.chars().count();
            } else {
                self.out += &esc(&c.to_string());
                self.i += 1;
            }
        }
    }
    fn word(&mut self) {
        let e = self.ident_end(self.i);
        let w = self.text(self.i, e);
        let nxt = self.s.get(e).copied();
        let after_dot = self.i > 0 && self.s[self.i - 1] == '.';
        let mut end = e;
        if after_dot {
            if nxt == Some('(') {
                self.out += &span("c-fn", &w);
            } else {
                self.out += &esc(&w);
            }
        } else if nxt == Some('!') && self.s.get(e + 1) != Some(&'=') {
            self.out += &span("c-at", &format!("{w}!"));
            end += 1;
        } else if KEYWORDS.contains(&w.as_str()) {
            self.out += &span("c-kw", &w);
        } else if CONSTANTS.contains(&w.as_str()) {
            self.out += &span("c-con", &w);
        } else if w.chars().next().is_some_and(|c| c.is_uppercase()) {
            self.out += &span("c-ty", &w);
        } else if ["fn", "on", "law", "lemma"].contains(&self.prev.as_str()) || nxt == Some('(') {
            self.out += &span("c-fn", &w);
        } else {
            self.out += &esc(&w);
        }
        self.prev = w;
        self.i = end;
    }
    fn string(&mut self) {
        let mut buf = String::from("\"");
        self.i += 1;
        let flush = |buf: &mut String, out: &mut String| {
            if !buf.is_empty() {
                *out += &span("c-str", buf);
                buf.clear();
            }
        };
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c == '\\' {
                flush(&mut buf, &mut self.out);
                let t = self.text(self.i, (self.i + 2).min(self.s.len()));
                self.out += &span("c-esc", &t);
                self.i += 2;
            } else if c == '$' && self.at(1) == Some('{') {
                flush(&mut buf, &mut self.out);
                self.out += &span("c-esc", "${");
                self.i += 2;
                self.code(true);
                if self.i < self.s.len() {
                    self.out += &span("c-esc", "}");
                    self.i += 1;
                }
            } else if c == '"' {
                buf.push('"');
                self.i += 1;
                break;
            } else if c == '\n' {
                break;
            } else {
                buf.push(c);
                self.i += 1;
            }
        }
        flush(&mut buf, &mut self.out);
    }
}
