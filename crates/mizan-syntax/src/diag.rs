//! Diagnostics with stable codes, rendered for humans or as JSON lines.
use crate::span::{SourceMap, Span};

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    /// Stable code such as `M0301`.
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    pub notes: Vec<String>,
}

impl Diagnostic {
    pub fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Diagnostic { code, message: message.into(), span, notes: Vec::new() }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Human-readable form with a source snippet and a caret under the span.
    pub fn render(&self, sm: &SourceMap) -> String {
        let kind = if self.is_warning() { "warning" } else { "error" };
        let mut s = format!("{kind}[{}]: {}\n", self.code, self.message);
        s += &render_location(sm, self.span);
        let pad = " ".repeat(self.span.line.to_string().len());
        for n in &self.notes {
            s += &format!("{pad} = note: {n}\n");
        }
        s
    }

    /// Whether this is a warning (a `W` code) rather than an error.
    pub fn is_warning(&self) -> bool {
        self.code.starts_with('W')
    }

    /// One JSON object on one line.
    pub fn to_json(&self, sm: &SourceMap) -> String {
        let notes: Vec<String> = self.notes.iter().map(|n| format!("\"{}\"", json_escape(n))).collect();
        format!(
            "{{\"code\":\"{}\",\"severity\":\"{}\",\"file\":\"{}\",\"line\":{},\"col\":{},\"message\":\"{}\",\"notes\":[{}]}}",
            self.code,
            if self.is_warning() { "warning" } else { "error" },
            json_escape(&sm.file(self.span.file).name),
            self.span.line,
            self.span.col,
            json_escape(&self.message),
            notes.join(",")
        )
    }
}

/// `  --> file:line:col` followed by the source line and a caret line.
pub fn render_location(sm: &SourceMap, span: Span) -> String {
    let f = sm.file(span.file);
    let mut s = format!("  --> {}:{}:{}\n", f.name, span.line, span.col);
    if span.line == 0 {
        return s;
    }
    if let Some(line_text) = f.text.lines().nth(span.line as usize - 1) {
        let ln = span.line.to_string();
        let pad = " ".repeat(ln.len());
        let prefix: String = line_text
            .chars()
            .take(span.col.saturating_sub(1) as usize)
            .map(|c| if c == '\t' { '\t' } else { ' ' })
            .collect();
        let width = sm.snippet(span).lines().next().map(|l| l.chars().count()).unwrap_or(0).max(1);
        s += &format!("{pad} |\n{ln} | {line_text}\n{pad} | {prefix}{}\n", "^".repeat(width));
    }
    s
}

pub fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_caret_and_json() {
        let mut sm = SourceMap::default();
        let f = sm.add("a.mz", "let x = 1\nlet p: Percent = 200\n");
        let d = Diagnostic::new("M0301", Span { file: f, start: 27, end: 30, line: 2, col: 18 }, "out of range");
        let r = d.render(&sm);
        assert!(r.contains("error[M0301]: out of range"));
        assert!(r.contains("--> a.mz:2:18"));
        assert!(r.contains("                 ^^^"));
        let j = d.to_json(&sm);
        assert!(j.starts_with("{\"code\":\"M0301\""));
        assert!(j.contains("\"line\":2,\"col\":18"));
        assert_eq!(json_escape("a\"b\n"), "a\\\"b\\n");
    }
}
