//! `mizan repl`: an interactive session over the checker and the reference interpreter.
//!
//! The session is one growing program: a generated `main` holds the accepted statements and the
//! accepted items (fn, record, enum, ...) follow it. Every input is checked as part of that whole
//! program (types are always re-checked), but each accepted statement runs once: the interpreter
//! resumes `main` after the statements that already ran, with the bindings they left behind, so
//! side effects are not repeated. An input that does not check, or that panics, is discarded and
//! the bindings stay as they were. Diagnostics point at the lines of the input, not at the
//! generated program.
//!
//! On a terminal (Linux) input goes through a small line editor: arrow keys, Home/End, history
//! kept in `~/.mizan_history`, and Tab completion of names in scope.
use mizan_eval::value::{show, Env};
use mizan_eval::{Interp, SharedBuf};
use mizan_syntax::ast::{ExprKind, ItemKind};
use mizan_syntax::{SourceMap, Span};
use std::io::{IsTerminal, Read, Write};

const HELP: &str = "Enter items (fn, record, enum, type, trait, impl, import, const), statements (let, var, ...)
or expressions; an expression prints `= value : Type`. Input continues while brackets are open.
Each statement runs once; later inputs see its bindings.
  :type <expr>   show the type of an expression without running it
  :reset         forget every item, statement and binding
  :help          show this help
  :quit          leave (end of input works too)";

const ITEM_KW: &[&str] = &["fn", "record", "enum", "type", "trait", "impl", "import", "pub", "actor", "const", "law", "test", "resource"];
const STMT_KW: &[&str] = &["let", "var", "for", "while", "loop", "return", "break", "continue"];
const KEYWORDS: &[&str] = &[
    "fn", "record", "enum", "type", "trait", "impl", "import", "pub", "actor", "const", "let", "var", "for", "while", "loop",
    "return", "break", "continue", "match", "if", "else", "in", "true", "false", "and", "or", "not", "scope", "select",
    "Int", "Float64", "Bool", "String", "Unit", "Bytes", "List", "Map", "Set", "Option", "Result", "Some", "None", "Ok", "Err", "sys",
];
const PROBE: &str = "MzReplProbe";
/// File name of the generated session program; locations in it are shown as `<input>:L:C` when they
/// fall inside the current input, and as `<session>` otherwise.
const SESSION: &str = "<session>";
const VALUE: &str = "_mz_v";

#[derive(Default)]
struct Session {
    imports: Vec<String>,
    items: Vec<String>,
    stmts: Vec<String>,
    /// Bindings left by the statements that ran; values may point into leaked earlier programs.
    env: Env<'static>,
    /// Statements of the generated `main` that already ran.
    ran: usize,
}

fn first_word(s: &str) -> &str {
    s.trim_start().split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("")
}

fn is_item(s: &str) -> bool {
    s.trim_start().starts_with('@') || ITEM_KW.contains(&first_word(s))
}

/// Open-bracket depth outside strings and `//` comments; an open `"""` string counts as one.
fn depth(s: &str) -> i64 {
    let quotes = |it: &std::iter::Peekable<std::str::Chars>| it.clone().take(2).eq(['"', '"']);
    let (mut d, mut in_str, mut esc) = (0i64, false, false);
    // Inside a `"""` string, and whether the string is raw.
    let (mut text, mut raw, mut prev) = (false, false, ' ');
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let before = std::mem::replace(&mut prev, c);
        if in_str {
            match c {
                _ if esc => esc = false,
                '\\' if !raw => esc = true,
                '"' if !text => in_str = false,
                '"' if quotes(&it) => {
                    it.nth(1);
                    (in_str, text) = (false, false);
                }
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                (in_str, raw, text) = (true, before == 'r', quotes(&it));
                if text {
                    it.nth(1);
                }
            }
            '/' if it.peek() == Some(&'/') => {
                for c in it.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '(' | '[' | '{' => d += 1,
            ')' | ']' | '}' => d -= 1,
            _ => {}
        }
    }
    d + i64::from(text)
}

/// An item whose parse fails only at its very end (`fn f(x: Int) -> Int` before its contract
/// and body) needs more lines.
fn incomplete_item(src: &str) -> bool {
    let mut n = 0;
    let (_, diags) = mizan_syntax::parse_file(0, src, &mut n);
    let end = src.trim_end().len();
    diags.iter().any(|d| d.span.start as usize >= end)
}

/// Where the user's input sits in a generated program: its first line (1-based) and its text.
struct At<'s> {
    line: usize,
    input: &'s str,
}

/// A diagnostic or panic rendered against the user's input lines when its span falls inside
/// them, and against the session otherwise.
/// Rewrites `<session>:L:C` locations inside a message or note: a location inside the current
/// input becomes `<input>:L:C` (lines counted from the input's first line); any other location is a
/// line of the generated program, meaningless to the user, and becomes `<session>`.
fn relocate(text: &str, at: &At) -> String {
    let prefix = format!("{SESSION}:");
    let n = at.input.lines().count().max(1);
    let (mut out, mut rest) = (String::new(), text);
    while let Some(i) = rest.find(&prefix) {
        out.push_str(&rest[..i]);
        let after = &rest[i + prefix.len()..];
        let ld = after.bytes().take_while(u8::is_ascii_digit).count();
        let cd = after[ld..].strip_prefix(':').map_or(0, |t| t.bytes().take_while(u8::is_ascii_digit).count());
        if ld == 0 || cd == 0 {
            out.push_str(&prefix);
            rest = after;
            continue;
        }
        let l: usize = after[..ld].parse().unwrap_or(0);
        let col = &after[ld + 1..ld + 1 + cd];
        if l >= at.line && l < at.line + n {
            out += &format!("<input>:{}:{col}", l - at.line + 1);
        } else {
            out.push_str(SESSION);
        }
        rest = &after[ld + 1 + cd..];
    }
    out.push_str(rest);
    out
}

fn render_at(sm: &SourceMap, head: &str, span: Span, notes: &[String], at: &At) -> String {
    let mut s = format!("{}\n", relocate(head, at));
    let n = at.input.lines().count().max(1);
    let mut span = span;
    // The span of a whole input expression starts at the `(` that `bind` puts on the line before.
    if span.line != 0 && span.line as usize + 1 == at.line && line_of(&sm.file(span.file).text, span.end as usize) >= at.line {
        let shift = at.input.len() - at.input.trim_start().len();
        let line_start = at.input[..shift].rfind('\n').map_or(0, |i| i + 1);
        span.line = (at.line + line_of(at.input, shift) - 1) as u32;
        span.col = (at.input[line_start..shift].chars().count() + 1) as u32;
        span.end = span.start + at.input.trim().len() as u32;
    }
    let l = span.line as usize;
    if span.line != 0 && l >= at.line && l < at.line + n {
        let rel = l - at.line + 1;
        let text = at.input.lines().nth(rel - 1).unwrap_or("");
        let col = span.col.max(1) as usize;
        let room = text.chars().count().saturating_sub(col - 1).max(1);
        let width = ((span.end - span.start) as usize).clamp(1, room);
        let pad = " ".repeat(rel.to_string().len());
        s += &format!("  --> <input>:{rel}:{col}\n{pad} |\n{rel} | {text}\n{pad} | {}{}\n", " ".repeat(col - 1), "^".repeat(width));
    } else if span.line != 0 {
        let text = sm.file(span.file).text.lines().nth(l - 1).unwrap_or("").trim();
        s += &format!("  --> {SESSION}\n   | {text}\n");
    }
    for n in notes {
        s += &format!("  = note: {}\n", relocate(n, at));
    }
    s
}

fn render_diags(sm: &SourceMap, diags: &[mizan_syntax::Diagnostic], at: &At) -> String {
    diags.iter().map(|d| render_at(sm, &format!("error[{}]: {}", d.code, d.message), d.span, &d.notes, at)).collect()
}

fn line_of(src: &str, byte: usize) -> usize {
    src[..byte].matches('\n').count() + 1
}

/// What one run of the program gives: new output, the failure text if any, and the value of
/// `_mz_v` when the statements bound it.
struct Ran {
    out: String,
    fail: Option<String>,
    value: Option<String>,
}

impl Session {
    /// The session program with `extra` statements at the end of `main` and `item` after the
    /// items; returns the source and the byte offsets where `extra` and `item` start.
    fn program(&self, item: Option<&str>, extra: &[String]) -> (String, usize, usize) {
        let mut s = String::new();
        let is_import = item.is_some_and(|i| first_word(i) == "import");
        for l in self.imports.iter().map(String::as_str).chain(item.filter(|_| is_import)) {
            s.push_str(l);
            s.push('\n');
        }
        let mut item_at = s.len() - item.filter(|_| is_import).map_or(0, |i| i.len() + 1);
        s.push_str("fn main(sys: System) -> Result[Unit, IoError] {\n");
        for l in &self.stmts {
            s.push_str(l);
            s.push('\n');
        }
        let extra_at = s.len();
        for l in extra {
            s.push_str(l);
            s.push('\n');
        }
        s.push_str("  Ok(())\n}\n");
        for l in &self.items {
            s.push_str(l);
            s.push('\n');
        }
        if let Some(i) = item.filter(|_| !is_import) {
            item_at = s.len();
            s.push_str(i);
            s.push('\n');
        }
        (s, extra_at, item_at)
    }

    /// The type of `expr` in the current session, read from the mismatch against a probe type.
    fn type_of(&self, expr: &str) -> Result<String, String> {
        let probe = format!("record {PROBE} {{ mz_repl_probe: Int }}");
        let (src, extra_at, _) = self.program(Some(&probe), &[bind(expr), format!("  let _mz_p: {PROBE} = {VALUE}")]);
        let at = At { line: line_of(&src, extra_at) + 1, input: expr };
        let mut sm = SourceMap::default();
        let (_, _, diags) = mizan_check::analyze(&mut sm, SESSION, &src);
        let needle = format!("expected `{PROBE}`, found `");
        let (mut ty, mut other) = (None, Vec::new());
        for d in diags {
            match d.message.split_once(needle.as_str()) {
                Some((_, rest)) => ty = Some(rest.strip_suffix('`').unwrap_or(rest).to_string()),
                None => other.push(d),
            }
        }
        if !other.is_empty() {
            return Err(render_diags(&sm, &other, &at));
        }
        ty.ok_or_else(|| "error: cannot determine the type of this expression\n".to_string())
    }

    /// Check the session with `extra` and, when it checks, run the statements not yet run.
    /// On success the statements are kept and the bindings carried on.
    fn step(&mut self, extra: Vec<String>, at_offset: usize, input: &str) -> Result<Ran, String> {
        let (src, extra_at, _) = self.program(None, &extra);
        let at = At { line: line_of(&src, extra_at) + at_offset, input };
        let mut sm = SourceMap::default();
        let (mods, info, diags) = mizan_check::analyze(&mut sm, SESSION, &src);
        if !diags.is_empty() {
            return Err(render_diags(&sm, &diags, &at));
        }
        let total = mods
            .iter()
            .flat_map(|m| &m.items)
            .find_map(|it| match &it.kind {
                ItemKind::Fn(f) if f.name == "main" => match f.body.as_ref().map(|b| &b.kind) {
                    Some(ExprKind::Block(ss)) => Some(ss.len()),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or(0);
        // Values made by this run may point into its program, and later inputs keep them, so
        // the program lives as long as the process.
        let mods: &'static [mizan_syntax::ast::Module] = Box::leak(mizan_check::erase_ghost(&mods).into_boxed_slice());
        let info: &'static mizan_check::CheckOutput = Box::leak(Box::new(info));
        let sm: &'static SourceMap = Box::leak(Box::new(sm));
        let buf = SharedBuf::default();
        let mut it = Interp::new(mods, info, sm, Box::new(buf.clone()), Vec::new());
        it.without_stdin();
        let (r, env) = it.run_main_from(self.ran, self.env.clone());
        drop(it);
        let out = buf.text();
        let fail = match r {
            Ok(None) => None,
            Ok(Some(e)) => Some(format!("error: statement returned Err({e})\n")),
            Err(p) => Some(render_at(sm, &format!("panic: {}", p.message), p.span, &p.notes, &at)),
        };
        if fail.is_some() {
            return Ok(Ran { out, fail, value: None });
        }
        let value = if extra.first().is_some_and(|l| l.starts_with(&format!("  let {VALUE} ="))) {
            env.iter().rev().find(|(k, _)| &**k == VALUE).map(|(_, v)| show(v, true))
        } else {
            None
        };
        self.env = env;
        self.ran = total.saturating_sub(1);
        self.stmts.extend(extra);
        Ok(Ran { out, fail: None, value })
    }

    fn submit(&mut self, input: &str) -> String {
        if input.trim().is_empty() {
            return String::new();
        }
        if is_item(input) {
            let (src, _, item_at) = self.program(Some(input), &[]);
            let at = At { line: line_of(&src, item_at), input };
            let mut sm = SourceMap::default();
            let (_, _, diags) = mizan_check::analyze(&mut sm, SESSION, &src);
            if !diags.is_empty() {
                return render_diags(&sm, &diags, &at);
            }
            if first_word(input) == "import" {
                self.imports.push(input.to_string());
            } else {
                self.items.push(input.to_string());
            }
            return String::new();
        }
        let as_stmt = |s: &mut Session| match s.step(vec![input.to_string()], 0, input) {
            Err(d) => d,
            Ok(r) => r.out + r.fail.as_deref().unwrap_or(""),
        };
        if STMT_KW.contains(&first_word(input)) {
            return as_stmt(self);
        }
        let ty = match self.type_of(input) {
            Ok(t) => t,
            Err(_) => return as_stmt(self),
        };
        let wrap = if ty == "Unit" { format!("  let _ = (\n{input}\n)") } else { bind(input) };
        match self.step(vec![wrap], 1, input) {
            Err(d) => d,
            Ok(Ran { out, fail: Some(f), .. }) => out + &f,
            Ok(Ran { out, value, .. }) => match value {
                None => out,
                Some(v) => {
                    let v = if ty == "String" { format!("\"{v}\"") } else { v };
                    format!("{out}= {v} : {ty}\n")
                }
            },
        }
    }

    /// Names a Tab press can complete: keywords, builtins and every name the session declared.
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = KEYWORDS.iter().map(|s| s.to_string()).collect();
        let decl = ["let", "var", "fn", "record", "enum", "type", "trait", "actor", "const", "for", "import"];
        for text in self.imports.iter().chain(&self.items).chain(&self.stmts) {
            let words: Vec<&str> = text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
            let import = first_word(text) == "import";
            for (i, w) in words.iter().enumerate() {
                let after_decl = i > 0 && decl.contains(&words[i - 1]);
                let digit = w.starts_with(|c: char| c.is_ascii_digit());
                if (after_decl || import) && !w.starts_with("_mz") && !digit {
                    v.push(w.to_string());
                }
            }
        }
        v.sort();
        v.dedup();
        v
    }
}

fn bind(expr: &str) -> String {
    format!("  let {VALUE} = (\n{expr}\n)")
}

/// The line editor, kept free of terminal I/O so that it can be tested.
pub mod editor {
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Key {
        Char(char),
        Left,
        Right,
        Up,
        Down,
        Home,
        End,
        Backspace,
        Delete,
        Enter,
        Tab,
        Interrupt,
        Eof,
        Other,
    }

    #[derive(Debug, PartialEq)]
    pub enum Act {
        Redraw,
        Submit(String),
        Cancel,
        Eof,
        /// Tab with several candidates and nothing more to insert: the choices to list.
        Choices(Vec<String>),
    }

    #[derive(Default)]
    pub struct Editor {
        pub buf: Vec<char>,
        pub cur: usize,
        pub history: Vec<String>,
        hpos: usize,
        draft: String,
    }

    impl Editor {
        pub fn start(&mut self) {
            self.buf.clear();
            self.cur = 0;
            self.hpos = self.history.len();
            self.draft.clear();
        }

        fn set(&mut self, s: &str) {
            self.buf = s.chars().collect();
            self.cur = self.buf.len();
        }

        pub fn line(&self) -> String {
            self.buf.iter().collect()
        }

        /// Apply one key; `names` are the candidates for Tab completion.
        pub fn key(&mut self, k: Key, names: &[String]) -> Act {
            match k {
                Key::Char(c) => {
                    self.buf.insert(self.cur, c);
                    self.cur += 1;
                }
                Key::Left => self.cur = self.cur.saturating_sub(1),
                Key::Right => self.cur = (self.cur + 1).min(self.buf.len()),
                Key::Home => self.cur = 0,
                Key::End => self.cur = self.buf.len(),
                Key::Backspace if self.cur > 0 => {
                    self.cur -= 1;
                    self.buf.remove(self.cur);
                }
                Key::Delete if self.cur < self.buf.len() => {
                    self.buf.remove(self.cur);
                }
                Key::Up if self.hpos > 0 => {
                    if self.hpos == self.history.len() {
                        self.draft = self.line();
                    }
                    self.hpos -= 1;
                    let h = self.history[self.hpos].clone();
                    self.set(&h);
                }
                Key::Down if self.hpos < self.history.len() => {
                    self.hpos += 1;
                    let h = if self.hpos == self.history.len() { self.draft.clone() } else { self.history[self.hpos].clone() };
                    self.set(&h);
                }
                Key::Enter => {
                    let l = self.line();
                    if !l.trim().is_empty() && self.history.last() != Some(&l) {
                        self.history.push(l.clone());
                    }
                    return Act::Submit(l);
                }
                Key::Interrupt => return Act::Cancel,
                Key::Eof if self.buf.is_empty() => return Act::Eof,
                Key::Eof => {
                    if self.cur < self.buf.len() {
                        self.buf.remove(self.cur);
                    }
                }
                Key::Tab => return self.complete(names),
                _ => {}
            }
            Act::Redraw
        }

        fn complete(&mut self, names: &[String]) -> Act {
            let start = self.buf[..self.cur].iter().rposition(|c| !(c.is_alphanumeric() || *c == '_')).map_or(0, |i| i + 1);
            let prefix: String = self.buf[start..self.cur].iter().collect();
            if prefix.is_empty() {
                return Act::Redraw;
            }
            let hits: Vec<&String> = names.iter().filter(|n| n.starts_with(&prefix) && **n != prefix).collect();
            let Some(first) = hits.first() else { return Act::Redraw };
            let mut common: String = first.to_string();
            for h in &hits[1..] {
                let n = common.chars().zip(h.chars()).take_while(|(a, b)| a == b).count();
                common = common.chars().take(n).collect();
            }
            for c in common.chars().skip(prefix.chars().count()) {
                self.buf.insert(self.cur, c);
                self.cur += 1;
            }
            if hits.len() > 1 && common == prefix {
                return Act::Choices(hits.into_iter().cloned().collect());
            }
            Act::Redraw
        }
    }

    /// Decode one key from terminal bytes (UTF-8 and the usual VT100 escape sequences).
    pub fn decode(bytes: &mut impl Iterator<Item = u8>) -> Option<Key> {
        let b = bytes.next()?;
        Some(match b {
            b'\r' | b'\n' => Key::Enter,
            b'\t' => Key::Tab,
            0x7f | 0x08 => Key::Backspace,
            0x01 => Key::Home,
            0x05 => Key::End,
            0x02 => Key::Left,
            0x06 => Key::Right,
            0x10 => Key::Up,
            0x0e => Key::Down,
            0x03 => Key::Interrupt,
            0x04 => Key::Eof,
            0x1b => match (bytes.next(), bytes.next()) {
                (Some(b'[') | Some(b'O'), Some(c)) => match c {
                    b'A' => Key::Up,
                    b'B' => Key::Down,
                    b'C' => Key::Right,
                    b'D' => Key::Left,
                    b'H' => Key::Home,
                    b'F' => Key::End,
                    b'1'..=b'8' => {
                        let mut last = c;
                        while last != b'~' {
                            last = bytes.next().unwrap_or(b'~');
                        }
                        match c {
                            b'3' => Key::Delete,
                            b'1' | b'7' => Key::Home,
                            b'4' | b'8' => Key::End,
                            _ => Key::Other,
                        }
                    }
                    _ => Key::Other,
                },
                _ => Key::Other,
            },
            b if b < 0x20 => Key::Other,
            b if b < 0x80 => Key::Char(b as char),
            b => {
                let n = if b >= 0xf0 {
                    3
                } else if b >= 0xe0 {
                    2
                } else {
                    1
                };
                let mut v = vec![b];
                for _ in 0..n {
                    v.push(bytes.next().unwrap_or(0));
                }
                String::from_utf8(v).ok().and_then(|s| s.chars().next()).map_or(Key::Other, Key::Char)
            }
        })
    }
}

/// Raw terminal mode through termios, declared here rather than taken from a crate.
#[cfg(target_os = "linux")]
mod tty {
    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    pub struct Termios {
        iflag: u32,
        oflag: u32,
        cflag: u32,
        lflag: u32,
        line: u8,
        cc: [u8; 32],
        ispeed: u32,
        ospeed: u32,
    }

    extern "C" {
        fn tcgetattr(fd: i32, t: *mut Termios) -> i32;
        fn tcsetattr(fd: i32, action: i32, t: *const Termios) -> i32;
    }

    const ICANON: u32 = 0o2;
    const ECHO: u32 = 0o10;
    const ISIG: u32 = 0o1;
    const ICRNL: u32 = 0o400;
    const VTIME: usize = 5;
    const VMIN: usize = 6;

    /// Raw mode on stdin until dropped.
    pub struct Raw(Termios);

    impl Raw {
        pub fn enable() -> Option<Raw> {
            let mut t = Termios { iflag: 0, oflag: 0, cflag: 0, lflag: 0, line: 0, cc: [0; 32], ispeed: 0, ospeed: 0 };
            // SAFETY: `t` is a termios buffer with the C layout of Linux.
            if unsafe { tcgetattr(0, &mut t) } != 0 {
                return None;
            }
            let orig = t;
            t.lflag &= !(ICANON | ECHO | ISIG);
            t.iflag &= !ICRNL;
            t.cc[VMIN] = 1;
            t.cc[VTIME] = 0;
            // SAFETY: as above; action 0 is TCSANOW.
            if unsafe { tcsetattr(0, 0, &t) } != 0 {
                return None;
            }
            Some(Raw(orig))
        }
    }

    impl Drop for Raw {
        fn drop(&mut self) {
            // SAFETY: restores the attributes read in `enable`.
            unsafe {
                tcsetattr(0, 0, &self.0);
            }
        }
    }
}

enum Line {
    Text(String),
    Cancel,
    Eof,
}

fn plain_line() -> Line {
    let mut s = String::new();
    match std::io::stdin().read_line(&mut s) {
        Ok(0) | Err(_) => Line::Eof,
        Ok(_) => Line::Text(s.trim_end_matches(['\n', '\r']).to_string()),
    }
}

/// Reads input lines: through the editor on a terminal, plainly from a pipe.
struct Reader {
    editor: Option<editor::Editor>,
    history: Option<std::path::PathBuf>,
}

impl Reader {
    fn new(interactive: bool) -> Reader {
        if !interactive || !cfg!(target_os = "linux") {
            return Reader { editor: None, history: None };
        }
        let history = std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".mizan_history"));
        let mut ed = editor::Editor::default();
        if let Some(text) = history.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
            ed.history = text.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect();
        }
        Reader { editor: Some(ed), history }
    }

    fn read(&mut self, prompt: &str, names: &dyn Fn() -> Vec<String>) -> Line {
        let Some(ed) = self.editor.as_mut() else { return plain_line() };
        #[cfg(target_os = "linux")]
        let raw = tty::Raw::enable();
        #[cfg(not(target_os = "linux"))]
        let raw: Option<()> = None;
        if raw.is_none() {
            let _ = write!(std::io::stdout(), "{prompt}");
            let _ = std::io::stdout().flush();
            return plain_line();
        }
        let mut out = std::io::stdout();
        ed.start();
        let draw = |ed: &editor::Editor, out: &mut std::io::Stdout| {
            let back = ed.buf.len() - ed.cur;
            let mut s = format!("\r\x1b[K{prompt}{}", ed.line());
            if back > 0 {
                s += &format!("\x1b[{back}D");
            }
            let _ = out.write_all(s.as_bytes());
            let _ = out.flush();
        };
        draw(ed, &mut out);
        let stdin = std::io::stdin();
        let mut bytes = stdin.lock().bytes().map_while(Result::ok);
        let cands = names();
        loop {
            let Some(k) = editor::decode(&mut bytes) else {
                let _ = write!(out, "\r\n");
                return Line::Eof;
            };
            match ed.key(k, &cands) {
                editor::Act::Redraw => draw(ed, &mut out),
                editor::Act::Choices(c) => {
                    let _ = write!(out, "\r\n{}\r\n", c.join("  "));
                    draw(ed, &mut out);
                }
                editor::Act::Submit(l) => {
                    let _ = write!(out, "\r\n");
                    if let (Some(p), false) = (&self.history, l.trim().is_empty()) {
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                            let _ = writeln!(f, "{l}");
                        }
                    }
                    return Line::Text(l);
                }
                editor::Act::Cancel => {
                    let _ = write!(out, "^C\r\n");
                    return Line::Cancel;
                }
                editor::Act::Eof => {
                    let _ = write!(out, "\r\n");
                    return Line::Eof;
                }
            }
        }
    }
}

pub fn run() -> u8 {
    let interactive = std::io::stdin().is_terminal();
    let mut out = std::io::stdout();
    let mut s = Session::default();
    let mut reader = Reader::new(interactive);
    if interactive {
        let _ = writeln!(out, "Mizan REPL; :help for commands");
    }
    let mut buf = String::new();
    loop {
        let prompt = if buf.is_empty() { "mz> " } else { "..> " };
        if interactive && reader.editor.is_none() {
            let _ = write!(out, "{prompt}");
            let _ = out.flush();
        }
        let line = {
            let names = || s.names();
            reader.read(prompt, &names)
        };
        let line = match line {
            Line::Text(l) => l,
            Line::Cancel => {
                buf.clear();
                continue;
            }
            Line::Eof => {
                if !buf.trim().is_empty() {
                    let _ = write!(out, "{}", s.submit(&buf));
                }
                break;
            }
        };
        if buf.is_empty() && line.trim_start().starts_with(':') {
            let cmd = line.trim();
            let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
            let text = match name {
                ":quit" | ":q" => break,
                ":reset" => {
                    s = Session::default();
                    "session reset\n".to_string()
                }
                ":help" => format!("{HELP}\n"),
                ":type" | ":t" if !arg.trim().is_empty() => match s.type_of(arg.trim()) {
                    Ok(t) => format!("{} : {t}\n", arg.trim()),
                    Err(d) => d,
                },
                _ => format!("unknown command `{cmd}`; :help lists the commands\n"),
            };
            let _ = write!(out, "{text}");
            continue;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(&line);
        let open = depth(&buf) > 0;
        let more_item = is_item(&buf) && !line.trim().is_empty() && incomplete_item(&buf);
        if open || more_item {
            continue;
        }
        let mut text = s.submit(&buf);
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let _ = write!(out, "{text}");
        let _ = out.flush();
        buf.clear();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::editor::{decode, Act, Editor, Key};
    use super::{depth, Session};

    #[test]
    fn open_brackets_and_texts_need_more_lines() {
        assert_eq!(depth("f(1, [2"), 2);
        assert_eq!(depth("f(\"(\") // ("), 0);
        assert_eq!(depth("let a = \"\"\"\n  it's \"(\""), 1);
        assert_eq!(depth("let a = \"\"\"\n  (\n  \"\"\""), 0);
        assert_eq!(depth(r#"let a = r"\""#), 0);
        assert_eq!(depth("f(\"\")"), 0);
    }

    fn feed(ed: &mut Editor, bytes: &[u8], names: &[String]) -> Vec<Act> {
        let mut it = bytes.iter().copied();
        let mut acts = Vec::new();
        while let Some(k) = decode(&mut it) {
            acts.push(ed.key(k, names));
        }
        acts
    }

    #[test]
    fn editing_and_history() {
        let mut ed = Editor::default();
        ed.start();
        let a = feed(&mut ed, b"lt x\x1b[D\x1b[D\x1b[De\r", &[]);
        assert_eq!(a.last(), Some(&Act::Submit("let x".into())));
        ed.start();
        let a = feed(&mut ed, b"1 + 2\r", &[]);
        assert_eq!(a.last(), Some(&Act::Submit("1 + 2".into())));
        ed.start();
        feed(&mut ed, b"zz\x1b[A\x1b[A", &[]);
        assert_eq!(ed.line(), "let x");
        feed(&mut ed, b"\x1b[B\x1b[B", &[]);
        assert_eq!(ed.line(), "zz");
        feed(&mut ed, b"\x01\x1b[3~", &[]);
        assert_eq!(ed.line(), "z");
        assert_eq!(feed(&mut ed, b"\x03", &[]), vec![Act::Cancel]);
        ed.start();
        assert_eq!(feed(&mut ed, b"\x04", &[]), vec![Act::Eof]);
        ed.start();
        feed(&mut ed, "é\u{1F600}x\x7f".as_bytes(), &[]);
        assert_eq!(ed.line(), "é\u{1F600}");
        assert_eq!(decode(&mut b"\x1b[H".iter().copied()), Some(Key::Home));
    }

    #[test]
    fn tab_completion() {
        let names: Vec<String> = ["total", "totals", "twice", "Int"].iter().map(|s| s.to_string()).collect();
        let mut ed = Editor::default();
        ed.start();
        feed(&mut ed, b"tw\t", &names);
        assert_eq!(ed.line(), "twice");
        ed.start();
        assert_eq!(feed(&mut ed, b"1 + to\t", &names).last(), Some(&Act::Redraw));
        assert_eq!(ed.line(), "1 + total");
        feed(&mut ed, b"\t", &names);
        assert_eq!(ed.line(), "1 + totals");
        ed.start();
        let a = feed(&mut ed, b"t\t", &names);
        assert_eq!(a.last(), Some(&Act::Choices(vec!["total".into(), "totals".into(), "twice".into()])));
    }

    #[test]
    fn statements_run_once_and_keep_state() {
        let mut s = Session::default();
        assert_eq!(s.submit("var n = 1"), "");
        assert_eq!(s.submit("sys.out.print_line(\"hi\")"), "hi\n");
        assert_eq!(s.submit("n += 41"), "");
        // `hi` is not printed again: the earlier statements do not re-run.
        assert_eq!(s.submit("n"), "= 42 : Int\n");
        assert!(s.submit("fn add(a: Int, b: Int) -> Int = a + b").is_empty());
        assert_eq!(s.submit("let g = fn(x: Int) => x * n"), "");
        assert_eq!(s.submit("g(2)"), "= 84 : Int\n");
        assert_eq!(s.submit("add(n, b: 1)"), "= 43 : Int\n");
        let names = s.names();
        assert!(names.contains(&"add".to_string()) && names.contains(&"g".to_string()), "{names:?}");
    }

    #[test]
    fn diagnostics_point_at_the_input() {
        let mut s = Session::default();
        s.submit("let a = 1");
        let d = s.submit("let b: String =\n  a");
        assert!(d.contains("--> <input>:2:3"), "{d}");
        assert!(d.contains("2 |   a"), "{d}");
        let p = s.submit("[1][5]");
        assert!(p.contains("panic") && p.contains("<input>:1:"), "{p}");
        assert!(p.contains("1 | [1][5]") && p.contains("^^^^^^"), "{p}");
        // A note naming a location of an earlier input does not leak generated-program lines.
        s.submit("fn pos(x: Int) -> Int\n  requires x > 0\n= x");
        let c = s.submit("pos(-1)");
        assert!(c.contains("declared at <session>)"), "{c}");
        assert!(!c.contains("<repl>") && !c.contains("<session>:"), "{c}");
    }
}
