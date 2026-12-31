//! Hand-written recursive-descent parser with error recovery at item boundaries.
use crate::ast::*;
use crate::diag::Diagnostic;
use crate::lexer::{describe, StrPart, Tok, Token};
use crate::span::Span;

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    item_start: usize,
    pub next_id: u32,
    pub diags: Vec<Diagnostic>,
    /// `quote { ... }` is recognised (inside macro bodies and the macro library).
    pub quote_ok: bool,
    /// Inside a `foreign` block: the names of the `out` parameters of the function being read.
    foreign_outs: Option<Vec<String>>,
    /// How many parameters of the foreign function being read come before its `...`.
    foreign_variadic: Option<usize>,
}

type P<T> = Result<T, ()>;

fn is_item_start(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Fn | Tok::Pub | Tok::Record | Tok::Enum | Tok::Type | Tok::Trait | Tok::Impl | Tok::Test | Tok::Actor | Tok::Import | Tok::At
    )
}

impl Parser {
    pub fn new(mut toks: Vec<Token>, next_id: u32) -> Self {
        if toks.last().map(|t| t.tok != Tok::Eof).unwrap_or(true) {
            let span = toks.last().map(|t| t.span).unwrap_or_default();
            toks.push(Token { tok: Tok::Eof, span });
        }
        Parser { toks, pos: 0, item_start: 0, next_id, diags: Vec::new(), quote_ok: false, foreign_outs: None, foreign_variadic: None }
    }

    // ----- token helpers -----
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn peek_at(&self, k: usize) -> &Tok {
        &self.toks[(self.pos + k).min(self.toks.len() - 1)].tok
    }
    fn span(&self) -> Span {
        self.toks[self.pos].span
    }
    fn prev_span(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].span
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn at(&self, t: &Tok) -> bool {
        self.peek() == t
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.at(t) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn error<T>(&mut self, msg: impl Into<String>) -> P<T> {
        let sp = self.span();
        let d = Diagnostic::new("M0010", sp, msg);
        self.diags.push(match self.hint() {
            Some(n) => d.with_note(n),
            None => d,
        });
        Err(())
    }
    /// What to write instead, when the tokens here look like another language.
    fn hint(&self) -> Option<String> {
        let prev = self.pos.checked_sub(1).map(|i| &self.toks[i].tok);
        let upper = |s: &str| s.starts_with(|c: char| c.is_ascii_uppercase());
        Some(match (prev, self.peek()) {
            (Some(Tok::Ident(_) | Tok::RParen), Tok::FatArrow) => "a function value is written `fn(x) => ...`".into(),
            (_, Tok::DotDot) => "a range is written `a ..< b` (without `b`) or `a ..= b`".into(),
            (Some(Tok::Ident(n)), Tok::LBrace) if upper(n) => format!("a record is made with parentheses: `{n}(field: value)`"),
            (Some(Tok::Ident(n)), Tok::Ident(r)) if n == "new" => format!("a record is made without `new`: `{r}(field: value)`"),
            (_, Tok::Ident(n)) if n == "then" => "write `if c { a } else { b }`".into(),
            (Some(Tok::Question), _) => "there is no `c ? a : b`; write `if c { a } else { b }`".into(),
            (_, Tok::Ident(n)) => match n.as_str() {
                "struct" | "class" => "a type with fields is a `record`",
                "interface" => "a set of methods that types implement is a `trait`",
                "def" | "func" | "function" => "a function is declared with `fn`",
                _ => return None,
            }
            .into(),
            _ => return None,
        })
    }
    /// `expected a name, found ...`, which says when a word is taken.
    fn expected(&mut self, what: &str) -> P<()> {
        let t = self.peek().clone();
        match crate::lexer::KEYWORDS.iter().find(|(_, k)| *k == t) {
            Some((k, _)) => self.error(format!("expected {what}, found `{k}`, which is a reserved word")),
            None => self.error(format!("expected {what}, found {}", describe(&t))),
        }
    }
    fn expect(&mut self, t: &Tok) -> P<Span> {
        if self.at(t) {
            Ok(self.bump().span)
        } else {
            let found = describe(self.peek());
            self.error(format!("expected {}, found {found}", describe(t)))
        }
    }
    fn skip_nl(&mut self) {
        while self.at(&Tok::Newline) {
            self.bump();
        }
    }
    fn peek_past_nl(&self) -> &Tok {
        let mut i = self.pos;
        while self.toks[i].tok == Tok::Newline && i < self.toks.len() - 1 {
            i += 1;
        }
        &self.toks[i].tok
    }
    fn ident(&mut self) -> P<(String, Span)> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                let sp = self.bump().span;
                Ok((s, sp))
            }
            _ => {
                self.expected("a name")?;
                Err(())
            }
        }
    }
    /// A name after `.`: identifiers, keywords (e.g. `.or(...)`) and tuple indices.
    fn member_name(&mut self) -> P<(String, Span)> {
        let t = self.peek().clone();
        let sp = self.span();
        let name = match t {
            Tok::Ident(s) => s,
            Tok::Int(n) => n.to_string(),
            other => match crate::lexer::KEYWORDS.iter().find(|(_, k)| *k == other) {
                Some((k, _)) => k.to_string(),
                None => return self.error(format!("expected a member name after `.`, found {}", describe(&other))),
            },
        };
        self.bump();
        Ok((name, sp))
    }
    fn nid(&mut self) -> NodeId {
        self.next_id += 1;
        self.next_id
    }
    fn mk(&mut self, kind: ExprKind, span: Span) -> Expr {
        Expr { id: self.nid(), kind, span }
    }

    // ----- module & items -----
    pub fn parse_module(&mut self) -> Module {
        let mut m = Module { name: None, name_span: Span::default(), level: None, laws: false, trusted: false, imports: Vec::new(), items: Vec::new() };
        self.skip_nl();
        if self.at(&Tok::At) && matches!(self.peek_at(1), Tok::Ident(n) if n == "trusted") && *self.peek_at(2) == Tok::Module {
            self.bump();
            self.bump();
            m.trusted = true;
        } else if self.at(&Tok::At) && matches!(self.peek_at(1), Tok::Ident(n) if n == "trusted") {
            self.bump();
            self.bump();
            self.skip_nl();
            m.trusted = self.at(&Tok::Module);
            if !m.trusted {
                let _: P<()> = self.error("`@trusted` must be followed by `module`");
            }
        }
        if self.eat(&Tok::Module) {
            let start = self.span();
            match self.dotted_path() {
                Ok(p) => {
                    m.name = Some(p);
                    m.name_span = start.to(self.prev_span());
                }
                Err(()) => self.sync(),
            }
            if self.at(&Tok::At) {
                match self.level() {
                    Ok((l, laws)) => {
                        m.level = Some(l);
                        m.laws = laws;
                    }
                    Err(()) => self.sync(),
                }
            }
        }
        loop {
            self.skip_nl();
            if self.at(&Tok::Eof) {
                break;
            }
            self.item_start = self.pos;
            if self.at(&Tok::Import) {
                match self.import() {
                    Ok(i) => m.imports.push(i),
                    Err(()) => self.sync(),
                }
                continue;
            }
            if matches!(self.peek(), Tok::Ident(n) if n == "foreign") && matches!(self.peek_at(1), Tok::Str(_)) {
                match self.foreign_block() {
                    Ok(fs) => m.items.extend(fs),
                    Err(()) => self.sync(),
                }
                continue;
            }
            match self.item() {
                Ok(it) => {
                    if !matches!(self.peek(), Tok::Newline | Tok::Eof) {
                        let found = describe(self.peek());
                        let _: P<()> = self.error(format!("expected end of line after item, found {found}"));
                        let from = self.pos;
                        self.sync_from(from);
                    }
                    m.items.push(it)
                }
                Err(()) => self.sync(),
            }
        }
        m
    }

    /// After a failed item: resume at the next token after the item's first token that
    /// starts an item at column 1.
    fn sync(&mut self) {
        let from = self.item_start + 1;
        self.sync_from(from);
    }

    fn sync_from(&mut self, from: usize) {
        let mut i = from;
        while i < self.toks.len() - 1 {
            if is_item_start(&self.toks[i].tok) && self.toks[i].span.col == 1 {
                self.pos = i;
                return;
            }
            i += 1;
        }
        self.pos = self.toks.len() - 1;
    }

    fn dotted_path(&mut self) -> P<Vec<String>> {
        let mut p = vec![self.ident()?.0];
        while self.at(&Tok::Dot) && matches!(self.peek_at(1), Tok::Ident(_)) {
            self.bump();
            p.push(self.ident()?.0);
        }
        Ok(p)
    }

    fn import(&mut self) -> P<Import> {
        let start = self.expect(&Tok::Import)?;
        let mut path = vec![self.ident()?.0];
        let mut names = Vec::new();
        loop {
            if !self.eat(&Tok::Dot) {
                break;
            }
            if self.eat(&Tok::LBrace) {
                self.skip_nl();
                while !self.at(&Tok::RBrace) {
                    let name = self.ident()?;
                    names.push(self.import_name(name)?);
                    self.skip_nl();
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                    self.skip_nl();
                }
                self.expect(&Tok::RBrace)?;
                break;
            }
            path.push(self.ident()?.0);
        }
        if names.is_empty() {
            if path.len() < 2 {
                return self.error("import must name the items it brings in, e.g. `import std.text.{words}`");
            }
            let last = path.pop().unwrap();
            let name = (last, self.prev_span());
            names.push(self.import_name(name)?);
        }
        Ok(Import { path, names, span: start.to(self.prev_span()) })
    }

    /// An imported name, with the `as other` that may follow it.
    fn import_name(&mut self, (name, span): (String, Span)) -> P<ImportName> {
        let mut alias = None;
        if matches!(self.peek(), Tok::Ident(a) if a == "as") {
            self.bump();
            let (new, sp) = self.ident()?;
            // Capital letters tell types and variants from functions and bindings.
            let upper = |s: &str| s.starts_with(|c: char| c.is_ascii_uppercase());
            if upper(&name) != upper(&new) {
                let kind = if upper(&name) { "a capital" } else { "a small" };
                self.diags.push(Diagnostic::new("M0010", sp, format!("`{new}` stands for `{name}`, so it must start with {kind} letter too")));
            }
            alias = Some((new, sp));
        }
        Ok(ImportName { name, span, alias })
    }

    /// `@total`, `@proved` or `@proved(laws)` (the flag).
    fn level(&mut self) -> P<(Level, bool)> {
        self.expect(&Tok::At)?;
        match self.ident()? {
            (n, _) if n == "total" => Ok((Level::Total, false)),
            (n, _) if n == "proved" => {
                if self.at(&Tok::LParen) && matches!(self.peek_at(1), Tok::Ident(l) if l == "laws") && *self.peek_at(2) == Tok::RParen {
                    self.bump();
                    self.bump();
                    self.bump();
                    return Ok((Level::Proved, true));
                }
                Ok((Level::Proved, false))
            }
            (n, sp) => {
                self.diags.push(Diagnostic::new("M0010", sp, format!("unknown annotation `@{n}`; expected `@total` or `@proved`")));
                Err(())
            }
        }
    }

    /// Tokens between a balanced pair of delimiters; the opening one is the current token.
    fn balanced(&mut self) -> P<Vec<Token>> {
        let open = self.peek().clone();
        let close = match open {
            Tok::LParen => Tok::RParen,
            Tok::LBrace => Tok::RBrace,
            _ => return self.error(format!("expected `(` or `{{` after a macro name, found {}", describe(&open))),
        };
        self.bump();
        let mut depth = 0usize;
        let mut out = Vec::new();
        loop {
            match self.peek().clone() {
                Tok::Eof => return self.error(format!("unclosed {}", describe(&open))),
                Tok::LParen | Tok::LBrace | Tok::LBracket => depth += 1,
                t @ (Tok::RParen | Tok::RBrace | Tok::RBracket) => {
                    if depth == 0 {
                        if t != close {
                            return self.error(format!("expected {}, found {}", describe(&close), describe(&t)));
                        }
                        self.bump();
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            out.push(self.bump());
        }
        Ok(out)
    }

    /// `name!(tokens)` or `name! { tokens }`.
    fn macro_use(&mut self) -> P<MacroUse> {
        let (name, name_span) = self.ident()?;
        self.expect(&Tok::Bang)?;
        let brace = self.at(&Tok::LBrace);
        let args = self.balanced()?;
        Ok(MacroUse { name, name_span, args, brace, span: name_span.to(self.prev_span()) })
    }

    /// A plain string literal (no interpolation).
    fn str_lit(&mut self) -> P<String> {
        match self.peek().clone() {
            Tok::Str(parts) => {
                self.bump();
                let mut s = String::new();
                for p in parts {
                    match p {
                        crate::lexer::StrPart::Lit(l) => s.push_str(&l),
                        crate::lexer::StrPart::Expr(_) => return self.error("expected a plain string literal, without `${...}`"),
                    }
                }
                Ok(s)
            }
            t => {
                let found = describe(&t);
                self.error(format!("expected a string literal, found {found}"))
            }
        }
    }

    /// `const NAME: T = expr`, from the `const` on.
    fn const_decl(&mut self, is_pub: bool) -> P<FnDecl> {
        let kw = self.bump().span;
        let (name, name_span) = self.ident()?;
        let screaming = name.chars().any(|c| c.is_ascii_uppercase()) && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !screaming {
            return self.error(format!("a constant's name is written in SCREAMING_CASE (`{}`)", name.to_uppercase()));
        }
        self.expect(&Tok::Colon)?;
        let ret = Some(self.ty()?);
        self.expect(&Tok::Eq)?;
        self.skip_nl();
        let body = Some(self.expr()?);
        let span = kw.to(self.prev_span());
        let f = FnDecl { name, name_span, generics: Vec::new(), params: Vec::new(), ret, requires: Vec::new(), ensures: Vec::new(), decreases: None, level: None, kind: FnKind::Normal, body, expr_body: true, is_pub, span, foreign: None, symbol: None, export: None, cabi: None };
        Ok(f)
    }

    /// Split a foreign function as written into what C sees (`cabi`) and what Mizan code sees:
    /// `out` parameters become results, and `= len(x)` parameters are filled by the compiler.
    fn foreign_signature(&mut self, f: &mut FnDecl, outs: &[String], header: Option<String>) {
        let written = std::mem::take(&mut f.params);
        let len_of = |d: &Option<Expr>| match d {
            Some(Expr { kind: ExprKind::Call { callee, args, .. }, .. }) => match (&callee.kind, args.as_slice()) {
                (ExprKind::Ident(n), [a]) if n == "len" => match &a.value.kind {
                    ExprKind::Ident(x) => Some(x.clone()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let visible: Vec<&str> = written.iter().filter(|p| !outs.contains(&p.name) && len_of(&p.default).is_none()).map(|p| p.name.as_str()).collect();
        let unit = |span| TypeExpr { kind: TypeKind::Tuple(Vec::new()), span };
        let mut params = Vec::new();
        for p in &written {
            let ty = p.ty.clone().unwrap_or_else(|| unit(p.span));
            let index = visible.iter().position(|v| *v == p.name);
            let source = if outs.contains(&p.name) {
                if p.default.is_some() {
                    self.diags.push(Diagnostic::new("M0129", p.span, format!("`out` parameter `{}` of `{}` cannot have a value", p.name, f.name)));
                }
                CSource::Out
            } else if let Some(x) = len_of(&p.default) {
                match visible.iter().position(|v| *v == x) {
                    Some(i) => CSource::Len(i),
                    None => {
                        self.diags.push(Diagnostic::new("M0129", p.span, format!("`len({x})` of parameter `{}` names no parameter of `{}`", p.name, f.name)));
                        CSource::Out
                    }
                }
            } else {
                if let Some(d) = &p.default {
                    self.diags.push(Diagnostic::new("M0129", d.span, "a parameter of a foreign function has no default value, except `= len(x)`".to_string()));
                }
                CSource::Arg(index.unwrap_or(0))
            };
            if p.inout {
                self.diags.push(Diagnostic::new("M0129", p.span, format!("parameter `{}` of foreign function `{}` cannot be `inout`; write `out {}: T` for a pointer that C writes", p.name, f.name, p.name)));
            }
            params.push(CParam { name: p.name.clone(), span: p.span, ty, source, shape: CShape::Plain });
        }
        let c_ret = f.ret.clone();
        if !outs.is_empty() {
            let mut rs: Vec<TypeExpr> = Vec::new();
            if let Some(r) = &c_ret {
                if !matches!(&r.kind, TypeKind::Tuple(ts) if ts.is_empty()) && !matches!(&r.kind, TypeKind::Named(n, _) if n == "Unit") {
                    rs.push(r.clone());
                }
            }
            rs.extend(params.iter().filter(|p| p.source == CSource::Out).map(|p| p.ty.clone()));
            f.ret = match rs.len() {
                1 => rs.pop(),
                _ => Some(TypeExpr { kind: TypeKind::Tuple(rs), span: f.name_span }),
            };
        }
        f.params = written.iter().filter(|p| visible.contains(&p.name.as_str())).map(|p| Param { default: None, inout: false, ..p.clone() }).collect();
        f.cabi = Some(Box::new(CSig { params, variadic: self.foreign_variadic.take(), blocking: false, ret: c_ret, header, memory: None }));
    }

    /// `foreign "C" lib "name" { fn sym(params) -> T requires ... ensures ... }`: one item per function.
    fn foreign_block(&mut self) -> P<Vec<Item>> {
        let start = self.span();
        self.bump();
        let abi_span = self.span();
        let abi = self.str_lit()?;
        if abi != "C" {
            self.diags.push(Diagnostic::new("M0010", abi_span, format!("unsupported foreign ABI `{abi}`; only \"C\" is supported")));
        }
        match self.ident()? {
            (n, _) if n == "lib" => {}
            (n, sp) => {
                self.diags.push(Diagnostic::new("M0010", sp, format!("expected `lib \"name\"` after `foreign \"C\"`, found `{n}`")));
                return Err(());
            }
        }
        let lib = self.str_lit()?;
        let mut header = None;
        if matches!(self.peek(), Tok::Ident(k) if k == "header") {
            self.bump();
            header = Some(self.str_lit()?);
        }
        self.expect(&Tok::LBrace)?;
        let mut items = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            let blocking = self.at(&Tok::At) && matches!(self.peek_at(1), Tok::Ident(n) if n == "blocking");
            if blocking {
                self.bump();
                self.bump();
                self.skip_nl();
                if !self.at(&Tok::Fn) && !(self.at(&Tok::Pub) && *self.peek_at(1) == Tok::Fn) {
                    return self.error("`@blocking` stands before a function of a `foreign` block");
                }
            }
            let is_pub = self.eat(&Tok::Pub);
            if matches!(self.peek(), Tok::Ident(c) if c == "const") {
                let mut f = self.const_decl(is_pub)?;
                // A constant of a C integer type is an `Int` in Mizan.
                let c = f.ret.clone();
                if let Some(TypeExpr { kind: TypeKind::Named(n, _), .. }) = &mut f.ret {
                    if matches!(n.as_str(), "CInt" | "CUInt" | "CLong" | "CSize" | "CChar") {
                        *n = "Int".into();
                    }
                }
                f.cabi = Some(Box::new(CSig { params: Vec::new(), variadic: None, blocking: false, ret: c, header: header.clone(), memory: None }));
                let span = start.to(f.span);
                items.push(Item { kind: ItemKind::Fn(f), is_pub, span });
                continue;
            }
            let declares = match self.peek() {
                Tok::Ident(k) if (k == "struct" || k == "callback") && matches!(self.peek_at(1), Tok::Ident(_)) => Some(k == "struct"),
                _ => None,
            };
            if let Some(is_struct) = declares {
                let item = self.foreign_type(is_struct, is_pub, header.clone())?;
                items.push(Item { span: start.to(item.span), ..item });
                continue;
            }
            let outer = self.foreign_outs.replace(Vec::new());
            let f = self.fn_decl(is_pub, false);
            let outs = std::mem::replace(&mut self.foreign_outs, outer).unwrap_or_default();
            let mut f = f?;
            match f.body.take() {
                None => {}
                Some(Expr { kind: ExprKind::Str(segs), .. }) if f.expr_body && matches!(segs.as_slice(), [StrSeg::Lit(_)]) => {
                    if let [StrSeg::Lit(s)] = segs.as_slice() {
                        f.symbol = Some(s.clone());
                    }
                }
                Some(_) => self.diags.push(Diagnostic::new("M0010", f.name_span, format!("foreign function `{}` cannot have a body; `= \"symbol\"` names its C symbol", f.name))),
            }
            f.expr_body = false;
            f.foreign = Some(lib.clone());
            self.foreign_signature(&mut f, &outs, header.clone());
            if let Some(sig) = &mut f.cabi {
                sig.blocking = blocking;
            }
            let span = start.to(f.span);
            items.push(Item { kind: ItemKind::Fn(f), is_pub, span });
            if !matches!(self.peek(), Tok::Newline | Tok::RBrace) {
                return self.error("expected a new line after a foreign function");
            }
        }
        Ok(items)
    }

    /// `struct Name { fields }` or `callback Name(params) -> R` of a `foreign` block: a record
    /// that remembers the declaration, from which its code is generated after parsing.
    fn foreign_type(&mut self, is_struct: bool, is_pub: bool, header: Option<String>) -> P<Item> {
        let start = self.bump().span;
        let (name, _) = self.ident()?;
        let c = if is_struct {
            let (mut c_name, mut renamed) = (name.clone(), false);
            if self.eat(&Tok::Eq) {
                c_name = self.str_lit()?;
                renamed = true;
            }
            self.expect(&Tok::LBrace)?;
            let mut fields = Vec::new();
            loop {
                self.skip_nl();
                if self.eat(&Tok::RBrace) {
                    break;
                }
                fields.push(self.foreign_field()?);
                self.skip_nl();
                if !self.eat(&Tok::Comma) && !self.at(&Tok::RBrace) && !matches!(self.peek(), Tok::Ident(_)) {
                    let found = describe(self.peek());
                    return self.error(format!("expected a field or `}}`, found {found}"));
                }
            }
            CDecl::Struct(CStruct { name: name.clone(), c_name, renamed, fields, header, span: start.to(self.prev_span()) })
        } else {
            self.expect(&Tok::LParen)?;
            let mut params = Vec::new();
            loop {
                self.skip_nl();
                if self.eat(&Tok::RParen) {
                    break;
                }
                params.push(self.foreign_field()?);
                self.skip_nl();
                if !self.eat(&Tok::Comma) && !self.at(&Tok::RParen) {
                    let found = describe(self.peek());
                    return self.error(format!("expected `,` or `)`, found {found}"));
                }
            }
            let ret = if self.eat(&Tok::Arrow) { Some(self.ty()?) } else { None };
            let mut user_data = None;
            if matches!(self.peek_past_nl(), Tok::Ident(k) if k == "user_data") {
                self.skip_nl();
                self.bump();
                let (f, _) = self.ident()?;
                user_data = Some(if self.eat(&Tok::LParen) {
                    let (x, _) = self.ident()?;
                    self.expect(&Tok::RParen)?;
                    (Some(f), x)
                } else {
                    (None, f)
                });
            }
            CDecl::Callback(CCallback { name: name.clone(), params, ret, user_data, getter_lib: String::new(), span: start.to(self.prev_span()) })
        };
        let span = start.to(self.prev_span());
        let r = RecordDecl { name, generics: Vec::new(), fields: Vec::new(), invariants: Vec::new(), resource: true, drop: None, span, c: Some(Box::new(c)) };
        Ok(Item { kind: ItemKind::Record(r), is_pub, span })
    }

    /// `name: T` or `name: T[n]`.
    fn foreign_field(&mut self) -> P<CField> {
        let (name, span) = self.ident()?;
        self.expect(&Tok::Colon)?;
        let ty = match self.peek().clone() {
            Tok::Ident(n) if *self.peek_at(1) == Tok::LBracket && matches!(self.peek_at(2), Tok::Int(_)) => {
                let span = self.bump().span;
                TypeExpr { kind: TypeKind::Named(n, Vec::new()), span }
            }
            _ => self.ty()?,
        };
        let mut len = None;
        if self.eat(&Tok::LBracket) {
            match self.peek().clone() {
                Tok::Int(n) => {
                    self.bump();
                    len = u64::try_from(n).ok();
                    self.expect(&Tok::RBracket)?;
                }
                _ => return self.error("expected the number of elements of an array field, as in `name: CChar[32]`"),
            }
        }
        if len == Some(0) {
            return self.error("an array field has at least one element");
        }
        let mut c_name = None;
        if self.eat(&Tok::Eq) {
            c_name = Some(self.str_lit()?);
        }
        Ok(CField { name, span, ty, len, c_name, nested: None })
    }

    /// `@name` or `@name(tokens)` before an item.
    fn attr_use(&mut self) -> P<MacroUse> {
        let start = self.expect(&Tok::At)?;
        let (name, name_span) = self.ident()?;
        let args = if self.at(&Tok::LParen) { self.balanced()? } else { Vec::new() };
        Ok(MacroUse { name, name_span, args, brace: false, span: start.to(self.prev_span()) })
    }

    /// One expression and nothing else (used to parse macro expansions).
    pub fn parse_expr_only(&mut self) -> Option<Expr> {
        self.skip_nl();
        let e = self.expr().ok()?;
        self.end_only()?;
        Some(e)
    }

    /// One type and nothing else.
    pub fn parse_type_only(&mut self) -> Option<TypeExpr> {
        self.skip_nl();
        let t = self.ty().ok()?;
        self.end_only()?;
        Some(t)
    }

    /// One pattern and nothing else.
    pub fn parse_pattern_only(&mut self) -> Option<Pattern> {
        self.skip_nl();
        let p = self.pattern().ok()?;
        self.end_only()?;
        Some(p)
    }

    fn end_only(&mut self) -> Option<()> {
        self.skip_nl();
        if self.at(&Tok::Eof) {
            return Some(());
        }
        let found = describe(self.peek());
        let _: P<()> = self.error(format!("expected end of input, found {found}"));
        None
    }

    fn item(&mut self) -> P<Item> {
        let start = self.span();
        if self.at(&Tok::At) && matches!(self.peek_at(1), Tok::Ident(n) if n != "total" && n != "proved") {
            let attr = self.attr_use()?;
            self.skip_nl();
            let mut inner = self.item()?;
            if attr.name == "export" {
                let abi: Vec<String> = attr.args.iter().filter_map(|t| match &t.tok {
                    Tok::Str(p) => match p.as_slice() {
                        [crate::lexer::StrPart::Lit(s)] => Some(s.clone()),
                        _ => None,
                    },
                    _ => None,
                }).collect();
                if abi != ["C"] || attr.args.len() != 1 {
                    self.diags.push(Diagnostic::new("M0010", attr.span, "`@export` takes one ABI name: `@export(\"C\")`"));
                }
                match &mut inner.kind {
                    ItemKind::Fn(f) => f.export = Some("C".into()),
                    _ => self.diags.push(Diagnostic::new("M0010", attr.span, "`@export(\"C\")` applies to functions only")),
                }
                return Ok(inner);
            }
            let span = start.to(inner.span);
            return Ok(Item { is_pub: inner.is_pub, kind: ItemKind::Attr { attr, item: Box::new(inner) }, span });
        }
        if matches!(self.peek(), Tok::Ident(_)) && *self.peek_at(1) == Tok::Bang {
            let u = self.macro_use()?;
            return Ok(Item { kind: ItemKind::MacroItems(u), is_pub: false, span: start.to(self.prev_span()) });
        }
        let mut level = None;
        let mut laws = false;
        if self.at(&Tok::At) {
            let (l, lw) = self.level()?;
            level = Some(l);
            laws = lw;
            self.skip_nl();
        }
        if laws {
            if !self.at(&Tok::Impl) {
                return self.error("`@proved(laws)` applies to modules and trait impls");
            }
            let mut im = self.impl_decl()?;
            if im.trait_name.is_none() {
                return self.error("`@proved(laws)` applies to impls of a trait");
            }
            im.laws = true;
            return Ok(Item { kind: ItemKind::Impl(im), is_pub: false, span: start.to(self.prev_span()) });
        }
        let is_pub = self.eat(&Tok::Pub);
        if matches!(self.peek(), Tok::Ident(g) if g == "macro") && *self.peek_at(1) == Tok::Fn {
            if level.is_some() {
                return self.error("`@total` and `@proved` do not apply to macros");
            }
            self.bump();
            let saved = self.quote_ok;
            self.quote_ok = true;
            let f = self.fn_decl(is_pub, true);
            self.quote_ok = saved;
            return Ok(Item { kind: ItemKind::Macro(f?), is_pub, span: start.to(self.prev_span()) });
        }
        let ghost = matches!(self.peek(), Tok::Ident(g) if g == "ghost") && *self.peek_at(1) == Tok::Fn;
        let lemma = matches!(self.peek(), Tok::Ident(g) if g == "lemma") && matches!(self.peek_at(1), Tok::Ident(_));
        if ghost || lemma {
            let kw = self.bump().span;
            let mut f = if ghost {
                self.fn_decl(is_pub, true)?
            } else {
                let (name, name_span) = self.ident()?;
                let generics = self.generics()?;
                let params = self.plain_params("a lemma")?;
                if self.at(&Tok::Arrow) {
                    return self.error("a lemma returns nothing; state what it proves with `ensures`");
                }
                self.fn_rest(kw, name, name_span, generics, params, is_pub, true)?
            };
            f.kind = if ghost { FnKind::Ghost } else { FnKind::Lemma };
            if lemma {
                f.ret = Some(TypeExpr { kind: TypeKind::Tuple(Vec::new()), span: kw });
            }
            f.level = level;
            return Ok(Item { kind: ItemKind::Fn(f), is_pub, span: start.to(self.prev_span()) });
        }
        if level.is_some() && !self.at(&Tok::Fn) {
            return self.error("`@total` and `@proved` apply to modules and functions");
        }
        if matches!(self.peek(), Tok::Ident(c) if c == "const") && matches!(self.peek_at(1), Tok::Ident(_)) {
            if level.is_some() {
                return self.error("`@total` and `@proved` apply to modules and functions");
            }
            let f = self.const_decl(is_pub)?;
            return Ok(Item { kind: ItemKind::Fn(f), is_pub, span: start.to(self.prev_span()) });
        }
        let kind = match self.peek() {
            Tok::Fn => {
                let mut f = self.fn_decl(is_pub, true)?;
                f.level = level;
                ItemKind::Fn(f)
            }
            Tok::Record => ItemKind::Record(self.record()?),
            Tok::Ident(k) if k == "resource" && *self.peek_at(1) == Tok::Record => {
                self.bump();
                let mut r = self.record()?;
                r.resource = true;
                ItemKind::Record(r)
            }
            Tok::Enum => ItemKind::Enum(self.enum_decl()?),
            Tok::Type => ItemKind::Alias(self.alias()?),
            Tok::Trait => ItemKind::Trait(self.trait_decl()?),
            Tok::Impl => ItemKind::Impl(self.impl_decl()?),
            Tok::Test => ItemKind::Test(self.test_decl()?),
            Tok::Actor => ItemKind::Actor(self.actor()?),
            t => {
                let d = describe(t);
                return self.error(format!("expected an item (fn, record, enum, type, trait, impl, actor, test), found {d}"));
            }
        };
        Ok(Item { kind, is_pub, span: start.to(self.prev_span()) })
    }

    fn generics(&mut self) -> P<Vec<Generic>> {
        let mut gs = Vec::new();
        if !self.eat(&Tok::LBracket) {
            return Ok(gs);
        }
        while !self.at(&Tok::RBracket) {
            let (name, span) = self.ident()?;
            let mut bounds = Vec::new();
            if self.eat(&Tok::Colon) {
                loop {
                    bounds.push(self.trait_ref()?);
                    if !self.eat(&Tok::Plus) {
                        break;
                    }
                }
            }
            gs.push(Generic { name, bounds, span });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RBracket)?;
        Ok(gs)
    }

    /// `Show`, `Convert[Int]`, `Iter[Item = Int]`: a trait's type arguments, then what its
    /// associated types are.
    fn trait_ref(&mut self) -> P<TraitRef> {
        let (name, span) = self.ident()?;
        let mut tr = TraitRef { name, span, args: Vec::new(), assoc: Vec::new() };
        if !self.eat(&Tok::LBracket) {
            return Ok(tr);
        }
        while !self.at(&Tok::RBracket) {
            if matches!(self.peek(), Tok::Ident(_)) && *self.peek_at(1) == Tok::Eq {
                let (name, _) = self.ident()?;
                self.bump();
                tr.assoc.push((name, self.ty()?));
            } else if tr.assoc.is_empty() {
                tr.args.push(self.ty()?);
            } else {
                return self.error(format!("the type arguments of `{}` stand before its associated types: `{}[Argument, Name = Type]`", tr.name, tr.name));
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RBracket)?;
        Ok(tr)
    }

    /// M0132 for a default value where there can be none.
    fn no_default(&mut self, d: &mut Option<Expr>, what: &str, why: &str) {
        if let Some(e) = d.take() {
            self.diags.push(Diagnostic::new("M0132", e.span, format!("{what} cannot have a default value: {why}")));
        }
    }

    /// The parameters of `what`, which is not called like a function with a name: no defaults.
    fn plain_params(&mut self, what: &str) -> P<Vec<Param>> {
        let mut ps = self.params()?;
        for p in &mut ps {
            self.no_default(&mut p.default, &format!("a parameter of {what}"), "only functions, methods and record fields have them");
        }
        Ok(ps)
    }

    fn params(&mut self) -> P<Vec<Param>> {
        self.expect(&Tok::LParen)?;
        self.skip_nl();
        let mut ps = Vec::new();
        while !self.at(&Tok::RParen) {
            // `...` lexes as `..` and `.`.
            if self.foreign_outs.is_some() && self.at(&Tok::DotDot) && self.peek_at(1) == &Tok::Dot {
                let at = self.span();
                self.bump();
                self.bump();
                if self.foreign_variadic.replace(ps.len()).is_some() {
                    self.diags.push(Diagnostic::new("M0129", at, "a foreign function has one `...`"));
                }
                self.skip_nl();
                if !self.eat(&Tok::Comma) {
                    break;
                }
                self.skip_nl();
                continue;
            }
            if self.foreign_outs.is_some() && matches!(self.peek(), Tok::Ident(k) if k == "out") && matches!(self.peek_at(1), Tok::Ident(_)) {
                self.bump();
                if let (Tok::Ident(n), Some(outs)) = (self.peek().clone(), self.foreign_outs.as_mut()) {
                    outs.push(n);
                }
            }
            let inout = self.eat(&Tok::Inout);
            let sink = !inout && matches!(self.peek(), Tok::Ident(k) if k == "sink") && matches!(self.peek_at(1), Tok::Ident(_));
            if sink {
                self.bump();
            }
            let (name, span) = self.ident()?;
            let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
            let mut default = if self.eat(&Tok::Eq) { Some(self.expr()?) } else { None };
            if inout || name == "self" {
                let what = if inout { "an `inout` parameter" } else { "`self`" };
                self.no_default(&mut default, what, "the caller passes a variable that the function changes");
            }
            ps.push(Param { name, ty, inout, sink, default, span });
            self.skip_nl();
            if !self.eat(&Tok::Comma) {
                break;
            }
            self.skip_nl();
        }
        self.skip_nl();
        self.expect(&Tok::RParen)?;
        Ok(ps)
    }

    fn fn_decl(&mut self, is_pub: bool, body_required: bool) -> P<FnDecl> {
        let start = self.expect(&Tok::Fn)?;
        let (name, name_span) = self.ident()?;
        self.fn_signature(start, name, name_span, is_pub, body_required)
    }

    /// A method may be named like a keyword (`fn or(self, ...)`): it is only used after a `.`.
    fn method_decl(&mut self, is_pub: bool, body_required: bool) -> P<FnDecl> {
        let start = self.expect(&Tok::Fn)?;
        let keyword = crate::lexer::KEYWORDS.iter().any(|(_, k)| k == self.peek());
        let (name, name_span) = if keyword { self.member_name()? } else { self.ident()? };
        self.fn_signature(start, name, name_span, is_pub, body_required)
    }

    fn fn_signature(&mut self, start: Span, name: String, name_span: Span, is_pub: bool, body_required: bool) -> P<FnDecl> {
        let generics = self.generics()?;
        let params = self.params()?;
        self.fn_rest(start, name, name_span, generics, params, is_pub, body_required)
    }

    #[allow(clippy::too_many_arguments)]
    fn fn_rest(
        &mut self,
        start: Span,
        name: String,
        name_span: Span,
        generics: Vec<Generic>,
        params: Vec<Param>,
        is_pub: bool,
        body_required: bool,
    ) -> P<FnDecl> {
        let ret = if self.eat(&Tok::Arrow) { Some(self.ty()?) } else { None };
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        let mut decreases = None;
        loop {
            match self.peek_past_nl() {
                Tok::Decreases if decreases.is_none() => {
                    self.skip_nl();
                    self.bump();
                    decreases = Some(self.expr()?);
                }
                Tok::Requires => {
                    self.skip_nl();
                    self.bump();
                    requires.push(self.expr()?);
                }
                Tok::Ensures => {
                    self.skip_nl();
                    self.bump();
                    ensures.push(self.expr()?);
                }
                _ => break,
            }
        }
        let mut expr_body = false;
        let contracted = !requires.is_empty() || !ensures.is_empty() || decreases.is_some();
        if contracted && *self.peek_past_nl() == Tok::Eq {
            self.skip_nl();
        }
        let body = if self.eat(&Tok::Eq) {
            expr_body = true;
            self.skip_nl();
            Some(self.expr()?)
        } else if *self.peek_past_nl() == Tok::LBrace && (body_required || self.at(&Tok::LBrace)) {
            self.skip_nl();
            Some(self.block()?)
        } else if body_required {
            return self.error(format!("expected a body for function `{name}` (`{{ ... }}` or `= expr`)"));
        } else {
            None
        };
        Ok(FnDecl { name, name_span, generics, params, ret, requires, ensures, decreases, level: None, kind: FnKind::Normal, body, expr_body, is_pub, span: start.to(self.prev_span()), foreign: None, symbol: None, export: None, cabi: None })
    }

    fn fields_list(&mut self, close: &Tok) -> P<Vec<Field>> {
        let mut fs = Vec::new();
        loop {
            self.skip_nl();
            if self.at(close) {
                break;
            }
            let (name, span) = self.ident()?;
            self.expect(&Tok::Colon)?;
            let ty = self.ty()?;
            let mut default = if self.eat(&Tok::Eq) { Some(self.expr()?) } else { None };
            self.no_default(&mut default, "a field of an enum variant", "only functions, methods and record fields have them");
            fs.push(Field { name, is_pub: true, ty, default, span });
            self.skip_nl();
            if !self.eat(&Tok::Comma) && !self.at(close) {
                let found = describe(self.peek());
                return self.error(format!("expected `,` or {}, found {found}", describe(close)));
            }
        }
        Ok(fs)
    }

    fn record(&mut self) -> P<RecordDecl> {
        let start = self.expect(&Tok::Record)?;
        let (name, _) = self.ident()?;
        let generics = self.generics()?;
        self.expect(&Tok::LBrace)?;
        let mut fields = Vec::new();
        let mut invariants = Vec::new();
        let mut drop = None;
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            if self.eat(&Tok::Invariant) {
                invariants.push(self.expr()?);
                continue;
            }
            if matches!(self.peek(), Tok::Ident(k) if k == "drop") && *self.peek_at(1) == Tok::LBrace {
                self.bump();
                let b = self.block()?;
                if drop.is_some() {
                    self.diags.push(Diagnostic::new("M0488", b.span, "a record has at most one `drop` block"));
                }
                drop = Some(b);
                continue;
            }
            let is_pub = self.eat(&Tok::Pub);
            let (fname, span) = self.ident()?;
            self.expect(&Tok::Colon)?;
            let ty = self.ty()?;
            let default = if self.eat(&Tok::Eq) { Some(self.expr()?) } else { None };
            fields.push(Field { name: fname, is_pub, ty, default, span });
            self.eat(&Tok::Comma);
            if !matches!(self.peek(), Tok::Newline | Tok::RBrace) && !matches!(self.toks[self.pos - 1].tok, Tok::Comma) {
                let found = describe(self.peek());
                return self.error(format!("expected end of field, found {found}"));
            }
        }
        Ok(RecordDecl { name, generics, fields, invariants, resource: false, drop, span: start.to(self.prev_span()), c: None })
    }

    fn enum_decl(&mut self) -> P<EnumDecl> {
        let start = self.expect(&Tok::Enum)?;
        let (name, _) = self.ident()?;
        let generics = self.generics()?;
        self.expect(&Tok::LBrace)?;
        let mut variants = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            let (vname, span) = self.ident()?;
            let fields = if self.eat(&Tok::LParen) {
                let f = self.fields_list(&Tok::RParen)?;
                self.expect(&Tok::RParen)?;
                f
            } else {
                Vec::new()
            };
            variants.push(Variant { name: vname, fields, span });
            self.eat(&Tok::Comma);
        }
        Ok(EnumDecl { name, generics, variants, span: start.to(self.prev_span()) })
    }

    fn signed_int(&mut self) -> P<i64> {
        let neg = self.eat(&Tok::Minus);
        match self.peek().clone() {
            Tok::Int(n) => {
                let sp = self.bump().span;
                let v = if neg { -n } else { n };
                match i64::try_from(v) {
                    Ok(v) => Ok(v),
                    Err(_) => {
                        self.diags.push(Diagnostic::new("M0003", sp, format!("integer bound `{v}` does not fit in Int (64-bit)")));
                        Ok(0)
                    }
                }
            }
            t => self.error(format!("expected an integer bound, found {}", describe(&t))),
        }
    }

    fn alias(&mut self) -> P<AliasDecl> {
        let start = self.expect(&Tok::Type)?;
        let (name, _) = self.ident()?;
        let generics = self.generics()?;
        self.expect(&Tok::Eq)?;
        let kind = if self.eat(&Tok::Distinct) {
            AliasKind::Distinct(self.ty()?)
        } else {
            let base = self.ty()?;
            let (mut lo, mut hi, mut pred) = (None, None, None);
            let mut refined = false;
            if self.eat(&Tok::Range) {
                refined = true;
                lo = Some(self.signed_int()?);
                if self.eat(&Tok::DotDotEq) {
                    hi = Some(self.signed_int()?);
                } else if self.eat(&Tok::DotDotLt) {
                    hi = Some(self.signed_int()? - 1);
                } else {
                    self.expect(&Tok::DotDot)?;
                }
            }
            if self.eat(&Tok::Where) {
                refined = true;
                pred = Some(self.expr()?);
            }
            if refined {
                AliasKind::Refined { base, lo, hi, pred }
            } else {
                AliasKind::Plain(base)
            }
        };
        Ok(AliasDecl { name, generics, kind, span: start.to(self.prev_span()) })
    }

    fn trait_decl(&mut self) -> P<TraitDecl> {
        let start = self.expect(&Tok::Trait)?;
        let (name, _) = self.ident()?;
        let generics = self.generics()?;
        self.expect(&Tok::LBrace)?;
        let mut methods = Vec::new();
        let mut laws = Vec::new();
        let mut assoc = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            if self.at(&Tok::Type) {
                self.bump();
                assoc.push(self.ident()?);
            } else if self.at(&Tok::Law) {
                let ls = self.bump().span;
                let (lname, _) = self.ident()?;
                let params = self.plain_params("a law")?;
                let body = self.block()?;
                laws.push(Law { name: lname, params, body, span: ls.to(self.prev_span()) });
            } else if self.at(&Tok::Fn) {
                methods.push(self.method_decl(false, false)?);
            } else {
                let found = describe(self.peek());
                return self.error(format!("expected `fn` or `law` in trait, found {found}"));
            }
        }
        Ok(TraitDecl { name, generics, assoc, methods, laws, span: start.to(self.prev_span()) })
    }

    fn impl_decl(&mut self) -> P<ImplDecl> {
        let start = self.expect(&Tok::Impl)?;
        let generics = self.generics()?;
        let first = self.ty()?;
        let mut trait_args = Vec::new();
        let (trait_name, target) = if self.eat(&Tok::For) {
            let tn = match &first.kind {
                TypeKind::Named(n, a) => {
                    trait_args = a.clone();
                    (n.clone(), first.span)
                }
                _ => return self.error("expected a trait name before `for`"),
            };
            (Some(tn), self.ty()?)
        } else {
            (None, first)
        };
        self.expect(&Tok::LBrace)?;
        let mut methods = Vec::new();
        let mut assoc = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            if self.at(&Tok::Type) {
                let ts = self.bump().span;
                let (an, _) = self.ident()?;
                self.expect(&Tok::Eq)?;
                let t = self.ty()?;
                assoc.push((an, t, ts.to(self.prev_span())));
                continue;
            }
            let mut level = None;
            if self.at(&Tok::At) {
                let sp = self.span();
                let (l, laws) = self.level()?;
                if laws {
                    return self.error("`@proved(laws)` applies to modules and trait impls");
                }
                // The verifier takes a trait impl's level from the trait's contracts and laws.
                if trait_name.is_some() {
                    self.diags.push(Diagnostic::new("M0010", sp, "`@total` and `@proved` do not apply to methods of a trait impl"));
                }
                level = Some(l);
                self.skip_nl();
            }
            let is_pub = self.eat(&Tok::Pub);
            let mut f = self.method_decl(is_pub, true)?;
            f.level = level;
            methods.push(f);
        }
        Ok(ImplDecl { generics, trait_name, trait_args, assoc, target, methods, laws: false, span: start.to(self.prev_span()) })
    }

    fn test_decl(&mut self) -> P<TestDecl> {
        let start = self.expect(&Tok::Test)?;
        let name = match self.peek().clone() {
            Tok::Str(parts) => {
                self.bump();
                parts.iter().map(|p| if let StrPart::Lit(s) = p { s.as_str() } else { "" }).collect::<String>()
            }
            t => return self.error(format!("expected a test name string, found {}", describe(&t))),
        };
        let body = self.block()?;
        Ok(TestDecl { name, body, span: start.to(self.prev_span()) })
    }

    fn actor(&mut self) -> P<ActorDecl> {
        let start = self.expect(&Tok::Actor)?;
        let (name, _) = self.ident()?;
        self.expect(&Tok::LBrace)?;
        let (mut fields, mut invariants, mut handlers) = (Vec::new(), Vec::new(), Vec::new());
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            match self.peek() {
                Tok::Var => {
                    let fs = self.bump().span;
                    let (fname, _) = self.ident()?;
                    let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
                    self.expect(&Tok::Eq)?;
                    let init = self.expr()?;
                    fields.push(ActorField { name: fname, ty, init, span: fs.to(self.prev_span()) });
                }
                Tok::Invariant => {
                    self.bump();
                    invariants.push(self.expr()?);
                }
                Tok::On => {
                    let hs = self.bump().span;
                    let (hname, hspan) = self.ident()?;
                    let params = self.plain_params("an actor's handler")?;
                    handlers.push(self.fn_rest(hs, hname, hspan, Vec::new(), params, false, true)?);
                }
                t => {
                    let d = describe(t);
                    return self.error(format!("expected `var`, `invariant` or `on` in actor, found {d}"));
                }
            }
        }
        Ok(ActorDecl { name, fields, invariants, handlers, span: start.to(self.prev_span()) })
    }

    // ----- types -----
    fn ty(&mut self) -> P<TypeExpr> {
        let start = self.span();
        match self.peek().clone() {
            Tok::LParen => {
                self.bump();
                let mut ts = Vec::new();
                let mut trailing_comma = false;
                while !self.at(&Tok::RParen) {
                    ts.push(self.ty()?);
                    trailing_comma = self.eat(&Tok::Comma);
                    if !trailing_comma {
                        break;
                    }
                }
                self.expect(&Tok::RParen)?;
                let span = start.to(self.prev_span());
                if ts.len() == 1 && !trailing_comma {
                    return Ok(ts.pop().unwrap());
                }
                Ok(TypeExpr { kind: TypeKind::Tuple(ts), span })
            }
            Tok::Fn => {
                self.bump();
                self.expect(&Tok::LParen)?;
                let mut ps = Vec::new();
                while !self.at(&Tok::RParen) {
                    // `inout T`: written as a type applied to `T`, under a keyword's name.
                    let start = self.span();
                    let inout = self.eat(&Tok::Inout);
                    let t = self.ty()?;
                    ps.push(match inout {
                        true => TypeExpr { kind: TypeKind::Named("inout".into(), vec![t]), span: start.to(self.prev_span()) },
                        false => t,
                    });
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RParen)?;
                let ret = if self.eat(&Tok::Arrow) {
                    self.ty()?
                } else {
                    TypeExpr { kind: TypeKind::Tuple(Vec::new()), span: self.prev_span() }
                };
                Ok(TypeExpr { kind: TypeKind::Fn(ps, Box::new(ret)), span: start.to(self.prev_span()) })
            }
            Tok::Ident(_) if *self.peek_at(1) == Tok::Bang => {
                let u = self.macro_use()?;
                Ok(TypeExpr { kind: TypeKind::Macro(Box::new(u)), span: start.to(self.prev_span()) })
            }
            Tok::Ident(name) if name == "dyn" && matches!(self.peek_at(1), Tok::Ident(t) if t.starts_with(|c: char| c.is_ascii_uppercase())) => {
                self.bump();
                let tr = self.trait_ref()?;
                Ok(TypeExpr { kind: TypeKind::Dyn(tr), span: start.to(self.prev_span()) })
            }
            Tok::Ident(name) => {
                self.bump();
                let mut name = name;
                if *self.peek() == Tok::Dot {
                    if let Tok::Ident(an) = self.peek_at(1).clone() {
                        if an.starts_with(|c: char| c.is_ascii_uppercase()) {
                            self.bump();
                            self.bump();
                            name = format!("{name}.{an}");
                        }
                    }
                }
                let mut args = Vec::new();
                if self.eat(&Tok::LBracket) {
                    while !self.at(&Tok::RBracket) {
                        args.push(self.ty()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(&Tok::RBracket)?;
                }
                Ok(TypeExpr { kind: TypeKind::Named(name, args), span: start.to(self.prev_span()) })
            }
            t => self.error(format!("expected a type, found {}", describe(&t))),
        }
    }

    // ----- statements -----
    fn block(&mut self) -> P<Expr> {
        let start = self.expect(&Tok::LBrace)?;
        let stmts = self.block_body()?;
        Ok(self.mk(ExprKind::Block(stmts), start.to(self.prev_span())))
    }

    /// Statements up to and including the closing `}` (the `{` is already consumed).
    fn block_body(&mut self) -> P<Vec<Stmt>> {
        let mut stmts = Vec::new();
        loop {
            self.skip_nl();
            if self.eat(&Tok::RBrace) {
                break;
            }
            if self.at(&Tok::Eof) {
                return self.error("expected `}` before end of file");
            }
            stmts.push(self.stmt()?);
            if !matches!(self.peek(), Tok::Newline | Tok::RBrace) {
                let found = describe(self.peek());
                return self.error(format!("expected end of statement, found {found}"));
            }
        }
        Ok(stmts)
    }

    fn stmt(&mut self) -> P<Stmt> {
        let start = self.span();
        let kind = match self.peek() {
            Tok::Let | Tok::Var => {
                let mutable = self.bump().tok == Tok::Var;
                let pat = self.pattern()?;
                let ty = if self.eat(&Tok::Colon) { Some(self.ty()?) } else { None };
                let value = if self.eat(&Tok::Eq) {
                    self.skip_nl();
                    Some(self.expr()?)
                } else {
                    None
                };
                StmtKind::Let { pat, ty, value, mutable }
            }
            Tok::Assert => {
                self.bump();
                StmtKind::Assert(self.expr()?)
            }
            _ => {
                let e = self.expr()?;
                match self.assign_op() {
                    Some(op) => {
                        self.bump();
                        self.skip_nl();
                        let value = self.expr()?;
                        StmtKind::Assign { target: e, op, value }
                    }
                    None => StmtKind::Expr(e),
                }
            }
        };
        Ok(Stmt { kind, span: start.to(self.prev_span()) })
    }

    /// `=` or a compound assignment at the next token, with its operator.
    fn assign_op(&self) -> Option<Option<BinOp>> {
        match self.peek() {
            Tok::Eq => Some(None),
            Tok::PlusEq => Some(Some(BinOp::Add)),
            Tok::MinusEq => Some(Some(BinOp::Sub)),
            Tok::StarEq => Some(Some(BinOp::Mul)),
            Tok::SlashEq => Some(Some(BinOp::Div)),
            Tok::PercentEq => Some(Some(BinOp::Rem)),
            _ => None,
        }
    }

    /// The body of a `match` or `select` arm or of `fn(x) =>`: an expression, or one assignment or
    /// `assert`.
    fn arm_body(&mut self) -> P<Expr> {
        let start = self.span();
        if self.at(&Tok::Assert) {
            let stmt = self.stmt()?;
            return Ok(self.mk(ExprKind::Block(vec![stmt]), start.to(self.prev_span())));
        }
        let e = self.expr()?;
        let Some(op) = self.assign_op() else { return Ok(e) };
        self.bump();
        self.skip_nl();
        let value = self.expr()?;
        let span = start.to(self.prev_span());
        let stmt = Stmt { kind: StmtKind::Assign { target: e, op, value }, span };
        Ok(self.mk(ExprKind::Block(vec![stmt]), span))
    }

    // ----- patterns -----
    /// `p | q | ...` or one pattern.
    fn pattern(&mut self) -> P<Pattern> {
        let first = self.pattern_one()?;
        if !self.at(&Tok::Bar) {
            return Ok(first);
        }
        let start = first.span;
        let mut alts = Vec::new();
        let mut next = first;
        loop {
            // `(a | b) | c` is `a | b | c`.
            match next.kind {
                PatKind::Or(ps) => alts.extend(ps),
                _ => alts.push(next),
            }
            if !self.eat(&Tok::Bar) {
                break;
            }
            next = self.pattern_one()?;
        }
        Ok(Pattern { id: self.nid(), kind: PatKind::Or(alts), span: start.to(self.prev_span()) })
    }

    fn pattern_one(&mut self) -> P<Pattern> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Ident(s) if s == "_" => {
                self.bump();
                PatKind::Wild
            }
            Tok::Ident(_) if *self.peek_at(1) == Tok::Bang => PatKind::Macro(self.macro_use()?),
            Tok::Ident(s) if s.chars().next().is_some_and(|c| c.is_uppercase()) => {
                self.bump();
                let (qual, name) = if self.eat(&Tok::Dot) { (Some(s), self.ident()?.0) } else { (None, s) };
                let (mut fields, mut positional, mut rest) = (Vec::new(), Vec::new(), false);
                if self.eat(&Tok::LParen) {
                    self.skip_nl();
                    while !self.at(&Tok::RParen) {
                        if self.eat(&Tok::DotDot) {
                            rest = true;
                        } else if matches!(self.peek(), Tok::Ident(_)) && *self.peek_at(1) == Tok::Colon {
                            let (fname, fspan) = self.ident()?;
                            self.bump();
                            let pat = self.pattern()?;
                            fields.push(PatField { name: fname, span: fspan, pat });
                        } else {
                            positional.push(self.pattern()?);
                        }
                        self.skip_nl();
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                        self.skip_nl();
                    }
                    self.expect(&Tok::RParen)?;
                }
                PatKind::Variant { qual, name, fields, positional, rest }
            }
            Tok::Ident(s) => {
                self.bump();
                PatKind::Bind(s)
            }
            Tok::Int(_) | Tok::Minus => {
                let lo = self.signed_int()?;
                if self.eat(&Tok::DotDotEq) {
                    PatKind::Range(lo, self.signed_int()?)
                } else if self.eat(&Tok::DotDotLt) {
                    PatKind::Range(lo, self.signed_int()? - 1)
                } else {
                    PatKind::Int(lo)
                }
            }
            Tok::Str(parts) => {
                self.bump();
                let mut s = String::new();
                for p in parts {
                    match p {
                        StrPart::Lit(l) => s.push_str(&l),
                        StrPart::Expr(_) => return self.error("string patterns cannot contain interpolation"),
                    }
                }
                PatKind::Str(s)
            }
            Tok::True => {
                self.bump();
                PatKind::Bool(true)
            }
            Tok::False => {
                self.bump();
                PatKind::Bool(false)
            }
            Tok::LParen => {
                self.bump();
                let mut ps = Vec::new();
                while !self.at(&Tok::RParen) {
                    ps.push(self.pattern()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RParen)?;
                if ps.len() == 1 {
                    return Ok(ps.pop().unwrap());
                }
                PatKind::Tuple(ps)
            }
            _ => {
                self.expected("a pattern")?;
                return Err(());
            }
        };
        Ok(Pattern { id: self.nid(), kind, span: start.to(self.prev_span()) })
    }

    // ----- expressions -----
    fn expr(&mut self) -> P<Expr> {
        let mut lhs = self.or_expr()?;
        while self.eat(&Tok::Pipe) {
            self.skip_nl();
            let rhs = self.unary()?;
            lhs = self.pipe_insert(rhs, lhs)?;
        }
        if self.at(&Tok::Bar) {
            return self.error("`|` separates the alternatives of a pattern; between `Bool` values write `or`, between integers `a.bit_or(b)`");
        }
        Ok(lhs)
    }

    /// Desugar `lhs |> rhs`: insert `lhs` as the first argument of the first call in `rhs`.
    fn pipe_insert(&mut self, rhs: Expr, lhs: Expr) -> P<Expr> {
        let Expr { id, kind, span } = rhs;
        let first = |v: Expr| Arg { name: None, inout: false, value: v };
        let is_head = |e: &Expr| matches!(e.kind, ExprKind::Ident(_));
        let kind = match kind {
            ExprKind::Call { callee, mut args, .. } if is_head(&callee) => {
                args.insert(0, first(lhs));
                ExprKind::Call { callee, args, piped: true }
            }
            ExprKind::Call { callee, args, piped } => ExprKind::Call { callee: Box::new(self.pipe_insert(*callee, lhs)?), args, piped },
            ExprKind::MethodCall { recv, name, name_span, mut args } if is_head(&recv) => {
                args.insert(0, first(lhs));
                ExprKind::MethodCall { recv, name, name_span, args }
            }
            ExprKind::MethodCall { recv, name, name_span, args } => {
                ExprKind::MethodCall { recv: Box::new(self.pipe_insert(*recv, lhs)?), name, name_span, args }
            }
            ExprKind::Field { recv, name, name_span } if is_head(&recv) => {
                let callee = Expr { id, kind: ExprKind::Field { recv, name, name_span }, span };
                return Ok(self.mk(ExprKind::Call { callee: Box::new(callee), args: vec![first(lhs)], piped: false }, span));
            }
            ExprKind::Field { recv, name, name_span } => ExprKind::Field { recv: Box::new(self.pipe_insert(*recv, lhs)?), name, name_span },
            ExprKind::Try(inner) => ExprKind::Try(Box::new(self.pipe_insert(*inner, lhs)?)),
            ExprKind::Index { recv, index } => ExprKind::Index { recv: Box::new(self.pipe_insert(*recv, lhs)?), index },
            ExprKind::Ident(n) => {
                let callee = Expr { id, kind: ExprKind::Ident(n), span };
                return Ok(self.mk(ExprKind::Call { callee: Box::new(callee), args: vec![first(lhs)], piped: true }, span));
            }
            _ => {
                self.diags.push(Diagnostic::new("M0010", span, "the right side of `|>` must be a call such as `f(...)` or `x.m(...)`"));
                return Err(());
            }
        };
        Ok(Expr { id, kind, span })
    }

    fn bin(&mut self, op: BinOp, l: Expr, r: Expr) -> Expr {
        let span = l.span.to(r.span);
        self.mk(ExprKind::Binary(op, Box::new(l), Box::new(r)), span)
    }

    fn or_expr(&mut self) -> P<Expr> {
        let mut l = self.and_expr()?;
        while self.eat(&Tok::Or) {
            self.skip_nl();
            let r = self.and_expr()?;
            l = self.bin(BinOp::Or, l, r);
        }
        Ok(l)
    }

    fn and_expr(&mut self) -> P<Expr> {
        let mut l = self.not_expr()?;
        while self.eat(&Tok::And) {
            self.skip_nl();
            let r = self.not_expr()?;
            l = self.bin(BinOp::And, l, r);
        }
        Ok(l)
    }

    fn not_expr(&mut self) -> P<Expr> {
        if self.at(&Tok::Not) {
            let start = self.bump().span;
            let e = self.not_expr()?;
            let span = start.to(e.span);
            return Ok(self.mk(ExprKind::Unary(UnOp::Not, Box::new(e)), span));
        }
        self.cmp_expr()
    }

    fn cmp_op(&self) -> Option<BinOp> {
        Some(match self.peek() {
            Tok::EqEq => BinOp::Eq,
            Tok::NotEq => BinOp::Ne,
            Tok::Lt => BinOp::Lt,
            Tok::Le => BinOp::Le,
            Tok::Gt => BinOp::Gt,
            Tok::Ge => BinOp::Ge,
            _ => return None,
        })
    }

    fn cmp_expr(&mut self) -> P<Expr> {
        let l = self.range_expr()?;
        if let Some(op) = self.cmp_op() {
            self.bump();
            self.skip_nl();
            let r = self.range_expr()?;
            if self.cmp_op().is_some() {
                let sp = self.span();
                self.diags.push(Diagnostic::new("M0011", sp, "comparisons cannot be chained; use `and`, e.g. `a < b and b < c`"));
                return Err(());
            }
            return Ok(self.bin(op, l, r));
        }
        Ok(l)
    }

    fn range_expr(&mut self) -> P<Expr> {
        let lo = self.add_expr()?;
        let inclusive = match self.peek() {
            Tok::DotDotEq => true,
            Tok::DotDotLt => false,
            _ => return Ok(lo),
        };
        self.bump();
        let hi = self.add_expr()?;
        let span = lo.span.to(hi.span);
        Ok(self.mk(ExprKind::Range { lo: Box::new(lo), hi: Box::new(hi), inclusive }, span))
    }

    fn add_expr(&mut self) -> P<Expr> {
        let mut l = self.mul_expr()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                Tok::PlusWrap => BinOp::AddWrap,
                Tok::MinusWrap => BinOp::SubWrap,
                Tok::PlusSat => BinOp::AddSat,
                Tok::MinusSat => BinOp::SubSat,
                _ => break,
            };
            self.bump();
            self.skip_nl();
            let r = self.mul_expr()?;
            l = self.bin(op, l, r);
        }
        Ok(l)
    }

    fn mul_expr(&mut self) -> P<Expr> {
        let mut l = self.cast_expr()?;
        loop {
            let op = match self.peek() {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                Tok::Percent => BinOp::Rem,
                Tok::StarWrap => BinOp::MulWrap,
                Tok::StarSat => BinOp::MulSat,
                _ => break,
            };
            self.bump();
            self.skip_nl();
            let r = self.cast_expr()?;
            l = self.bin(op, l, r);
        }
        Ok(l)
    }

    /// `e as dyn Trait`: the explicit form of the coercion to a trait object. `as` is contextual
    /// and only accepted before `dyn`. It is parsed as `{ let <as dyn>: dyn Trait = e; <as dyn> }`
    /// (see `ast::as_dyn`), so later phases see an ordinary annotated `let`.
    fn cast_expr(&mut self) -> P<Expr> {
        let mut e = self.unary()?;
        while matches!(self.peek(), Tok::Ident(a) if a == "as") && matches!(self.peek_at(1), Tok::Ident(d) if d == "dyn") {
            let as_span = self.bump().span;
            let te = self.ty()?;
            let span = e.span.to(te.span);
            let pid = self.nid();
            let pat = Pattern { id: pid, kind: PatKind::Bind(AS_DYN.into()), span: as_span };
            let let_stmt = Stmt { kind: StmtKind::Let { pat, ty: Some(te), value: Some(e), mutable: false }, span };
            let tail = self.mk(ExprKind::Ident(AS_DYN.into()), as_span);
            let tail = Stmt { kind: StmtKind::Expr(tail), span: as_span };
            e = self.mk(ExprKind::Block(vec![let_stmt, tail]), span);
        }
        Ok(e)
    }

    fn unary(&mut self) -> P<Expr> {
        if self.at(&Tok::Minus) {
            let start = self.bump().span;
            let e = self.unary()?;
            let span = start.to(e.span);
            if let ExprKind::Int(n) = e.kind {
                return Ok(self.mk(ExprKind::Int(-n), span));
            }
            if let ExprKind::Float(f) = e.kind {
                return Ok(self.mk(ExprKind::Float(-f), span));
            }
            return Ok(self.mk(ExprKind::Unary(UnOp::Neg, Box::new(e)), span));
        }
        self.postfix()
    }

    fn args(&mut self) -> P<Vec<Arg>> {
        self.expect(&Tok::LParen)?;
        self.skip_nl();
        let mut args = Vec::new();
        while !self.at(&Tok::RParen) {
            let inout = self.eat(&Tok::Inout);
            let name = if matches!(self.peek(), Tok::Ident(_)) && *self.peek_at(1) == Tok::Colon {
                let n = self.ident()?;
                self.bump();
                self.skip_nl();
                Some(n)
            } else {
                None
            };
            let inout = inout || self.eat(&Tok::Inout);
            let value = self.expr()?;
            args.push(Arg { name, inout, value });
            self.skip_nl();
            if !self.eat(&Tok::Comma) {
                break;
            }
            self.skip_nl();
        }
        self.expect(&Tok::RParen)?;
        Ok(args)
    }

    /// `f[Int, List[String]](...)`: explicit type arguments after a function name. Tried only when
    /// the bracket holds CamelCase type names and is followed by `(`; otherwise it is an index.
    /// `Name[Int].f`: a type with its arguments, where a function of it follows. `NAME[I].f` can
    /// index a constant too; it stays an index until the types of the module are known.
    fn try_type_args(&mut self, callee: &Expr) -> Option<Vec<TypeExpr>> {
        let ExprKind::Ident(name) = &callee.kind else { return None };
        let of_type = name.starts_with(|c: char| c.is_ascii_uppercase());
        let camel = of_type && name.contains(|c: char| c.is_ascii_lowercase());
        let before_call = match self.peek_at(1) {
            Tok::Ident(n) if n.starts_with(|c: char| c.is_ascii_uppercase()) && n.chars().any(|c| c.is_ascii_lowercase()) => true,
            Tok::LParen | Tok::Fn => true,
            Tok::Ident(n) if camel || of_type && n.starts_with(|c: char| c.is_ascii_uppercase()) => false,
            _ => return None,
        };
        let (pos, nd, nid) = (self.pos, self.diags.len(), self.next_id);
        self.bump();
        let mut ts = Vec::new();
        let ok = loop {
            match self.ty() {
                Ok(t) => ts.push(t),
                Err(()) => break false,
            }
            if !self.eat(&Tok::Comma) {
                break self.eat(&Tok::RBracket) && (before_call && *self.peek() == Tok::LParen || of_type && *self.peek() == Tok::Dot);
            }
        };
        if ok && !(of_type && !camel && *self.peek() == Tok::Dot && ts.len() == 1 && can_index(&ts[0])) {
            return Some(ts);
        }
        self.pos = pos;
        self.diags.truncate(nd);
        self.next_id = nid;
        None
    }

    fn postfix(&mut self) -> P<Expr> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                Tok::LParen => {
                    let args = self.args()?;
                    let span = e.span.to(self.prev_span());
                    e = self.mk(ExprKind::Call { callee: Box::new(e), args, piped: false }, span);
                }
                Tok::Dot => {
                    self.bump();
                    let (name, name_span) = self.member_name()?;
                    if self.at(&Tok::LParen) {
                        let args = self.args()?;
                        let span = e.span.to(self.prev_span());
                        e = self.mk(ExprKind::MethodCall { recv: Box::new(e), name, name_span, args }, span);
                    } else {
                        let span = e.span.to(name_span);
                        e = self.mk(ExprKind::Field { recv: Box::new(e), name, name_span }, span);
                    }
                }
                Tok::LBracket => {
                    if let Some(targs) = self.try_type_args(&e) {
                        let span = e.span.to(self.prev_span());
                        e = self.mk(ExprKind::TypeArgs { callee: Box::new(e), targs }, span);
                        continue;
                    }
                    self.bump();
                    self.skip_nl();
                    let idx = self.expr()?;
                    self.skip_nl();
                    self.expect(&Tok::RBracket)?;
                    let span = e.span.to(self.prev_span());
                    e = self.mk(ExprKind::Index { recv: Box::new(e), index: Box::new(idx) }, span);
                }
                Tok::Question => {
                    let q = self.bump().span;
                    let span = e.span.to(q);
                    e = self.mk(ExprKind::Try(Box::new(e)), span);
                }
                Tok::With => {
                    self.bump();
                    self.expect(&Tok::LBrace)?;
                    let mut updates = Vec::new();
                    loop {
                        self.skip_nl();
                        if self.eat(&Tok::RBrace) {
                            break;
                        }
                        if self.eat(&Tok::LBracket) {
                            let k = self.expr()?;
                            self.expect(&Tok::RBracket)?;
                            self.expect(&Tok::Colon)?;
                            let v = self.expr()?;
                            updates.push(Update::Key(k, v));
                        } else {
                            let (n, sp) = self.ident()?;
                            self.expect(&Tok::Colon)?;
                            let v = self.expr()?;
                            updates.push(Update::Field(n, sp, v));
                        }
                        self.skip_nl();
                        if !self.eat(&Tok::Comma) {
                            self.skip_nl();
                            self.expect(&Tok::RBrace)?;
                            break;
                        }
                    }
                    let span = e.span.to(self.prev_span());
                    e = self.mk(ExprKind::With { recv: Box::new(e), updates }, span);
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn at_expr_end(&self) -> bool {
        matches!(self.peek(), Tok::Newline | Tok::RBrace | Tok::RParen | Tok::Comma | Tok::Eof | Tok::RBracket)
    }

    fn primary(&mut self) -> P<Expr> {
        let start = self.span();
        let t = self.peek().clone();
        match t {
            Tok::Int(n) => {
                self.bump();
                Ok(self.mk(ExprKind::Int(n), start))
            }
            Tok::Float(f) => {
                self.bump();
                Ok(self.mk(ExprKind::Float(f), start))
            }
            Tok::True | Tok::False => {
                self.bump();
                Ok(self.mk(ExprKind::Bool(t == Tok::True), start))
            }
            Tok::Str(parts) => {
                self.bump();
                let mut segs = Vec::new();
                for p in parts {
                    match p {
                        StrPart::Lit(s) => segs.push(StrSeg::Lit(s)),
                        StrPart::Expr(toks) => {
                            let mut sub = Parser::new(toks, self.next_id);
                            let r = sub.expr();
                            if r.is_ok() && !sub.at(&Tok::Eof) {
                                let found = describe(sub.peek());
                                let _: P<()> = sub.error(format!("expected `}}` to close interpolation, found {found}"));
                            }
                            self.next_id = sub.next_id;
                            let failed = !sub.diags.is_empty();
                            self.diags.extend(sub.diags);
                            match r {
                                Ok(e) if !failed => segs.push(StrSeg::Expr(e)),
                                _ => return Err(()),
                            }
                        }
                    }
                }
                Ok(self.mk(ExprKind::Str(segs), start))
            }
            Tok::Ident(n) if n == "channel" && *self.peek_at(1) == Tok::LBracket => {
                self.bump();
                self.bump();
                let elem = self.ty()?;
                self.expect(&Tok::RBracket)?;
                self.expect(&Tok::LParen)?;
                self.skip_nl();
                match self.ident()? {
                    (c, _) if c == "capacity" => {}
                    (c, sp) => {
                        self.diags.push(Diagnostic::new("M0010", sp, format!("expected `capacity:`, found `{c}`: every channel is bounded, e.g. `channel[Int](capacity: 16)`")));
                        return Err(());
                    }
                }
                self.expect(&Tok::Colon)?;
                let capacity = self.expr()?;
                self.skip_nl();
                self.expect(&Tok::RParen)?;
                Ok(self.mk(ExprKind::Channel { elem, capacity: Box::new(capacity) }, start.to(self.prev_span())))
            }
            Tok::Select => {
                self.bump();
                self.expect(&Tok::LBrace)?;
                let mut arms = Vec::new();
                loop {
                    self.skip_nl();
                    if self.eat(&Tok::RBrace) {
                        break;
                    }
                    let astart = self.span();
                    let kind = match self.peek().clone() {
                        Tok::Ident(n) if n == "after" && !matches!(self.peek_at(1), Tok::Ident(f) if f == "from") => {
                            self.bump();
                            SelectKind::After(self.expr()?)
                        }
                        Tok::Ident(n) if n == "closed" && *self.peek_at(1) == Tok::FatArrow => {
                            self.bump();
                            SelectKind::Closed
                        }
                        _ => {
                            let pat = self.pattern()?;
                            if !matches!(self.peek(), Tok::Ident(f) if f == "from") {
                                let found = describe(self.peek());
                                return self.error(format!("expected `from` in a select arm (`x from rx => ...`), found {found}"));
                            }
                            self.bump();
                            SelectKind::Recv { pat, chan: self.expr()? }
                        }
                    };
                    self.expect(&Tok::FatArrow)?;
                    self.skip_nl();
                    let body = self.arm_body()?;
                    let span = astart.to(body.span);
                    arms.push(SelectArm { kind, body, span });
                    if !self.eat(&Tok::Comma) && !matches!(self.peek(), Tok::Newline | Tok::RBrace) {
                        let found = describe(self.peek());
                        return self.error(format!("expected a new line or `,` after select arm, found {found}"));
                    }
                }
                Ok(self.mk(ExprKind::Select { arms }, start.to(self.prev_span())))
            }
            Tok::Ident(_) if *self.peek_at(1) == Tok::Bang => {
                let u = self.macro_use()?;
                Ok(self.mk(ExprKind::MacroCall(u), start.to(self.prev_span())))
            }
            Tok::Ident(n) if n == "quote" && self.quote_ok && *self.peek_at(1) == Tok::LBrace => {
                self.bump();
                let toks = self.balanced()?;
                Ok(self.mk(ExprKind::Quote(toks), start.to(self.prev_span())))
            }
            Tok::Ident(n) => {
                self.bump();
                Ok(self.mk(ExprKind::Ident(n), start))
            }
            Tok::LParen => {
                self.bump();
                self.skip_nl();
                if self.eat(&Tok::RParen) {
                    return Ok(self.mk(ExprKind::Unit, start.to(self.prev_span())));
                }
                let mut first = self.expr()?;
                self.skip_nl();
                if self.eat(&Tok::RParen) {
                    // what is quoted in messages, alone or as part of a larger expression
                    first.span = start.to(self.prev_span());
                    return Ok(first);
                }
                let mut items = vec![first];
                while self.eat(&Tok::Comma) {
                    self.skip_nl();
                    if self.at(&Tok::RParen) {
                        break;
                    }
                    items.push(self.expr()?);
                    self.skip_nl();
                }
                self.expect(&Tok::RParen)?;
                Ok(self.mk(ExprKind::Tuple(items), start.to(self.prev_span())))
            }
            Tok::LBracket => {
                self.bump();
                self.skip_nl();
                let mut items = Vec::new();
                while !self.at(&Tok::RBracket) {
                    items.push(self.expr()?);
                    self.skip_nl();
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                    self.skip_nl();
                }
                self.expect(&Tok::RBracket)?;
                Ok(self.mk(ExprKind::List(items), start.to(self.prev_span())))
            }
            Tok::LBrace => self.block(),
            Tok::If => self.if_expr(),
            Tok::Match => {
                self.bump();
                let scrut = self.expr()?;
                self.expect(&Tok::LBrace)?;
                let mut arms = Vec::new();
                loop {
                    self.skip_nl();
                    if self.eat(&Tok::RBrace) {
                        break;
                    }
                    let pat = self.pattern()?;
                    let guard = if self.eat(&Tok::If) { Some(self.expr()?) } else { None };
                    self.expect(&Tok::FatArrow)?;
                    self.skip_nl();
                    let body = self.arm_body()?;
                    let span = pat.span.to(body.span);
                    arms.push(Arm { pat, guard, body, span });
                    if !self.eat(&Tok::Comma) && !matches!(self.peek(), Tok::Newline | Tok::RBrace) {
                        let found = describe(self.peek());
                        return self.error(format!("expected a new line or `,` after match arm, found {found}"));
                    }
                }
                Ok(self.mk(ExprKind::Match { scrut: Box::new(scrut), arms }, start.to(self.prev_span())))
            }
            Tok::Fn => {
                self.bump();
                let params = self.plain_params("a function value")?;
                let ret = if self.eat(&Tok::Arrow) { Some(self.ty()?) } else { None };
                let body = if self.eat(&Tok::FatArrow) {
                    self.skip_nl();
                    self.arm_body()?
                } else if self.at(&Tok::LBrace) {
                    self.block()?
                } else {
                    let found = describe(self.peek());
                    return self.error(format!("expected `=>` or `{{` after lambda parameters, found {found}"));
                };
                Ok(self.mk(ExprKind::Lambda { params, ret, body: Box::new(body) }, start.to(self.prev_span())))
            }
            Tok::While => {
                self.bump();
                let cond = self.expr()?;
                let mut invariants = Vec::new();
                let mut decreases = None;
                loop {
                    match self.peek_past_nl() {
                        Tok::Invariant => {
                            self.skip_nl();
                            self.bump();
                            invariants.push(self.expr()?);
                        }
                        Tok::Decreases => {
                            self.skip_nl();
                            self.bump();
                            decreases = Some(Box::new(self.expr()?));
                        }
                        _ => break,
                    }
                }
                self.skip_nl();
                let body = self.block()?;
                Ok(self.mk(ExprKind::While { cond: Box::new(cond), invariants, decreases, body: Box::new(body) }, start.to(self.prev_span())))
            }
            Tok::For => {
                self.bump();
                let pat = self.pattern()?;
                self.expect(&Tok::In)?;
                let iter = self.expr()?;
                let body = self.block()?;
                Ok(self.mk(ExprKind::For { pat, iter: Box::new(iter), body: Box::new(body) }, start.to(self.prev_span())))
            }
            Tok::Loop => {
                self.bump();
                let body = self.block()?;
                Ok(self.mk(ExprKind::Loop(Box::new(body)), start.to(self.prev_span())))
            }
            Tok::Break | Tok::Return => {
                self.bump();
                let v = if self.at_expr_end() { None } else { Some(Box::new(self.expr()?)) };
                let span = start.to(self.prev_span());
                Ok(self.mk(if t == Tok::Break { ExprKind::Break(v) } else { ExprKind::Return(v) }, span))
            }
            Tok::Continue => {
                self.bump();
                Ok(self.mk(ExprKind::Continue, start))
            }
            Tok::Scope => {
                self.bump();
                self.expect(&Tok::LParen)?;
                let mut deadline = None;
                if !self.at(&Tok::RParen) {
                    let (n, sp) = self.ident()?;
                    if n != "deadline" {
                        self.diags.push(Diagnostic::new("M0010", sp, "the only scope argument is `deadline:`"));
                        return Err(());
                    }
                    self.expect(&Tok::Colon)?;
                    deadline = Some(Box::new(self.expr()?));
                }
                self.expect(&Tok::RParen)?;
                let bstart = self.expect(&Tok::LBrace)?;
                self.skip_nl();
                let param = self.ident()?;
                self.expect(&Tok::FatArrow)?;
                let stmts = self.block_body()?;
                let body = self.mk(ExprKind::Block(stmts), bstart.to(self.prev_span()));
                Ok(self.mk(ExprKind::Scope { deadline, param, body: Box::new(body) }, start.to(self.prev_span())))
            }
            Tok::Forall | Tok::Exists => {
                self.bump();
                let var = self.ident()?;
                self.expect(&Tok::In)?;
                let iter = self.expr()?;
                let body = self.block()?;
                Ok(self.mk(ExprKind::Quant { forall: t == Tok::Forall, var, iter: Box::new(iter), body: Box::new(body) }, start.to(self.prev_span())))
            }
            other => self.error(format!("expected an expression, found {}", describe(&other))),
        }
    }

    fn if_expr(&mut self) -> P<Expr> {
        let start = self.expect(&Tok::If)?;
        let cond = self.expr()?;
        let then = self.block()?;
        let els = if *self.peek_past_nl() == Tok::Else {
            self.skip_nl();
            self.bump();
            if self.at(&Tok::If) {
                Some(Box::new(self.if_expr()?))
            } else {
                Some(Box::new(self.block()?))
            }
        } else {
            None
        };
        Ok(self.mk(ExprKind::If { cond: Box::new(cond), then: Box::new(then), els }, start.to(self.prev_span())))
    }
}

/// Is this type also an expression: `N`, `N[M]`, `(N, M)`?
fn can_index(t: &TypeExpr) -> bool {
    match &t.kind {
        TypeKind::Named(_, args) => args.is_empty() || args.len() == 1 && can_index(&args[0]),
        TypeKind::Tuple(ts) => ts.iter().all(can_index),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_file;

    fn parse_ok(src: &str) -> Module {
        let mut id = 0;
        let (m, d) = parse_file(0, src, &mut id);
        assert!(d.is_empty(), "unexpected diagnostics: {d:?}");
        m
    }

    #[test]
    fn parses_tour_items() {
        let m = parse_ok(
            r#"module demo.app
import std.text.{words, lowercase}

pub fn clamp(x: Int, lo: Int, hi: Int) -> Int
  requires lo <= hi
  ensures lo <= result and result <= hi
{
  if x < lo { lo } else if x > hi { hi } else { x }
}

record Point {
  x: Float64
  y: Float64
  invariant x >= 0.0
}

enum Shape {
  Circle(center: Point, radius: Float64)
  Empty
}

type Percent = Int range 0..=100
type Even = Int where it % 2 == 0
type Meters = distinct Float64

trait Monoid {
  fn empty() -> Self
  fn combine(self, other: Self) -> Self
  law identity(a: Self) { Self.empty().combine(a) == a }
}

actor Counter {
  var n: Int = 0
  invariant n >= 0
  on bump() -> Int { n += 1; n }
}

test "pipes" {
  let xs = [3, 1, 2]
    |> sort()
    |> take(2)
  assert xs == [1, 2]
}
"#,
        );
        assert_eq!(m.name, Some(vec!["demo".into(), "app".into()]));
        assert_eq!(m.imports[0].names.len(), 2);
        assert_eq!(m.items.len(), 9);
        match &m.items[0].kind {
            ItemKind::Fn(f) => {
                assert_eq!(f.requires.len(), 1);
                assert_eq!(f.ensures.len(), 1);
                assert!(m.items[0].is_pub);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn pipeline_desugars_into_first_call() {
        let m = parse_ok("fn f() -> Int = x |> g(a: 1)?.h()\n");
        let ItemKind::Fn(f) = &m.items[0].kind else { panic!() };
        let ExprKind::MethodCall { recv, name, .. } = &f.body.as_ref().unwrap().kind else { panic!() };
        assert_eq!(name, "h");
        let ExprKind::Try(inner) = &recv.kind else { panic!() };
        let ExprKind::Call { args, piped, .. } = &inner.kind else { panic!() };
        assert!(*piped);
        assert_eq!(args.len(), 2);
        assert!(args[0].name.is_none());
    }

    #[test]
    fn recovers_at_item_boundaries() {
        let mut id = 0;
        let (m, d) = parse_file(0, "fn a() -> Int = 1 +\nfn b() -> Int = 2\nrecord R { x: }\nfn c() = 3\n", &mut id);
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(d.iter().all(|d| d.code == "M0010"));
        let names: Vec<_> = m
            .items
            .iter()
            .filter_map(|i| if let ItemKind::Fn(f) = &i.kind { Some(f.name.clone()) } else { None })
            .collect();
        assert_eq!(names, vec!["b", "c"]);
    }

    #[test]
    fn chained_comparison_is_an_error() {
        let mut id = 0;
        let (_, d) = parse_file(0, "fn f(a: Int) -> Bool = 1 < a < 3\n", &mut id);
        assert_eq!(d[0].code, "M0011");
    }

    #[test]
    fn patterns_and_scope() {
        parse_ok(
            r#"fn f(s: Shape) -> Int {
  let r = scope(deadline: 10.seconds) { s =>
    let h = s.spawn(fn() => 1)
    h.join()
  }
  match s {
    Circle(radius: r, ..) => 1
    Some(x) if x > 0 => 2
    1..=9 => 3
    (a, _) => 4
    _ => r
  }
}
"#,
        );
    }
}
