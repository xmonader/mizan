//! Source positions.

/// A region of one source file. `start`/`end` are byte offsets, `line`/`col` are 1-based
/// (col counts characters) and describe `start`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub file: u16,
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
}

impl Span {
    /// The span from the start of `self` to the end of `other`.
    pub fn to(self, other: Span) -> Span {
        if other.file != self.file {
            return self;
        }
        Span { end: self.end.max(other.end), ..self }
    }
}

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub name: String,
    pub text: String,
}

/// All files of one compilation, indexed by `Span::file`.
#[derive(Debug, Default, Clone)]
pub struct SourceMap {
    pub files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn add(&mut self, name: &str, text: &str) -> u16 {
        self.files.push(SourceFile { name: name.to_string(), text: text.to_string() });
        (self.files.len() - 1) as u16
    }

    pub fn file(&self, id: u16) -> &SourceFile {
        &self.files[id as usize]
    }

    /// The source text covered by `span`.
    pub fn snippet(&self, span: Span) -> &str {
        let t = &self.file(span.file).text;
        let s = (span.start as usize).min(t.len());
        let e = (span.end as usize).clamp(s, t.len());
        &t[s..e]
    }

    /// `file:line:col` for a span.
    pub fn location(&self, span: Span) -> String {
        format!("{}:{}:{}", self.file(span.file).name, span.line, span.col)
    }
}
