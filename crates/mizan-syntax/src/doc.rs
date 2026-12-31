//! Doc comments. There is no special syntax: the `//` lines directly above a declaration, with no
//! blank line between, document it (as in Go). A field or variant may also be documented by the
//! comment at the end of its line, and a module by the comment block at the top of its file.
use crate::lexer;

/// The comments of one source file, for looking up what documents a position.
pub struct Comments<'s> {
    src: &'s str,
    /// `(start, end)` byte ranges of every comment, in order.
    spans: Vec<(usize, usize)>,
}

/// A fenced code block in a doc comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// What follows the opening fence: empty, `mizan`, `mizan fragment`, `text`, ...
    pub info: String,
    pub code: String,
}

impl Sample {
    /// Should the sample be checked? Untagged, `mizan` and `mizan run` blocks are Mizan that must
    /// compile.
    pub fn is_checked(&self) -> bool {
        matches!(self.info.as_str(), "" | "mizan" | "mizan run")
    }
}

/// `// text` as `text`. `None` for a rule such as `// ===== Sets =====`, which separates
/// sections and documents nothing.
fn text_of(comment: &str) -> Option<&str> {
    let t = comment.strip_prefix("//").unwrap_or(comment);
    let t = t.strip_prefix(' ').unwrap_or(t).trim_end();
    let rule = ["===", "---", "***"].iter().any(|r| t.trim_start().starts_with(r));
    (!rule).then_some(t)
}

fn join(mut lines: Vec<&str>) -> String {
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

impl<'s> Comments<'s> {
    pub fn new(src: &'s str) -> Self {
        let (toks, _) = lexer::lex(0, src);
        let mut spans = Vec::new();
        let mut scan = |from: usize, to: usize| {
            let Some(gap) = src.get(from..to) else { return };
            let mut i = 0;
            while let Some(k) = gap[i..].find("//") {
                let s = i + k;
                let e = gap[s..].find('\n').map_or(gap.len(), |n| s + n);
                spans.push((from + s, from + e));
                i = e;
            }
        };
        let mut prev = 0;
        for t in &toks {
            let (s, e) = (t.span.start as usize, t.span.end as usize);
            if s > prev {
                scan(prev, s.min(src.len()));
            }
            prev = prev.max(e.min(src.len()));
        }
        scan(prev, src.len());
        Comments { src, spans }
    }

    /// The comment that starts the line beginning at `line`, if the line holds nothing else.
    fn whole_line(&self, line: usize) -> Option<&'s str> {
        let rest = &self.src[line..];
        let start = line + (rest.len() - rest.trim_start_matches([' ', '\t']).len());
        let i = self.spans.binary_search_by_key(&start, |s| s.0).ok()?;
        Some(&self.src[start..self.spans[i].1])
    }

    fn line_start(&self, pos: usize) -> usize {
        self.src[..pos.min(self.src.len())].rfind('\n').map_or(0, |k| k + 1)
    }

    /// The doc comment of the declaration that starts at byte `pos`: the comment lines directly
    /// above its line. Attribute lines (`@total`, `@derive(..)`) may stand in between.
    pub fn above(&self, pos: usize) -> String {
        let mut line = self.line_start(pos);
        let mut lines = Vec::new();
        while line > 0 {
            line = self.line_start(line - 1);
            match self.whole_line(line) {
                Some(c) => match text_of(c) {
                    Some(t) => lines.push(t),
                    None => break,
                },
                None if lines.is_empty() && self.src[line..].trim_start_matches([' ', '\t']).starts_with('@') => {}
                None => break,
            }
        }
        lines.reverse();
        join(lines)
    }

    /// The comment that ends the line of `start`, unless another member follows on that line
    /// (the comment then belongs to the last one).
    pub fn trailing(&self, start: usize) -> String {
        let i = self.spans.partition_point(|s| s.0 < start);
        let Some(&(s, e)) = self.spans.get(i) else { return String::new() };
        let gap = &self.src[start.min(s)..s];
        if gap.contains('\n') {
            return String::new();
        }
        let mut depth = 0i32;
        for (k, c) in gap.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' | ';' if depth <= 0 && !gap[k + 1..].trim().is_empty() => return String::new(),
                _ => {}
            }
        }
        text_of(&self.src[s..e]).unwrap_or_default().to_string()
    }

    /// The doc comment of the field or variant that starts at `start`: the lines above, or else
    /// the comment at the end of its line.
    pub fn member(&self, start: usize) -> String {
        // A member that follows another one on its line has no lines of its own above.
        let line = self.line_start(start);
        let above = if self.src[line..start.min(self.src.len())].trim().is_empty() { self.above(start) } else { String::new() };
        if above.is_empty() { self.trailing(start) } else { above }
    }

    /// The documentation of the module: the comment block before the `module` line, or else at
    /// the top of the file when a blank line or an `import` follows it.
    pub fn module(&self) -> String {
        let mut lines = Vec::new();
        let mut line = 0;
        loop {
            if line >= self.src.len() {
                break;
            }
            let next = self.src[line..].find('\n').map_or(self.src.len(), |k| line + k + 1);
            match self.whole_line(line) {
                Some(c) => lines.extend(text_of(c)),
                None => {
                    let t = self.src[line..next].trim();
                    let ok = t.is_empty() || t.starts_with("module ") || t.starts_with("import ") || t.starts_with("@trusted");
                    if !ok {
                        return String::new();
                    }
                    break;
                }
            }
            line = next;
        }
        join(lines)
    }
}

/// The fenced code blocks of a doc comment.
pub fn samples(doc: &str) -> Vec<Sample> {
    let mut out = Vec::new();
    let mut lines = doc.lines();
    while let Some(l) = lines.next() {
        let Some(info) = l.trim_start().strip_prefix("```") else { continue };
        let indent = l.len() - l.trim_start().len();
        let mut code = String::new();
        for l in lines.by_ref() {
            if l.trim_start().starts_with("```") {
                break;
            }
            let cut = l.len() - l.trim_start().len();
            code.push_str(&l[cut.min(indent)..]);
            code.push('\n');
        }
        out.push(Sample { info: info.trim().to_string(), code });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "// The module.\n// Two lines.\nmodule m\n\n// Not this: a blank line follows.\n\n// Adds.\n// ```\n// assert add(1, 2) == 3\n// ```\n@total\nfn add(a: Int, b: Int) -> Int = a + b\n\n// ===== Records =====\nrecord P {\n  x: Int // across\n  // down\n  y: Int\n}\n\nfn s() -> String = \"\"\"\n  // not a comment\n  \"\"\"\nfn t() -> Int = 1\n";

    #[test]
    fn finds_what_documents_a_declaration() {
        let c = Comments::new(SRC);
        let at = |s: &str| SRC.find(s).unwrap();
        assert_eq!(c.module(), "The module.\nTwo lines.");
        let add = c.above(at("fn add"));
        assert_eq!(add, "Adds.\n```\nassert add(1, 2) == 3\n```");
        assert_eq!(samples(&add), [Sample { info: String::new(), code: "assert add(1, 2) == 3\n".into() }]);
        assert_eq!(c.above(at("record P")), "");
        assert_eq!(c.member(at("x: Int")), "across");
        assert_eq!(c.member(at("y: Int")), "down");
        assert_eq!(c.above(at("fn t")), "");
    }

    #[test]
    fn the_formatter_keeps_doc_comments_above_their_declarations() {
        let out = crate::fmt::format(SRC).unwrap();
        let c = Comments::new(&out);
        assert_eq!(c.above(out.find("fn add").unwrap()), "Adds.\n```\nassert add(1, 2) == 3\n```");
        assert_eq!(c.member(out.find("y: Int").unwrap()), "down");
    }
}
