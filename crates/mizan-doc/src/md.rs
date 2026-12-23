//! A small CommonMark subset to HTML, for doc comments and the docs pages: ATX headings,
//! paragraphs, fenced code, lists (nested by indentation), block quotes, pipe tables, and inline
//! code, emphasis, strong emphasis and links.
use crate::hl::{attr, esc, mizan};
use std::collections::HashSet;

/// How a document is rendered.
pub struct Render<'r> {
    /// Added to every heading level (`#` becomes `h{1 + shift}`), capped at 6.
    pub shift: usize,
    /// Rewrites link targets (for `.md` to `.html`).
    pub link: &'r dyn Fn(&str) -> String,
    /// Ids already used on the page; headings get fresh ones.
    pub ids: HashSet<String>,
    /// Prefix for heading ids, to keep them apart from other parts of the page.
    pub id_prefix: String,
    /// Headings collected for a table of contents: (level, id, text).
    pub toc: Vec<(usize, String, String)>,
}

impl<'r> Render<'r> {
    pub fn new(shift: usize, link: &'r dyn Fn(&str) -> String) -> Self {
        Render { shift, link, ids: HashSet::new(), id_prefix: String::new(), toc: Vec::new() }
    }

    /// A fresh id for heading text.
    pub fn fresh_id(&mut self, text: &str) -> String {
        let base = format!("{}{}", self.id_prefix, slug(text));
        let mut id = base.clone();
        let mut n = 2;
        while !self.ids.insert(id.clone()) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }

    pub fn html(&mut self, src: &str) -> String {
        let lines: Vec<&str> = src.lines().collect();
        let mut out = String::new();
        self.blocks(&lines, &mut out);
        out
    }

    fn blocks(&mut self, ls: &[&str], out: &mut String) {
        let mut i = 0;
        let mut para: Vec<&str> = Vec::new();
        let flush = |para: &mut Vec<&str>, out: &mut String, me: &Self| {
            if !para.is_empty() {
                let t = para.iter().map(|l| l.trim()).collect::<Vec<_>>().join("\n");
                *out += &format!("<p>{}</p>\n", me.inline(&t));
                para.clear();
            }
        };
        while i < ls.len() {
            let l = ls[i];
            let t = l.trim_start();
            if t.is_empty() {
                flush(&mut para, out, self);
                i += 1;
            } else if let Some(info) = t.strip_prefix("```") {
                flush(&mut para, out, self);
                let ind = l.len() - t.len();
                let mut body = Vec::new();
                i += 1;
                while i < ls.len() && !ls[i].trim_start().starts_with("```") {
                    let x = ls[i];
                    let lead = x.len() - x.trim_start().len();
                    body.push(&x[lead.min(ind)..]);
                    i += 1;
                }
                i += 1;
                *out += &code_block(info.trim(), &body.join("\n"));
            } else if t.starts_with('#') && t.trim_start_matches('#').starts_with(' ') {
                flush(&mut para, out, self);
                let n = t.len() - t.trim_start_matches('#').len();
                let text = t[n..].trim().trim_end_matches('#').trim();
                let lvl = (n + self.shift).min(6);
                let id = self.fresh_id(text);
                self.toc.push((lvl, id.clone(), plain(text)));
                *out += &format!("<h{lvl} id=\"{}\">{}<a class=\"anchor\" href=\"#{}\" aria-label=\"Link to this section\">#</a></h{lvl}>\n", attr(&id), self.inline(text), attr(&id));
                i += 1;
            } else if t.starts_with('>') {
                flush(&mut para, out, self);
                let mut q = Vec::new();
                while i < ls.len() && ls[i].trim_start().starts_with('>') {
                    let x = ls[i].trim_start()[1..].to_string();
                    q.push(x.strip_prefix(' ').map(str::to_string).unwrap_or(x));
                    i += 1;
                }
                let qs: Vec<&str> = q.iter().map(String::as_str).collect();
                let mut inner = String::new();
                self.blocks(&qs, &mut inner);
                *out += &format!("<div class=\"note\">\n{inner}</div>\n");
            } else if t.starts_with('|') && i + 1 < ls.len() && is_rule(ls[i + 1]) {
                flush(&mut para, out, self);
                let head = cells(t);
                i += 2;
                let mut rows = Vec::new();
                while i < ls.len() && ls[i].trim_start().starts_with('|') {
                    rows.push(cells(ls[i].trim()));
                    i += 1;
                }
                *out += "<div class=\"table-wrap\"><table>\n<thead><tr>";
                for h in &head {
                    *out += &format!("<th scope=\"col\">{}</th>", self.inline(h));
                }
                *out += "</tr></thead>\n<tbody>\n";
                for r in rows {
                    *out += "<tr>";
                    for c in r {
                        *out += &format!("<td>{}</td>", self.inline(&c));
                    }
                    *out += "</tr>\n";
                }
                *out += "</tbody></table></div>\n";
            } else if list_marker(t).is_some() && (para.is_empty() || l.len() == t.len()) {
                flush(&mut para, out, self);
                i = self.list(ls, i, out);
            } else {
                para.push(l);
                i += 1;
            }
        }
        flush(&mut para, out, self);
    }

    /// A list starting at line `i`; returns the line after it.
    fn list(&mut self, ls: &[&str], mut i: usize, out: &mut String) -> usize {
        let ind = ls[i].len() - ls[i].trim_start().len();
        let ordered = list_marker(ls[i].trim_start()).is_some_and(|(o, _)| o);
        *out += if ordered { "<ol>\n" } else { "<ul>\n" };
        while i < ls.len() {
            let l = ls[i];
            let t = l.trim_start();
            let li = l.len() - t.len();
            let Some((o, w)) = list_marker(t) else { break };
            if li != ind || o != ordered {
                break;
            }
            let mut item = vec![t[w..].to_string()];
            i += 1;
            // Continuation: indented lines, and blank lines followed by indented lines.
            while i < ls.len() {
                let x = ls[i];
                let xt = x.trim_start();
                let xi = x.len() - xt.len();
                if xt.is_empty() {
                    if i + 1 < ls.len() && (ls[i + 1].len() - ls[i + 1].trim_start().len()) > ind && !ls[i + 1].trim().is_empty() {
                        item.push(String::new());
                        i += 1;
                        continue;
                    }
                    break;
                }
                if xi <= ind {
                    break;
                }
                item.push(x[(ind + w).min(xi)..].to_string());
                i += 1;
            }
            let refs: Vec<&str> = item.iter().map(String::as_str).collect();
            let mut inner = String::new();
            if refs.iter().all(|l| !l.trim().is_empty()) && !refs.iter().skip(1).any(|l| list_marker(l.trim_start()).is_some() || l.trim_start().starts_with("```")) {
                inner = self.inline(&refs.iter().map(|l| l.trim()).collect::<Vec<_>>().join("\n"));
            } else {
                self.blocks(&refs, &mut inner);
                if let Some(s) = inner.strip_prefix("<p>") {
                    if let Some(k) = s.find("</p>\n") {
                        inner = format!("{}{}", &s[..k], &s[k + 4..]);
                    }
                }
            }
            *out += &format!("<li>{}</li>\n", inner.trim_end());
            while i < ls.len() && ls[i].trim().is_empty() && i + 1 < ls.len() && list_marker(ls[i + 1].trim_start()).is_some() && ls[i + 1].len() - ls[i + 1].trim_start().len() == ind {
                i += 1;
            }
        }
        *out += if ordered { "</ol>\n" } else { "</ul>\n" };
        i
    }

    /// Inline markup.
    pub fn inline(&self, s: &str) -> String {
        let cs: Vec<char> = s.chars().collect();
        let mut o = String::new();
        let mut i = 0;
        let mut text = String::new();
        let take = |text: &mut String, o: &mut String| {
            *o += &esc(text);
            text.clear();
        };
        while i < cs.len() {
            let c = cs[i];
            if c == '\\' && i + 1 < cs.len() && "\\`*_[]()#|<>".contains(cs[i + 1]) {
                text.push(cs[i + 1]);
                i += 2;
            } else if c == '`' {
                let n = cs[i..].iter().take_while(|&&x| x == '`').count();
                let close: String = "`".repeat(n);
                let rest: String = cs[i + n..].iter().collect();
                if let Some(k) = rest.find(&close) {
                    take(&mut text, &mut o);
                    let code = rest[..k].trim();
                    o += &format!("<code>{}</code>", esc(code));
                    i += n + rest[..k].chars().count() + n;
                } else {
                    text.push_str(&close);
                    i += n;
                }
            } else if c == '*' && cs.get(i + 1) == Some(&'*') {
                let rest: String = cs[i + 2..].iter().collect();
                if let Some(k) = rest.find("**") {
                    take(&mut text, &mut o);
                    o += &format!("<strong>{}</strong>", self.inline(&rest[..k]));
                    i += 2 + rest[..k].chars().count() + 2;
                } else {
                    text.push_str("**");
                    i += 2;
                }
            } else if (c == '*' || c == '_') && i + 1 < cs.len() && !cs[i + 1].is_whitespace() && (i == 0 || !cs[i - 1].is_alphanumeric()) {
                let rest: String = cs[i + 1..].iter().collect();
                let close = rest.char_indices().find(|&(k, x)| x == c && k > 0 && !rest[..k].ends_with(' ') && !rest[k + 1..].starts_with(|y: char| y.is_alphanumeric()));
                if let Some((k, _)) = close {
                    take(&mut text, &mut o);
                    o += &format!("<em>{}</em>", self.inline(&rest[..k]));
                    i += 1 + rest[..k].chars().count() + 1;
                } else {
                    text.push(c);
                    i += 1;
                }
            } else if c == '[' {
                let rest: String = cs[i + 1..].iter().collect();
                let link = rest.find("](").and_then(|k| rest[k + 2..].find(')').map(|e| (k, e)));
                match link {
                    Some((k, e)) if !rest[..k].contains('[') || rest[..k].contains('`') => {
                        take(&mut text, &mut o);
                        let target = &rest[k + 2..k + 2 + e];
                        o += &format!("<a href=\"{}\">{}</a>", attr(&(self.link)(target)), self.inline(&rest[..k]));
                        i += 1 + rest[..k + 2 + e + 1].chars().count();
                    }
                    _ => {
                        text.push('[');
                        i += 1;
                    }
                }
            } else {
                text.push(c);
                i += 1;
            }
        }
        take(&mut text, &mut o);
        o
    }
}

/// The text of inline markup without the markup (for tables of contents).
pub fn plain(s: &str) -> String {
    let mut o = String::new();
    let mut in_link_target = false;
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if in_link_target {
            if c == ')' {
                in_link_target = false;
            }
        } else if c == ']' && cs.get(i + 1) == Some(&'(') {
            in_link_target = true;
            i += 1;
        } else if !"`*[".contains(c) {
            o.push(c);
        }
        i += 1;
    }
    o
}

/// A fenced code block. The info string's first word is the language (`mizan` when empty);
/// doc-test attributes after a comma (`mizan,ignore`) are not shown.
pub fn code_block(info: &str, body: &str) -> String {
    let lang = info.split([',', ' ']).next().unwrap_or("").trim();
    let lang = if lang.is_empty() { "mizan" } else { lang };
    match lang {
        "mizan" | "mz" => {
            let body = doc_view(body);
            format!("<figure class=\"sample\"><figcaption class=\"bar\">mizan</figcaption><pre class=\"code\" data-lang=\"mizan\" tabindex=\"0\"><code>{}</code></pre></figure>\n", mizan(&body))
        }
        "output" | "text" | "console" | "sh" | "shell" | "toml" | "json" | "c" | "lean" | "go" | "python" | "ruby" | "rust" => {
            let cap = if lang == "output" { "output" } else { lang };
            let cls = if lang == "output" || lang == "console" { "term" } else { "code" };
            format!("<figure class=\"sample\"><figcaption class=\"bar\">{cap}</figcaption><pre class=\"{cls}\" data-lang=\"{}\" tabindex=\"0\"><code>{}</code></pre></figure>\n", attr(lang), esc(body))
        }
        other => format!("<figure class=\"sample\"><figcaption class=\"bar\">{}</figcaption><pre class=\"code\" tabindex=\"0\"><code>{}</code></pre></figure>\n", esc(other), esc(body)),
    }
}

/// An example as shown: lines starting with `# ` (setup a reader does not need) are hidden.
pub fn doc_view(body: &str) -> String {
    body.lines().filter(|l| !(l.trim_start().starts_with("# ") || l.trim() == "#")).collect::<Vec<_>>().join("\n")
}

fn is_rule(l: &str) -> bool {
    let t = l.trim();
    t.starts_with('|') && t.contains('-') && t.chars().all(|c| "|-: ".contains(c))
}

fn cells(l: &str) -> Vec<String> {
    let t = l.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    // A `|` inside backticks or escaped as `\|` is not a separator.
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut code = false;
    let mut prev = ' ';
    for c in t.chars() {
        if c == '`' {
            code = !code;
        }
        if c == '|' && !code && prev != '\\' {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            if c == '|' && prev == '\\' {
                cur.pop();
            }
            cur.push(c);
        }
        prev = c;
    }
    out.push(cur.trim().to_string());
    out
}

/// `- `, `* ` or `1. ` at the start: (ordered, marker width).
fn list_marker(t: &str) -> Option<(bool, usize)> {
    if t.starts_with("- ") || t.starts_with("* ") {
        return Some((false, 2));
    }
    let d = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if d > 0 && d < 4 && t[d..].starts_with(". ") {
        return Some((true, d + 2));
    }
    None
}

/// A heading's id: lower case, words joined by `-`.
/// A heading's anchor, as GitHub computes it, so that a link such as `errors.md#m0300` works both on
/// GitHub and on the generated site: lower case, letters, digits, `-` and `_` kept, spaces turned into
/// `-`, everything else dropped.
pub fn slug(s: &str) -> String {
    let p = plain(s).to_lowercase();
    let o: String = p.trim().chars().filter_map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { Some(c) } else if c == ' ' { Some('-') } else { None }).collect();
    if o.is_empty() {
        "section".into()
    } else {
        o
    }
}
