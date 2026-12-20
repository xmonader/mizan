//! Conversions between byte offsets and LSP positions (line, character), where a character
//! counts UTF-16 code units (the LSP default) or UTF-8 bytes (when negotiated).
pub struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> LineIndex {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        LineIndex { starts }
    }

    fn line_text<'t>(&self, text: &'t str, line: usize) -> &'t str {
        let s = self.starts[line];
        let e = self.starts.get(line + 1).map(|e| e - 1).unwrap_or(text.len());
        let l = &text[s..e];
        l.strip_suffix('\r').unwrap_or(l)
    }

    /// Position of byte offset `off` (clamped to the text and to a character boundary).
    pub fn position(&self, text: &str, off: usize, utf8: bool) -> (u32, u32) {
        let mut off = off.min(text.len());
        while !text.is_char_boundary(off) {
            off -= 1;
        }
        let line = self.starts.partition_point(|&s| s <= off) - 1;
        let s = self.starts[line];
        let col = if utf8 { off - s } else { text[s..off].chars().map(char::len_utf16).sum() };
        (line as u32, col as u32)
    }

    /// Byte offset of a position. A line past the end maps to the end of the text and a
    /// character past the end of its line to the end of that line.
    pub fn offset(&self, text: &str, line: u32, ch: u32, utf8: bool) -> usize {
        let line = line as usize;
        if line >= self.starts.len() {
            return text.len();
        }
        let s = self.starts[line];
        let l = self.line_text(text, line);
        if utf8 {
            let mut o = (ch as usize).min(l.len());
            while !l.is_char_boundary(o) {
                o -= 1;
            }
            return s + o;
        }
        let mut units = 0usize;
        for (i, c) in l.char_indices() {
            if units >= ch as usize {
                return s + i;
            }
            units += c.len_utf16();
        }
        s + l.len()
    }

    pub fn end(&self, text: &str, utf8: bool) -> (u32, u32) {
        self.position(text, text.len(), utf8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_and_utf8() {
        let t = "let a = 1\nlet é = \"😀x\"\r\nend";
        let ix = LineIndex::new(t);
        let x = t.find('x').unwrap();
        // `let é = "😀x"`: é is 1 UTF-16 unit (2 bytes), 😀 is 2 units (4 bytes).
        assert_eq!(ix.position(t, x, false), (1, 11));
        assert_eq!(ix.position(t, x, true), (1, 14));
        assert_eq!(ix.offset(t, 1, 11, false), x);
        assert_eq!(ix.offset(t, 1, 14, true), x);
        // Inside a surrogate pair rounds forward to the next character start; past the end
        // of a line clamps before `\r\n`.
        assert_eq!(ix.offset(t, 1, 10, false), x);
        assert_eq!(ix.offset(t, 1, 99, false), t.find('\r').unwrap());
        assert_eq!(ix.offset(t, 9, 0, false), t.len());
        assert_eq!(ix.position(t, t.len(), false), (2, 3));
        assert_eq!(ix.position(t, t.find('é').unwrap() + 1, false), (1, 4));
        assert_eq!(ix.end(t, false), (2, 3));
        assert_eq!(ix.offset(t, 0, 4, false), 4);
    }
}
