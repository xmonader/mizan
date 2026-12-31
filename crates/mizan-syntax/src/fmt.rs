//! The canonical formatter behind `mizan fmt`. One style, no options:
//!
//! - 2-space indentation, K&R braces, no trailing whitespace, one final newline;
//! - exactly one blank line between top-level items, none between imports; elsewhere a run of
//!   blank lines becomes one blank line;
//! - normalised spacing around operators, `,` and `:`; parentheses only where precedence needs
//!   them (and around `if`, `match`, lambdas and loops used as operands);
//! - a call, list, tuple, parameter list or `with` that does not fit in 100 columns is broken one
//!   item per line, with a trailing comma; a pipeline that does not fit puts each `|>` stage on its
//!   own line; single-line lists have no trailing comma;
//! - `requires`, `ensures`, `invariant` and `decreases` each on their own line, indented 2;
//! - a block with one statement stays on one line when it is an `if` branch, a `match` arm, a
//!   lambda or quantifier body and fits; function, loop, scope and test bodies are always broken.
//!
//! Comments are preserved. A comment on the same line after a construct stays there; any other
//! comment is printed on its own line before the nearest following statement, item, member, arm,
//! contract clause, argument, element, parameter or `|>` stage (or before the closing brace or
//! bracket). A comment between arguments, elements or parameters puts each on its own line.
//!
//! Formatting never changes the program: [`fingerprint`] of the formatted output equals that of
//! the input. String literals are printed exactly as written.
use crate::ast::*;
use crate::lexer;
use crate::Diagnostic;

const WIDTH: usize = 100;

struct Comment {
    start: usize,
    text: String,
}

/// Format `src`. Fails with the parse diagnostics when `src` does not parse.
pub fn format(src: &str) -> Result<String, Vec<Diagnostic>> {
    let mut next = 0;
    let (m, diags) = crate::parse_file(0, src, &mut next);
    if !diags.is_empty() {
        return Err(diags);
    }
    let (toks, _) = lexer::lex(0, src);
    let mut comments = Vec::new();
    let mut prev = 0usize;
    let scan = |from: usize, to: usize, out: &mut Vec<Comment>| {
        let gap = &src[from..to];
        let mut i = 0;
        while let Some(k) = gap[i..].find("//") {
            let s = i + k;
            let e = gap[s..].find('\n').map(|n| s + n).unwrap_or(gap.len());
            out.push(Comment { start: from + s, text: gap[s..e].trim_end().to_string() });
            i = e;
        }
    };
    for t in &toks {
        let (s, e) = (t.span.start as usize, t.span.end as usize);
        if s > prev && s <= src.len() {
            scan(prev, s, &mut comments);
        }
        prev = prev.max(e.min(src.len()));
    }
    if prev < src.len() {
        scan(prev, src.len(), &mut comments);
    }
    let used = vec![false; comments.len()];
    let blocks = foreign_blocks(src, &toks);
    let mut f = Fmt { src, cs: comments, used, ind: 0, flat: false, blocks };
    let mut out = f.module(&m);
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

/// Print a module that has no source text of its own (such as the result of macro expansion).
pub fn format_module(m: &Module) -> String {
    let mut f = Fmt { src: "", cs: Vec::new(), used: Vec::new(), ind: 0, flat: false, blocks: Vec::new() };
    let mut out = f.module(m);
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// The module's syntax tree with spans and node ids erased: two sources with the same
/// fingerprint are the same program.
pub fn fingerprint(m: &Module) -> String {
    let s = format!("{m:?}");
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let b = s.as_bytes();
    while i < s.len() {
        if s[i..].starts_with("Span { file: ") {
            let e = s[i..].find('}').map(|k| i + k + 1).unwrap_or(s.len());
            out.push('S');
            i = e;
        } else if s[i..].starts_with("{ id: ") {
            out.push_str("{ id: _");
            i += 6;
            while i < s.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        } else {
            let c = s[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Blank {
    Preserve,
    Force,
    Never,
}

enum M<'a> {
    ModLine(&'a Module),
    Import(&'a Import),
    Item(&'a Item),
    /// The `foreign` block with this index, and its items.
    Foreign(usize, Vec<&'a Item>),
    Cdecl(&'a Item),
    Stmt(&'a Stmt),
    Field(&'a Field),
    CField(&'a CField),
    Inv(&'a Expr),
    Drop(&'a Expr),
    Variant(&'a Variant),
    Method(&'a FnDecl),
    Handler(&'a FnDecl),
    Law(&'a Law),
    Text(String),
    AField(&'a ActorField),
    Arm(&'a Arm),
    Contract(&'static str, &'a Expr),
    SelArm(&'a SelectArm),
}

/// The text between the quotes of a string literal with the value `v`.
fn escaped(v: &str) -> String {
    let mut s = String::new();
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\t' => s.push_str("\\t"),
            '\r' => s.push_str("\\r"),
            '$' => s.push_str("\\$"),
            c => s.push(c),
        }
    }
    s
}

struct Fmt<'s> {
    src: &'s str,
    cs: Vec<Comment>,
    used: Vec<bool>,
    ind: usize,
    flat: bool,
    blocks: Vec<ForeignBlock>,
}

/// A `foreign` block of the source. The syntax tree has its functions and constants as items of
/// the module, each with a span that starts where the block does.
struct ForeignBlock {
    start: usize,
    /// `foreign "C" lib "name"`, with the header when there is one.
    head: String,
    /// Just after `{`, and at `}`.
    open: usize,
    close: usize,
}

fn foreign_blocks(src: &str, toks: &[lexer::Token]) -> Vec<ForeignBlock> {
    use lexer::Tok;
    let mut blocks = Vec::new();
    let mut i = 0;
    let mut depth = 0i32;
    let text = |t: &lexer::Token| &src[t.span.start as usize..t.span.end as usize];
    while i < toks.len() {
        let top = depth == 0;
        match &toks[i].tok {
            Tok::LBrace => depth += 1,
            Tok::RBrace => depth -= 1,
            Tok::Ident(k) if top && k == "foreign" && matches!(toks.get(i + 1).map(|t| &t.tok), Some(Tok::Str(_))) => {
                let start = toks[i].span.start as usize;
                let mut head = "foreign".to_string();
                i += 1;
                while i < toks.len() && toks[i].tok != Tok::LBrace {
                    if matches!(toks[i].tok, Tok::Str(_) | Tok::Ident(_)) {
                        head.push(' ');
                        head += text(&toks[i]);
                    }
                    i += 1;
                }
                let Some(brace) = toks.get(i) else { break };
                let open = brace.span.end as usize;
                let mut inner = 0i32;
                while i < toks.len() {
                    match toks[i].tok {
                        Tok::LBrace => inner += 1,
                        Tok::RBrace => inner -= 1,
                        _ => {}
                    }
                    if inner == 0 {
                        break;
                    }
                    i += 1;
                }
                let close = toks.get(i).map_or(src.len(), |t| t.span.start as usize);
                blocks.push(ForeignBlock { start, head, open, close });
            }
            _ => {}
        }
        i += 1;
    }
    blocks
}

fn width(s: &str) -> usize {
    s.rsplit('\n').next().unwrap_or("").chars().count()
}

fn binop_prec(op: BinOp) -> u8 {
    use BinOp::*;
    match op {
        Or => 2,
        And => 3,
        Eq | Ne | Lt | Le | Gt | Ge => 5,
        Add | Sub | AddWrap | SubWrap | AddSat | SubSat => 7,
        Mul | Div | Rem | MulWrap | MulSat => 8,
    }
}

fn is_pipe(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Call { callee, args, piped: true }
        if matches!(callee.kind, ExprKind::Ident(_)) && args.first().is_some_and(|a| a.name.is_none() && !a.inout))
}

/// Precedence of the form an expression prints as: 0 compound (`if`, lambda, ...), 1 pipe,
/// 2 or, 3 and, 4 not, 5 comparison, 6 range, 7 additive, 8 multiplicative, 9 negation,
/// 10 postfix, 11 atom.
fn prec(e: &Expr) -> u8 {
    match &e.kind {
        _ if is_pipe(e) => 1,
        _ if as_dyn(e).is_some() => 9,
        ExprKind::Binary(op, ..) => binop_prec(*op),
        ExprKind::Unary(UnOp::Not, _) => 4,
        ExprKind::Unary(UnOp::Neg, _) => 9,
        ExprKind::Int(n) if *n < 0 => 9,
        ExprKind::Float(f) if f.is_sign_negative() => 9,
        ExprKind::Range { .. } => 6,
        ExprKind::If { .. }
        | ExprKind::Match { .. }
        | ExprKind::Lambda { .. }
        | ExprKind::While { .. }
        | ExprKind::For { .. }
        | ExprKind::Loop(_)
        | ExprKind::Scope { .. }
        | ExprKind::Quant { .. }
        | ExprKind::Block(_)
        | ExprKind::Select { .. }
        | ExprKind::Return(Some(_))
        | ExprKind::Break(Some(_)) => 0,
        ExprKind::Call { .. } | ExprKind::MethodCall { .. } | ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Try(_) | ExprKind::With { .. } => 10,
        _ => 11,
    }
}

/// The source text of a `"""` or `r"""` string.
fn is_multi_line(text: &str) -> bool {
    text.strip_prefix('r').unwrap_or(text).starts_with("\"\"\"")
}

fn escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            '\r' => o.push_str("\\r"),
            '\0' => o.push_str("\\0"),
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '$' => o.push_str("\\$"),
            c if c.is_control() => o.push_str(&format!("\\u{{{:X}}}", u32::from(c))),
            c => o.push(c),
        }
    }
    format!("\"{o}\"")
}

impl Fmt<'_> {
    fn pad(&self) -> String {
        " ".repeat(self.ind)
    }

    fn fits(&self, col: usize, s: &str) -> bool {
        !s.contains('\n') && col + s.chars().count() <= WIDTH
    }

    fn snippet(&self, sp: crate::Span) -> &str {
        let (s, e) = (sp.start as usize, sp.end as usize);
        self.src.get(s.min(self.src.len())..e.min(self.src.len())).unwrap_or("")
    }

    /// Source text of a macro use or quote, kept as written; comments inside it are part of it.
    fn verbatim(&mut self, sp: crate::Span) -> String {
        let (s, e) = (sp.start as usize, sp.end as usize);
        for i in 0..self.cs.len() {
            if self.cs[i].start >= s && self.cs[i].start < e {
                self.used[i] = true;
            }
        }
        self.snippet(sp).to_string()
    }

    /// A string literal as written. A `"""` string moves with the code around it: its lines and its
    /// closing `"""` stay in line, so the text does not change.
    fn string(&self, sp: crate::Span) -> String {
        let text = self.snippet(sp);
        if !is_multi_line(text) {
            return text.to_string();
        }
        let lines: Vec<&str> = text.split('\n').collect();
        let old = lines.last().map_or("", |l| &l[..l.len() - l.trim_start().len()]);
        let new = self.pad() + "  ";
        let mut out = vec![lines[0].trim_end().to_string()];
        for l in &lines[1..] {
            match l.strip_prefix(old) {
                Some(rest) if rest.trim_end_matches('\r').is_empty() => out.push(rest.to_string()),
                Some(rest) => out.push(format!("{new}{rest}")),
                None if l.trim().is_empty() => out.push(l.trim_start().to_string()),
                // A line of an interpolation that stands further left: leave everything.
                None => return text.to_string(),
            }
        }
        out.join("\n")
    }

    fn take_before(&mut self, pos: usize) -> Vec<usize> {
        let mut v = Vec::new();
        for i in 0..self.cs.len() {
            if !self.used[i] && self.cs[i].start < pos {
                self.used[i] = true;
                v.push(i);
            }
        }
        v
    }

    fn has_comment(&self, s: usize, e: usize) -> bool {
        self.cs.iter().enumerate().any(|(i, c)| !self.used[i] && c.start >= s && c.start < e)
    }

    /// Is there a comment in `at` that stands between the `parts`, not inside one of them?
    fn between(&self, at: (usize, usize), parts: &[(usize, usize)]) -> bool {
        self.cs.iter().enumerate().any(|(i, c)| !self.used[i] && c.start >= at.0 && c.start < at.1 && !parts.iter().any(|p| c.start >= p.0 && c.start < p.1))
    }

    /// The comments from `lo` to `hi`, each on its own line.
    fn comment_lines(&mut self, lo: usize, hi: usize) -> String {
        let mut s = String::new();
        for i in 0..self.cs.len() {
            if !self.used[i] && self.cs[i].start >= lo && self.cs[i].start < hi {
                self.used[i] = true;
                s += &format!("{}{}\n", self.pad(), self.cs[i].text);
            }
        }
        s
    }

    /// The items of a list, call or parameter list between `open` and `close`, one per line, with
    /// the comments of `at`, its source range, where they were written.
    fn one_per_line(&mut self, open: &str, close: &str, at: (usize, usize), parts: &[(usize, usize)], item: &mut dyn FnMut(&mut Self, usize) -> String) -> String {
        let first = parts.first().map_or(at.1, |p| p.0);
        let mut s = format!("{open}{}\n", self.trailing_in(at.0, first));
        self.ind += 2;
        for (i, p) in parts.iter().enumerate() {
            s += &self.comment_lines(at.0, p.0);
            let v = item(self, i);
            // Comments inside the item that have no place in it.
            s += &self.comment_lines(at.0, p.1);
            s += &format!("{}{v},{}\n", self.pad(), self.trailing_in(p.1, at.1));
        }
        s += &self.comment_lines(at.0, at.1);
        self.ind -= 2;
        s + &self.pad() + close
    }

    /// The first `c` of the source from `pos` on that is not in a comment. (An expanded module is
    /// printed without source.)
    fn find(&self, pos: usize, c: char) -> usize {
        let code = |i: &usize| !self.cs.iter().any(|k| *i >= k.start && *i < k.start + k.text.len());
        self.src.get(pos..).unwrap_or("").match_indices(c).map(|(i, _)| pos + i).find(code).unwrap_or(self.src.len())
    }

    fn trailing(&mut self, end: usize) -> String {
        self.trailing_in(end, usize::MAX)
    }

    /// The comment on the line of `end` that starts before `hi`.
    fn trailing_in(&mut self, end: usize, hi: usize) -> String {
        for i in 0..self.cs.len() {
            if self.used[i] || self.cs[i].start < end {
                continue;
            }
            if self.cs[i].start >= hi {
                return String::new();
            }
            let gap = &self.src[end.min(self.src.len())..self.cs[i].start];
            if gap.contains('\n') {
                return String::new();
            }
            self.used[i] = true;
            return format!(" {}", self.cs[i].text);
        }
        String::new()
    }

    /// The source line before the one holding `pos` is blank.
    fn blank_before(&self, pos: usize) -> bool {
        let pos = pos.min(self.src.len());
        let Some(ls) = self.src[..pos].rfind('\n') else { return false };
        // `record P { x: Int, y: Int }`: `y` follows another member on its line.
        if self.src[ls..pos].contains(['{', '}', ',', ';']) {
            return false;
        }
        let prev_start = self.src[..ls].rfind('\n').map(|k| k + 1).unwrap_or(0);
        self.src[prev_start..ls].trim().is_empty()
    }

    /// Print line-level constructs, each on its own line at the current indentation, with their
    /// comments. `close` is where the enclosing construct ends.
    fn members(&mut self, ms: Vec<(usize, usize, M, Blank)>, close: usize) -> String {
        let mut out = String::new();
        let mut started = false;
        for (s, e, m, blank) in ms {
            let mut need_blank = blank == Blank::Force && started;
            for c in self.take_before(s) {
                if started && (need_blank || self.blank_before(self.cs[c].start)) && blank != Blank::Never {
                    out.push('\n');
                }
                need_blank = false;
                out += &format!("{}{}\n", self.pad(), self.cs[c].text);
                started = true;
            }
            if started && blank != Blank::Never && (need_blank || self.blank_before(s)) {
                out.push('\n');
            }
            let body = self.member(&m);
            for c in self.take_before(e) {
                out += &format!("{}{}\n", self.pad(), self.cs[c].text);
            }
            let t = self.trailing(e);
            out += &format!("{}{body}{t}\n", self.pad());
            started = true;
        }
        for c in self.take_before(close) {
            if started && self.blank_before(self.cs[c].start) {
                out.push('\n');
            }
            out += &format!("{}{}\n", self.pad(), self.cs[c].text);
            started = true;
        }
        out
    }

    fn member(&mut self, m: &M) -> String {
        let col = self.ind;
        match m {
            M::ModLine(md) => {
                let trusted = if md.trusted { "@trusted\n" } else { "" };
                let mut s = format!("{trusted}module {}", md.name.as_ref().map(|n| n.join(".")).unwrap_or_default());
                if let Some(l) = md.level {
                    s += level(l);
                    if md.laws {
                        s += "(laws)";
                    }
                }
                s
            }
            M::Import(i) => {
                let names: Vec<String> = i.names.iter().map(|n| n.alias.as_ref().map_or_else(|| n.name.clone(), |(a, _)| format!("{} as {a}", n.name))).collect();
                let head = format!("import {}.{{", i.path.join("."));
                let parts: Vec<(usize, usize)> = i.names.iter().map(|n| (n.span.start as usize, n.alias.as_ref().map_or(n.span, |a| a.1).end as usize)).collect();
                let at = (self.find(i.span.start as usize, '{') + 1, i.span.end as usize);
                if self.between(at, &parts) {
                    return self.one_per_line(&head, "}", at, &parts, &mut |_, k| names[k].clone());
                }
                format!("{head}{}}}", names.join(", "))
            }
            M::Item(it) => self.item(it),
            M::Cdecl(it) => self.cdecl(it),
            M::CField(f) => {
                let len = f.len.map_or_else(String::new, |n| format!("[{n}]"));
                let c_name = f.c_name.as_ref().map_or_else(String::new, |n| format!(" = \"{}\"", escaped(n)));
                format!("{}: {}{len}{c_name}", f.name, self.ty(&f.ty))
            }
            M::Foreign(k, items) => {
                let b = &self.blocks[*k];
                let (head, open, close) = (b.head.clone(), b.open, b.close);
                let ms = items
                    .iter()
                    .map(|&it| {
                        let span = match &it.kind {
                            ItemKind::Fn(f) => f.span,
                            ItemKind::Record(r) => r.span,
                            _ => it.span,
                        };
                        (span.start as usize, span.end as usize, M::Cdecl(it), Blank::Preserve)
                    })
                    .collect();
                self.braced_after(head, ms, close, Some(open))
            }
            M::Stmt(s) => self.stmt(s, col),
            M::Field(f) => {
                let s = format!("{}{}: {}", if f.is_pub { "pub " } else { "" }, f.name, self.ty(&f.ty));
                let d = self.default(&f.default, col + width(&s));
                s + &d
            }
            M::Inv(e) => {
                let x = self.expr(e, col + 10, 0);
                format!("invariant {x}")
            }
            M::Drop(e) => {
                let x = self.expr(e, col + 5, 0);
                format!("drop {x}")
            }
            M::Variant(v) => {
                if v.fields.is_empty() {
                    v.name.clone()
                } else {
                    let fs: Vec<String> = v.fields.iter().map(|f| format!("{}: {}", f.name, self.ty(&f.ty))).collect();
                    format!("{}({})", v.name, fs.join(", "))
                }
            }
            M::Method(f) => self.fn_decl(f, if f.is_pub { "pub fn " } else { "fn " }),
            M::Handler(f) => self.fn_decl(f, "on "),
            M::Text(t) => t.clone(),
            M::Law(l) => {
                let ps = self.params(&l.params, col, l.span.start as usize);
                let b = self.block_of(&l.body, col + l.name.len() + width(&ps) + 5, true);
                format!("law {}{ps} {b}", l.name)
            }
            M::AField(f) => {
                let ty = f.ty.as_ref().map(|t| format!(": {}", self.ty(t))).unwrap_or_default();
                let head = format!("var {}{ty} = ", f.name);
                let v = self.expr(&f.init, col + head.len(), 0);
                head + &v
            }
            M::Arm(a) => {
                let mut head = self.arm_pat(&a.pat, col);
                if let Some(g) = &a.guard {
                    let gs = self.expr(g, col + width(&head) + 4, 0);
                    head += &format!(" if {gs}");
                }
                head += " => ";
                // The last line of a broken pattern counts its own indentation.
                let at = if head.contains('\n') { width(&head) } else { col + width(&head) };
                let body = match &a.body.kind {
                    ExprKind::Block(_) => self.block_of(&a.body, at, true),
                    _ => self.expr(&a.body, at, 0),
                };
                head + &body
            }
            M::SelArm(a) => {
                let mut head = match &a.kind {
                    SelectKind::Recv { pat, chan } => {
                        let p = self.pat(pat);
                        let c = self.expr(chan, col + p.len() + 6, 0);
                        format!("{p} from {c}")
                    }
                    SelectKind::After(d) => format!("after {}", self.expr(d, col + 6, 0)),
                    SelectKind::Closed => "closed".into(),
                };
                head += " => ";
                let body = match &a.body.kind {
                    ExprKind::Block(_) => self.block_of(&a.body, col + head.len(), true),
                    _ => self.expr(&a.body, col + head.len(), 0),
                };
                head + &body
            }
            M::Contract(kw, e) => {
                let x = self.expr(e, col + kw.len() + 1, 0);
                format!("{kw} {x}")
            }
        }
    }

    fn module(&mut self, m: &Module) -> String {
        let mut ms = Vec::new();
        if m.name.is_some() {
            ms.push((m.name_span.start as usize, m.name_span.end as usize, M::ModLine(m), Blank::Preserve));
        }
        for (k, i) in m.imports.iter().enumerate() {
            ms.push((i.span.start as usize, i.span.end as usize, M::Import(i), if k == 0 { Blank::Force } else { Blank::Never }));
        }
        let mut blocks: Vec<Vec<&Item>> = self.blocks.iter().map(|_| Vec::new()).collect();
        for it in &m.items {
            let at = it.span.start as usize;
            match self.blocks.iter().position(|b| b.start == at) {
                Some(k) => blocks[k].push(it),
                None => ms.push((at, it.span.end as usize, M::Item(it), Blank::Force)),
            }
        }
        for (k, items) in blocks.into_iter().enumerate() {
            let b = &self.blocks[k];
            ms.push((b.start, b.close + 1, M::Foreign(k, items), Blank::Force));
        }
        // The module line and the imports are first in any source.
        ms.sort_by_key(|m| m.0);
        self.members(ms, usize::MAX)
    }

    fn generics(&self, gs: &[Generic]) -> String {
        if gs.is_empty() {
            return String::new();
        }
        let v: Vec<String> = gs
            .iter()
            .map(|g| {
                if g.bounds.is_empty() {
                    g.name.clone()
                } else {
                    let b: Vec<String> = g.bounds.iter().map(|b| self.trait_ref(b)).collect();
                    format!("{}: {}", g.name, b.join(" + "))
                }
            })
            .collect();
        format!("[{}]", v.join(", "))
    }

    fn trait_ref(&self, t: &TraitRef) -> String {
        let args = t.args.iter().map(|a| self.ty(a)).chain(t.assoc.iter().map(|(n, a)| format!("{n} = {}", self.ty(a)))).collect::<Vec<_>>();
        if args.is_empty() { t.name.clone() } else { format!("{}[{}]", t.name, args.join(", ")) }
    }

    fn ty(&self, t: &TypeExpr) -> String {
        match &t.kind {
            TypeKind::Named(n, args) if n == "inout" => format!("inout {}", self.ty(&args[0])),
            TypeKind::Named(n, args) if args.is_empty() => n.clone(),
            TypeKind::Named(n, args) => format!("{n}[{}]", args.iter().map(|a| self.ty(a)).collect::<Vec<_>>().join(", ")),
            TypeKind::Tuple(ts) if ts.len() == 1 => format!("({},)", self.ty(&ts[0])),
            TypeKind::Tuple(ts) => format!("({})", ts.iter().map(|a| self.ty(a)).collect::<Vec<_>>().join(", ")),
            TypeKind::Fn(ps, r) => {
                let ps = ps.iter().map(|a| self.ty(a)).collect::<Vec<_>>().join(", ");
                match &r.kind {
                    TypeKind::Tuple(ts) if ts.is_empty() => format!("fn({ps})"),
                    _ => format!("fn({ps}) -> {}", self.ty(r)),
                }
            }
            TypeKind::Dyn(tr) => format!("dyn {}", self.trait_ref(tr)),
            TypeKind::Macro(u) => self.snippet(u.span).to_string(),
        }
    }

    /// ` = value` of a parameter or a field that starts at column `col`.
    fn default(&mut self, d: &Option<Expr>, col: usize) -> String {
        d.as_ref().map(|e| format!(" = {}", self.expr(e, col + 3, 0))).unwrap_or_default()
    }

    fn param(&mut self, p: &Param, col: usize) -> String {
        let io = if p.inout {
            "inout "
        } else if p.sink {
            "sink "
        } else {
            ""
        };
        let s = match &p.ty {
            Some(t) => format!("{io}{}: {}", p.name, self.ty(t)),
            None => format!("{io}{}", p.name),
        };
        let d = self.default(&p.default, col + width(&s));
        s + &d
    }

    /// `from`: a place in the source before the parameters.
    fn params(&mut self, ps: &[Param], col: usize, from: usize) -> String {
        // `p.span` is the name.
        let end = |p: &Param| p.default.as_ref().map(|d| d.span).or(p.ty.as_ref().map(|t| t.span)).unwrap_or(p.span).end.max(p.span.end) as usize;
        let parts: Vec<(usize, usize)> = ps.iter().map(|p| (p.span.start as usize, end(p))).collect();
        let (Some(first), Some(last)) = (parts.first(), parts.last()) else { return "()".into() };
        let at = (from.min(first.0), self.find(last.1, ')'));
        let comments = self.between(at, &parts);
        if self.flat && comments {
            return "(\n)".into();
        }
        let saved = std::mem::replace(&mut self.flat, true);
        let items: Vec<String> = ps.iter().map(|p| self.param(p, col)).collect();
        self.flat = saved;
        let flat = format!("({})", items.join(", "));
        if self.flat || !comments && self.fits(col, &flat) {
            return flat;
        }
        self.one_per_line("(", ")", at, &parts, &mut |f, i| f.param(&ps[i], f.ind))
    }

    fn fn_decl(&mut self, f: &FnDecl, kw: &str) -> String {
        let col = self.ind;
        let screaming = f.name.chars().any(|c| c.is_ascii_uppercase()) && f.name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if let (true, Some(r), Some(body), true, true, true) =
            (screaming, &f.ret, &f.body, f.params.is_empty() && f.generics.is_empty(), f.expr_body && f.kind == FnKind::Normal, kw == "fn " || kw == "pub fn ")
        {
            if f.requires.is_empty() && f.ensures.is_empty() && f.level.is_none() {
                let head = format!("{}const {}: {} =", if f.is_pub { "pub " } else { "" }, f.name, self.ty(r));
                let b = self.expr(body, col + width(&head) + 1, 0);
                return format!("{head} {b}");
            }
        }
        let mut head = String::new();
        if let Some(l) = f.level {
            head += &level(l)[1..];
            head.push(' ');
        }
        if kw == "fn " || kw == "pub fn " {
            if f.is_pub {
                head += "pub ";
            }
            head += match f.kind {
                FnKind::Normal => "fn ",
                FnKind::Ghost => "ghost fn ",
                FnKind::Lemma => "lemma ",
            };
        } else {
            head += kw;
        }
        head += &f.name;
        head += &self.generics(&f.generics);
        let ps = self.params(&f.params, col + width(&head), f.span.start as usize);
        head += &ps;
        if let (Some(r), false) = (&f.ret, f.kind == FnKind::Lemma) {
            head += &format!(" -> {}", self.ty(r));
        }
        let mut cs: Vec<(usize, usize, M, Blank)> = Vec::new();
        for e in &f.requires {
            cs.push((e.span.start as usize, e.span.end as usize, M::Contract("requires", e), Blank::Never));
        }
        for e in &f.ensures {
            cs.push((e.span.start as usize, e.span.end as usize, M::Contract("ensures", e), Blank::Never));
        }
        if let Some(e) = &f.decreases {
            cs.push((e.span.start as usize, e.span.end as usize, M::Contract("decreases", e), Blank::Never));
        }
        cs.sort_by_key(|c| c.0);
        let Some(body) = &f.body else {
            if cs.is_empty() {
                return head;
            }
            self.ind += 2;
            let c = self.members(cs, f.span.end as usize);
            self.ind -= 2;
            return format!("{head}\n{}", c.trim_end_matches('\n'));
        };
        if cs.is_empty() {
            if f.expr_body {
                let b = self.expr(body, col + width(&head) + 3, 0);
                return format!("{head} = {b}");
            }
            let b = self.block_of(body, col, false);
            return format!("{head} {b}");
        }
        self.ind += 2;
        let c = self.members(cs, body.span.start as usize);
        self.ind -= 2;
        let tail = if f.expr_body { format!("= {}", self.expr(body, col + 2, 0)) } else { self.block_of(body, col, false) };
        format!("{head}\n{c}{}{tail}", self.pad())
    }

    /// A function or constant of a `foreign` block, written from what C sees of it.
    fn cdecl(&mut self, it: &Item) -> String {
        if let ItemKind::Record(r) = &it.kind {
            if let Some(c) = &r.c {
                return self.ctype(it.is_pub, c, r.span);
            }
        }
        let ItemKind::Fn(f) = &it.kind else { return self.item(it) };
        let Some(sig) = &f.cabi else { return self.item(it) };
        let p = if it.is_pub { "pub " } else { "" };
        if f.foreign.is_none() {
            let ty = sig.ret.as_ref().map_or_else(String::new, |t| self.ty(t));
            let head = format!("{p}const {}: {ty} =", f.name);
            let value = f.body.as_ref().map_or_else(String::new, |b| self.expr(b, self.ind + width(&head) + 1, 0));
            return format!("{head} {value}");
        }
        let visible: Vec<&str> = f.params.iter().map(|p| p.name.as_str()).collect();
        let params = sig
            .params
            .iter()
            .map(|c| {
                let name = match c.source {
                    CSource::Out => format!("out {}: {}", c.name, self.ty(&c.ty)),
                    CSource::Len(i) => format!("{}: {} = len({})", c.name, self.ty(&c.ty), visible.get(i).unwrap_or(&"")),
                    CSource::Arg(_) => format!("{}: {}", c.name, self.ty(&c.ty)),
                };
                let span = crate::Span { end: c.ty.span.end.max(c.span.end), ..c.span };
                Param { name, ty: None, inout: false, sink: false, default: None, span }
            })
            .collect::<Vec<_>>();
        let mut params = params;
        if let Some(at) = sig.variadic {
            let at = at.min(params.len());
            // The place of the `...` for comments: just before what follows it.
            let near = params.get(at).or_else(|| params.last()).map_or(f.name_span, |p| p.span);
            let start = if at < params.len() { near.start } else { near.end };
            let span = crate::Span { start, end: start, ..near };
            params.insert(at, Param { name: "...".into(), ty: None, inout: false, sink: false, default: None, span });
        }
        let mut written = f.clone();
        written.params = params;
        written.ret = sig.ret.clone();
        written.is_pub = it.is_pub;
        let at = if sig.blocking { "@blocking " } else { "" };
        let mut s = self.fn_decl(&written, &format!("{at}{p}fn "));
        if let Some(symbol) = &f.symbol {
            let tail = format!("= \"{}\"", escaped(symbol));
            if f.requires.is_empty() && f.ensures.is_empty() {
                s += &format!(" {tail}");
            } else {
                s += &format!("\n{}{tail}", self.pad());
            }
        }
        s
    }

    /// `struct` and `callback` of a `foreign` block.
    fn ctype(&mut self, is_pub: bool, c: &CDecl, span: crate::Span) -> String {
        let p = if is_pub { "pub " } else { "" };
        match c {
            CDecl::Struct(d) => {
                let c_name = if d.renamed { format!(" = \"{}\"", escaped(&d.c_name)) } else { String::new() };
                let ms = d.fields.iter().map(|f| (f.span.start as usize, f.ty.span.end as usize, M::CField(f), Blank::Preserve)).collect();
                self.braced(format!("{p}struct {}{c_name}", d.name), ms, span.end as usize)
            }
            CDecl::Callback(d) => {
                let params: Vec<Param> = d
                    .params
                    .iter()
                    .map(|c| {
                        let span = crate::Span { end: c.ty.span.end, ..c.span };
                        Param { name: format!("{}: {}", c.name, self.ty(&c.ty)), ty: None, inout: false, sink: false, default: None, span }
                    })
                    .collect();
                let head = format!("{p}callback {}", d.name);
                let mut s = head.clone() + &self.params(&params, self.ind + width(&head), span.start as usize);
                if let Some(r) = &d.ret {
                    s += &format!(" -> {}", self.ty(r));
                }
                if let Some((f, x)) = &d.user_data {
                    s += &match f {
                        Some(f) => format!(" user_data {f}({x})"),
                        None => format!(" user_data {x}"),
                    };
                }
                s
            }
        }
    }

    fn item(&mut self, it: &Item) -> String {
        let p = if it.is_pub { "pub " } else { "" };
        match &it.kind {
            ItemKind::Fn(f) => {
                let export = match &f.export {
                    Some(abi) => format!("@export(\"{abi}\")\n{}", self.pad()),
                    None => String::new(),
                };
                export + &self.fn_decl(f, if it.is_pub { "pub fn " } else { "fn " })
            }
            ItemKind::Macro(f) => self.fn_decl(f, if it.is_pub { "pub macro fn " } else { "macro fn " }),
            ItemKind::MacroItems(u) => self.verbatim(u.span),
            ItemKind::Attr { attr, item } => {
                let a = self.verbatim(attr.span);
                let pad = " ".repeat(self.ind);
                format!("{a}\n{pad}{}", self.item(item))
            }
            ItemKind::Record(r) => {
                let mut ms: Vec<(usize, usize, M, Blank)> = Vec::new();
                for f in &r.fields {
                    let end = f.default.as_ref().map_or(f.ty.span.end, |e| e.span.end);
                    ms.push((f.span.start as usize, end as usize, M::Field(f), Blank::Preserve));
                }
                for e in &r.invariants {
                    ms.push((e.span.start as usize, e.span.end as usize, M::Inv(e), Blank::Preserve));
                }
                if let Some(e) = &r.drop {
                    ms.push((e.span.start as usize, e.span.end as usize, M::Drop(e), Blank::Preserve));
                }
                ms.sort_by_key(|m| m.0);
                let g = self.generics(&r.generics);
                let kw = if r.resource { "resource record" } else { "record" };
                self.braced(format!("{p}{kw} {}{g}", r.name), ms, r.span.end as usize)
            }
            ItemKind::Enum(e) => {
                let ms = e
                    .variants
                    .iter()
                    .map(|v| (v.span.start as usize, v.fields.last().map(|f| f.ty.span.end).unwrap_or(v.span.end) as usize, M::Variant(v), Blank::Preserve))
                    .collect();
                let g = self.generics(&e.generics);
                self.braced(format!("{p}enum {}{g}", e.name), ms, e.span.end as usize)
            }
            ItemKind::Alias(a) => {
                let g = self.generics(&a.generics);
                let head = format!("{p}type {}{g} = ", a.name);
                let rhs = match &a.kind {
                    AliasKind::Plain(t) => self.ty(t),
                    AliasKind::Distinct(t) => format!("distinct {}", self.ty(t)),
                    AliasKind::Refined { base, lo, hi, pred } => {
                        let mut s = self.ty(base);
                        if let Some(r) = self.range_text(a, *lo, *hi) {
                            s += &format!(" range {r}");
                        } else if let Some(lo) = lo {
                            s += &format!(" range {lo}..");
                            if let Some(hi) = hi {
                                s += &format!("={hi}");
                            }
                        }
                        if let Some(pr) = pred {
                            let col = self.ind + head.len() + s.len() + 7;
                            s += &format!(" where {}", self.expr(pr, col, 0));
                        }
                        s
                    }
                };
                head + &rhs
            }
            ItemKind::Trait(t) => {
                let mut ms: Vec<(usize, usize, M, Blank)> = Vec::new();
                for f in &t.methods {
                    ms.push((f.span.start as usize, f.span.end as usize, M::Method(f), Blank::Preserve));
                }
                for l in &t.laws {
                    ms.push((l.span.start as usize, l.span.end as usize, M::Law(l), Blank::Preserve));
                }
                for (n, sp) in &t.assoc {
                    ms.push((sp.start as usize, sp.end as usize, M::Text(format!("type {n}")), Blank::Preserve));
                }
                ms.sort_by_key(|m| m.0);
                self.braced(format!("{p}trait {}{}", t.name, self.generics(&t.generics)), ms, t.span.end as usize)
            }
            ItemKind::Impl(im) => {
                let mut ms: Vec<(usize, usize, M, Blank)> = im.methods.iter().map(|f| (f.span.start as usize, f.span.end as usize, M::Method(f), Blank::Preserve)).collect();
                for (n, t, sp) in &im.assoc {
                    ms.push((sp.start as usize, sp.end as usize, M::Text(format!("type {n} = {}", self.ty(t))), Blank::Preserve));
                }
                ms.sort_by_key(|m| m.0);
                let g = self.generics(&im.generics);
                let targs = if im.trait_args.is_empty() { String::new() } else { format!("[{}]", im.trait_args.iter().map(|t| self.ty(t)).collect::<Vec<_>>().join(", ")) };
                let head = match &im.trait_name {
                    Some((t, _)) => format!("impl{g} {t}{targs} for {}", self.ty(&im.target)),
                    None => format!("impl{g} {}", self.ty(&im.target)),
                };
                let head = if im.laws { format!("@proved(laws)\n{}impl{}", " ".repeat(self.ind), &head[4..]) } else { head };
                self.braced(head, ms, im.span.end as usize)
            }
            ItemKind::Test(t) => {
                let b = self.block_of(&t.body, self.ind, false);
                format!("test {} {b}", escape(&t.name))
            }
            ItemKind::Actor(a) => {
                let mut ms: Vec<(usize, usize, M, Blank)> = Vec::new();
                for f in &a.fields {
                    ms.push((f.span.start as usize, f.span.end as usize, M::AField(f), Blank::Preserve));
                }
                for e in &a.invariants {
                    ms.push((e.span.start as usize, e.span.end as usize, M::Inv(e), Blank::Preserve));
                }
                for h in &a.handlers {
                    ms.push((h.span.start as usize, h.span.end as usize, M::Handler(h), Blank::Preserve));
                }
                ms.sort_by_key(|m| m.0);
                self.braced(format!("{p}actor {}", a.name), ms, a.span.end as usize)
            }
        }
    }

    /// The bounds of a `range` alias as written (`1_000..<2_000`), when they still denote `lo`/`hi`.
    fn range_text(&self, a: &AliasDecl, lo: Option<i64>, hi: Option<i64>) -> Option<String> {
        let text = self.snippet(a.span);
        let base = a.span.start as usize;
        let (toks, _) = lexer::lex(0, text);
        let k = toks.iter().position(|t| t.tok == lexer::Tok::Range)? + 1;
        let src = |t: &lexer::Token| &self.src[base + t.span.start as usize..base + t.span.end as usize];
        let mut i = k;
        let num = |i: &mut usize| -> Option<(String, i64)> {
            let neg = toks.get(*i)?.tok == lexer::Tok::Minus;
            if neg {
                *i += 1;
            }
            let lexer::Tok::Int(n) = toks.get(*i)?.tok else { return None };
            let t = src(&toks[*i]).to_string();
            *i += 1;
            Some(if neg { (format!("-{t}"), -(n as i64)) } else { (t, n as i64) })
        };
        let (lt, lv) = num(&mut i)?;
        let op = toks.get(i)?.tok.clone();
        i += 1;
        let (out, h) = match op {
            lexer::Tok::DotDot => (format!("{lt}.."), None),
            lexer::Tok::DotDotEq => {
                let (ht, hv) = num(&mut i)?;
                (format!("{lt}..={ht}"), Some(hv))
            }
            lexer::Tok::DotDotLt => {
                let (ht, hv) = num(&mut i)?;
                (format!("{lt}..<{ht}"), Some(hv - 1))
            }
            _ => return None,
        };
        (Some(lv) == lo && h == hi).then_some(out)
    }

    fn braced(&mut self, head: String, ms: Vec<(usize, usize, M, Blank)>, close: usize) -> String {
        self.braced_after(head, ms, close, None)
    }

    /// `after`: where the opening brace's line content ends, to keep a comment that follows it.
    fn braced_after(&mut self, head: String, ms: Vec<(usize, usize, M, Blank)>, close: usize, after: Option<usize>) -> String {
        let t = after.map(|a| self.trailing(a)).unwrap_or_default();
        self.ind += 2;
        let inner = self.members(ms, close);
        self.ind -= 2;
        if inner.is_empty() && t.is_empty() {
            return format!("{head} {{}}");
        }
        format!("{head} {{{t}\n{inner}{}}}", self.pad())
    }

    /// A block. `allow_flat`: one statement and no comments may stay on one line.
    fn block_of(&mut self, e: &Expr, col: usize, allow_flat: bool) -> String {
        let ExprKind::Block(stmts) = &e.kind else { return self.expr(e, col, 0) };
        if as_dyn(e).is_some() {
            return self.expr(e, col, 0);
        }
        let (s, end) = (e.span.start as usize, e.span.end as usize);
        let comments = self.has_comment(s, end);
        if stmts.is_empty() && !comments {
            return "{}".into();
        }
        if (allow_flat || self.flat) && stmts.len() == 1 && !comments {
            let saved = self.flat;
            self.flat = true;
            let one = self.stmt(&stmts[0], col + 2);
            self.flat = saved;
            let f = format!("{{ {one} }}");
            if self.fits(col, &f) {
                return f;
            }
        }
        if self.flat {
            return "{\n}".into();
        }
        let t = self.trailing(s + 1);
        let ms = stmts.iter().map(|st| (st.span.start as usize, st.span.end as usize, M::Stmt(st), Blank::Preserve)).collect();
        self.ind += 2;
        let inner = self.members(ms, end);
        self.ind -= 2;
        format!("{{{t}\n{inner}{}}}", self.pad())
    }

    fn stmt(&mut self, s: &Stmt, col: usize) -> String {
        match &s.kind {
            StmtKind::Let { pat, ty, value, mutable } => {
                let mut h = format!("{} {}", if *mutable { "var" } else { "let" }, self.pat(pat));
                if let Some(t) = ty {
                    h += &format!(": {}", self.ty(t));
                }
                match value {
                    Some(v) => {
                        h += " = ";
                        let x = self.expr(v, col + h.len(), 0);
                        h + &x
                    }
                    None => h,
                }
            }
            StmtKind::Assign { target, op, value } => {
                let t = self.expr(target, col, 0);
                let o = match op {
                    None => "=",
                    Some(BinOp::Add) => "+=",
                    Some(BinOp::Sub) => "-=",
                    Some(BinOp::Div) => "/=",
                    Some(BinOp::Rem) => "%=",
                    Some(_) => "*=",
                };
                let h = format!("{t} {o} ");
                let v = self.expr(value, col + width(&h), 0);
                h + &v
            }
            StmtKind::Expr(e) => self.expr(e, col, 0),
            StmtKind::Assert(e) => {
                let x = self.expr(e, col + 7, 0);
                format!("assert {x}")
            }
        }
    }

    /// The pattern of a `match` arm: an or-pattern that does not fit has one alternative per line.
    fn arm_pat(&self, p: &Pattern, col: usize) -> String {
        let flat = self.pat(p);
        if !matches!(p.kind, PatKind::Or(_)) || self.fits(col, &format!("{flat} => ")) {
            return flat;
        }
        p.alternatives().iter().map(|x| self.pat(x)).collect::<Vec<_>>().join(&format!("\n{}  | ", self.pad()))
    }

    fn pat(&self, p: &Pattern) -> String {
        match &p.kind {
            PatKind::Or(ps) => ps.iter().map(|x| self.pat(x)).collect::<Vec<_>>().join(" | "),
            PatKind::Wild => "_".into(),
            PatKind::Macro(u) => self.snippet(u.span).to_string(),
            PatKind::Bind(n) => n.clone(),
            PatKind::Int(n) => n.to_string(),
            PatKind::Str(v) if self.src.is_empty() => format!("\"{}\"", escaped(v)),
            PatKind::Str(_) => self.snippet(p.span).to_string(),
            PatKind::Bool(b) => b.to_string(),
            PatKind::Range(a, b) => format!("{a}..={b}"),
            PatKind::Tuple(ps) => format!("({})", ps.iter().map(|x| self.pat(x)).collect::<Vec<_>>().join(", ")),
            PatKind::Variant { qual, name, fields, positional, rest } => {
                let mut s = qual.as_ref().map(|q| format!("{q}.")).unwrap_or_default() + name;
                let mut parts: Vec<String> = positional.iter().map(|x| self.pat(x)).collect();
                parts.extend(fields.iter().map(|f| format!("{}: {}", f.name, self.pat(&f.pat))));
                if *rest {
                    parts.push("..".into());
                }
                if !parts.is_empty() {
                    s += &format!("({})", parts.join(", "));
                }
                s
            }
        }
    }

    fn lit(&self, e: &Expr) -> String {
        let raw: String = self.snippet(e.span).chars().filter(|c| !c.is_whitespace()).collect();
        let clean: String = raw.chars().filter(|c| *c != '_').collect();
        match e.kind {
            ExprKind::Int(n) => {
                let (neg, digits) = match clean.strip_prefix('-') {
                    Some(d) => (true, d),
                    None => (false, clean.as_str()),
                };
                if lexer::int_literal_value(digits).map(|v| if neg { -i128::from(v) } else { i128::from(v) }) == Some(n) {
                    raw
                } else {
                    n.to_string()
                }
            }
            ExprKind::Float(f) => {
                if clean.parse::<f64>().ok().map(|x| x.to_bits()) == Some(f.to_bits()) {
                    raw
                } else {
                    format!("{f:?}")
                }
            }
            _ => unreachable!(),
        }
    }

    /// An expression starting at column `col`, parenthesised when its precedence is below `min`.
    fn expr(&mut self, e: &Expr, col: usize, min: u8) -> String {
        if prec(e) < min {
            let inner = self.expr(e, col + 1, 0);
            return format!("({inner})");
        }
        self.expr_inner(e, col)
    }

    /// `items` rendered as `open a, b close`, or one per line when that does not fit.
    /// `at`: the source from the opening bracket (or just before it) to the closing one.
    #[allow(clippy::too_many_arguments)]
    fn list(&mut self, prefix: &str, open: &str, close: &str, items: &[(String, &Expr)], col: usize, one_tuple: bool, at: (usize, usize)) -> String {
        let parts: Vec<(usize, usize)> = items.iter().map(|(_, x)| (x.span.start as usize, x.span.end as usize)).collect();
        if self.between(at, &parts) {
            if self.flat {
                return format!("{prefix}{open}\n{close}");
            }
            return self.one_per_line(&format!("{prefix}{open}"), close, at, &parts, &mut |f, i| {
                let (lbl, x) = &items[i];
                format!("{lbl}{}", f.expr(x, f.ind + lbl.len(), 0))
            });
        }
        let saved = self.flat;
        self.flat = true;
        let mut flat_items = Vec::new();
        let mut c = col + prefix.chars().count() + open.len();
        for (lbl, x) in items {
            let s = format!("{lbl}{}", self.expr(x, c + lbl.len(), 0));
            c += s.chars().count() + 2;
            flat_items.push(s);
        }
        self.flat = saved;
        let comma = if one_tuple { "," } else { "" };
        let flat = format!("{prefix}{open}{}{comma}{close}", flat_items.join(", "));
        if self.flat || self.fits(col, &flat) || items.is_empty() {
            return flat;
        }
        // A trailing lambda with a block body hugs the call: `s.spawn(fn() {` ... `})`.
        if let Some((lbl, last)) = items.last() {
            let n = items.len() - 1;
            if matches!(&last.kind, ExprKind::Lambda { body, .. } if matches!(body.kind, ExprKind::Block(_)) && as_dyn(body).is_none()) && !flat_items[..n].iter().any(|x| x.contains('\n')) {
                let mut head = format!("{prefix}{open}{}", flat_items[..n].join(", "));
                if n > 0 {
                    head += ", ";
                }
                head += lbl;
                let used = self.used.clone();
                let l = self.expr(last, col + head.chars().count(), 0);
                let hug = format!("{head}{l}{close}");
                if col + width(hug.split('\n').next().unwrap_or("")) <= WIDTH {
                    return hug;
                }
                self.used = used;
            }
        }
        // So does a `"""` string that is the last item.
        if let Some((_, last)) = items.last() {
            let n = items.len() - 1;
            if matches!(last.kind, ExprKind::Str(_)) && is_multi_line(self.snippet(last.span)) && !flat_items[..n].iter().any(|x| x.contains('\n')) && self.fits(col, flat.split('\n').next().unwrap_or("")) {
                return flat;
            }
        }
        self.one_per_line(&format!("{prefix}{open}"), close, at, &parts, &mut |f, i| {
            let (lbl, x) = &items[i];
            format!("{lbl}{}", f.expr(x, f.ind + lbl.len(), 0))
        })
    }

    fn args(&self, args: &[Arg]) -> Vec<(String, usize)> {
        args.iter()
            .enumerate()
            .map(|(i, a)| {
                let mut l = a.name.as_ref().map(|(n, _)| format!("{n}: ")).unwrap_or_default();
                if a.inout {
                    l += "inout ";
                }
                (l, i)
            })
            .collect()
    }

    fn call(&mut self, prefix: String, args: &[Arg], col: usize, at: (u32, u32)) -> String {
        let labels = self.args(args);
        let items: Vec<(String, &Expr)> = labels.into_iter().map(|(l, i)| (l, &args[i].value)).collect();
        self.list(&prefix, "(", ")", &items, col, false, (at.0 as usize, at.1 as usize))
    }

    /// `a.b().c` with comments between its parts: each `.name` on its own line. `None` when there
    /// are no such comments.
    fn chain(&mut self, e: &Expr, col: usize) -> Option<String> {
        let mut parts = Vec::new();
        let mut cur = e;
        loop {
            let (recv, start) = match &cur.kind {
                ExprKind::MethodCall { recv, name_span, .. } | ExprKind::Field { recv, name_span, .. } => (recv, name_span.start),
                ExprKind::Index { recv, .. } | ExprKind::Try(recv) => (recv, recv.span.end),
                _ => break,
            };
            parts.push((cur, start as usize));
            cur = recv;
        }
        parts.reverse();
        let at = (cur.span.end as usize, e.span.end as usize);
        let spans: Vec<(usize, usize)> = parts.iter().map(|(x, start)| (*start, x.span.end as usize)).collect();
        if parts.is_empty() || !self.between(at, &spans) {
            return None;
        }
        if self.flat {
            return Some("\n".into());
        }
        let mut s = self.expr(cur, col, 10);
        self.ind += 2;
        let mut prev = at.0;
        for (x, start) in parts {
            let (name, args) = match &x.kind {
                ExprKind::MethodCall { name, args, .. } => (name, Some(args)),
                ExprKind::Field { name, .. } => (name, None),
                // `[i]` and `?` stay behind what they belong to.
                ExprKind::Index { index, .. } => {
                    s += &format!("[{}]", self.expr(index, self.ind, 0));
                    prev = x.span.end as usize;
                    continue;
                }
                _ => {
                    s += "?";
                    prev = x.span.end as usize;
                    continue;
                }
            };
            s += &self.trailing_in(prev, start);
            s += &format!("\n{}", self.comment_lines(at.0, start));
            let step = format!(".{name}");
            let step = match (args, &x.kind) {
                (Some(args), ExprKind::MethodCall { name_span, .. }) => self.call(step, args, self.ind, (name_span.end, x.span.end)),
                _ => step,
            };
            s += &format!("{}{step}", self.pad());
            prev = x.span.end as usize;
        }
        self.ind -= 2;
        Some(s)
    }

    fn expr_inner(&mut self, e: &Expr, col: usize) -> String {
        if matches!(e.kind, ExprKind::MethodCall { .. } | ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Try(_)) {
            if let Some(s) = self.chain(e, col) {
                return s;
            }
        }
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) => self.lit(e),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Str(segs) if self.src.is_empty() => {
                let mut s = String::from("\"");
                for g in segs {
                    match g {
                        crate::ast::StrSeg::Lit(l) => {
                            s += &escaped(l);
                        }
                        crate::ast::StrSeg::Expr(x) => {
                            // An interpolation is lexed without newlines: put a multi-line
                            // expression on one line, with `;` between statements.
                            let inner = self.expr(x, col, 0);
                            let mut one = String::new();
                            let mut prev = "";
                            for line in inner.lines().map(str::trim) {
                                if !one.is_empty() {
                                    let cont = prev.ends_with(['(', '[', '{', ',', '+', '-', '*', '/', '%', '=', '>', '<', '|'])
                                        || prev.ends_with(" and")
                                        || prev.ends_with(" or")
                                        || line.starts_with([')', ']', '}', '.']);
                                    one.push_str(if cont { " " } else { "; " });
                                }
                                one.push_str(line);
                                prev = line;
                            }
                            if self.flat {
                                one = inner;
                            }
                            s.push_str("${");
                            s.push_str(&one);
                            s.push('}');
                        }
                    }
                }
                s.push('"');
                s
            }
            ExprKind::Str(_) => self.string(e.span),
            ExprKind::Unit => "()".into(),
            ExprKind::Ident(n) => n.clone(),
            ExprKind::List(xs) => {
                let items: Vec<(String, &Expr)> = xs.iter().map(|x| (String::new(), x)).collect();
                self.list("", "[", "]", &items, col, false, (e.span.start as usize + 1, e.span.end as usize))
            }
            ExprKind::Tuple(xs) => {
                let items: Vec<(String, &Expr)> = xs.iter().map(|x| (String::new(), x)).collect();
                self.list("", "(", ")", &items, col, xs.len() == 1, (e.span.start as usize + 1, e.span.end as usize))
            }
            ExprKind::Unary(op, x) => {
                let (s, m) = if *op == UnOp::Not { ("not ", 4) } else { ("-", 9) };
                let v = self.expr(x, col + s.len(), m);
                format!("{s}{v}")
            }
            ExprKind::Binary(op, l, r) => {
                let p = binop_prec(*op);
                let lm = if p == 5 { 6 } else { p };
                let ls = self.expr(l, col, lm);
                let o = format!(" {} ", op.symbol());
                let rs = self.expr(r, col + width(&ls) + o.len(), p + 1);
                format!("{ls}{o}{rs}")
            }
            ExprKind::Range { lo, hi, inclusive } => {
                let ls = self.expr(lo, col, 7);
                let o = if *inclusive { "..=" } else { "..<" };
                let hs = self.expr(hi, col + width(&ls) + 3, 7);
                format!("{ls}{o}{hs}")
            }
            ExprKind::Call { callee, args, .. } if is_pipe(e) => {
                let mut stages = Vec::new();
                let mut cur = e;
                while is_pipe(cur) {
                    let ExprKind::Call { callee, args, .. } = &cur.kind else { break };
                    stages.push((callee.as_ref(), &args[1..], cur.span.end));
                    cur = &args[0].value;
                }
                stages.reverse();
                let base = self.expr(cur, col, 2);
                // Comments between the stages.
                let at = (cur.span.end as usize, e.span.end as usize);
                let parts: Vec<(usize, usize)> = stages.iter().map(|(c, _, end)| (c.span.start as usize, *end as usize)).collect();
                let comments = self.between(at, &parts);
                let saved = self.flat;
                self.flat = true;
                let mut flat = base.clone();
                for (c, a, end) in &stages {
                    let cs = self.expr(c, 0, 10);
                    let w = width(&flat) + 4;
                    flat += &format!(" |> {}", self.call(cs, a, col + w, (c.span.end, *end)));
                }
                self.flat = saved;
                if self.flat && comments {
                    return "\n".into();
                }
                if self.flat || !comments && self.fits(col, &flat) {
                    return flat;
                }
                self.ind += 2;
                let mut s = base + &self.trailing_in(at.0, at.1);
                let mut prev = at.0;
                for (c, a, end) in &stages {
                    let cs = self.expr(c, 0, 10);
                    let above = self.comment_lines(prev, c.span.start as usize);
                    let call = self.call(cs, a, self.ind + 3, (c.span.end, *end));
                    s += &format!("\n{above}{}|> {call}{}", self.pad(), self.trailing_in(*end as usize, at.1));
                    prev = *end as usize;
                }
                self.ind -= 2;
                s
            }
            ExprKind::Call { callee, args, .. } => {
                let c = self.expr(callee, col, 10);
                self.call(c, args, col, (callee.span.end, e.span.end))
            }
            ExprKind::MethodCall { recv, name, name_span, args } => {
                let r = self.expr(recv, col, 10);
                self.call(format!("{r}.{name}"), args, col, (name_span.end, e.span.end))
            }
            ExprKind::Field { recv, name, .. } => {
                let r = self.expr(recv, col, 10);
                format!("{r}.{name}")
            }
            ExprKind::Index { recv, index } => {
                let r = self.expr(recv, col, 10);
                let i = self.expr(index, col + width(&r) + 1, 0);
                format!("{r}[{i}]")
            }
            ExprKind::Try(x) => {
                let r = self.expr(x, col, 10);
                format!("{r}?")
            }
            ExprKind::TypeArgs { callee, targs } => {
                let r = self.expr(callee, col, 10);
                format!("{r}[{}]", targs.iter().map(|t| self.ty(t)).collect::<Vec<_>>().join(", "))
            }
            ExprKind::With { recv, updates } => {
                let r = self.expr(recv, col, 10);
                let prefix = format!("{r} with ");
                let at = (recv.span.end as usize, e.span.end as usize);
                let part = |u: &Update| match u {
                    Update::Field(_, n, v) => (n.start as usize, v.span.end as usize),
                    Update::Key(k, v) => (k.span.start as usize, v.span.end as usize),
                };
                let spans: Vec<(usize, usize)> = updates.iter().map(part).collect();
                let comments = self.between(at, &spans);
                if self.flat && comments {
                    return "\n".into();
                }
                let saved = self.flat;
                self.flat = true;
                let mut parts = Vec::new();
                for u in updates {
                    parts.push(self.update(u, 0));
                }
                self.flat = saved;
                let flat = format!("{prefix}{{ {} }}", parts.join(", "));
                if self.flat || !comments && self.fits(col, &flat) {
                    return flat;
                }
                self.one_per_line(&format!("{prefix}{{"), "}", at, &spans, &mut |f, i| f.update(&updates[i], f.ind))
            }
            ExprKind::If { .. } => {
                let saved = self.flat;
                self.flat = true;
                let flat = self.if_chain(e, col, true);
                self.flat = saved;
                if self.fits(col, &flat) {
                    return flat;
                }
                if self.flat {
                    return "\n".into();
                }
                self.if_chain(e, col, false)
            }
            ExprKind::Match { scrut, arms } => {
                if self.flat {
                    return "\n".into();
                }
                let s = self.expr(scrut, col + 6, 0);
                let ms = arms.iter().map(|a| (a.span.start as usize, a.span.end as usize, M::Arm(a), Blank::Preserve)).collect();
                self.braced_after(format!("match {s}"), ms, e.span.end as usize, Some(scrut.span.end as usize))
            }
            ExprKind::Block(_) if as_dyn(e).is_some() => {
                let (x, te) = as_dyn(e).unwrap();
                let v = self.expr(x, col, 9);
                format!("{v} as {}", self.ty(te))
            }
            ExprKind::Block(_) => self.block_of(e, col, false),
            ExprKind::Lambda { params, ret, body } => {
                let ps = self.params(params, col + 2, e.span.start as usize);
                let mut h = format!("fn{ps}");
                if let Some(r) = ret {
                    h += &format!(" -> {}", self.ty(r));
                }
                match &body.kind {
                    ExprKind::Block(_) if as_dyn(body).is_none() => {
                        let b = self.block_of(body, col + width(&h) + 1, true);
                        format!("{h} {b}")
                    }
                    _ => {
                        h += " => ";
                        let b = self.expr(body, col + width(&h), 0);
                        h + &b
                    }
                }
            }
            ExprKind::While { cond, invariants, decreases, body } => {
                if self.flat {
                    return "\n".into();
                }
                let c = self.expr(cond, col + 6, 0);
                let mut cs: Vec<(usize, usize, M, Blank)> =
                    invariants.iter().map(|i| (i.span.start as usize, i.span.end as usize, M::Contract("invariant", i), Blank::Never)).collect();
                if let Some(d) = decreases {
                    cs.push((d.span.start as usize, d.span.end as usize, M::Contract("decreases", d), Blank::Never));
                }
                cs.sort_by_key(|c| c.0);
                if cs.is_empty() {
                    let b = self.block_of(body, col, false);
                    return format!("while {c} {b}");
                }
                self.ind += 2;
                let inner = self.members(cs, body.span.start as usize);
                self.ind -= 2;
                let b = self.block_of(body, col, false);
                format!("while {c}\n{inner}{}{b}", self.pad())
            }
            ExprKind::For { pat, iter, body } => {
                if self.flat {
                    return "\n".into();
                }
                let h = format!("for {} in ", self.pat(pat));
                let it = self.expr(iter, col + h.len(), 0);
                let b = self.block_of(body, col, false);
                format!("{h}{it} {b}")
            }
            ExprKind::Loop(body) => {
                if self.flat {
                    return "\n".into();
                }
                let b = self.block_of(body, col, false);
                format!("loop {b}")
            }
            ExprKind::Break(v) | ExprKind::Return(v) => {
                let kw = if matches!(e.kind, ExprKind::Break(_)) { "break" } else { "return" };
                match v {
                    Some(x) => {
                        let s = self.expr(x, col + kw.len() + 1, 0);
                        format!("{kw} {s}")
                    }
                    None => kw.into(),
                }
            }
            ExprKind::Continue => "continue".into(),
            ExprKind::Scope { deadline, param, body } => {
                if self.flat {
                    return "\n".into();
                }
                let d = match deadline {
                    Some(d) => format!("deadline: {}", self.expr(d, col + 16, 0)),
                    None => String::new(),
                };
                let ExprKind::Block(stmts) = &body.kind else { return String::new() };
                let t = self.trailing(body.span.start as usize + 1);
                let ms = stmts.iter().map(|st| (st.span.start as usize, st.span.end as usize, M::Stmt(st), Blank::Preserve)).collect();
                self.ind += 2;
                let inner = self.members(ms, body.span.end as usize);
                self.ind -= 2;
                format!("scope({d}) {{ {} =>{t}\n{inner}{}}}", param.0, self.pad())
            }
            ExprKind::Select { arms } => self.select(e, arms),
            ExprKind::MacroCall(u) => self.verbatim(u.span),
            ExprKind::Quote(_) => self.verbatim(e.span),
            ExprKind::Channel { elem, capacity } => {
                let h = format!("channel[{}](capacity: ", self.ty(elem));
                let c = self.expr(capacity, col + h.len(), 0);
                format!("{h}{c})")
            }
            ExprKind::Quant { forall, var, iter, body } => {
                let h = format!("{} {} in ", if *forall { "forall" } else { "exists" }, var.0);
                let it = self.expr(iter, col + h.len(), 0);
                let b = self.block_of(body, col + h.len() + width(&it) + 1, true);
                format!("{h}{it} {b}")
            }
        }
    }

    fn select(&mut self, e: &Expr, arms: &[SelectArm]) -> String {
        if self.flat {
            return "\n".into();
        }
        let ms = arms.iter().map(|a| (a.span.start as usize, a.span.end as usize, M::SelArm(a), Blank::Preserve)).collect();
        self.braced_after("select".into(), ms, e.span.end as usize, Some(e.span.start as usize + 6))
    }

    fn update(&mut self, u: &Update, col: usize) -> String {
        match u {
            Update::Field(n, _, v) => {
                let x = self.expr(v, col + n.len() + 2, 0);
                format!("{n}: {x}")
            }
            Update::Key(k, v) => {
                let ks = self.expr(k, col + 1, 0);
                let x = self.expr(v, col + ks.len() + 4, 0);
                format!("[{ks}]: {x}")
            }
        }
    }

    fn if_chain(&mut self, e: &Expr, col: usize, allow_flat: bool) -> String {
        let ExprKind::If { cond, then, els } = &e.kind else { return self.block_of(e, col, allow_flat) };
        let c = self.expr(cond, col + 3, 0);
        let t = self.block_of(then, col + 4 + width(&c), allow_flat);
        let mut s = format!("if {c} {t}");
        if let Some(x) = els {
            let c2 = col + width(&s) + 6;
            let rest = match &x.kind {
                ExprKind::If { .. } => self.if_chain(x, c2, allow_flat),
                _ => self.block_of(x, c2, allow_flat),
            };
            s += &format!(" else {rest}");
        }
        s
    }
}

fn level(l: Level) -> &'static str {
    match l {
        Level::Total => " @total",
        Level::Proved => " @proved",
    }
}

#[cfg(test)]
mod tests {
    use super::{fingerprint, format};

    fn fp(src: &str) -> String {
        let mut n = 0;
        fingerprint(&crate::parse_file(0, src, &mut n).0)
    }

    #[test]
    fn canonical_layout_and_comments() {
        let src = "// header\nmodule m\nimport std.text.{words,lines}\n// about f\nfn f(x:Int,y:Int)->Int requires x>0 // pos\n ensures result>0\n{\n  let z=x*(y+1) // z\n\n\n  // tail\n  z+1\n}\nfn g() -> List[Int] = [1,2,3,]\n";
        let out = format(src).unwrap();
        let want = "// header\nmodule m\n\nimport std.text.{words, lines}\n\n// about f\nfn f(x: Int, y: Int) -> Int\n  requires x > 0 // pos\n  ensures result > 0\n{\n  let z = x * (y + 1) // z\n\n  // tail\n  z + 1\n}\n\nfn g() -> List[Int] = [1, 2, 3]\n";
        assert_eq!(out, want);
        assert_eq!(format(&out).unwrap(), out);
        assert_eq!(fp(src), fp(&out));
    }

    #[test]
    fn precedence_and_breaking() {
        let src = "fn f(a: Int, b: Int) -> Int = (a - (b - 1)) * -(a + b) - (-5).abs()\nfn g(xs: List[Int]) -> Int = xs |> filter(fn(x) => x > 0) |> fold(0, fn(a, b) => a + b)\nfn h() -> List[String] = [\"aaaaaaaaaaaaaaaaaaaa\", \"bbbbbbbbbbbbbbbbbbbbbbbb\", \"cccccccccccccccccccccc\", \"ddddddddddddddddddd\"]\n";
        let out = format(src).unwrap();
        assert!(out.contains("(a - (b - 1)) * -(a + b) - (-5).abs()"), "{out}");
        assert!(out.contains("xs |> filter(fn(x) => x > 0) |> fold(0, fn(a, b) => a + b)"), "{out}");
        assert!(out.contains("[\n  \"aaaaaaaaaaaaaaaaaaaa\",\n"), "{out}");
        assert_eq!(format(&out).unwrap(), out);
        assert_eq!(fp(src), fp(&out));
    }
    #[test]
    fn multi_line_strings_move_with_the_code() {
        let src = "fn f() -> String {\n      g(1, r\"\"\"\n  a\n\n    \\d\n  \"\"\")\n}\n";
        let out = format(src).unwrap();
        assert!(out.contains("g(1, r\"\"\"\n    a\n\n      \\d\n    \"\"\")\n"), "{out}");
        assert_eq!(format(&out).unwrap(), out);
        assert_eq!(fp(src), fp(&out));
    }
    #[test]
    fn comments_stay_in_lists_calls_and_parameters() {
        let want = r#"fn f(
  // first
  a: Int,
  b: (Int, Int), // second
) -> List[Int] {
  let r = a with {
    // new
    x: 1, // one
  }
  g(fn(x) {
    // inside
    x
  })
  let ys = [ // open
    [1, 2], // row
    [
      // deep
      3,
    ],
    // end
  ]
  ys
    |> g(1) // stage
    // next
    |> h(
      // why
      b: 2,
    )
}
"#;
        assert_eq!(format(want).unwrap(), want);
        let src = "fn f(xs: List[Int], // the list\n n: Int) -> Int = g(xs, // why\n n: [ // none\n ])\n";
        let want = "fn f(\n  xs: List[Int], // the list\n  n: Int,\n) -> Int = g(\n  xs, // why\n  n: [ // none\n  ],\n)\n";
        assert_eq!(format(src).unwrap(), want);
        // A lambda that is tried on the line of the call and then moved keeps its comments.
        let long = "a".repeat(60);
        let out = format(&format!("fn f() -> Int = {long}(\"{long}\", holds: fn(s) {{\n  // c\n  s\n}})\n")).unwrap();
        assert_eq!(out.matches("// c").count(), 1, "{out}");
    }

    #[test]
    fn comments_stay_in_chains_and_imports() {
        let want = r#"import std.text.{ // text
  words,
  // for the names
  lines as rows, // rows
}

fn f(xs: List[Int]) -> Int {
  let y = xs // the input
    .map(fn(x) => x + 1) // one more
    // only the big ones
    .filter(fn(x) => x > 2)[0]
    // why
    .abs()
  g(xs.map(f)?.len())
}
"#;
        assert_eq!(format(want).unwrap(), want);
        assert_eq!(fp(want), fp(&format(want).unwrap()));
        let src = "import std.text.{\n words,\n lines }\nfn f() -> Int = xs // a\n .len()\n";
        let want = "import std.text.{words, lines}\n\nfn f() -> Int = xs // a\n  .len()\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn fields_on_one_line_get_no_blank_line() {
        let out = format("fn f() -> Int = 1\n\nrecord P { x: Int, y: Int }\n").unwrap();
        assert!(out.ends_with("record P {\n  x: Int\n  y: Int\n}\n"), "{out}");
    }
    #[test]
    fn or_patterns() {
        let src = "fn f(s: String) -> Int = match s {\n  \"a\"|\"b\" | (\"c\"|\"d\") => 1\n  \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" | \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" | \"ccccccccccccccccccc\" => 2\n  _ => 3\n}\n";
        let out = format(src).unwrap();
        assert!(out.contains("  \"a\" | \"b\" | \"c\" | \"d\" => 1\n"), "{out}");
        assert!(out.contains("aa\"\n    | \"bb"), "{out}");
        assert!(out.contains("\n    | \"ccccccccccccccccccc\" => 2\n"), "{out}");
        assert_eq!(format(&out).unwrap(), out);
        assert_eq!(fp(src), fp(&out));
    }
}
