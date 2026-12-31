//! Compile-time macros (see docs/macros.md).
//!
//! A `macro fn` is ordinary Mizan code whose parameters and result are syntax values from
//! `std.syntax` (src/syntax.mz): `Code` (a list of tokens) and, for items, `Decl`. After a
//! module is parsed, every macro body is type-checked as a pure function (no capabilities can
//! reach it) and run in the reference interpreter; each use is replaced by the parse of the
//! tokens it returns. Uses inside an expansion are expanded too, up to [`RECURSION_LIMIT`]
//! levels. Expansion is deterministic: the interpreter is, and gensym numbers count up per
//! module.
use mizan_eval::interp::{Ctrl, Interp};
use mizan_eval::value::{Rec, Value};
use mizan_syntax::ast::*;
use mizan_syntax::lexer::{self, describe, StrPart, Tok, Token, KEYWORDS};
use mizan_syntax::parser::Parser;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// How deep expansions may nest before expansion stops with M1107.
pub const RECURSION_LIMIT: usize = 128;

/// `std.syntax` and the built-in macros (`assert_eq!`, `assert_ne!`, `@derive`), in Mizan.
pub const SYNTAX_LIB: &str = include_str!("syntax.mz");

/// What a module that derives `Json` imports from `std.json`, under names that leave `Json` to the
/// program.
const JSON_IMPORTS: [(&str, &str); 2] = [("Json", "DeriveJson"), ("JsonData", "DeriveJsonData")];

/// The same for `Binary` and `std.binary`.
const BINARY_IMPORTS: [(&str, &str); 3] = [("BinaryData", "DeriveBinaryData"), ("BinaryWriter", "DeriveBinaryWriter"), ("BinaryReader", "DeriveBinaryReader")];
const BINARY_ERROR: (&str, &str) = ("BinaryError", "DeriveBinaryError");

/// Install the expander into the checker's pipeline (`parse_program`, project loading).
pub fn install() {
    mizan_check::set_expander(expand_module);
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Expr,
    Type,
    Pattern,
    Block,
    Tokens,
    Record,
    Enum,
    Item,
    Items,
}

impl Kind {
    fn from_name(n: &str) -> Option<Kind> {
        Some(match n {
            "Expr" => Kind::Expr,
            "Type" => Kind::Type,
            "Pattern" => Kind::Pattern,
            "Block" => Kind::Block,
            "Tokens" => Kind::Tokens,
            "Record" => Kind::Record,
            "Enum" => Kind::Enum,
            "Item" => Kind::Item,
            "Items" => Kind::Items,
            _ => return None,
        })
    }
    fn is_decl(self) -> bool {
        matches!(self, Kind::Record | Kind::Enum | Kind::Item)
    }
    fn word(self) -> &'static str {
        match self {
            Kind::Expr => "an expression",
            Kind::Type => "a type",
            Kind::Pattern => "a pattern",
            Kind::Block => "a block",
            Kind::Tokens => "tokens",
            Kind::Record => "a record",
            Kind::Enum => "an enum",
            Kind::Item => "an item",
            Kind::Items => "items",
        }
    }
}

const CAPS: &[&str] = &["System", "Out", "In", "Fs", "FsRead", "Args"];

#[derive(Clone)]
struct Sig {
    params: Vec<(String, Kind)>,
    ret: Kind,
    /// The name in the declaration (`None` for built-in macros).
    def: Option<Span>,
}

fn named(t: &TypeExpr) -> Option<&str> {
    match &t.kind {
        TypeKind::Named(n, a) if a.is_empty() => Some(n),
        _ => None,
    }
}

fn mentions_cap(t: &TypeExpr) -> Option<String> {
    match &t.kind {
        TypeKind::Named(n, a) => {
            if CAPS.contains(&n.as_str()) {
                return Some(n.clone());
            }
            a.iter().find_map(mentions_cap)
        }
        TypeKind::Tuple(xs) => xs.iter().find_map(mentions_cap),
        TypeKind::Fn(ps, r) => ps.iter().find_map(mentions_cap).or_else(|| mentions_cap(r)),
        TypeKind::Dyn(tr) => tr.types().find_map(mentions_cap),
        TypeKind::Macro(_) => None,
    }
}

fn impure(span: Span, mac: &str, cap: &str) -> Diagnostic {
    Diagnostic::new("M1103", span, format!("macros are pure: `macro fn {mac}` cannot use the capability `{cap}`"))
        .with_note("a macro runs at compile time; it receives syntax and returns syntax, with no access to the outside world")
}

fn signature(f: &FnDecl, diags: &mut Vec<Diagnostic>) -> Option<Sig> {
    let before = diags.len();
    if !f.generics.is_empty() || !f.requires.is_empty() || !f.ensures.is_empty() || f.decreases.is_some() {
        diags.push(Diagnostic::new("M1102", f.name_span, format!("macro `{}` cannot have type parameters or contracts", f.name)));
    }
    let mut params = Vec::new();
    for p in &f.params {
        let k = p.ty.as_ref().and_then(named).and_then(Kind::from_name);
        match (k, &p.ty) {
            (Some(k), _) if k != Kind::Items && !p.inout => params.push((p.name.clone(), k)),
            (_, Some(t)) if mentions_cap(t).is_some() => diags.push(impure(p.span, &f.name, &mentions_cap(t).unwrap())),
            _ => diags.push(Diagnostic::new(
                "M1102",
                p.span,
                format!("macro parameter `{}` needs a syntax kind: Expr, Type, Pattern, Block, Tokens, Record, Enum or Item", p.name),
            )),
        }
    }
    if params.iter().skip(1).any(|(_, k)| k.is_decl()) {
        diags.push(Diagnostic::new("M1102", f.name_span, "only the first parameter of a macro can be an item (Record, Enum or Item)"));
    }
    let ret = f.ret.as_ref().and_then(named).and_then(Kind::from_name);
    let ret = match ret {
        Some(k @ (Kind::Expr | Kind::Items | Kind::Type | Kind::Pattern)) => k,
        _ => {
            diags.push(Diagnostic::new("M1102", f.name_span, format!("macro `{}` must return Expr, Type, Pattern or Items", f.name)));
            Kind::Expr
        }
    };
    if let Some(b) = &f.body {
        visit(b, &mut |e| match &e.kind {
            ExprKind::Lambda { params: ps, ret, .. } => {
                for t in ps.iter().filter_map(|p| p.ty.as_ref()).chain(ret.iter()) {
                    if let Some(c) = mentions_cap(t) {
                        diags.push(impure(t.span, &f.name, &c));
                    }
                }
            }
            ExprKind::Block(stmts) => {
                for s in stmts {
                    if let StmtKind::Let { ty: Some(t), .. } = &s.kind {
                        if let Some(c) = mentions_cap(t) {
                            diags.push(impure(t.span, &f.name, &c));
                        }
                    }
                }
            }
            ExprKind::Ident(n) if n == "sys" => {
                diags.push(impure(e.span, &f.name, "System").with_note("`sys` is only in scope in `main`"));
            }
            _ => {}
        });
    }
    (diags.len() == before).then_some(Sig { params, ret, def: Some(f.name_span) })
}

// ----- tokens as data -----

const PUNCT: &[Tok] = &[
    Tok::LParen, Tok::RParen, Tok::LBracket, Tok::RBracket, Tok::LBrace, Tok::RBrace, Tok::Comma, Tok::Colon,
    Tok::Dot, Tok::DotDot, Tok::DotDotEq, Tok::DotDotLt, Tok::Arrow, Tok::FatArrow, Tok::Eq, Tok::EqEq,
    Tok::NotEq, Tok::Lt, Tok::Le, Tok::Gt, Tok::Ge, Tok::Plus, Tok::Minus, Tok::Star, Tok::Slash, Tok::Percent,
    Tok::PlusWrap, Tok::MinusWrap, Tok::StarWrap, Tok::PlusSat, Tok::MinusSat, Tok::StarSat, Tok::PlusEq, Tok::MinusEq, Tok::StarEq, Tok::SlashEq, Tok::PercentEq, Tok::Pipe, Tok::Bar,
    Tok::Question, Tok::At, Tok::Bang, Tok::Dollar,
];

fn kind_text(t: &Tok) -> (&'static str, String) {
    match t {
        Tok::Ident(s) => ("ident", s.clone()),
        Tok::Int(n) => ("int", n.to_string()),
        Tok::Float(f) => ("float", f.to_string()),
        Tok::Str(parts) => {
            let mut s = String::new();
            for p in parts {
                match p {
                    StrPart::Lit(l) => s.push_str(l),
                    StrPart::Expr(_) => s.push_str("${...}"),
                }
            }
            ("str", s)
        }
        Tok::Newline => ("nl", String::new()),
        Tok::Eof => ("eof", String::new()),
        t => match KEYWORDS.iter().find(|(_, k)| k == t) {
            Some((k, _)) => ("kw", k.to_string()),
            None => ("punct", describe(t).trim_matches('`').to_string()),
        },
    }
}

fn from_kind_text(kind: &str, text: &str) -> Option<Tok> {
    Some(match kind {
        "ident" | "kw" => match KEYWORDS.iter().find(|(k, _)| *k == text) {
            Some((_, t)) => t.clone(),
            None => {
                let mut cs = text.chars();
                let ok = cs.next().is_some_and(|c| c.is_alphabetic() || c == '_') && cs.all(|c| c.is_alphanumeric() || c == '_');
                if !ok {
                    return None;
                }
                Tok::Ident(text.to_string())
            }
        },
        "int" => Tok::Int(text.parse().ok()?),
        "float" => Tok::Float(text.parse().ok()?),
        "str" => Tok::Str(vec![StrPart::Lit(text.to_string())]),
        "nl" => Tok::Newline,
        "punct" => PUNCT.iter().find(|t| describe(t).trim_matches('`') == text)?.clone(),
        _ => return None,
    })
}

/// A Mizan string literal expression with the value `s`.
fn mz_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out.replace("${", "$\" + \"{")
}

fn render(toks: &[Token]) -> String {
    let mut s = String::new();
    for t in toks {
        let (k, txt) = kind_text(&t.tok);
        match k {
            "nl" => s.push_str("; "),
            "str" => s.push_str(&format!("{txt:?} ")),
            _ => {
                s.push_str(&txt);
                s.push(' ');
            }
        }
    }
    s.trim_end().to_string()
}

/// Tokens as readable text: no space inside brackets or before `,` `.` `:` and after `.`,
/// line breaks kept (for hover).
fn pretty(toks: &[Token]) -> String {
    let mut s = String::new();
    let mut prev: Option<&Tok> = None;
    for t in toks {
        let (k, txt) = kind_text(&t.tok);
        if k == "nl" {
            s.push('\n');
            prev = None;
            continue;
        }
        let glue_before = matches!(t.tok, Tok::Comma | Tok::Dot | Tok::Colon | Tok::RParen | Tok::RBracket | Tok::Question)
            || (matches!(t.tok, Tok::LParen | Tok::LBracket | Tok::Bang) && matches!(prev, Some(Tok::Ident(_) | Tok::RParen | Tok::RBracket | Tok::Bang | Tok::Fn)));
        let glue_after = matches!(prev, Some(Tok::LParen | Tok::LBracket | Tok::Dot | Tok::Bang | Tok::At) | None);
        if !glue_before && !glue_after {
            s.push(' ');
        }
        if k == "str" {
            s.push_str(&format!("{txt:?}"));
        } else {
            s.push_str(&txt);
        }
        prev = Some(&t.tok);
    }
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn vstr<'a>(s: &str) -> Value<'a> {
    Value::Str(s.into())
}
fn vlist<'a>(xs: Vec<Value<'a>>) -> Value<'a> {
    Value::List(Rc::new(xs))
}
fn vrec<'a>(name: &'a str, fields: Vec<(&'a str, Value<'a>)>) -> Value<'a> {
    Value::Record(Rc::new(Rec { name, fields }))
}
fn field<'b, 'a>(v: &'b Value<'a>, n: &str) -> Option<&'b Value<'a>> {
    match v {
        Value::Record(r) => r.fields.iter().find(|(k, _)| &**k == n).map(|(_, x)| x),
        _ => None,
    }
}

fn is_gensym(n: &str) -> bool {
    match n.rfind("__") {
        Some(i) => i > 0 && n.len() > i + 2 && n[i + 2..].chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// Split at top-level commas; a trailing comma is allowed.
fn split_commas(toks: &[Token]) -> Vec<Vec<Token>> {
    let mut out = vec![Vec::new()];
    let mut depth = 0i32;
    for t in toks {
        match t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
            Tok::Comma if depth == 0 => {
                out.push(Vec::new());
                continue;
            }
            _ => {}
        }
        out.last_mut().unwrap().push(t.clone());
    }
    let trim = |v: &mut Vec<Token>| {
        while v.first().is_some_and(|t| t.tok == Tok::Newline) {
            v.remove(0);
        }
        while v.last().is_some_and(|t| t.tok == Tok::Newline) {
            v.pop();
        }
    };
    out.iter_mut().for_each(trim);
    if out.len() > 1 && out.last().is_some_and(|v| v.is_empty()) {
        out.pop();
    }
    if out.len() == 1 && out[0].is_empty() {
        out.clear();
    }
    out
}

// ----- quote desugaring -----

struct Desugar<'s> {
    arena: Vec<Token>,
    next_id: u32,
    srcs: HashMap<u16, &'s str>,
    diags: Vec<Diagnostic>,
    /// For each enclosing repetition: repeated variable -> the local holding its element.
    reps: Vec<HashMap<String, String>>,
    reps_made: u32,
}

impl Desugar<'_> {
    fn fn_body(&mut self, f: &mut FnDecl) {
        if let Some(b) = &mut f.body {
            visit_mut(b, &mut |x| {
                if let ExprKind::Quote(toks) = &x.kind {
                    let toks = toks.clone();
                    let sp = x.span;
                    *x = self.quote(&toks, sp);
                }
            });
        }
    }

    /// `quote { ... }` becomes `__concat([Code(toks: [...]), spliced, ...])`.
    fn quote(&mut self, toks: &[Token], span: Span) -> Expr {
        let parts = self.parts(toks);
        let text = format!("__concat([{}])", parts.join(", "));
        let (ltoks, _) = lexer::lex(span.file, &text);
        let mut p = Parser::new(ltoks, self.next_id);
        let e = p.parse_expr_only();
        self.next_id = p.next_id;
        match e {
            Some(mut e) if p.diags.is_empty() => {
                visit_mut(&mut e, &mut |x| x.span = span);
                e
            }
            _ => {
                let msg = p.diags.first().map(|d| d.message.clone()).unwrap_or_default();
                self.diags.push(Diagnostic::new("M1102", span, format!("this quote does not form a valid splice: {msg}")));
                Expr { id: 0, kind: ExprKind::Unit, span }
            }
        }
    }

    /// The `Code`-valued Mizan expressions (as source text) that a quote's tokens concatenate.
    fn parts(&mut self, toks: &[Token]) -> Vec<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut lit: Vec<String> = Vec::new();
        fn flush(lit: &mut Vec<String>, parts: &mut Vec<String>) {
            if !lit.is_empty() {
                parts.push(format!("Code(toks: [{}])", lit.join(", ")));
                lit.clear();
            }
        }
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            let tk = |k: usize| toks.get(i + k).map(|t| &t.tok);
            if t.tok == Tok::Dollar {
                match tk(1) {
                    Some(Tok::Ident(n)) => {
                        flush(&mut lit, &mut parts);
                        parts.push(self.renamed(n));
                        i += 2;
                        continue;
                    }
                    Some(Tok::LBrace) => {
                        if let Some(j) = closing(toks, i + 1) {
                            let src = self.srcs.get(&t.span.file).copied().unwrap_or("");
                            let (a, b) = (toks[i + 1].span.end as usize, toks[j].span.start as usize);
                            flush(&mut lit, &mut parts);
                            parts.push(format!("({})", self.rename_text(src.get(a..b).unwrap_or(""))));
                            i = j + 1;
                            continue;
                        }
                    }
                    Some(Tok::LParen) => {
                        flush(&mut lit, &mut parts);
                        match self.repetition(toks, i) {
                            Some((code, next)) => {
                                parts.push(code);
                                i = next;
                            }
                            None => i = toks.len(),
                        }
                        continue;
                    }
                    _ => {}
                }
                self.diags.push(Diagnostic::new("M1102", t.span, "`$` in a quote must be followed by a name, `{ expression }` or `( ... )*`"));
                i += 1;
                continue;
            }
            if matches!(&t.tok, Tok::Ident(n) if n == "stringify") && tk(1) == Some(&Tok::LParen) && tk(2) == Some(&Tok::Dollar) && tk(4) == Some(&Tok::RParen) {
                if let Some(Tok::Ident(x)) = tk(3) {
                    flush(&mut lit, &mut parts);
                    parts.push(format!("__strfy({})", self.renamed(x)));
                    i += 5;
                    continue;
                }
            }
            lit.push(self.lit_tok(t));
            i += 1;
        }
        flush(&mut lit, &mut parts);
        parts
    }

    fn lit_tok(&mut self, t: &Token) -> String {
        let id = self.arena.len();
        self.arena.push(t.clone());
        let (k, txt) = kind_text(&t.tok);
        format!("__t(\"{k}\", text: {}, id: {id})", mz_str(&txt))
    }

    /// The local that holds the current element of a variable inside a repetition.
    fn renamed(&self, n: &str) -> String {
        self.reps.iter().rev().find_map(|m| m.get(n).cloned()).unwrap_or_else(|| n.to_string())
    }

    /// `${expr}` inside a repetition sees the current elements of the repeated variables.
    fn rename_text(&self, text: &str) -> String {
        if self.reps.is_empty() {
            return text.to_string();
        }
        let (toks, _) = lexer::lex(0, text);
        let mut out = String::new();
        let mut last = 0usize;
        for (k, t) in toks.iter().enumerate() {
            if k > 0 && toks[k - 1].tok == Tok::Dot {
                continue;
            }
            if let Tok::Ident(n) = &t.tok {
                let r = self.renamed(n);
                if r != *n {
                    out.push_str(&text[last..t.span.start as usize]);
                    out.push_str(&r);
                    last = t.span.end as usize;
                }
            }
        }
        out.push_str(&text[last..]);
        out
    }

    /// `$( body ) sep? op` at `toks[at]` (the `$`): the Mizan expression that builds the
    /// repetition and the index after it. Every `$name` in the body is a repetition variable:
    /// a `List` is walked element by element (all lists in lockstep), any other `Code` is
    /// repeated as it is.
    fn repetition(&mut self, toks: &[Token], at: usize) -> Option<(String, usize)> {
        let dollar = toks[at].span;
        let Some(close) = closing(toks, at + 1) else {
            self.diags.push(Diagnostic::new("M1102", dollar, "`$(` in a quote is not closed"));
            return None;
        };
        let op_at = |k: usize| matches!(toks.get(k).map(|t| &t.tok), Some(Tok::Star | Tok::Plus));
        // `$( ... ),*` has a separator; in `$( ... )++` the first `+` is the separator.
        let (sep, op, next) = if op_at(close + 2) && !matches!(toks[close + 1].tok, Tok::LParen | Tok::RParen | Tok::LBracket | Tok::RBracket | Tok::LBrace | Tok::RBrace | Tok::Dollar) {
            (Some(toks[close + 1].clone()), close + 2, close + 3)
        } else if op_at(close + 1) {
            (None, close + 1, close + 2)
        } else {
            self.diags.push(Diagnostic::new(
                "M1102",
                dollar,
                "`$( ... )` in a quote must be followed by `*` or `+`, with an optional separator token before it: `$( ... )*`, `$( ... ),*`, `$( ... )+`",
            ));
            return None;
        };
        let body = &toks[at + 2..close];
        let mut vars: Vec<String> = Vec::new();
        for w in body.windows(2) {
            if let (Tok::Dollar, Tok::Ident(n)) = (&w[0].tok, &w[1].tok) {
                if !vars.contains(n) {
                    vars.push(n.clone());
                }
            }
        }
        if vars.is_empty() {
            self.diags.push(Diagnostic::new("M1102", dollar, "a repetition `$( ... )*` must splice at least one variable with `$name`; it repeats once per element of the lists it splices"));
            return None;
        }
        self.reps_made += 1;
        let r = format!("__rep{}", self.reps_made);
        let outer: Vec<String> = vars.iter().map(|v| self.renamed(v)).collect();
        let lens = outer.iter().map(|v| format!("{v}.splice_len()")).collect::<Vec<_>>().join(", ");
        let names = vars.iter().map(|v| mz_str(v)).collect::<Vec<_>>().join(", ");
        let plus = toks[op].tok == Tok::Plus;
        let mut text = format!(
            "{{\n  let {r} = __rep_plan([{lens}], names: [{names}], plus: {plus}, line: {})\n  var {r}_parts: List[Code] = [{r}.err]\n  var {r}_i = 0\n  while {r}_i < {r}.count {{\n",
            dollar.line
        );
        let mut map = HashMap::new();
        for (k, (v, o)) in vars.iter().zip(&outer).enumerate() {
            let local = format!("{r}_v{k}");
            text.push_str(&format!("    let {local} = {o}.splice_at({r}_i)\n"));
            map.insert(v.clone(), local);
        }
        if let Some(sep) = &sep {
            let st = self.lit_tok(sep);
            text.push_str(&format!("    if {r}_i > 0 {{\n      {r}_parts.push(Code(toks: [{st}]))\n    }}\n"));
        }
        self.reps.push(map);
        let inner = self.parts(body);
        self.reps.pop();
        text.push_str(&format!("    {r}_parts.push(__concat([{}]))\n    {r}_i += 1\n  }}\n", inner.join(", ")));
        // The lexer drops a line break after `*` or `+` (they continue a line); a repetition
        // that ends its line keeps it.
        let opt = &toks[op];
        if toks.get(next).is_some_and(|t| t.tok != Tok::Newline && t.span.line > opt.span.line) {
            let nl = self.lit_tok(&Token { tok: Tok::Newline, span: opt.span });
            text.push_str(&format!("  {r}_parts.push(Code(toks: [{nl}]))\n"));
        }
        text.push_str(&format!("  __concat({r}_parts)\n}}"));
        Some((text, next))
    }
}

/// The index of the bracket that closes the one at `toks[open]`.
fn closing(toks: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (j, t) in toks.iter().enumerate().skip(open) {
        match t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
    }
    None
}

// ----- expansion -----

struct Ex<'a> {
    it: Interp<'a>,
    sigs: HashMap<String, Sig>,
    arena: Vec<Token>,
    all_toks: Vec<Token>,
    src: String,
    file: u16,
    next_id: u32,
    gensym: u32,
    diags: Vec<Diagnostic>,
    runtimes: Vec<(String, Span)>,
    /// The package's directory, where `embed_text!` and `embed_bytes!` find their files.
    root: Option<std::path::PathBuf>,
}

impl<'a> Ex<'a> {
    fn err(&mut self, code: &'static str, span: Span, what: &str, msg: impl Into<String>) {
        self.diags.push(Diagnostic::new(code, span, msg).with_note(format!("in expansion of `{what}`")));
    }

    fn code_value(&mut self, toks: &[Token]) -> Value<'a> {
        let mut vs = Vec::new();
        for t in toks {
            let id = self.arena.len();
            self.arena.push(t.clone());
            let (k, txt) = kind_text(&t.tok);
            vs.push(vrec("Tok", vec![("kind", vstr(k)), ("text", vstr(&txt)), ("id", Value::Int(id as i64)), ("quoted", Value::Bool(false))]));
        }
        vrec("Code", vec![("toks", vlist(vs))])
    }

    fn span_toks(&self, sp: Span) -> Vec<Token> {
        self.all_toks.iter().filter(|t| t.span.file == sp.file && t.span.start >= sp.start && t.span.end <= sp.end && t.tok != Tok::Eof).cloned().collect()
    }

    fn tref(t: &TypeExpr) -> Value<'a> {
        let (name, args): (String, Vec<&TypeExpr>) = match &t.kind {
            TypeKind::Named(n, a) => (n.clone(), a.iter().collect()),
            TypeKind::Tuple(xs) => ("Tuple".into(), xs.iter().collect()),
            TypeKind::Fn(ps, r) => ("Fn".into(), ps.iter().chain(std::iter::once(&**r)).collect()),
            TypeKind::Dyn(tr) => (format!("dyn {}", tr.name), tr.types().collect()),
            TypeKind::Macro(u) => (format!("{}!", u.name), Vec::new()),
        };
        vrec("TypeRef", vec![("name", vstr(&name)), ("args", vlist(args.into_iter().map(Self::tref).collect()))])
    }

    fn fields_value(&mut self, fs: &[Field]) -> Value<'a> {
        let mut out = Vec::new();
        for f in fs {
            let mut ty = self.span_toks(f.ty.span);
            while ty.last().is_some_and(|t| t.tok == Tok::Newline) {
                ty.pop();
            }
            let code = self.code_value(&ty);
            let default = f.default.as_ref().map(|e| self.span_toks(e.span)).unwrap_or_default();
            let default = self.code_value(&default);
            out.push(vrec("FieldInfo", vec![("name", vstr(&f.name)), ("ty", code), ("tref", Self::tref(&f.ty)), ("default", default)]));
        }
        vlist(out)
    }

    fn generics_value(gs: &[Generic]) -> Value<'a> {
        let bounds = |g: &Generic| vlist(g.bounds.iter().map(|b| vstr(&mizan_check::trait_ref_text(b))).collect());
        vlist(gs.iter().map(|g| vrec("GenericInfo", vec![("name", vstr(&g.name)), ("bounds", bounds(g))])).collect())
    }

    fn decl_value(&mut self, it: &Item) -> Value<'a> {
        let (kind, name, generics, fields, variants) = match &it.kind {
            ItemKind::Record(r) => ("record", r.name.clone(), &r.generics[..], self.fields_value(&r.fields), vlist(vec![])),
            ItemKind::Enum(e) => {
                let mut vs = Vec::new();
                for v in &e.variants {
                    let fs = self.fields_value(&v.fields);
                    vs.push(vrec("VariantInfo", vec![("name", vstr(&v.name)), ("fields", fs)]));
                }
                ("enum", e.name.clone(), &e.generics[..], vlist(vec![]), vlist(vs))
            }
            ItemKind::Fn(f) => ("fn", f.name.clone(), &f.generics[..], vlist(vec![]), vlist(vec![])),
            ItemKind::Alias(a) if !matches!(a.kind, AliasKind::Plain(_)) => {
                // The type it is made of, as its one field.
                let (kind, base) = match &a.kind {
                    AliasKind::Refined { base, .. } => ("alias", base),
                    AliasKind::Plain(t) | AliasKind::Distinct(t) => ("distinct", t),
                };
                let f = Field { name: "value".into(), is_pub: true, ty: base.clone(), default: None, span: base.span };
                (kind, a.name.clone(), &a.generics[..], self.fields_value(&[f]), vlist(vec![]))
            }
            _ => ("other", String::new(), &[][..], vlist(vec![]), vlist(vec![])),
        };
        let toks = self.span_toks(it.span);
        let code = self.code_value(&toks);
        vrec(
            "Decl",
            vec![("kind", vstr(kind)), ("name", vstr(&name)), ("generics", Self::generics_value(generics)), ("fields", fields), ("variants", variants), ("code", code)],
        )
    }

    /// Argument values for a use; `item` is the item under an attribute use.
    fn args(&mut self, u: &MacroUse, what: &str, sig: &Sig, item: Option<&Item>) -> Option<Vec<Value<'a>>> {
        let mut params: &[(String, Kind)] = &sig.params;
        let mut vals = Vec::new();
        match (item, params.first()) {
            (Some(it), Some((_, k))) if k.is_decl() => {
                let ok = match k {
                    Kind::Record => matches!(it.kind, ItemKind::Record(_)),
                    Kind::Enum => matches!(it.kind, ItemKind::Enum(_)),
                    _ => true,
                };
                if !ok {
                    self.err("M1104", u.span, what, format!("`{what}` applies to {}", k.word()));
                    return None;
                }
                vals.push(self.decl_value(it));
                params = &params[1..];
            }
            (Some(_), _) => {
                self.err("M1104", u.span, what, format!("`{what}` is not an attribute macro: its first parameter is not Record, Enum or Item"));
                return None;
            }
            (None, Some((_, k))) if k.is_decl() => {
                self.err("M1104", u.span, what, format!("`{what}` takes an item; write it as `@{}` before a record, enum or function", u.name));
                return None;
            }
            _ => {}
        }
        let mut pieces = split_commas(&u.args);
        if let Some((_, Kind::Tokens)) = params.last() {
            let n = params.len() - 1;
            // Everything after the first n top-level commas is the token list.
            let mut depth = 0i32;
            let mut commas = 0;
            let mut rest_at = u.args.len();
            if n == 0 {
                rest_at = 0;
            } else {
                for (i, t) in u.args.iter().enumerate() {
                    match t.tok {
                        Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                        Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
                        Tok::Comma if depth == 0 => {
                            commas += 1;
                            if commas == n {
                                rest_at = i + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            pieces = split_commas(&u.args[..rest_at.min(u.args.len())]);
            pieces.truncate(n);
            let mut rest: Vec<Token> = u.args[rest_at.min(u.args.len())..].to_vec();
            while rest.first().is_some_and(|t| t.tok == Tok::Newline) {
                rest.remove(0);
            }
            while rest.last().is_some_and(|t| t.tok == Tok::Newline) {
                rest.pop();
            }
            if pieces.len() == n {
                pieces.push(rest);
            }
        }
        if pieces.len() != params.len() {
            self.err("M1104", u.span, what, format!("`{what}` takes {} argument(s), found {}", params.len(), pieces.len()));
            return None;
        }
        for (piece, (pname, kind)) in pieces.iter().zip(params) {
            if let Some(t) = piece.iter().find(|t| matches!(&t.tok, Tok::Ident(n) if is_gensym(n))) {
                self.err("M1104", t.span, what, "names ending in `__` and digits are reserved for macro hygiene");
                return None;
            }
            let mut p = Parser::new(piece.clone(), 0);
            let ok = match kind {
                Kind::Expr => p.parse_expr_only().is_some(),
                Kind::Block => matches!(p.parse_expr_only(), Some(Expr { kind: ExprKind::Block(_), .. })),
                Kind::Type => p.parse_type_only().is_some(),
                Kind::Pattern => p.parse_pattern_only().is_some(),
                _ => true,
            };
            if !ok || !p.diags.is_empty() {
                let sp = piece.first().map(|t| t.span).unwrap_or(u.span);
                self.err("M1104", sp, what, format!("argument `{pname}` of `{what}` must be {}", kind.word()));
                return None;
            }
            vals.push(self.code_value(piece));
        }
        Some(vals)
    }

    /// Run the macro of a use and return the tokens of its expansion.
    fn run(&mut self, u: &MacroUse, what: &str, depth: usize, want: Kind, item: Option<&Item>) -> Option<Vec<Token>> {
        if depth >= RECURSION_LIMIT {
            self.err("M1107", u.span, what, format!("macro expansion nested more than {RECURSION_LIMIT} levels deep; `{what}` probably expands to itself"));
            return None;
        }
        let Some(sig) = self.sigs.get(&u.name).cloned() else {
            self.diags.push(Diagnostic::new("M1101", u.name_span, format!("unknown macro `{what}`")));
            return None;
        };
        if sig.ret != want {
            self.err("M1104", u.span, what, format!("`{what}` expands to {}, but {} is expected here", sig.ret.word(), want.word()));
            return None;
        }
        let vals = self.args(u, what, &sig, item)?;
        let v = match self.it.call_named(&format!("__macro_{}", u.name), vals, u.span) {
            Ok(v) => v,
            Err(Ctrl::Panic(p)) => {
                self.err("M1105", u.span, what, format!("macro `{what}` panicked: {}", p.message));
                return None;
            }
            Err(_) => {
                self.err("M1105", u.span, what, format!("macro `{what}` did not return a value"));
                return None;
            }
        };
        match self.tokens_of(&v, u.span, want) {
            Ok(t) => Some(t),
            Err(m) => {
                let (code, m) = match m.split_once('|') {
                    Some(("M1110", r)) => ("M1110", r.to_string()),
                    Some(("M1111", r)) => ("M1111", r.to_string()),
                    Some(("M1112", r)) => ("M1112", r.to_string()),
                    _ => ("M1105", m),
                };
                self.err(code, u.span, what, m);
                None
            }
        }
    }

    /// Remember a successful expansion for tools.
    fn note(&self, u: &MacroUse, what: &str, toks: &[Token]) {
        mizan_check::record_expanded(mizan_check::Expansion {
            span: u.span,
            name_span: u.name_span,
            what: what.to_string(),
            def: self.sigs.get(&u.name).and_then(|s| s.def),
            text: pretty(toks),
        });
    }

    fn text_of(&self, inner: &[(Token, bool)]) -> String {
        let real = !inner.is_empty() && inner.iter().all(|(t, q)| !q && t.span.file == self.file);
        if real {
            let a = inner.iter().map(|(t, _)| t.span.start).min().unwrap() as usize;
            let b = inner.iter().map(|(t, _)| t.span.end).max().unwrap() as usize;
            if let Some(s) = self.src.get(a..b) {
                return s.to_string();
            }
        }
        let toks: Vec<Token> = inner.iter().map(|(t, _)| t.clone()).collect();
        render(&toks)
    }

    fn tokens_of(&mut self, v: &Value<'a>, use_span: Span, want: Kind) -> Result<Vec<Token>, String> {
        let Some(Value::List(list)) = field(v, "toks") else { return Err("a macro must return a `Code` value".into()) };
        let mut out: Vec<(Token, bool)> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        for e in list.iter() {
            let s = |n: &str| match field(e, n) {
                Some(Value::Str(s)) => s.to_string(),
                _ => String::new(),
            };
            let (kind, text) = (s("kind"), s("text"));
            let id = match field(e, "id") {
                Some(Value::Int(n)) => *n,
                _ => -1,
            };
            let quoted = matches!(field(e, "quoted"), Some(Value::Bool(true)));
            match kind.as_str() {
                "error" => return Err(text),
                k if k.starts_with("error-") => return Err(format!("{}|{text}", &k[6..])),
                "runtime" => {
                    self.runtimes.push((text, use_span));
                    continue;
                }
                "strfy<" => {
                    open.push(out.len());
                    continue;
                }
                "strfy>" => {
                    let at = open.pop().unwrap_or(out.len());
                    let inner: Vec<(Token, bool)> = out.drain(at..).collect();
                    let text = self.text_of(&inner);
                    out.push((Token { tok: Tok::Str(vec![StrPart::Lit(text)]), span: use_span }, true));
                    continue;
                }
                _ => {}
            }
            let tok = if id >= 0 && (id as usize) < self.arena.len() {
                let mut t = self.arena[id as usize].clone();
                if quoted {
                    t.span = use_span;
                }
                t
            } else {
                match from_kind_text(&kind, &text) {
                    Some(tok) => Token { tok, span: use_span },
                    None => return Err(format!("the expansion contains an invalid token ({kind} `{text}`)")),
                }
            };
            out.push((tok, quoted));
        }
        let mut toks = normalize(out);
        self.gensym += 1;
        hygiene(&mut toks, self.gensym, want == Kind::Pattern);
        Ok(toks.into_iter().map(|(t, _)| t).collect())
    }

    fn expand_items(&mut self, items: Vec<Item>, depth: usize, out: &mut Vec<Item>) {
        for it in items {
            self.expand_item(it, depth, out);
        }
    }

    fn parse_items(&mut self, toks: Vec<Token>, u: &MacroUse, what: &str) -> Option<Vec<Item>> {
        let text = render(&toks);
        self.note(u, what, &toks);
        let mut p = Parser::new(toks, self.next_id);
        let m = p.parse_module();
        self.next_id = p.next_id;
        if let Some(d) = p.diags.first() {
            let msg = format!("the expansion of `{what}` does not parse: {}", d.message);
            self.diags.push(Diagnostic::new("M1106", u.span, msg).with_note(format!("in expansion of `{what}`")).with_note(format!("expanded to: {text}")));
            return None;
        }
        if m.name.is_some() || !m.imports.is_empty() {
            self.err("M1106", u.span, what, "an expansion cannot contain `module` or `import` lines");
            return None;
        }
        mizan_check::record_expansion(u.span, what);
        Some(m.items)
    }

    fn expand_item(&mut self, mut it: Item, depth: usize, out: &mut Vec<Item>) {
        match it.kind {
            ItemKind::Attr { attr, item } => {
                let what = format!("@{}", attr.name);
                let gen = self.run(&attr, &what, depth, Kind::Items, Some(&item)).and_then(|t| self.parse_items(t, &attr, &what));
                self.expand_item(*item, depth, out);
                if let Some(items) = gen {
                    self.expand_items(items, depth + 1, out);
                }
            }
            ItemKind::MacroItems(u) => {
                let what = format!("{}!", u.name);
                if let Some(items) = self.run(&u, &what, depth, Kind::Items, None).and_then(|t| self.parse_items(t, &u, &what)) {
                    self.expand_items(items, depth + 1, out);
                }
            }
            ItemKind::Macro(_) => {}
            _ => {
                item_types_mut(&mut it, &mut |t| self.expand_type(t, depth));
                item_exprs_mut(&mut it, &mut |e| self.expand_expr(e, depth));
                out.push(it);
            }
        }
    }

    fn expand_expr(&mut self, e: &mut Expr, depth: usize) {
        visit_mut(e, &mut |x| {
            if let ExprKind::MacroCall(u) = &x.kind {
                let u = u.clone();
                let sp = x.span;
                let embed = mizan_check::embed::MACROS.iter().find(|(name, _)| *name == u.name && !self.sigs.contains_key(&u.name));
                *x = match embed {
                    Some(&(_, text)) => self.embed(&u, text),
                    None => self.expand_call(&u, depth).unwrap_or(Expr { id: 0, kind: ExprKind::Unit, span: sp }),
                };
                return;
            }
            self.expand_node(x, depth);
        });
    }

    /// `embed_text!("path")` as the literal of the file's text, `embed_bytes!("path")` as the
    /// expression that makes its bytes. An error leaves an empty value of the same type.
    fn embed(&mut self, u: &MacroUse, text: bool) -> Expr {
        let what = format!("{}!", u.name);
        let mut args: Vec<&Tok> = u.args.iter().map(|t| &t.tok).filter(|t| !matches!(t, Tok::Newline | Tok::Eof)).collect();
        if args.len() == 2 && *args[1] == Tok::Comma {
            args.pop();
        }
        let path = match args.as_slice() {
            [Tok::Str(parts)] => match parts.as_slice() {
                [StrPart::Lit(path)] => Some(path.clone()),
                [] => Some(String::new()),
                _ => None,
            },
            _ => None,
        };
        let mut utf8 = true;
        let data = match path {
            None => Err(format!("`{what}` takes one string literal, the path of a file")),
            // What a package names in its sources is what is published with it, and a macro of
            // another package must not pick files of this one.
            Some(path) if !mizan_check::embed::named(&self.src).contains(&path) => Err(format!("`{what}(\"{path}\")` must be written in the file that uses it, not made by a macro")),
            Some(path) => match &self.root {
                None => Err(format!("`{what}` needs a source file on disk to find `{path}` from")),
                Some(root) => mizan_check::embed::read(root, &path).and_then(|data| {
                    match String::from_utf8(data) {
                        Ok(s) if text => Ok(s.replace("\r\n", "\n")),
                        Ok(s) => Ok(s),
                        Err(_) if text => Err(format!("`{path}` is not UTF-8 text; `embed_bytes!` takes any file")),
                        Err(e) => {
                            // Each byte as the character of the same number.
                            utf8 = false;
                            Ok(e.as_bytes().iter().map(|&b| char::from(b)).collect())
                        }
                    }
                }),
            },
        };
        let data = data.unwrap_or_else(|message| {
            self.err("M1113", u.span, &what, message);
            String::new()
        });
        let span = u.span;
        let literal = self.node(ExprKind::Str(vec![StrSeg::Lit(data)]), span);
        if text {
            return literal;
        }
        let bytes = self.node(ExprKind::Ident("Bytes".into()), span);
        if utf8 {
            return self.method(bytes, "from_text", vec![literal], span);
        }
        // Bytes.from_list(literal.codes()).or(Bytes.empty())
        let codes = self.method(literal, "codes", vec![], span);
        let made = self.method(bytes, "from_list", vec![codes], span);
        let bytes = self.node(ExprKind::Ident("Bytes".into()), span);
        let empty = self.method(bytes, "empty", vec![], span);
        self.method(made, "or", vec![empty], span)
    }

    fn node(&mut self, kind: ExprKind, span: Span) -> Expr {
        let id = self.next_id;
        self.next_id += 1;
        Expr { id, kind, span }
    }

    fn method(&mut self, recv: Expr, name: &str, args: Vec<Expr>, span: Span) -> Expr {
        let args = args.into_iter().map(|value| Arg { name: None, inout: false, value }).collect();
        self.node(ExprKind::MethodCall { recv: Box::new(recv), name: name.into(), name_span: span, args }, span)
    }

    /// Expand the macro uses in the types and patterns written directly in one expression node.
    fn expand_node(&mut self, x: &mut Expr, depth: usize) {
        match &mut x.kind {
            ExprKind::TypeArgs { targs, .. } => targs.iter_mut().for_each(|t| self.expand_type(t, depth)),
            ExprKind::Lambda { params, ret, .. } => {
                for t in params.iter_mut().filter_map(|p| p.ty.as_mut()).chain(ret.iter_mut()) {
                    self.expand_type(t, depth);
                }
            }
            ExprKind::Channel { elem, .. } => self.expand_type(elem, depth),
            ExprKind::Match { arms, .. } => arms.iter_mut().for_each(|a| self.expand_pat(&mut a.pat, depth)),
            ExprKind::For { pat, .. } => self.expand_pat(pat, depth),
            ExprKind::Block(stmts) => {
                for st in stmts {
                    if let StmtKind::Let { pat, ty, .. } = &mut st.kind {
                        self.expand_pat(pat, depth);
                        if let Some(t) = ty {
                            self.expand_type(t, depth);
                        }
                    }
                }
            }
            ExprKind::Select { arms } => {
                for a in arms {
                    if let SelectKind::Recv { pat, .. } = &mut a.kind {
                        self.expand_pat(pat, depth);
                    }
                }
            }
            _ => {}
        }
    }

    fn expand_type(&mut self, t: &mut TypeExpr, depth: usize) {
        match &mut t.kind {
            TypeKind::Macro(u) => {
                let u = u.clone();
                let what = format!("{}!", u.name);
                let toks = self.run(&u, &what, depth, Kind::Type, None);
                match toks.and_then(|toks| self.parse_as(toks, &u, &what, Kind::Type)) {
                    Some(Parsed::Type(mut nt)) => {
                        self.expand_type(&mut nt, depth + 1);
                        *t = nt;
                    }
                    _ => t.kind = TypeKind::Tuple(Vec::new()),
                }
            }
            TypeKind::Named(_, args) | TypeKind::Tuple(args) => args.iter_mut().for_each(|a| self.expand_type(a, depth)),
            TypeKind::Fn(ps, r) => {
                ps.iter_mut().for_each(|a| self.expand_type(a, depth));
                self.expand_type(r, depth);
            }
            TypeKind::Dyn(tr) => tr.types_mut().for_each(|a| self.expand_type(a, depth)),
        }
    }

    fn expand_pat(&mut self, p: &mut Pattern, depth: usize) {
        match &mut p.kind {
            PatKind::Macro(u) => {
                let u = u.clone();
                let what = format!("{}!", u.name);
                let toks = self.run(&u, &what, depth, Kind::Pattern, None);
                match toks.and_then(|toks| self.parse_as(toks, &u, &what, Kind::Pattern)) {
                    Some(Parsed::Pattern(mut np)) => {
                        self.expand_pat(&mut np, depth + 1);
                        *p = np;
                    }
                    _ => p.kind = PatKind::Wild,
                }
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter_mut().for_each(|q| self.expand_pat(q, depth)),
            PatKind::Variant { fields, positional, .. } => {
                fields.iter_mut().for_each(|f| self.expand_pat(&mut f.pat, depth));
                positional.iter_mut().for_each(|q| self.expand_pat(q, depth));
            }
            _ => {}
        }
    }

    /// Parse an expansion as the type or pattern its use needs (M1106 otherwise).
    fn parse_as(&mut self, toks: Vec<Token>, u: &MacroUse, what: &str, want: Kind) -> Option<Parsed> {
        let text = render(&toks);
        self.note(u, what, &toks);
        let mut p = Parser::new(toks, self.next_id);
        let r = match want {
            Kind::Type => p.parse_type_only().map(Parsed::Type),
            _ => p.parse_pattern_only().map(Parsed::Pattern),
        };
        self.next_id = p.next_id;
        match r {
            Some(r) if p.diags.is_empty() => {
                mizan_check::record_expansion(u.span, what);
                Some(r)
            }
            _ => {
                let msg = p.diags.first().map(|d| d.message.clone()).unwrap_or_default();
                self.diags.push(
                    Diagnostic::new("M1106", u.span, format!("the expansion of `{what}` is not {}: {msg}", want.word()))
                        .with_note(format!("in expansion of `{what}`"))
                        .with_note(format!("expanded to: {text}")),
                );
                None
            }
        }
    }

    fn expand_call(&mut self, u: &MacroUse, depth: usize) -> Option<Expr> {
        let what = format!("{}!", u.name);
        let toks = self.run(u, &what, depth, Kind::Expr, None)?;
        let text = render(&toks);
        self.note(u, &what, &toks);
        let mut p = Parser::new(toks, self.next_id);
        let r = p.parse_expr_only();
        self.next_id = p.next_id;
        match r {
            Some(mut e) if p.diags.is_empty() => {
                mizan_check::record_expansion(u.span, &what);
                self.expand_expr(&mut e, depth + 1);
                Some(e)
            }
            _ => {
                let msg = p.diags.first().map(|d| d.message.clone()).unwrap_or_default();
                self.diags.push(
                    Diagnostic::new("M1106", u.span, format!("the expansion of `{what}` is not an expression: {msg}"))
                        .with_note(format!("in expansion of `{what}`"))
                        .with_note(format!("expanded to: {text}")),
                );
                None
            }
        }
    }
}

enum Parsed {
    Type(TypeExpr),
    Pattern(Pattern),
}

/// Drop newlines the lexer would not have produced: inside `(`/`[`, after a token that
/// continues the line, before `.`/`|>`, and at the ends.
fn normalize(toks: Vec<(Token, bool)>) -> Vec<(Token, bool)> {
    let mut out: Vec<(Token, bool)> = Vec::new();
    let mut stack: Vec<Tok> = Vec::new();
    for (t, q) in toks {
        match t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => stack.push(t.tok.clone()),
            Tok::RParen | Tok::RBracket | Tok::RBrace => {
                stack.pop();
            }
            _ => {}
        }
        if t.tok == Tok::Newline {
            if matches!(stack.last(), Some(Tok::LParen | Tok::LBracket)) {
                continue;
            }
            match out.last() {
                None => continue,
                Some((p, _)) if lexer::continues_line(&p.tok) => continue,
                _ => {}
            }
        }
        if matches!(t.tok, Tok::Dot | Tok::Pipe | Tok::Bar) {
            while out.last().is_some_and(|(p, _)| p.tok == Tok::Newline) {
                out.pop();
            }
        }
        out.push((t, q));
    }
    while out.last().is_some_and(|(p, _)| p.tok == Tok::Newline) {
        out.pop();
    }
    out
}

/// Rename the binders a quote introduced (let/var/for patterns, function and lambda
/// parameters, match-arm patterns) and their quoted uses to `name__N`, so they can neither
/// capture nor shadow names written by the macro's user.
fn hygiene(toks: &mut [(Token, bool)], g: u32, pattern: bool) {
    let n = toks.len();
    let mut binders: HashSet<String> = HashSet::new();
    let mut at = vec![false; n];
    let tok = |toks: &[(Token, bool)], j: usize| toks.get(j).map(|(t, _)| t.tok.clone()).unwrap_or(Tok::Eof);
    let mark = |toks: &[(Token, bool)], j: usize, colon_ok: bool, binders: &mut HashSet<String>, at: &mut Vec<bool>| {
        let (t, q) = &toks[j];
        if let Tok::Ident(name) = &t.tok {
            let next = toks.get(j + 1).map(|(t, _)| t.tok.clone()).unwrap_or(Tok::Eof);
            let lower = name.chars().next().is_some_and(|c| c.is_lowercase() || c == '_');
            if *q && lower && name != "self" && name != "_" && !matches!(next, Tok::LParen | Tok::Dot | Tok::Bang) && (colon_ok || next != Tok::Colon) {
                binders.insert(name.clone());
                at[j] = true;
            }
        }
    };
    if pattern {
        // A pattern macro's result is one pattern: every name it binds is a binder.
        for j in 0..n {
            mark(toks, j, false, &mut binders, &mut at);
        }
    }
    for i in 0..n {
        match tok(toks, i) {
            Tok::Let | Tok::Var | Tok::For => {
                let mut depth = 0i32;
                let mut j = i + 1;
                while j < n {
                    match tok(toks, j) {
                        Tok::LParen | Tok::LBracket => depth += 1,
                        Tok::RParen | Tok::RBracket => depth -= 1,
                        Tok::Eq | Tok::In | Tok::Newline | Tok::LBrace if depth <= 0 => break,
                        Tok::Colon if depth == 0 => {
                            break;
                        }
                        Tok::Ident(_) => mark(toks, j, depth == 0, &mut binders, &mut at),
                        _ => {}
                    }
                    j += 1;
                }
                if depth == 0 && j < n && tok(toks, j) == Tok::Colon && j > i + 1 {
                    mark(toks, j - 1, true, &mut binders, &mut at);
                }
            }
            Tok::Fn => {
                let mut j = i + 1;
                if matches!(tok(toks, j), Tok::Ident(_)) {
                    j += 1;
                }
                if tok(toks, j) == Tok::LBracket {
                    while j < n && tok(toks, j) != Tok::RBracket {
                        j += 1;
                    }
                    j += 1;
                }
                if tok(toks, j) != Tok::LParen {
                    continue;
                }
                let mut depth = 0i32;
                let mut expect = true;
                while j < n {
                    match tok(toks, j) {
                        Tok::LParen | Tok::LBracket => depth += 1,
                        Tok::RParen | Tok::RBracket => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        Tok::Comma if depth == 1 => expect = true,
                        Tok::Colon if depth == 1 => expect = false,
                        Tok::Ident(_) if depth == 1 && expect => {
                            mark(toks, j, true, &mut binders, &mut at);
                            expect = false;
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
            Tok::Match => {
                let mut j = i + 1;
                let mut d = 0i32;
                while j < n {
                    match tok(toks, j) {
                        Tok::LParen | Tok::LBracket => d += 1,
                        Tok::RParen | Tok::RBracket => d -= 1,
                        Tok::LBrace if d == 0 => break,
                        _ => {}
                    }
                    j += 1;
                }
                let mut k = j + 1;
                let mut lvl = 0i32;
                let mut in_pat = true;
                while k < n {
                    match tok(toks, k) {
                        Tok::LParen | Tok::LBracket | Tok::LBrace => lvl += 1,
                        Tok::RParen | Tok::RBracket => lvl -= 1,
                        Tok::RBrace => {
                            if lvl == 0 {
                                break;
                            }
                            lvl -= 1;
                        }
                        Tok::FatArrow | Tok::If if lvl == 0 => in_pat = false,
                        Tok::Newline | Tok::Comma if lvl == 0 => in_pat = true,
                        Tok::Ident(_) if in_pat => mark(toks, k, false, &mut binders, &mut at),
                        _ => {}
                    }
                    k += 1;
                }
            }
            _ => {}
        }
    }
    for j in 0..n {
        let prev_dot = j > 0 && toks[j - 1].0.tok == Tok::Dot;
        let next_colon = toks.get(j + 1).is_some_and(|(t, _)| t.tok == Tok::Colon);
        let (t, q) = &mut toks[j];
        if let Tok::Ident(name) = &t.tok {
            if *q && binders.contains(name) && !prev_dot && (at[j] || !next_colon) {
                t.tok = Tok::Ident(format!("{name}__{g}"));
            }
        }
    }
}

fn take_macros(items: &mut Vec<Item>) -> Vec<FnDecl> {
    let mut out = Vec::new();
    items.retain(|it| match &it.kind {
        ItemKind::Macro(f) => {
            out.push(f.clone());
            false
        }
        _ => true,
    });
    out
}

/// The [`mizan_check::Expander`]: expand every macro use in `m`.
pub fn expand_module(file: u16, src: &str, m: &mut Module, next_id: &mut u32, imported: &[mizan_check::MacroDef], root: Option<&std::path::Path>) -> Vec<Diagnostic> {
    let lib_file = imported.iter().map(|d| d.file).max().unwrap_or(0).max(file) + 1;
    let mut diags = Vec::new();
    let mut user = take_macros(&mut m.items);
    let mut srcs: HashMap<u16, &str> = HashMap::from([(file, src), (lib_file, SYNTAX_LIB)]);
    for d in imported {
        if let Some(local) = user.iter().find(|f| f.name == d.decl.name) {
            diags.push(Diagnostic::new("M1102", local.name_span, format!("macro `{}` is declared here and also imported from module `{}`", d.decl.name, d.module)));
            continue;
        }
        srcs.insert(d.file, &d.src);
        user.push(d.decl.clone());
    }
    let (ltoks, mut ld) = lexer::lex(lib_file, SYNTAX_LIB);
    let mut lp = Parser::new(ltoks, *next_id);
    lp.quote_ok = true;
    let mut lib = lp.parse_module();
    *next_id = lp.next_id;
    ld.extend(lp.diags);
    if let Some(d) = ld.first() {
        return vec![Diagnostic::new("M1109", Span { file, ..Span::default() }, format!("internal error in std.syntax: {}", d.message))];
    }
    let builtin = take_macros(&mut lib.items);
    let mut sigs: HashMap<String, Sig> = HashMap::new();
    let mut decls: Vec<FnDecl> = Vec::new();
    for f in user {
        if sigs.contains_key(&f.name) {
            diags.push(Diagnostic::new("M1102", f.name_span, format!("macro `{}` is defined twice", f.name)));
            continue;
        }
        if let Some(s) = signature(&f, &mut diags) {
            sigs.insert(f.name.clone(), s);
            decls.push(f);
        }
    }
    for f in builtin {
        if !sigs.contains_key(&f.name) {
            let mut sink = Vec::new();
            if let Some(s) = signature(&f, &mut sink) {
                sigs.insert(f.name.clone(), Sig { def: None, ..s });
                decls.push(f);
            }
        }
    }
    if !diags.is_empty() {
        return diags;
    }
    let mut dz = Desugar { arena: Vec::new(), next_id: *next_id, srcs, diags: Vec::new(), reps: Vec::new(), reps_made: 0 };
    for it in &mut lib.items {
        if let ItemKind::Fn(f) = &mut it.kind {
            dz.fn_body(f);
        }
    }
    for mut f in decls {
        let sig = &sigs[&f.name];
        for (p, (_, k)) in f.params.iter_mut().zip(&sig.params) {
            let ty = if k.is_decl() { "Decl" } else { "Code" };
            p.ty = Some(TypeExpr { kind: TypeKind::Named(ty.into(), vec![]), span: p.span });
        }
        let rs = f.ret.as_ref().map(|t| t.span).unwrap_or(f.span);
        f.ret = Some(TypeExpr { kind: TypeKind::Named("Code".into(), vec![]), span: rs });
        f.name = format!("__macro_{}", f.name);
        f.is_pub = false;
        dz.fn_body(&mut f);
        let span = f.span;
        lib.items.push(Item { kind: ItemKind::Fn(f), is_pub: false, span });
    }
    *next_id = dz.next_id;
    if !dz.diags.is_empty() {
        return dz.diags;
    }
    let mut sm = SourceMap::default();
    for i in 0..lib_file {
        if i == 0 {
            sm.add("<prelude>", mizan_check::PRELUDE);
        } else if i == file {
            sm.add("<macros>", src);
        } else {
            sm.add("<other>", imported.iter().find(|d| d.file == i).map(|d| &*d.src).unwrap_or(""));
        }
    }
    sm.add("<std.syntax>", SYNTAX_LIB);
    let (pm, _) = mizan_syntax::parse_file(0, mizan_check::PRELUDE, next_id);
    let core = sm.add("<std.core>", mizan_check::CORE);
    let (core, _) = mizan_check::core_module(core, next_id);
    let mods = vec![pm, lib, core];
    let (info, cd) = mizan_check::check(&mods);
    if !cd.is_empty() {
        return cd
            .into_iter()
            .map(|mut d| {
                if d.span.file == lib_file {
                    d.notes.push(format!("in std.syntax at line {}", d.span.line));
                    d.span = m.items.first().map(|i| i.span).unwrap_or(Span { file, ..Span::default() });
                }
                d.with_note("macro bodies are checked as pure compile-time functions over std.syntax values")
            })
            .collect();
    }
    let it = Interp::new(&mods, &info, &sm, Box::new(std::io::sink()), Vec::new());
    let mut ex = Ex {
        it,
        sigs,
        arena: dz.arena,
        all_toks: lexer::lex(file, src).0,
        src: src.to_string(),
        file,
        next_id: *next_id,
        gensym: 0,
        diags: Vec::new(),
        runtimes: Vec::new(),
        root: root.map(std::path::Path::to_path_buf),
    };
    let items = std::mem::take(&mut m.items);
    let mut out = Vec::new();
    ex.expand_items(items, 0, &mut out);
    for (name, sp) in std::mem::take(&mut ex.runtimes) {
        if name == "json" {
            import_runtime(m, sp, "json", &JSON_IMPORTS);
        } else if name == "binary" {
            import_runtime(m, sp, "binary", &[BINARY_IMPORTS[0], BINARY_IMPORTS[1], BINARY_IMPORTS[2], BINARY_ERROR]);
        } else {
            ex.diags.push(Diagnostic::new("M1105", sp, format!("unknown macro runtime `{name}`")));
        }
    }
    m.items = out;
    *next_id = ex.next_id;
    ex.diags
}

/// Import what derived code uses of `std.<module>`, once.
fn import_runtime(m: &mut Module, span: Span, module: &str, imports: &[(&str, &str)]) {
    if m.imports.iter().any(|i| i.names.iter().any(|n| n.local() == imports[0].1)) {
        return;
    }
    let names = imports.iter().map(|&(n, new)| ImportName { name: n.into(), span, alias: Some((new.into(), span)) });
    m.imports.push(Import { path: vec!["std".into(), module.into()], names: names.collect(), span });
}
