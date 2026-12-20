//! Lowering of checked Mizan to the verification IR.
//!
//! Code is lowered to a small imperative IR (`S`): assignments to IR variables, assumptions,
//! assertions that carry a proof obligation, two-way branches, loops with their invariant and
//! measure, and returns. Expressions become SMT terms (`T`); every run-time check that an
//! expression performs (overflow, division by zero, bounds, refinements, callee
//! preconditions, record invariants, termination) is emitted as an `Assert` just before the
//! expression's value is used. Contracts are lowered in *pure* mode, which emits nothing and
//! interprets integers mathematically.
use crate::prog::{q, FnInfo, Prog};
use crate::smt::{T, I64_MIN};
use mizan_check::{Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, Span};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Overflow,
    DivZero,
    Index,
    Refinement,
    Precondition,
    Postcondition,
    Invariant,
    LoopInit,
    LoopPreserve,
    MeasureBound,
    MeasureDecrease,
    Termination,
    Assert,
}

impl Kind {
    pub fn code(self) -> &'static str {
        use Kind::*;
        match self {
            Overflow => "M0901",
            DivZero => "M0902",
            Index => "M0903",
            Refinement => "M0904",
            Precondition => "M0905",
            Postcondition => "M0906",
            Invariant => "M0907",
            LoopInit | LoopPreserve => "M0908",
            MeasureBound | MeasureDecrease | Termination => "M0909",
            Assert => "M0911",
        }
    }
    pub fn name(self) -> &'static str {
        use Kind::*;
        match self {
            Overflow => "overflow",
            DivZero => "division-by-zero",
            Index => "index-bounds",
            Refinement => "refinement",
            Precondition => "precondition",
            Postcondition => "postcondition",
            Invariant => "record-invariant",
            LoopInit => "loop-invariant-entry",
            LoopPreserve => "loop-invariant-preserved",
            MeasureBound => "loop-measure-bounded",
            MeasureDecrease => "loop-measure-decreases",
            Termination => "termination",
            Assert => "assert",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Ob {
    pub kind: Kind,
    pub span: Span,
    pub msg: String,
}

pub enum S {
    Assign(String, T),
    Havoc(String),
    Assume(T),
    Assert(Ob, T),
    If(T, Vec<S>, Vec<S>),
    While(Box<Loop>),
    Return(T, Span),
}

pub struct Loop {
    pub pre: Vec<S>,
    pub cond: T,
    pub invs: Vec<(Span, String, T)>,
    pub dec: Option<(Span, String, T)>,
    pub body: Vec<S>,
    pub modified: Vec<(String, T)>,
}

pub struct FnIr {
    pub key: String,
    pub name: String,
    pub span: Span,
    pub sorts: HashMap<String, String>,
    pub params: Vec<(String, String, T)>,
    pub inout: Vec<String>,
    pub pre: Vec<T>,
    pub dec_entry: Option<T>,
    pub posts: Vec<(Ob, T)>,
    pub body: Vec<S>,
    pub display: HashMap<String, String>,
}

pub type R<X> = Result<X, ()>;

pub struct Lw<'p, 'a> {
    pub p: &'p Prog<'a>,
    cur: Option<&'p FnInfo<'a>>,
    out: Vec<S>,
    scopes: Vec<Vec<(String, T)>>,
    pub sorts: HashMap<String, String>,
    tys: HashMap<String, Ty>,
    display: HashMap<String, String>,
    used: HashMap<String, u32>,
    n: u32,
    pub diags: Vec<Diagnostic>,
    in_old: bool,
    /// Ghost functions and lemmas use mathematical integers: no overflow obligations.
    math: bool,
}

fn list_elem(t: &Ty) -> Option<Ty> {
    match t {
        Ty::List(e) => Some((**e).clone()),
        _ => None,
    }
}

impl<'p, 'a> Lw<'p, 'a> {
    pub fn new(p: &'p Prog<'a>) -> Self {
        Lw {
            p,
            cur: None,
            out: Vec::new(),
            scopes: vec![Vec::new()],
            sorts: HashMap::new(),
            tys: HashMap::new(),
            display: HashMap::new(),
            used: HashMap::new(),
            n: 0,
            diags: Vec::new(),
            in_old: false,
            math: false,
        }
    }

    // ----- helpers -----
    fn unsup<X>(&mut self, span: Span, what: impl Into<String>) -> R<X> {
        self.unsup_hint(span, what, "")
    }
    fn unsup_hint<X>(&mut self, span: Span, what: impl Into<String>, hint: &str) -> R<X> {
        let what = what.into();
        if !self.diags.iter().any(|d| d.code == "M0910" && d.span == span) {
            let hint = if hint.is_empty() { String::new() } else { format!("; {hint}") };
            self.diags.push(
                Diagnostic::new("M0910", span, format!("{what} not supported in @total/@proved code{hint}"))
                    .with_note("verified code may use Int, Bool, Unit, List, Option, Result, non-generic records and enums, refinements, while loops with invariants, and calls to such functions"),
            );
        }
        Err(())
    }
    fn ty(&self, e: &Expr) -> Ty {
        self.p.info.ann.types.get(&e.id).cloned().unwrap_or(Ty::Error)
    }
    fn res(&self, id: NodeId) -> Option<&'a Res> {
        self.p.info.ann.res.get(&id)
    }
    fn sort(&mut self, t: &Ty, span: Span) -> R<String> {
        match self.p.sort(t) {
            Ok(s) => Ok(s),
            Err(w) => self.unsup(span, w + " are"),
        }
    }
    pub fn push(&mut self) {
        self.scopes.push(Vec::new());
    }
    pub fn pop(&mut self) {
        self.scopes.pop();
    }
    pub fn bind(&mut self, n: &str, t: T) {
        self.scopes.last_mut().unwrap().push((n.to_string(), t));
    }
    fn find(&self, n: &str) -> Option<T> {
        self.scopes.iter().rev().flat_map(|s| s.iter().rev()).find(|(k, _)| k == n).map(|(_, t)| t.clone())
    }
    fn lookup(&self, n: &str) -> Option<T> {
        if self.in_old {
            if let Some(t) = self.find(&format!("old!{n}")) {
                return Some(t);
            }
        }
        self.find(n)
    }
    fn fresh_ir(&mut self, src: &str, t: &Ty, span: Span) -> R<String> {
        let s = self.sort(t, span)?;
        let k = self.used.entry(src.to_string()).or_insert(0);
        let name = if *k == 0 { src.to_string() } else { format!("{src}#{k}") };
        *k += 1;
        self.sorts.insert(name.clone(), s);
        self.tys.insert(name.clone(), t.clone());
        Ok(name)
    }
    fn temp(&mut self, t: &Ty, span: Span) -> R<String> {
        self.n += 1;
        let name = format!("t!{}", self.n);
        let s = self.sort(t, span)?;
        self.sorts.insert(name.clone(), s);
        self.tys.insert(name.clone(), t.clone());
        Ok(name)
    }
    fn bound(&mut self) -> String {
        self.n += 1;
        format!("q!{}", self.n)
    }
    fn emit(&mut self, s: S) {
        self.out.push(s);
    }
    fn check(&mut self, kind: Kind, span: Span, msg: String, goal: T) {
        if !goal.is_true() {
            self.emit(S::Assert(Ob { kind, span, msg }, goal));
        }
    }
    fn block<X>(&mut self, f: impl FnOnce(&mut Self) -> R<X>) -> R<(Vec<S>, X)> {
        let saved = std::mem::take(&mut self.out);
        let r = f(self);
        let inner = std::mem::replace(&mut self.out, saved);
        Ok((inner, r?))
    }
    fn snip(&self, sp: Span) -> String {
        self.p.snippet(sp)
    }

    // ----- type facts -----
    /// What every value of type `t` satisfies: i64 bounds, refinements, record invariants.
    pub fn facts(&mut self, t: &Ty, x: &T, span: Span) -> R<T> {
        let _ = span;
        self.facts_d(t, x, &mut Vec::new())
    }

    fn facts_d(&mut self, t: &Ty, x: &T, seen: &mut Vec<String>) -> R<T> {
        if let Some((_, base, lo, hi, pred)) = self.p.refinement(t) {
            let mut v = vec![self.facts_d(&base, x, seen)?];
            if let Some(l) = lo {
                v.push(T::le(T::int(l), x.clone()));
            }
            if let Some(h) = hi {
                v.push(T::le(x.clone(), T::int(h)));
            }
            if let Some(pr) = pred {
                self.push();
                self.bind("it", x.clone());
                let r = self.pure(pr);
                self.pop();
                v.push(r?);
            }
            return Ok(T::and(v));
        }
        let t = self.p.norm(t);
        Ok(match &t {
            Ty::Int => T::in_i64(x),
            Ty::Named(n, _) if self.p.dts.contains(n) => {
                if seen.contains(n) {
                    return Ok(T::tru());
                }
                seen.push(n.clone());
                let mut v = Vec::new();
                if let Some(r) = self.p.records.get(n).copied() {
                    let sels: Vec<(String, T)> = r.fields.iter().map(|f| (f.name.clone(), T::app(q(&format!("{n}.{}", f.name)), vec![x.clone()]))).collect();
                    for (f, (_, s)) in r.fields.iter().zip(&sels) {
                        let ft = crate::prog::te_to_ty(&f.ty, &[], None);
                        v.push(self.facts_d(&ft, s, seen)?);
                    }
                    self.push();
                    for (f, s) in &sels {
                        self.bind(f, s.clone());
                    }
                    let mut invs = Vec::new();
                    for inv in &r.invariants {
                        match self.pure(inv) {
                            Ok(t) => invs.push(t),
                            Err(()) => {
                                self.pop();
                                seen.pop();
                                return Err(());
                            }
                        }
                    }
                    self.pop();
                    v.extend(invs);
                } else if let Some(e) = self.p.enums.get(n).copied() {
                    for var in &e.variants {
                        let mut fv = Vec::new();
                        for f in &var.fields {
                            let ft = crate::prog::te_to_ty(&f.ty, &[], None);
                            let s = T::app(q(&format!("{}.{}", var.name, f.name)), vec![x.clone()]);
                            fv.push(self.facts_d(&ft, &s, seen)?);
                        }
                        v.push(T::imp(T::app(format!("(_ is {})", q(&var.name)), vec![x.clone()]), T::and(fv)));
                    }
                }
                seen.pop();
                T::and(v)
            }
            Ty::Option(a) => {
                let f = self.facts_d(a, &T::app("Some.value", vec![x.clone()]), seen)?;
                T::imp(T::app("(_ is Some)", vec![x.clone()]), f)
            }
            Ty::Result(a, b) => {
                let fa = self.facts_d(a, &T::app("Ok.value", vec![x.clone()]), seen)?;
                let fb = self.facts_d(b, &T::app("Err.error", vec![x.clone()]), seen)?;
                T::and(vec![T::imp(T::app("(_ is Ok)", vec![x.clone()]), fa), T::imp(T::app("(_ is Err)", vec![x.clone()]), fb)])
            }
            Ty::List(a) => {
                let k = self.bound();
                let len = T::app("seq.len", vec![x.clone()]);
                let f = self.facts_d(a, &T::app("seq.nth", vec![x.clone(), T::var(&k)]), seen)?;
                let len_ok = T::le(len.clone(), T::atom(crate::smt::I64_MAX));
                if f.is_true() {
                    len_ok
                } else {
                    let guard = T::and(vec![T::le(T::int(0), T::var(&k)), T::lt(T::var(&k), len)]);
                    T::and(vec![len_ok, T::Quant(true, vec![k], Box::new(T::imp(guard, f)))])
                }
            }
            _ => T::tru(),
        })
    }

    // ----- constructors, selectors, patterns -----
    fn ctor(&mut self, enum_name: &str, variant: &str, args: Vec<T>, e: &Expr) -> R<T> {
        if enum_name == "Option" || enum_name == "Result" {
            let s = self.sort(&self.ty(e), e.span)?;
            let c = format!("(as {variant} {s})");
            return Ok(if args.is_empty() { T::Atom(c) } else { T::App(c, args) });
        }
        if !self.p.dts.contains(enum_name) {
            return self.unsup(e.span, format!("enum `{enum_name}` (generic or with unsupported fields) is"));
        }
        Ok(if args.is_empty() { T::atom(q(variant)) } else { T::app(q(variant), args) })
    }

    fn variant_fields(&self, name: &str, scrut: &Ty) -> Option<(String, Vec<(String, Ty)>)> {
        let st = self.p.root(scrut);
        match (name, &st) {
            ("Some", Ty::Option(a)) => Some(("Some".into(), vec![("value".into(), (**a).clone())])),
            ("None", Ty::Option(_)) => Some(("None".into(), vec![])),
            ("Ok", Ty::Result(a, _)) => Some(("Ok".into(), vec![("value".into(), (**a).clone())])),
            ("Err", Ty::Result(_, b)) => Some(("Err".into(), vec![("error".into(), (**b).clone())])),
            _ => {
                let en = self.p.variants.get(name)?;
                let d = self.p.enums.get(en)?;
                let v = d.variants.iter().find(|v| v.name == name)?;
                Some((q(name), v.fields.iter().map(|f| (f.name.clone(), crate::prog::te_to_ty(&f.ty, &[], None))).collect()))
            }
        }
    }

    fn sel(ctor: &str, field: &str) -> String {
        match ctor {
            "Some" | "Ok" => format!("{ctor}.value"),
            "Err" => "Err.error".into(),
            c => q(&format!("{}.{field}", c.trim_matches('|'))),
        }
    }

    #[allow(clippy::type_complexity)]
    fn pattern(&mut self, pat: &Pattern, x: &T, ty: &Ty) -> R<(T, Vec<(String, T)>)> {
        Ok(match &pat.kind {
            PatKind::Wild => (T::tru(), vec![]),
            PatKind::Bind(n) => (T::tru(), vec![(n.clone(), x.clone())]),
            PatKind::Int(n) => (T::eq(x.clone(), T::int(*n)), vec![]),
            PatKind::Bool(b) => (T::eq(x.clone(), T::atom(b.to_string())), vec![]),
            PatKind::Range(a, b) => (T::and(vec![T::le(T::int(*a), x.clone()), T::le(x.clone(), T::int(*b))]), vec![]),
            PatKind::Str(_) => return self.unsup(pat.span, "string patterns are"),
            PatKind::Tuple(_) => return self.unsup(pat.span, "tuple patterns are"),
            PatKind::Variant { name, fields, positional, .. } => {
                let Some((ctor, fts)) = self.variant_fields(name, ty) else {
                    return self.unsup(pat.span, format!("matching `{name}` here is"));
                };
                let mut tests = vec![T::app(format!("(_ is {ctor})"), vec![x.clone()])];
                let mut binds = Vec::new();
                let mut subs: Vec<(usize, &Pattern)> = positional.iter().enumerate().collect();
                for pf in fields {
                    if let Some(i) = fts.iter().position(|(n, _)| *n == pf.name) {
                        subs.push((i, &pf.pat));
                    }
                }
                for (i, sp) in subs {
                    let Some((fname, fty)) = fts.get(i).cloned() else { continue };
                    let sub = T::app(Self::sel(&ctor, &fname), vec![x.clone()]);
                    let (t, b) = self.pattern(sp, &sub, &fty)?;
                    tests.push(t);
                    binds.extend(b);
                }
                (T::and(tests), binds)
            }
        })
    }

    /// Order call or constructor arguments by parameter. `offset` positional slots are
    /// already taken (the receiver of a method).
    fn arrange<'e>(&mut self, names: &[String], args: &'e [Arg], offset: usize, span: Span) -> R<Vec<Option<&'e Arg>>> {
        let mut slots: Vec<Option<&Arg>> = vec![None; names.len()];
        for (i, a) in args.iter().enumerate() {
            let idx = match &a.name {
                Some((n, _)) => names.iter().position(|x| x == n),
                None => Some(offset + i),
            };
            match idx {
                Some(j) if j < slots.len() => slots[j] = Some(a),
                _ => return self.unsup(span, "this argument list is"),
            }
        }
        Ok(slots)
    }

    fn construct(&mut self, e: &Expr, args: &[Arg], code: bool) -> R<T> {
        match self.res(e.id) {
            Some(Res::Record(name)) => {
                let Some(r) = self.p.records.get(name).copied() else { return self.unsup(e.span, "this constructor is") };
                self.sort(&self.ty(e), e.span)?;
                let names: Vec<String> = r.fields.iter().map(|f| f.name.clone()).collect();
                let slots = self.arrange(&names, args, 0, e.span)?;
                let mut vals = Vec::new();
                for s in slots {
                    let Some(a) = s else { return self.unsup(e.span, "a constructor with missing fields is") };
                    vals.push(if code { self.expr(&a.value)? } else { self.pure(&a.value)? });
                }
                if code {
                    self.record_invariants(name, &vals, e.span)?;
                }
                Ok(T::app(q(&format!("{name}.new")), vals))
            }
            Some(Res::Variant { enum_name, variant }) => {
                let ety = self.ty(e);
                let Some((_, fts)) = self.variant_fields(variant, &ety) else { return self.unsup(e.span, "this constructor is") };
                let names: Vec<String> = fts.iter().map(|(n, _)| n.clone()).collect();
                let slots = self.arrange(&names, args, 0, e.span)?;
                let mut vals = Vec::new();
                for s in slots {
                    let Some(a) = s else { return self.unsup(e.span, "a constructor with missing fields is") };
                    vals.push(if code { self.expr(&a.value)? } else { self.pure(&a.value)? });
                }
                self.ctor(enum_name, variant, vals, e)
            }
            _ => self.unsup(e.span, "this call is"),
        }
    }

    fn record_invariants(&mut self, name: &str, vals: &[T], span: Span) -> R<()> {
        let r = self.p.records[name];
        if r.invariants.is_empty() {
            return Ok(());
        }
        self.push();
        for (f, v) in r.fields.iter().zip(vals) {
            self.bind(&f.name, v.clone());
        }
        let mut goals = Vec::new();
        for inv in &r.invariants {
            match self.pure(inv) {
                Ok(t) => goals.push((inv.span, t)),
                Err(()) => {
                    self.pop();
                    return Err(());
                }
            }
        }
        self.pop();
        for (isp, g) in goals {
            let msg = format!("invariant of `{name}` may not hold: `{}`", self.snip(isp));
            self.check(Kind::Invariant, span, msg, g);
        }
        Ok(())
    }

    fn record_of(&mut self, t: &Ty, span: Span) -> R<&'a RecordDecl> {
        match self.p.root(t) {
            Ty::Named(n, _) if self.p.dts.contains(&n) && self.p.records.contains_key(&n) => Ok(self.p.records[&n]),
            other => self.unsup(span, format!("field access on `{other}` is")),
        }
    }

    // ----- arithmetic -----
    fn binop(&mut self, op: BinOp, a: T, b: T, code: bool, span: Span) -> R<T> {
        use BinOp::*;
        let ov = code && !self.math;
        Ok(match op {
            Add | Sub | Mul => {
                let r = T::app(op.symbol(), vec![a, b]);
                if ov {
                    let msg = format!("`{}` may overflow Int", self.snip(span));
                    self.check(Kind::Overflow, span, msg, T::in_i64(&r));
                }
                r
            }
            Div | Rem => {
                if code {
                    let msg = format!("`{}` may divide by zero", self.snip(span));
                    self.check(Kind::DivZero, span, msg, T::app("distinct", vec![b.clone(), T::int(0)]));
                    if ov {
                        let msg = format!("`{}` may overflow Int (minimum divided by -1)", self.snip(span));
                        let bad = T::and(vec![T::eq(a.clone(), T::atom(I64_MIN)), T::eq(b.clone(), T::int(-1))]);
                        self.check(Kind::Overflow, span, msg, T::negate(bad));
                    }
                }
                T::app(if op == Div { "tdiv" } else { "trem" }, vec![a, b])
            }
            AddWrap => T::app("wrap64", vec![T::app("+", vec![a, b])]),
            SubWrap => T::app("wrap64", vec![T::app("-", vec![a, b])]),
            MulWrap => T::app("wrap64", vec![T::app("*", vec![a, b])]),
            Eq => T::eq(a, b),
            Ne => T::app("distinct", vec![a, b]),
            Lt | Le | Gt | Ge => T::app(op.symbol(), vec![a, b]),
            And => T::and(vec![a, b]),
            Or => T::or(a, b),
        })
    }

    // ----- pure mode (contracts, ghost definitions) -----
    pub fn pure(&mut self, e: &Expr) -> R<T> {
        match &e.kind {
            ExprKind::Int(n) => Ok(T::int(*n)),
            ExprKind::Bool(b) => Ok(T::atom(b.to_string())),
            ExprKind::Unit => Ok(T::unit()),
            ExprKind::Ident(n) => match self.lookup(n) {
                Some(t) => Ok(t),
                None => match self.res(e.id) {
                    Some(Res::Variant { enum_name, variant }) => self.ctor(enum_name, variant, vec![], e),
                    _ => self.unsup(e.span, format!("the name `{n}` here is")),
                },
            },
            ExprKind::Unary(UnOp::Neg, x) => Ok(T::app("-", vec![self.pure(x)?])),
            ExprKind::Unary(UnOp::Not, x) => Ok(T::negate(self.pure(x)?)),
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.pure(a)?, self.pure(b)?);
                self.binop(*op, a, b, false, e.span)
            }
            ExprKind::If { cond, then, els } => {
                let c = self.pure(cond)?;
                let t = self.pure(then)?;
                let f = match els {
                    Some(x) => self.pure(x)?,
                    None => T::unit(),
                };
                Ok(T::app("ite", vec![c, t, f]))
            }
            ExprKind::Match { scrut, arms } => {
                let s = self.pure(scrut)?;
                let st = self.ty(scrut);
                let mut acc: Option<T> = None;
                for arm in arms.iter().rev() {
                    let (test, binds) = self.pattern(&arm.pat, &s, &st)?;
                    self.push();
                    for (n, t) in binds {
                        self.bind(&n, t);
                    }
                    let body = self.pure(&arm.body);
                    let g = arm.guard.as_ref().map(|g| self.pure(g));
                    self.pop();
                    let body = body?;
                    let cond = T::and(vec![test, g.transpose()?.unwrap_or(T::tru())]);
                    acc = Some(match acc {
                        None => body,
                        Some(rest) => T::app("ite", vec![cond, body, rest]),
                    });
                }
                Ok(acc.unwrap_or(T::unit()))
            }
            ExprKind::Block(stmts) => {
                self.push();
                let mut last = T::unit();
                for s in stmts {
                    match &s.kind {
                        StmtKind::Let { pat, value: Some(v), mutable: false, .. } => {
                            let t = self.pure(v);
                            let t = match t {
                                Ok(t) => t,
                                Err(()) => {
                                    self.pop();
                                    return Err(());
                                }
                            };
                            match &pat.kind {
                                PatKind::Bind(n) => self.bind(n, t),
                                PatKind::Wild => {}
                                _ => {
                                    self.pop();
                                    return self.unsup(pat.span, "destructuring `let` in a contract is");
                                }
                            }
                            last = T::unit();
                        }
                        StmtKind::Expr(x) => match self.pure(x) {
                            Ok(t) => last = t,
                            Err(()) => {
                                self.pop();
                                return Err(());
                            }
                        },
                        _ => {
                            self.pop();
                            return self.unsup(s.span, "this statement in a contract or ghost definition is");
                        }
                    }
                }
                self.pop();
                Ok(last)
            }
            ExprKind::Call { callee, args, .. } => {
                if matches!(self.res(e.id), Some(Res::Builtin(b)) if b == "old") {
                    let prev = std::mem::replace(&mut self.in_old, true);
                    let r = self.pure(&args[0].value);
                    self.in_old = prev;
                    return r;
                }
                match self.res(e.id) {
                    Some(Res::Record(_)) | Some(Res::Variant { .. }) => self.construct(e, args, false),
                    Some(r @ (Res::Fn { .. } | Res::Method { trait_name: None, .. })) => {
                        let key = Prog::callee_key(r).unwrap();
                        if self.p.info.ann.piped_method.contains(&e.id) && !args.is_empty() {
                            self.app_pure(&key, Some(&args[0].value), &args[1..], e)
                        } else {
                            self.app_pure(&key, None, args, e)
                        }
                    }
                    _ => self.unsup(e.span, format!("calling `{}` in a contract is", self.snip(callee.span))),
                }
            }
            ExprKind::MethodCall { recv, name, args, .. } => match self.res(e.id) {
                Some(Res::Builtin(b)) if b == "len" || b == "is_empty" => {
                    if list_elem(&self.p.root(&self.ty(recv))).is_none() {
                        return self.unsup(e.span, format!("`.{name}()` on `{}` is", self.ty(recv)));
                    }
                    let r = self.pure(recv)?;
                    let len = T::app("seq.len", vec![r]);
                    Ok(if b == "len" { len } else { T::eq(len, T::int(0)) })
                }
                Some(r @ Res::Method { trait_name: None, .. }) => {
                    let key = Prog::callee_key(r).unwrap();
                    self.app_pure(&key, Some(recv), args, e)
                }
                _ => self.unsup(e.span, format!("method `.{name}()` is")),
            },
            ExprKind::Field { recv, name, .. } => {
                let rt = self.ty(recv);
                let r = self.record_of(&rt, e.span)?;
                let rn = r.name.clone();
                let x = self.pure(recv)?;
                Ok(T::app(q(&format!("{rn}.{name}")), vec![x]))
            }
            ExprKind::Index { recv, index } => {
                if list_elem(&self.p.root(&self.ty(recv))).is_none() {
                    return self.unsup(e.span, format!("indexing `{}` is", self.ty(recv)));
                }
                let (r, i) = (self.pure(recv)?, self.pure(index)?);
                Ok(T::app("seq.nth", vec![r, i]))
            }
            ExprKind::With { recv, updates } => {
                let rt = self.ty(recv);
                let r = self.record_of(&rt, e.span)?;
                let x = self.pure(recv)?;
                let mut vals: Vec<T> = r.fields.iter().map(|f| T::app(q(&format!("{}.{}", r.name, f.name)), vec![x.clone()])).collect();
                for u in updates {
                    match u {
                        Update::Field(n, sp, v) => {
                            let Some(i) = r.fields.iter().position(|f| f.name == *n) else { return self.unsup(*sp, "this update is") };
                            vals[i] = self.pure(v)?;
                        }
                        Update::Key(k, _) => return self.unsup(k.span, "map updates are"),
                    }
                }
                Ok(T::app(q(&format!("{}.new", r.name)), vals))
            }
            ExprKind::Quant { forall, var, iter, body } => self.quant(*forall, &var.0, iter, body),
            _ => self.unsup(e.span, format!("`{}` is", self.snip(e.span))),
        }
    }

    fn quant(&mut self, forall: bool, var: &str, iter: &Expr, body: &Expr) -> R<T> {
        let k = self.bound();
        let kv = T::var(&k);
        let (guard, val) = match &iter.kind {
            ExprKind::Range { lo, hi, inclusive } => {
                let (l, h) = (self.pure(lo)?, self.pure(hi)?);
                let upper = if *inclusive { T::le(kv.clone(), h) } else { T::lt(kv.clone(), h) };
                (T::and(vec![T::le(l, kv.clone()), upper]), kv.clone())
            }
            ExprKind::Field { recv, name, .. } | ExprKind::MethodCall { recv, name, .. } if name == "indices" => {
                let r = self.pure(recv)?;
                (T::and(vec![T::le(T::int(0), kv.clone()), T::lt(kv.clone(), T::app("seq.len", vec![r]))]), kv.clone())
            }
            _ if list_elem(&self.p.root(&self.ty(iter))).is_some() => {
                let r = self.pure(iter)?;
                let g = T::and(vec![T::le(T::int(0), kv.clone()), T::lt(kv.clone(), T::app("seq.len", vec![r.clone()]))]);
                (g, T::app("seq.nth", vec![r, kv.clone()]))
            }
            _ => return self.unsup(iter.span, "quantifying over this collection is"),
        };
        self.push();
        self.bind(var, val);
        let b = self.pure(body);
        self.pop();
        let b = b?;
        Ok(if forall { T::Quant(true, vec![k], Box::new(T::imp(guard, b))) } else { T::Quant(false, vec![k], Box::new(T::and(vec![guard, b]))) })
    }

    fn app_pure(&mut self, key: &str, recv: Option<&Expr>, args: &[Arg], e: &Expr) -> R<T> {
        let Some(fi) = self.p.fns.get(key) else { return self.unsup(e.span, format!("calling `{key}` is")) };
        if !self.p.appable(fi) {
            return self.unsup(e.span, format!("calling `{}` in a contract (it has inout parameters, generics or unsupported types) is", fi.decl.name));
        }
        let names: Vec<String> = fi.params.iter().map(|p| p.0.clone()).collect();
        let off = usize::from(recv.is_some());
        let slots = self.arrange(&names, args, off, e.span)?;
        let mut vals = Vec::new();
        for (j, s) in slots.iter().enumerate() {
            let v = match (j, recv, s) {
                (0, Some(r), _) => self.pure(r)?,
                (_, _, Some(a)) => self.pure(&a.value)?,
                _ => return self.unsup(e.span, "a call with missing arguments is"),
            };
            vals.push(v);
        }
        Ok(T::app(fi.sym.clone(), vals))
    }

    // ----- code mode -----
    pub fn expr(&mut self, e: &Expr) -> R<T> {
        let t = self.expr_kind(e)?;
        if let Some(target) = self.p.info.ann.narrow.get(&e.id) {
            let f = self.facts(target, &t, e.span)?;
            let msg = format!("`{}` may not satisfy refinement `{target}`", self.snip(e.span));
            self.check(Kind::Refinement, e.span, msg, f);
        }
        Ok(t)
    }

    fn expr_kind(&mut self, e: &Expr) -> R<T> {
        match &e.kind {
            ExprKind::Int(n) => {
                let t = T::int(*n);
                let ty = self.ty(e);
                if self.p.refinement(&ty).is_some() {
                    let f = self.facts(&ty, &t, e.span)?;
                    self.check(Kind::Refinement, e.span, format!("`{n}` may not satisfy refinement `{ty}`"), f);
                }
                Ok(t)
            }
            ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) => self.pure(e),
            ExprKind::Str(_) => self.unsup(e.span, "String values are"),
            ExprKind::Float(_) => self.unsup(e.span, "Float64 values are"),
            ExprKind::List(xs) => {
                let s = self.sort(&self.ty(e), e.span)?;
                let mut items = Vec::new();
                for x in xs {
                    items.push(T::app("seq.unit", vec![self.expr(x)?]));
                }
                Ok(match items.len() {
                    0 => T::Atom(format!("(as seq.empty {s})")),
                    1 => items.pop().unwrap(),
                    _ => T::app("seq.++", items),
                })
            }
            ExprKind::Unary(UnOp::Neg, x) => {
                let v = self.expr(x)?;
                if !self.math {
                    let msg = format!("`{}` may overflow Int (negating the minimum)", self.snip(e.span));
                    self.check(Kind::Overflow, e.span, msg, T::app("distinct", vec![v.clone(), T::atom(I64_MIN)]));
                }
                Ok(T::app("-", vec![v]))
            }
            ExprKind::Unary(UnOp::Not, x) => Ok(T::negate(self.expr(x)?)),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), a, b) => {
                let a = self.expr(a)?;
                let (bs, bt) = self.block(|s| s.expr(b))?;
                if bs.is_empty() {
                    return self.binop(*op, a, bt, true, e.span);
                }
                let tmp = self.temp(&Ty::Bool, e.span)?;
                let mut with_b = bs;
                with_b.push(S::Assign(tmp.clone(), bt));
                let short = vec![S::Assign(tmp.clone(), T::atom(if *op == BinOp::And { "false" } else { "true" }))];
                self.emit(if *op == BinOp::And { S::If(a, with_b, short) } else { S::If(a, short, with_b) });
                Ok(T::var(tmp))
            }
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                self.binop(*op, a, b, true, e.span)
            }
            ExprKind::Call { callee, args, .. } => match self.res(e.id) {
                Some(Res::Record(_)) | Some(Res::Variant { .. }) => self.construct(e, args, true),
                Some(r @ (Res::Fn { .. } | Res::Method { trait_name: None, .. })) => {
                    let key = Prog::callee_key(r).unwrap();
                    if self.p.info.ann.piped_method.contains(&e.id) && !args.is_empty() {
                        self.call_user(&key, Some(&args[0].value), &args[1..], e)
                    } else {
                        self.call_user(&key, None, args, e)
                    }
                }
                Some(Res::Method { .. }) => self.unsup(e.span, "trait method calls are"),
                Some(Res::Check { .. }) => self.unsup_hint(e.span, "`T.check(...)` is", "narrow with if-conditions instead"),
                _ => self.unsup(e.span, format!("calling `{}` is", self.snip(callee.span))),
            },
            ExprKind::MethodCall { recv, name, args, .. } => match self.res(e.id) {
                Some(Res::BuiltinMut(b)) if b == "push" && list_elem(&self.p.root(&self.ty(recv))).is_some() => {
                    let r = self.expr(recv)?;
                    let v = self.expr(&args[0].value)?;
                    let nv = T::app("seq.++", vec![r, T::app("seq.unit", vec![v])]);
                    self.assign_place(recv, nv)?;
                    Ok(T::unit())
                }
                Some(Res::Builtin(b)) if b == "len" || b == "is_empty" => {
                    if list_elem(&self.p.root(&self.ty(recv))).is_none() {
                        return self.unsup(e.span, format!("`.{name}()` on `{}` is", self.ty(recv)));
                    }
                    let r = self.expr(recv)?;
                    let len = T::app("seq.len", vec![r]);
                    Ok(if b == "len" { len } else { T::eq(len, T::int(0)) })
                }
                Some(r @ Res::Method { trait_name: None, .. }) => {
                    let key = Prog::callee_key(r).unwrap();
                    self.call_user(&key, Some(recv), args, e)
                }
                Some(Res::Method { .. }) => self.unsup(e.span, "trait method calls are"),
                _ => self.unsup(e.span, format!("method `.{name}()` is")),
            },
            ExprKind::Field { recv, name, .. } => {
                let rt = self.ty(recv);
                let r = self.record_of(&rt, e.span)?;
                let rn = r.name.clone();
                let x = self.expr(recv)?;
                Ok(T::app(q(&format!("{rn}.{name}")), vec![x]))
            }
            ExprKind::Index { recv, index } => {
                if list_elem(&self.p.root(&self.ty(recv))).is_none() {
                    return self.unsup(e.span, format!("indexing `{}` is", self.ty(recv)));
                }
                let (r, i) = (self.expr(recv)?, self.expr(index)?);
                let msg = format!("index may be out of bounds in `{}`", self.snip(e.span));
                let ok = T::and(vec![T::le(T::int(0), i.clone()), T::lt(i.clone(), T::app("seq.len", vec![r.clone()]))]);
                self.check(Kind::Index, e.span, msg, ok);
                Ok(T::app("seq.nth", vec![r, i]))
            }
            ExprKind::With { recv, updates } => {
                let rt = self.ty(recv);
                let r = self.record_of(&rt, e.span)?;
                let x = self.expr(recv)?;
                let mut vals: Vec<T> = r.fields.iter().map(|f| T::app(q(&format!("{}.{}", r.name, f.name)), vec![x.clone()])).collect();
                for u in updates {
                    match u {
                        Update::Field(n, sp, v) => {
                            let Some(i) = r.fields.iter().position(|f| f.name == *n) else { return self.unsup(*sp, "this update is") };
                            vals[i] = self.expr(v)?;
                        }
                        Update::Key(k, _) => return self.unsup(k.span, "map updates are"),
                    }
                }
                self.record_invariants(&r.name, &vals, e.span)?;
                Ok(T::app(q(&format!("{}.new", r.name)), vals))
            }
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond)?;
                let ty = self.ty(e);
                let tmp = if matches!(self.p.root(&ty), Ty::Unit | Ty::Never | Ty::Error) || els.is_none() { None } else { Some(self.temp(&ty, e.span)?) };
                let (ts, _) = self.block(|s| s.branch(then, &tmp))?;
                let es = match els {
                    Some(x) => self.block(|s| s.branch(x, &tmp))?.0,
                    None => Vec::new(),
                };
                self.emit(S::If(c, ts, es));
                Ok(tmp.map(T::var).unwrap_or(T::unit()))
            }
            ExprKind::Match { scrut, arms } => {
                let s0 = self.expr(scrut)?;
                let st = self.ty(scrut);
                let sv = match s0 {
                    T::Var(_) => s0,
                    other => {
                        let t = self.temp(&st, scrut.span)?;
                        self.emit(S::Assign(t.clone(), other));
                        T::var(t)
                    }
                };
                let ty = self.ty(e);
                let tmp = if matches!(self.p.root(&ty), Ty::Unit | Ty::Never | Ty::Error) { None } else { Some(self.temp(&ty, e.span)?) };
                let stmts = self.arms(&sv, &st, arms, &tmp)?;
                self.out.extend(stmts);
                Ok(tmp.map(T::var).unwrap_or(T::unit()))
            }
            ExprKind::Block(stmts) => self.code_block(stmts),
            ExprKind::While { cond, invariants, decreases, body } => {
                let Some(d) = decreases else {
                    self.diags.push(Diagnostic::new("M0931", e.span, "a `while` loop in @total/@proved code needs `decreases <measure>` so that termination can be proved"));
                    return Err(());
                };
                let (pre, c) = self.block(|s| s.expr(cond))?;
                let mut invs = Vec::new();
                for i in invariants {
                    invs.push((i.span, self.snip(i.span), self.pure(i)?));
                }
                let dec = Some((d.span, self.snip(d.span), self.pure(d)?));
                let (bs, _) = self.block(|s| {
                    s.push();
                    let r = s.expr(body);
                    s.pop();
                    r
                })?;
                let mut names = Vec::new();
                collect_targets(&pre, &mut names);
                collect_targets(&bs, &mut names);
                let mut modified = Vec::new();
                for n in names {
                    let t = self.tys.get(&n).cloned().unwrap_or(Ty::Error);
                    let f = self.facts(&t, &T::var(&n), e.span)?;
                    modified.push((n, f));
                }
                self.emit(S::While(Box::new(Loop { pre, cond: c, invs, dec, body: bs, modified })));
                Ok(T::unit())
            }
            ExprKind::Return(v) => {
                let t = match v {
                    Some(x) => self.expr(x)?,
                    None => T::unit(),
                };
                self.emit(S::Return(t, e.span));
                Ok(T::unit())
            }
            ExprKind::Quant { .. } => self.pure(e),
            ExprKind::Range { .. } => self.unsup(e.span, "ranges outside `forall`/`exists` are"),
            ExprKind::Try(_) => self.unsup(e.span, "the `?` operator is"),
            ExprKind::Lambda { .. } => self.unsup(e.span, "closures are"),
            ExprKind::For { .. } => self.unsup_hint(e.span, "`for` loops are", "use `while` with `invariant` and `decreases`"),
            ExprKind::Loop(_) => self.unsup_hint(e.span, "`loop` is", "use `while` with `invariant` and `decreases`"),
            ExprKind::Break(_) | ExprKind::Continue => self.unsup(e.span, "`break` and `continue` are"),
            ExprKind::Scope { .. } => self.unsup(e.span, "scopes and tasks are"),
            ExprKind::Channel { .. } | ExprKind::Select { .. } => self.unsup(e.span, "channels and `select` are"),
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => self.unsup(e.span, "macro uses are"),
            ExprKind::Tuple(_) => self.unsup(e.span, "tuples are"),
        }
    }

    fn branch(&mut self, br: &Expr, tmp: &Option<String>) -> R<()> {
        self.push();
        let v = self.expr(br);
        self.pop();
        let v = v?;
        if let Some(t) = tmp {
            self.emit(S::Assign(t.clone(), v));
        }
        Ok(())
    }

    fn arms(&mut self, sv: &T, st: &Ty, arms: &[Arm], tmp: &Option<String>) -> R<Vec<S>> {
        let Some(a) = arms.first() else { return Ok(vec![S::Assume(T::fls())]) };
        let (test, binds) = self.pattern(&a.pat, sv, st)?;
        let (body, ()) = self.block(|s| {
            s.push();
            for (n, t) in &binds {
                s.bind(n, t.clone());
            }
            let r = match &a.guard {
                Some(g) => (|| {
                    let gv = s.expr(g)?;
                    let (bs, ()) = s.block(|s| s.branch(&a.body, tmp))?;
                    let rest = s.arms(sv, st, &arms[1..], tmp)?;
                    s.emit(S::If(gv, bs, rest));
                    Ok(())
                })(),
                None => s.branch(&a.body, tmp),
            };
            s.pop();
            r
        })?;
        if test.is_true() && a.guard.is_none() {
            return Ok(body);
        }
        let rest = self.arms(sv, st, &arms[1..], tmp)?;
        Ok(vec![S::If(test, body, rest)])
    }

    fn code_block(&mut self, stmts: &[Stmt]) -> R<T> {
        self.push();
        let r = (|| {
            let mut last = T::unit();
            for (i, s) in stmts.iter().enumerate() {
                last = T::unit();
                match &s.kind {
                    StmtKind::Let { pat, value, .. } => match &pat.kind {
                        PatKind::Bind(n) => {
                            let pty = self.p.info.ann.types.get(&pat.id).cloned().unwrap_or(Ty::Error);
                            let v = match value {
                                Some(v) => Some(self.expr(v)?),
                                None => None,
                            };
                            let ir = self.fresh_ir(n, &pty, pat.span)?;
                            match v {
                                Some(v) => self.emit(S::Assign(ir.clone(), v)),
                                None => self.emit(S::Havoc(ir.clone())),
                            }
                            self.display.insert(ir.clone(), n.clone());
                            self.bind(n, T::var(ir));
                        }
                        PatKind::Wild => {
                            if let Some(v) = value {
                                self.expr(v)?;
                            }
                        }
                        _ => return self.unsup(pat.span, "destructuring `let` is"),
                    },
                    StmtKind::Assign { target, op, value } => {
                        let v = match op {
                            None => self.expr(value)?,
                            Some(o) => {
                                let cur = self.expr(target)?;
                                let rhs = self.expr(value)?;
                                self.binop(*o, cur, rhs, true, s.span)?
                            }
                        };
                        if let ExprKind::Ident(n) = &target.kind {
                            if let Some(T::Var(ir)) = self.lookup(n) {
                                let t = self.tys.get(&ir).cloned().unwrap_or(Ty::Error);
                                if self.p.refinement(&t).is_some() {
                                    let f = self.facts(&t, &v, s.span)?;
                                    let msg = format!("the value assigned to `{n}` may not satisfy refinement `{t}`");
                                    self.check(Kind::Refinement, s.span, msg, f);
                                }
                            }
                        }
                        self.assign_place(target, v)?;
                    }
                    StmtKind::Expr(x) => {
                        let v = self.expr(x)?;
                        if i + 1 == stmts.len() {
                            last = v;
                        }
                    }
                    StmtKind::Assert(x) => {
                        let t = self.pure(x)?;
                        let msg = format!("assertion may fail: `{}`", self.snip(x.span));
                        self.check(Kind::Assert, x.span, msg, t);
                    }
                }
            }
            Ok(last)
        })();
        self.pop();
        r
    }

    fn assign_place(&mut self, target: &Expr, v: T) -> R<()> {
        match &target.kind {
            ExprKind::Ident(n) => match self.lookup(n) {
                Some(T::Var(ir)) if !ir.starts_with("old!") => {
                    self.emit(S::Assign(ir, v));
                    Ok(())
                }
                _ => self.unsup(target.span, "assigning to this is"),
            },
            ExprKind::Field { recv, name, .. } => {
                let rt = self.ty(recv);
                let r = self.record_of(&rt, target.span)?;
                let x = self.expr(recv)?;
                let mut vals: Vec<T> = r.fields.iter().map(|f| T::app(q(&format!("{}.{}", r.name, f.name)), vec![x.clone()])).collect();
                let Some(i) = r.fields.iter().position(|f| f.name == *name) else { return self.unsup(target.span, "this field is") };
                vals[i] = v;
                self.record_invariants(&r.name, &vals, target.span)?;
                self.assign_place(recv, T::app(q(&format!("{}.new", r.name)), vals))
            }
            ExprKind::Index { recv, index } => {
                let rt = self.ty(recv);
                if list_elem(&self.p.root(&rt)).is_none() {
                    return self.unsup(target.span, format!("assigning into `{rt}` is"));
                }
                let (r, i) = (self.expr(recv)?, self.expr(index)?);
                let len = T::app("seq.len", vec![r.clone()]);
                let msg = format!("index may be out of bounds in `{}`", self.snip(target.span));
                self.check(Kind::Index, target.span, msg, T::and(vec![T::le(T::int(0), i.clone()), T::lt(i.clone(), len.clone())]));
                let n = self.temp(&rt, target.span)?;
                let nv = T::var(&n);
                self.emit(S::Havoc(n.clone()));
                self.emit(S::Assume(T::eq(T::app("seq.len", vec![nv.clone()]), len.clone())));
                self.emit(S::Assume(T::eq(T::app("seq.nth", vec![nv.clone(), i.clone()]), v)));
                let k = self.bound();
                let kv = T::var(&k);
                let g = T::and(vec![T::le(T::int(0), kv.clone()), T::lt(kv.clone(), len), T::app("distinct", vec![kv.clone(), i])]);
                let same = T::eq(T::app("seq.nth", vec![nv.clone(), kv.clone()]), T::app("seq.nth", vec![r, kv]));
                self.emit(S::Assume(T::Quant(true, vec![k], Box::new(T::imp(g, same)))));
                self.assign_place(recv, nv)
            }
            _ => self.unsup(target.span, "assigning to this is"),
        }
    }

    fn call_user(&mut self, key: &str, recv: Option<&Expr>, args: &[Arg], e: &Expr) -> R<T> {
        let Some(fi) = self.p.fns.get(key) else { return self.unsup(e.span, format!("calling `{key}` is")) };
        if !fi.decl.generics.is_empty() {
            return self.unsup(e.span, "calls to generic functions are");
        }
        let names: Vec<String> = fi.params.iter().map(|p| p.0.clone()).collect();
        let off = usize::from(recv.is_some());
        let slots = self.arrange(&names, args, off, e.span)?;
        let mut vals = Vec::new();
        let mut places: Vec<(usize, &Expr)> = Vec::new();
        for (j, s) in slots.iter().enumerate() {
            let ae = match (j, recv, s) {
                (0, Some(r), _) => r,
                (_, _, Some(a)) => &a.value,
                _ => return self.unsup(e.span, "a call with missing arguments is"),
            };
            vals.push(self.expr(ae)?);
            if fi.params[j].2 {
                places.push((j, ae));
            }
        }
        let callee = fi.decl.name.clone();
        if let Some(cur) = self.cur {
            if self.p.same_group(&cur.key, key) {
                let (Some(_), Some(kd)) = (&cur.decl.decreases, &fi.decl.decreases) else {
                    if cur.decl.decreases.is_some() {
                        self.diags.push(Diagnostic::new("M0930", e.span, format!("`{callee}` is mutually recursive with `{}` but has no `decreases` measure", cur.decl.name)));
                    }
                    return Err(());
                };
                self.push();
                for (pn, v) in names.iter().zip(&vals) {
                    self.bind(pn, v.clone());
                }
                let m = self.pure(kd);
                self.pop();
                let m = m?;
                let entry = T::var("dec!entry");
                let msg = format!("recursive call to `{callee}` may not decrease the measure `{}`", self.snip(kd.span));
                self.check(Kind::Termination, e.span, msg, T::and(vec![T::le(T::int(0), entry.clone()), T::lt(m, entry)]));
            }
        }
        self.push();
        for (pn, v) in names.iter().zip(&vals) {
            self.bind(pn, v.clone());
        }
        let mut reqs = Vec::new();
        for r in &fi.decl.requires {
            match self.pure(r) {
                Ok(t) => reqs.push((r.span, t)),
                Err(()) => {
                    self.pop();
                    return Err(());
                }
            }
        }
        self.pop();
        for (sp, t) in reqs {
            let msg = format!("precondition of `{callee}` may not hold: requires `{}`", self.snip(sp));
            self.check(Kind::Precondition, e.span, msg, t);
        }
        let res = if fi.decl.kind == FnKind::Lemma || matches!(self.p.root(&fi.ret), Ty::Unit) {
            T::unit()
        } else if self.p.appable(fi) {
            T::app(fi.sym.clone(), vals.clone())
        } else {
            let t = self.temp(&fi.ret, e.span)?;
            self.emit(S::Havoc(t.clone()));
            T::var(t)
        };
        let mut new_vals = vals.clone();
        let mut writes = Vec::new();
        for (j, ae) in &places {
            let ExprKind::Ident(n) = &ae.kind else { return self.unsup(ae.span, "inout arguments other than variables are") };
            let Some(T::Var(ir)) = self.lookup(n) else { return self.unsup(ae.span, "this inout argument is") };
            let nv = self.temp(&fi.params[*j].1, ae.span)?;
            self.emit(S::Havoc(nv.clone()));
            let f = self.facts(&fi.params[*j].1, &T::var(&nv), ae.span)?;
            self.emit(S::Assume(f));
            new_vals[*j] = T::var(&nv);
            writes.push((ir, T::var(nv)));
        }
        let rf = self.facts(&fi.ret, &res, e.span)?;
        self.emit(S::Assume(rf));
        self.push();
        for (j, pn) in names.iter().enumerate() {
            self.bind(pn, new_vals[j].clone());
            if fi.params[j].2 {
                self.bind(&format!("old!{pn}"), vals[j].clone());
            }
        }
        self.bind("result", res.clone());
        let mut ens = Vec::new();
        for en in &fi.decl.ensures {
            match self.pure(en) {
                Ok(t) => ens.push(t),
                Err(()) => {
                    self.pop();
                    return Err(());
                }
            }
        }
        self.pop();
        for t in ens {
            self.emit(S::Assume(t));
        }
        for (ir, v) in writes {
            self.emit(S::Assign(ir, v));
        }
        Ok(res)
    }

    // ----- functions -----
    pub fn lower_fn(&mut self, fi: &'p FnInfo<'a>) -> R<FnIr> {
        self.cur = Some(fi);
        let d = fi.decl;
        self.math = d.kind != FnKind::Normal;
        if !d.generics.is_empty() {
            return self.unsup(d.name_span, "generic functions are");
        }
        let mut params = Vec::new();
        let mut inout = Vec::new();
        for (name, t, io) in &fi.params {
            let ir = self.fresh_ir(name, t, d.name_span)?;
            self.bind(name, T::var(&ir));
            let f = self.facts(t, &T::var(&ir), d.name_span)?;
            params.push((name.clone(), ir.clone(), f));
            if *io {
                self.bind(&format!("old!{name}"), T::var(format!("old!{ir}")));
                inout.push(ir);
            }
        }
        let mut pre = Vec::new();
        for r in &d.requires {
            pre.push(self.pure(r)?);
        }
        let dec_entry = match &d.decreases {
            Some(x) => {
                self.sorts.insert("dec!entry".into(), "Int".into());
                Some(self.pure(x)?)
            }
            None => None,
        };
        let mut posts = Vec::new();
        let rs = self.sort(&fi.ret, d.name_span)?;
        self.sorts.insert("result".into(), rs);
        if fi.level == Some(Level::Proved) {
            self.push();
            self.bind("result", T::var("result"));
            for en in &d.ensures {
                let t = self.pure(en);
                let Ok(t) = t else {
                    self.pop();
                    return Err(());
                };
                posts.push((Ob { kind: Kind::Postcondition, span: en.span, msg: format!("postcondition of `{}` may not hold: ensures `{}`", d.name, self.snip(en.span)) }, t));
            }
            self.pop();
        }
        let Some(b) = &d.body else { return self.unsup(d.name_span, "functions without a body are") };
        let v = self.expr(b)?;
        if !matches!(self.ty(b), Ty::Never) {
            self.emit(S::Return(v, b.span));
        }
        Ok(FnIr {
            key: fi.key.clone(),
            name: d.name.clone(),
            span: d.name_span,
            sorts: std::mem::take(&mut self.sorts),
            params,
            inout,
            pre,
            dec_entry,
            posts,
            body: std::mem::take(&mut self.out),
            display: std::mem::take(&mut self.display),
        })
    }
}

fn collect_targets(stmts: &[S], out: &mut Vec<String>) {
    for s in stmts {
        match s {
            S::Assign(v, _) | S::Havoc(v) => {
                if !out.contains(v) {
                    out.push(v.clone());
                }
            }
            S::If(_, a, b) => {
                collect_targets(a, out);
                collect_targets(b, out);
            }
            S::While(l) => {
                collect_targets(&l.pre, out);
                collect_targets(&l.body, out);
            }
            _ => {}
        }
    }
}
