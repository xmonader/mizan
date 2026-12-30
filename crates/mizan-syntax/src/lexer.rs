//! Lexer. Produces tokens with spans. Newlines are significant: a `Newline` token ends a
//! statement, except when the line ends with an operator, `,`, an open bracket, `=>`, `->`,
//! `=`, `|>` or `|`, or when the next line starts with `|>`, `|` or `.` (a method chain).
use crate::diag::Diagnostic;
use crate::span::Span;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i128),
    Float(f64),
    Str(Vec<StrPart>),
    // keywords
    Module, Import, Pub, Fn, Let, Var, If, Else, Match, While, For, In, Loop, Break, Continue,
    Return, Record, Enum, Type, Trait, Impl, Law, Requires, Ensures, Invariant, Decreases, Test,
    Actor, On, Scope, With, And, Or, Not, True, False, Inout, Assert, Forall, Exists, Distinct,
    Range, Where, Select,
    // punctuation
    LParen, RParen, LBracket, RBracket, LBrace, RBrace, Comma, Colon, Dot, DotDot, DotDotEq,
    DotDotLt, Arrow, FatArrow, Eq, EqEq, NotEq, Lt, Le, Gt, Ge, Plus, Minus, Star, Slash, Percent,
    PlusWrap, MinusWrap, StarWrap, PlusSat, MinusSat, StarSat, PlusEq, MinusEq, StarEq, SlashEq, PercentEq, Pipe, Bar, Question, At, Bang, Dollar, Newline, Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    Lit(String),
    /// Tokens of an `${...}` interpolation, terminated by `Eof`.
    Expr(Vec<Token>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

pub const KEYWORDS: &[(&str, Tok)] = &[
    ("module", Tok::Module), ("import", Tok::Import), ("pub", Tok::Pub), ("fn", Tok::Fn),
    ("let", Tok::Let), ("var", Tok::Var), ("if", Tok::If), ("else", Tok::Else),
    ("match", Tok::Match), ("while", Tok::While), ("for", Tok::For), ("in", Tok::In),
    ("loop", Tok::Loop), ("break", Tok::Break), ("continue", Tok::Continue),
    ("return", Tok::Return), ("record", Tok::Record), ("enum", Tok::Enum), ("type", Tok::Type),
    ("trait", Tok::Trait), ("impl", Tok::Impl), ("law", Tok::Law), ("requires", Tok::Requires),
    ("ensures", Tok::Ensures), ("invariant", Tok::Invariant), ("decreases", Tok::Decreases),
    ("test", Tok::Test), ("actor", Tok::Actor), ("on", Tok::On), ("scope", Tok::Scope),
    ("with", Tok::With), ("and", Tok::And), ("or", Tok::Or), ("not", Tok::Not),
    ("true", Tok::True), ("false", Tok::False), ("inout", Tok::Inout), ("assert", Tok::Assert),
    ("forall", Tok::Forall), ("exists", Tok::Exists), ("distinct", Tok::Distinct),
    ("range", Tok::Range), ("where", Tok::Where), ("select", Tok::Select),
];

/// Printable form of a token for error messages.
pub fn describe(t: &Tok) -> String {
    if let Some((k, _)) = KEYWORDS.iter().find(|(_, kt)| kt == t) {
        return format!("`{k}`");
    }
    let s = match t {
        Tok::Ident(s) => return format!("identifier `{s}`"),
        Tok::Int(n) => return format!("integer `{n}`"),
        Tok::Float(f) => return format!("number `{f}`"),
        Tok::Str(_) => return "string literal".into(),
        Tok::Newline => return "end of line".into(),
        Tok::Eof => return "end of file".into(),
        Tok::LParen => "(", Tok::RParen => ")", Tok::LBracket => "[", Tok::RBracket => "]",
        Tok::LBrace => "{", Tok::RBrace => "}", Tok::Comma => ",", Tok::Colon => ":",
        Tok::Dot => ".", Tok::DotDot => "..", Tok::DotDotEq => "..=", Tok::DotDotLt => "..<",
        Tok::Arrow => "->", Tok::FatArrow => "=>", Tok::Eq => "=", Tok::EqEq => "==",
        Tok::NotEq => "!=", Tok::Lt => "<", Tok::Le => "<=", Tok::Gt => ">", Tok::Ge => ">=",
        Tok::Plus => "+", Tok::Minus => "-", Tok::Star => "*", Tok::Slash => "/",
        Tok::Percent => "%", Tok::PlusWrap => "+%", Tok::MinusWrap => "-%", Tok::StarWrap => "*%",
        Tok::PlusSat => "+|", Tok::MinusSat => "-|", Tok::StarSat => "*|",
        Tok::PlusEq => "+=", Tok::MinusEq => "-=", Tok::StarEq => "*=", Tok::SlashEq => "/=", Tok::PercentEq => "%=", Tok::Pipe => "|>", Tok::Bar => "|",
        Tok::Question => "?",
        Tok::At => "@", Tok::Bang => "!", Tok::Dollar => "$",
        _ => "token",
    };
    format!("`{s}`")
}

/// Tokens after which a newline does not end the statement.
pub fn continues_line(t: &Tok) -> bool {
    use Tok::*;
    matches!(
        t,
        Plus | Minus | Star | Slash | Percent | PlusWrap | MinusWrap | StarWrap | PlusSat | MinusSat | StarSat | EqEq | NotEq
            | Lt | Le | Gt | Ge | And | Or | Not | Comma | LParen | LBracket | LBrace | FatArrow
            | Arrow | Eq | Pipe | Bar | Dot | DotDotEq | DotDotLt | PlusEq | MinusEq | StarEq | SlashEq | PercentEq | Newline
    )
}

struct Lexer {
    chars: Vec<char>,
    offs: Vec<u32>,
    pos: usize,
    line: u32,
    col: u32,
    file: u16,
    diags: Vec<Diagnostic>,
}

pub fn lex(file: u16, src: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    let mut offs = Vec::with_capacity(src.len() + 1);
    let mut chars = Vec::with_capacity(src.len());
    for (i, c) in src.char_indices() {
        offs.push(i as u32);
        chars.push(c);
    }
    offs.push(src.len() as u32);
    let mut lx = Lexer { chars, offs, pos: 0, line: 1, col: 1, file, diags: Vec::new() };
    let toks = lx.tokens(false);
    (toks, lx.diags)
}

/// The value of an integer literal's text (`255`, `0xFF`, `0b1010`, `0o17`; no underscores).
pub fn int_literal_value(s: &str) -> Option<u64> {
    let (radix, digits) = match s.get(..2) {
        Some("0x" | "0X") => (16, &s[2..]),
        Some("0b" | "0B") => (2, &s[2..]),
        Some("0o" | "0O") => (8, &s[2..]),
        _ => (10, s),
    };
    u64::from_str_radix(digits, radix).ok()
}

impl Lexer {
    fn peek(&self, k: usize) -> char {
        self.chars.get(self.pos + k).copied().unwrap_or('\0')
    }

    fn bump(&mut self) -> char {
        let c = self.peek(0);
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        c
    }

    fn here(&self) -> Span {
        let o = self.offs[self.pos.min(self.chars.len())];
        Span { file: self.file, start: o, end: o, line: self.line, col: self.col }
    }

    fn finish(&self, mut s: Span) -> Span {
        s.end = self.offs[self.pos.min(self.chars.len())];
        s
    }

    fn err(&mut self, code: &'static str, span: Span, msg: impl Into<String>) {
        self.diags.push(Diagnostic::new(code, span, msg));
    }

    /// Does the next non-blank line start with `|>`, `|` or a `.` method chain?
    fn next_line_continues(&self) -> bool {
        let mut i = self.pos;
        loop {
            match self.chars.get(i).copied() {
                Some(' ') | Some('\t') | Some('\r') | Some('\n') => i += 1,
                Some('/') if self.chars.get(i + 1) == Some(&'/') => {
                    while i < self.chars.len() && self.chars[i] != '\n' {
                        i += 1;
                    }
                }
                Some('|') => return true,
                Some('.') => return self.chars.get(i + 1) != Some(&'.'),
                _ => return false,
            }
        }
    }

    fn push_newline(&self, out: &mut Vec<Token>, span: Span) {
        match out.last() {
            None => return,
            Some(t) if continues_line(&t.tok) => return,
            _ => {}
        }
        if self.next_line_continues() {
            return;
        }
        out.push(Token { tok: Tok::Newline, span });
    }

    /// Lex until end of input, or (when `nested`) until the `}` closing an interpolation.
    fn tokens(&mut self, nested: bool) -> Vec<Token> {
        let mut out: Vec<Token> = Vec::new();
        let mut depth = 0usize;
        loop {
            let c = self.peek(0);
            if c == '\0' && self.pos >= self.chars.len() {
                if nested {
                    let sp = self.here();
                    self.err("M0002", sp, "unterminated `${` interpolation");
                }
                break;
            }
            match c {
                ' ' | '\t' | '\r' => {
                    self.bump();
                    continue;
                }
                '/' if self.peek(1) == '/' => {
                    while self.peek(0) != '\n' && self.pos < self.chars.len() {
                        self.bump();
                    }
                    continue;
                }
                '\n' => {
                    let sp = self.here();
                    self.bump();
                    // Inside braces of an interpolation, as in a `match`, lines end things.
                    if !nested || depth > 0 {
                        self.push_newline(&mut out, sp);
                    }
                    continue;
                }
                _ => {}
            }
            let start = self.here();
            let after_dot = matches!(out.last(), Some(Token { tok: Tok::Dot, .. }));
            let tok = match c {
                '"' => self.string(),
                c if c.is_ascii_digit() => self.number(after_dot),
                c if c.is_alphabetic() || c == '_' => {
                    let mut s = String::new();
                    while self.peek(0).is_alphanumeric() || self.peek(0) == '_' {
                        s.push(self.bump());
                    }
                    KEYWORDS.iter().find(|(k, _)| *k == s).map(|(_, t)| t.clone()).unwrap_or(Tok::Ident(s))
                }
                _ => {
                    self.bump();
                    let n = self.peek(0);
                    let two = |lx: &mut Lexer, t: Tok| {
                        lx.bump();
                        t
                    };
                    match c {
                        '(' => Tok::LParen,
                        ')' => Tok::RParen,
                        '[' => Tok::LBracket,
                        ']' => Tok::RBracket,
                        '{' => Tok::LBrace,
                        '}' => Tok::RBrace,
                        ',' => Tok::Comma,
                        ':' => Tok::Colon,
                        '?' => Tok::Question,
                        '@' => Tok::At,
                        '$' => Tok::Dollar,
                        ';' => Tok::Newline,
                        '.' if n == '.' => {
                            self.bump();
                            match self.peek(0) {
                                '=' => two(self, Tok::DotDotEq),
                                '<' => two(self, Tok::DotDotLt),
                                _ => Tok::DotDot,
                            }
                        }
                        '.' => Tok::Dot,
                        '-' if n == '>' => two(self, Tok::Arrow),
                        '-' if n == '=' => two(self, Tok::MinusEq),
                        '-' if n == '%' => two(self, Tok::MinusWrap),
                        '-' if n == '|' && self.peek(1) != '>' => two(self, Tok::MinusSat),
                        '-' => Tok::Minus,
                        '+' if n == '=' => two(self, Tok::PlusEq),
                        '+' if n == '%' => two(self, Tok::PlusWrap),
                        '+' if n == '|' && self.peek(1) != '>' => two(self, Tok::PlusSat),
                        '+' => Tok::Plus,
                        '*' if n == '=' => two(self, Tok::StarEq),
                        '*' if n == '%' => two(self, Tok::StarWrap),
                        '*' if n == '|' && self.peek(1) != '>' => two(self, Tok::StarSat),
                        '*' => Tok::Star,
                        '/' if n == '=' => two(self, Tok::SlashEq),
                        '/' => Tok::Slash,
                        '%' if n == '=' => two(self, Tok::PercentEq),
                        '%' => Tok::Percent,
                        '=' if n == '=' => two(self, Tok::EqEq),
                        '=' if n == '>' => two(self, Tok::FatArrow),
                        '=' => Tok::Eq,
                        '!' if n == '=' => two(self, Tok::NotEq),
                        // `name!` (no space): a macro use.
                        '!' if self.pos >= 2 && (self.chars[self.pos - 2].is_alphanumeric() || self.chars[self.pos - 2] == '_') => Tok::Bang,
                        '<' if n == '=' => two(self, Tok::Le),
                        '<' => Tok::Lt,
                        '>' if n == '=' => two(self, Tok::Ge),
                        '>' => Tok::Gt,
                        '|' if n == '>' => two(self, Tok::Pipe),
                        '|' => Tok::Bar,
                        _ => {
                            let sp = self.finish(start);
                            let msg = if c == '!' {
                                "unexpected `!`; use `not` for negation".to_string()
                            } else {
                                format!("unexpected character `{c}`")
                            };
                            self.err("M0001", sp, msg);
                            continue;
                        }
                    }
                }
            };
            if nested {
                match tok {
                    Tok::LBrace => depth += 1,
                    Tok::RBrace if depth == 0 => return self.end_nested(out),
                    Tok::RBrace => depth -= 1,
                    _ => {}
                }
            }
            if tok == Tok::Newline && matches!(out.last(), Some(Token { tok: Tok::Newline, .. }) | None) {
                continue;
            }
            let span = self.finish(start);
            out.push(Token { tok, span });
        }
        let sp = self.here();
        if !nested && !matches!(out.last(), Some(Token { tok: Tok::Newline, .. }) | None) {
            out.push(Token { tok: Tok::Newline, span: sp });
        }
        out.push(Token { tok: Tok::Eof, span: sp });
        out
    }

    fn end_nested(&mut self, mut out: Vec<Token>) -> Vec<Token> {
        let sp = self.here();
        out.push(Token { tok: Tok::Eof, span: sp });
        out
    }

    /// The `{1F600}` of `\u{1F600}`.
    fn unicode_escape(&mut self) -> Option<char> {
        if self.peek(0) != '{' {
            return None;
        }
        self.bump();
        let mut hex = String::new();
        while self.peek(0).is_ascii_hexdigit() {
            hex.push(self.bump());
        }
        if self.peek(0) != '}' {
            return None;
        }
        self.bump();
        let digits = Some(&hex).filter(|h| (1..=6).contains(&h.len()))?;
        char::from_u32(u32::from_str_radix(digits, 16).ok()?)
    }

    fn string(&mut self) -> Tok {
        let start = self.here();
        self.bump();
        let mut parts = Vec::new();
        let mut buf = String::new();
        loop {
            let c = self.peek(0);
            if self.pos >= self.chars.len() || c == '\n' {
                let sp = self.finish(start);
                self.err("M0002", sp, "unterminated string literal");
                break;
            }
            match c {
                '"' => {
                    self.bump();
                    break;
                }
                '\\' => {
                    let esc_start = self.here();
                    self.bump();
                    let e = self.bump();
                    match e {
                        'n' => buf.push('\n'),
                        't' => buf.push('\t'),
                        'r' => buf.push('\r'),
                        '0' => buf.push('\0'),
                        '\\' => buf.push('\\'),
                        '"' => buf.push('"'),
                        '$' => buf.push('$'),
                        'u' => match self.unicode_escape() {
                            Some(c) => buf.push(c),
                            None => {
                                let sp = self.finish(esc_start);
                                self.err("M0002", sp, "`\\u{...}` takes 1 to 6 hexadecimal digits that name a character");
                            }
                        },
                        _ => {
                            let sp = self.finish(esc_start);
                            self.err("M0002", sp, format!("unknown escape `\\{e}`"));
                        }
                    }
                }
                '$' if self.peek(1) == '{' => {
                    self.bump();
                    self.bump();
                    if !buf.is_empty() {
                        parts.push(StrPart::Lit(std::mem::take(&mut buf)));
                    }
                    let toks = self.tokens(true);
                    parts.push(StrPart::Expr(toks));
                }
                _ => {
                    buf.push(self.bump());
                }
            }
        }
        if !buf.is_empty() || parts.is_empty() {
            parts.push(StrPart::Lit(buf));
        }
        Tok::Str(parts)
    }

    fn number(&mut self, after_dot: bool) -> Tok {
        let start = self.here();
        let mut s = String::new();
        let radix = match (self.peek(0), self.peek(1)) {
            ('0', 'x' | 'X') => 16,
            ('0', 'b' | 'B') => 2,
            ('0', 'o' | 'O') => 8,
            _ => 10,
        };
        if radix != 10 && self.peek(2).is_digit(radix) {
            s.push(self.bump());
            s.push(self.bump());
            while self.peek(0).is_digit(radix) || self.peek(0) == '_' {
                let c = self.bump();
                if c != '_' {
                    s.push(c);
                }
            }
            return match int_literal_value(&s) {
                Some(n) => Tok::Int(n as i128),
                None => {
                    let sp = self.finish(start);
                    self.err("M0003", sp, format!("integer literal `{s}` does not fit in 64 bits"));
                    Tok::Int(0)
                }
            };
        }
        while self.peek(0).is_ascii_digit() || self.peek(0) == '_' {
            let c = self.bump();
            if c != '_' {
                s.push(c);
            }
        }
        let mut is_float = false;
        if !after_dot && self.peek(0) == '.' && self.peek(1).is_ascii_digit() {
            is_float = true;
            s.push(self.bump());
            while self.peek(0).is_ascii_digit() || self.peek(0) == '_' {
                let c = self.bump();
                if c != '_' {
                    s.push(c);
                }
            }
        }
        if !after_dot
            && (self.peek(0) == 'e' || self.peek(0) == 'E')
            && (self.peek(1).is_ascii_digit() || ((self.peek(1) == '-' || self.peek(1) == '+') && self.peek(2).is_ascii_digit()))
        {
            is_float = true;
            s.push(self.bump());
            if self.peek(0) == '-' || self.peek(0) == '+' {
                s.push(self.bump());
            }
            while self.peek(0).is_ascii_digit() {
                s.push(self.bump());
            }
        }
        if is_float {
            Tok::Float(s.parse().unwrap_or(0.0))
        } else {
            match s.parse::<u64>() {
                Ok(n) => Tok::Int(n as i128),
                Err(_) => {
                    let sp = self.finish(start);
                    self.err("M0003", sp, format!("integer literal `{s}` does not fit in 64 bits"));
                    Tok::Int(0)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<Tok> {
        let (t, d) = lex(0, src);
        assert!(d.is_empty(), "{d:?}");
        t.into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn newline_rules() {
        use Tok::*;
        assert_eq!(kinds("a +\n b\nc"), vec![Ident("a".into()), Plus, Ident("b".into()), Newline, Ident("c".into()), Newline, Eof]);
        assert_eq!(kinds("xs\n  |> f()\n  .g()"), vec![Ident("xs".into()), Pipe, Ident("f".into()), LParen, RParen, Dot, Ident("g".into()), LParen, RParen, Newline, Eof]);
        assert_eq!(kinds("a; b"), vec![Ident("a".into()), Newline, Ident("b".into()), Newline, Eof]);
        assert_eq!(kinds("f(\n1,\n2\n)"), vec![Ident("f".into()), LParen, Int(1), Comma, Int(2), Newline, RParen, Newline, Eof]);
    }

    #[test]
    fn numbers_and_ranges() {
        use Tok::*;
        assert_eq!(kinds("1_000 2.5 1..=9 t.0.1"), vec![Int(1000), Float(2.5), Int(1), DotDotEq, Int(9), Ident("t".into()), Dot, Int(0), Dot, Int(1), Newline, Eof]);
        let (_, d) = lex(0, "99999999999999999999");
        assert_eq!(d[0].code, "M0003");
        assert_eq!(kinds("0xFF 0b1010 0o17 0xf_f 18446744073709551615"), vec![Int(255), Int(10), Int(15), Int(255), Int(18446744073709551615), Newline, Eof]);
    }

    #[test]
    fn interpolation() {
        let t = kinds("\"n=${a + 1}!\"");
        match &t[0] {
            Tok::Str(parts) => {
                assert_eq!(parts.len(), 3);
                assert_eq!(parts[0], StrPart::Lit("n=".into()));
                match &parts[1] {
                    StrPart::Expr(ts) => assert_eq!(ts.len(), 4),
                    _ => panic!(),
                }
            }
            _ => panic!(),
        }
        let (_, d) = lex(0, "\"abc");
        assert_eq!(d[0].code, "M0002");
    }

    #[test]
    fn spans_are_one_based() {
        let (t, _) = lex(0, "let x\n  = 5");
        assert_eq!((t[0].span.line, t[0].span.col), (1, 1));
        assert_eq!((t[3].span.line, t[3].span.col), (2, 3));
        assert_eq!((t[4].span.line, t[4].span.col), (2, 5));
    }
}
