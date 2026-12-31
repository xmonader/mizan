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
use crate::smt::T;
use mizan_check::{Annotations, ConvMode, IntKind, Res, TraitTy, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};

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
    Law,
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
            Law => "M0914",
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
            Law => "trait-law",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Ob {
    pub kind: Kind,
    pub span: Span,
    pub msg: String,
}

/// A run-time check that the backends perform and that a proof can make unnecessary
/// (`--elide-proved-checks`): the place in the source it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    /// `+ - *` on `Int` (a `Binary` node, or the target of a compound assignment).
    Arith(NodeId),
    /// `xs[i]` read on a list.
    Index(NodeId),
    /// An implicit narrowing (an `ann.narrow` node).
    Narrow(NodeId),
    /// The refinements of a place changed in place (an `ann.recheck` node).
    Place(NodeId),
    /// `assert e` (keyed by `e`).
    Assert(NodeId),
    /// A `while` loop's invariants and measure.
    Loop(NodeId),
    /// A construction or `with` of a record type (its invariant).
    Construct(String, NodeId),
    /// A call of a user function (its `requires`).
    Call(String, NodeId),
}

pub enum S {
    Assign(String, T),
    Havoc(String),
    Assume(T),
    Assert(Ob, T),
    If(T, Vec<S>, Vec<S>),
    While(Box<Loop>),
    Return(T, Span),
    /// Leave the innermost loop.
    Break,
    /// End the innermost loop's iteration (its invariants and measure are checked).
    Continue,
    /// Statements whose obligations are checked but whose effects are discarded (a lambda
    /// body, checked for an arbitrary element).
    Scoped(Vec<S>),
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
    /// Run-time check sites lowered in code mode; every one of them is backed by the
    /// function's obligations.
    pub sites: Vec<Site>,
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
    /// Trait impl methods whose proof against their trait's contract this function relies on.
    pub relies: Vec<String>,
}

pub type R<X> = Result<X, ()>;

/// A lambda's parameters and body, and the bindings it captured (`None`: the current scope,
/// for a lambda literal read where it stands).
#[derive(Clone)]
pub struct Closure {
    params: Vec<String>,
    body: Expr,
    scope: Option<Vec<Vec<(String, T)>>>,
}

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
    /// Depth of the loops being lowered (`break`/`continue` need one).
    loops: u32,
    /// IR variables holding a closure created in this function, with its body.
    known: HashMap<String, Closure>,
    /// Reads that take a copy, since the expression around them changes the variable (`held`).
    held: HashSet<NodeId>,
    /// What `Self`, the parameters of the trait and the associated types stand for (in a trait
    /// contract or law lowered for one impl or call).
    self_sub: Vec<(String, Ty)>,
    relies: Vec<String>,
    sites: Vec<Site>,
    /// Storing into a part of a record that a later store of the same call completes: its
    /// invariants and refinements are checked after that one.
    half: bool,
    /// Stores read the values around the place without assuming that their invariants hold: after a
    /// call that changed two places of one variable they are still to be checked.
    raw: bool,
}

fn list_elem(t: &Ty) -> Option<Ty> {
    match t {
        Ty::List(e) => Some((**e).clone()),
        _ => None,
    }
}

fn map_kv(t: &Ty) -> Option<(Ty, Ty)> {
    match t {
        Ty::Map(k, v) => Some(((**k).clone(), (**v).clone())),
        _ => None,
    }
}

/// An SMT-LIB string literal.
pub fn smt_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\"\""),
            ' '..='~' if c != '\\' => o.push(c),
            _ => o.push_str(&format!("\\u{{{:x}}}", c as u32)),
        }
    }
    o.push('"');
    o
}

/// The SMT literal of a binary64 value, bit for bit.
pub fn fp_lit(f: f64) -> String {
    let b = f.to_bits();
    format!("(fp #b{} #b{:011b} #b{:052b})", b >> 63, (b >> 52) & 0x7ff, b & ((1u64 << 52) - 1))
}

/// Float64 operators with the run-time semantics: IEEE arithmetic rounding to nearest-even, `%`
/// as C `fmod` (uninterpreted), `==` as IEEE equality, and `<`/`<=`/`>`/`>=` false when either
/// side is NaN and otherwise the total order of the bits (so `-0.0 < 0.0`), as the interpreter
/// and both native backends compare.
fn float_op(op: BinOp, a: T, b: T) -> T {
    use BinOp::*;
    match op {
        Add => T::app("fp.add", vec![T::atom("RNE"), a, b]),
        Sub => T::app("fp.sub", vec![T::atom("RNE"), a, b]),
        Mul => T::app("fp.mul", vec![T::atom("RNE"), a, b]),
        Div => T::app("fp.div", vec![T::atom("RNE"), a, b]),
        Rem => T::app("|fp!rem|", vec![a, b]),
        Eq => T::app("fp.eq", vec![a, b]),
        Ne => T::negate(T::app("fp.eq", vec![a, b])),
        Lt => T::app("|fp!lt|", vec![a, b]),
        Le => T::app("|fp!le|", vec![a, b]),
        Gt => T::app("|fp!lt|", vec![b, a]),
        Ge => T::app("|fp!le|", vec![b, a]),
        And => T::and(vec![a, b]),
        Or => T::or(a, b),
        // The checker rejects wrapping and saturating operators on floats.
        AddWrap | AddSat => T::app("fp.add", vec![T::atom("RNE"), a, b]),
        SubWrap | SubSat => T::app("fp.sub", vec![T::atom("RNE"), a, b]),
        MulWrap | MulSat => T::app("fp.mul", vec![T::atom("RNE"), a, b]),
    }
}

/// The variable a place starts at.
fn root(place: &Expr) -> Option<&str> {
    match &place.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Field { recv, .. } | ExprKind::Index { recv, .. } => root(recv),
        _ => None,
    }
}

/// The names of the variables that evaluating `e` changes in place (shadowing is ignored, which
/// only adds names).
fn changed(ann: &Annotations, e: &Expr, out: &mut HashSet<String>) {
    visit(e, &mut |x| {
        let mut add = |p: &Expr| out.extend(root(p).map(String::from));
        match &x.kind {
            ExprKind::Block(ss) => ss.iter().for_each(|s| {
                if let StmtKind::Assign { target, .. } = &s.kind {
                    add(target);
                }
            }),
            ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } => {
                args.iter().filter(|a| a.inout).for_each(|a| add(&a.value));
                ann.mut_recv(x).into_iter().for_each(add);
            }
            _ => {}
        }
    });
}

/// The reads of variables in `body` whose value is still needed when something evaluated later in
/// the same expression changes the variable (`n + bump(inout n)`): they read a copy.
fn held(ann: &Annotations, body: &Expr) -> HashSet<NodeId> {
    let mut out = HashSet::new();
    let mut hold = |e: &Expr, names: &HashSet<String>| {
        visit(e, &mut |x| {
            if matches!(&x.kind, ExprKind::Ident(n) if names.contains(n)) {
                out.insert(x.id);
            }
        })
    };
    visit(body, &mut |e| match &e.kind {
        // Statements and the parts of loops and conditions do not hold values across each other.
        ExprKind::Block(ss) => {
            for s in ss {
                if let StmtKind::Assign { target, op: Some(_), value } = &s.kind {
                    let mut names = HashSet::new();
                    changed(ann, value, &mut names);
                    hold(target, &names);
                }
            }
        }
        ExprKind::While { .. } | ExprKind::For { .. } | ExprKind::If { .. } | ExprKind::Lambda { .. } => {}
        _ => {
            let mut parts = Vec::new();
            each_child(e, &mut |c| {
                let mut names = HashSet::new();
                changed(ann, c, &mut names);
                parts.push(names);
            });
            let mut i = 0;
            each_child(e, &mut |c| {
                i += 1;
                let later: HashSet<String> = parts[i..].iter().flatten().cloned().collect();
                if !later.is_empty() {
                    hold(c, &later);
                }
            });
        }
    });
    out
}

fn has_return(stmts: &[S]) -> bool {
    stmts.iter().any(|s| match s {
        S::Return(..) => true,
        S::If(_, a, b) => has_return(a) || has_return(b),
        S::While(l) => has_return(&l.pre) || has_return(&l.body),
        S::Scoped(b) => has_return(b),
        _ => false,
    })
}

/// Whether `stmts` leave the code they are in (`return`, or `break`/`continue` of an outer loop).
fn escapes(stmts: &[S]) -> bool {
    has_return(stmts)
        || stmts.iter().any(|s| match s {
            S::Break | S::Continue => true,
            S::If(_, a, b) => escapes(a) || escapes(b),
            S::Scoped(b) => escapes(b),
            _ => false,
        })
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
            loops: 0,
            known: HashMap::new(),
            held: HashSet::new(),
            self_sub: Vec::new(),
            relies: Vec::new(),
            sites: Vec::new(),
            half: false,
            raw: false,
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
                    .with_note("verified code may use Int, the sized integers (Int8 .. UInt64), Bool, Unit, String, List, Map, Option, Result, records and enums (generic ones too), refinements, while and for loops, lambdas passed to list methods, and calls to such functions (see docs/verify.md)"),
            );
        }
        Err(())
    }
    fn ty(&self, e: &Expr) -> Ty {
        self.subst_self(self.p.info.ann.types.get(&e.id).unwrap_or(&Ty::Error))
    }

    /// The clauses (`ensures` when `result` is given, else `requires`) of method `sig` of `tr`,
    /// with its parameters (positionally, `self` first) bound to `vals`, `old(...)` of them to
    /// `entry`, and `Self` read as `st`.
    fn trait_clauses(&mut self, tr: &TraitTy, sig: &FnDecl, st: &Ty, vals: &[T], entry: &[T], result: Option<&T>) -> R<Vec<(Span, T)>> {
        let clauses = if result.is_some() { &sig.ensures } else { &sig.requires };
        if clauses.is_empty() {
            return Ok(Vec::new());
        }
        let prev = std::mem::replace(&mut self.self_sub, self.p.info.trait_env(tr, st));
        self.push();
        for ((pr, v), old) in sig.params.iter().zip(vals).zip(entry) {
            self.bind(&pr.name, v.clone());
            self.bind(&format!("old!{}", pr.name), old.clone());
        }
        if let Some(r) = result {
            self.bind("result", r.clone());
        }
        let mut out = Vec::new();
        let mut ok = true;
        for c in clauses {
            match self.pure(c) {
                Ok(t) => out.push((c.span, t)),
                Err(()) => {
                    ok = false;
                    break;
                }
            }
        }
        self.pop();
        self.self_sub = prev;
        if ok {
            Ok(out)
        } else {
            Err(())
        }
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
            Ty::Sized(k) => T::in_range(x, IntKind::min(*k), IntKind::max(*k)),
            Ty::Named(n, targs) if self.p.dts.contains(n) => {
                if seen.contains(n) {
                    return Ok(T::tru());
                }
                seen.push(n.clone());
                let mut v = Vec::new();
                if let Some(r) = self.p.records.get(n).copied() {
                    let sels: Vec<(String, T)> = r.fields.iter().map(|f| (f.name.clone(), T::app(q(&format!("{n}.{}", f.name)), vec![x.clone()]))).collect();
                    for (f, (_, s)) in r.fields.iter().zip(&sels) {
                        let ft = self.p.field_ty(n, &f.ty, targs);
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
                            let ft = self.p.field_ty(n, &f.ty, targs);
                            let s = T::app(q(&format!("{}.{}", var.name, f.name)), vec![x.clone()]);
                            fv.push(self.facts_d(&ft, &s, seen)?);
                        }
                        v.push(T::imp(self.is_ctor(&q(&var.name), x.clone(), &t), T::and(fv)));
                    }
                }
                seen.pop();
                T::and(v)
            }
            Ty::Option(a) => {
                let f = self.facts_d(a, &T::app("Some.value", vec![x.clone()]), seen)?;
                T::imp(self.is_ctor("Some", x.clone(), &t), f)
            }
            Ty::Result(a, b) => {
                let fa = self.facts_d(a, &T::app("Ok.value", vec![x.clone()]), seen)?;
                let fb = self.facts_d(b, &T::app("Err.error", vec![x.clone()]), seen)?;
                T::and(vec![T::imp(self.is_ctor("Ok", x.clone(), &t), fa), T::imp(self.is_ctor("Err", x.clone(), &t), fb)])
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
            Ty::Map(k, v) => {
                let (ks, vs) = (self.p.sort(k).map_err(|_| ())?, self.p.sort(v).map_err(|_| ())?);
                let size = T::app("Map.size", vec![x.clone()]);
                let empty = T::Atom(format!("((as const (Array {ks} (Option {vs}))) (as None (Option {vs})))"));
                T::and(vec![
                    T::le(T::int(0), size.clone()),
                    T::le(size.clone(), T::atom(crate::smt::I64_MAX)),
                    T::imp(T::eq(size, T::int(0)), T::eq(T::app("Map.arr", vec![x.clone()]), empty)),
                ])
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
            return self.unsup(e.span, format!("enum `{enum_name}` (with unsupported fields) is"));
        }
        if args.is_empty() && self.p.enums.get(enum_name).is_some_and(|d| !d.generics.is_empty()) {
            let s = self.sort(&self.ty(e), e.span)?;
            return Ok(T::Atom(format!("(as {} {s})", q(variant))));
        }
        Ok(if args.is_empty() { T::atom(q(variant)) } else { T::app(q(variant), args) })
    }

    /// Whether `x` (of type `ty`) was built by constructor `ctor` (`Some`, `Ok`, `|Variant|`).
    /// For parametric datatypes this is an equation with the sort-qualified constructor rather
    /// than a recognizer: Z3 binds a parametric recognizer to the first instantiation it sees.
    fn is_ctor(&self, ctor: &str, x: T, ty: &Ty) -> T {
        let rt = self.p.root(ty);
        let parametric = matches!(&rt, Ty::Option(_) | Ty::Result(..)) || matches!(&rt, Ty::Named(_, a) if !a.is_empty());
        let s = match self.p.sort(&rt) {
            Ok(s) if parametric => s,
            _ => return T::app(format!("(_ is {ctor})"), vec![x]),
        };
        let plain = ctor.trim_matches('|');
        let sels: Vec<String> = match plain {
            "None" => Vec::new(),
            "Some" | "Ok" => vec![format!("{plain}.value")],
            "Err" => vec!["Err.error".into()],
            v => {
                let fields = self.p.variants.get(v).and_then(|en| self.p.enums.get(en)).and_then(|d| d.variants.iter().find(|x| x.name == v));
                fields.map(|var| var.fields.iter().map(|f| q(&format!("{v}.{}", f.name))).collect()).unwrap_or_default()
            }
        };
        let c = format!("(as {ctor} {s})");
        if sels.is_empty() {
            T::eq(x, T::Atom(c))
        } else {
            let args = sels.into_iter().map(|f| T::app(f, vec![x.clone()])).collect();
            T::eq(x, T::app(c, args))
        }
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
                let targs = match &st {
                    Ty::Named(_, a) => a.clone(),
                    _ => Vec::new(),
                };
                Some((q(name), v.fields.iter().map(|f| (f.name.clone(), self.p.field_ty(en, &f.ty, &targs))).collect()))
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
            PatKind::Str(s) => (T::eq(x.clone(), T::Atom(smt_str(s))), vec![]),
            PatKind::Or(alts) => {
                let mut parts = Vec::new();
                for a in alts {
                    parts.push(self.pattern(a, x, ty)?);
                }
                // Each name is the one of the first alternative that matches.
                let names: Vec<String> = parts[0].1.iter().map(|(n, _)| n.clone()).collect();
                let mut binds = Vec::new();
                for n in names {
                    let mut value: Option<T> = None;
                    for (test, bs) in parts.iter().rev() {
                        let Some((_, t)) = bs.iter().find(|(m, _)| *m == n) else { continue };
                        value = Some(match value {
                            None => t.clone(),
                            Some(rest) => T::app("ite", vec![test.clone(), t.clone(), rest]),
                        });
                    }
                    binds.extend(value.map(|v| (n, v)));
                }
                (parts.into_iter().map(|(t, _)| t).reduce(T::or).unwrap_or(T::fls()), binds)
            }
            PatKind::Tuple(_) => return self.unsup(pat.span, "tuple patterns are"),
            PatKind::Macro(_) => return self.unsup(pat.span, "unexpanded macro uses are"),
            PatKind::Variant { name, fields, positional, .. } => {
                let Some((ctor, fts)) = self.variant_fields(name, ty) else {
                    return self.unsup(pat.span, format!("matching `{name}` here is"));
                };
                let mut tests = vec![self.is_ctor(&ctor, x.clone(), ty)];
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

    /// The field values of a constructor call.
    fn fields(&mut self, args: &[Arg], slots: &[Option<&Arg>], e: &Expr, code: bool) -> R<Vec<T>> {
        if slots.iter().any(|s| s.is_none()) {
            return self.unsup(e.span, "a constructor with missing fields is");
        }
        if code {
            return Ok(self.args(None, args, slots, e)?.into_iter().map(|(_, v)| v).collect());
        }
        slots.iter().flatten().map(|a| self.pure(&a.value)).collect()
    }

    fn construct(&mut self, e: &Expr, args: &[Arg], code: bool) -> R<T> {
        match self.res(e.id) {
            Some(Res::Record(name)) => {
                let Some(r) = self.p.records.get(name).copied() else { return self.unsup(e.span, "this constructor is") };
                self.sort(&self.ty(e), e.span)?;
                let names: Vec<String> = r.fields.iter().map(|f| f.name.clone()).collect();
                let slots = self.arrange(&names, args, 0, e.span)?;
                let vals = self.fields(args, &slots, e, code)?;
                if code {
                    self.record_invariants(name, &vals, e.span)?;
                    self.sites.push(Site::Construct(name.clone(), e.id));
                }
                Ok(T::app(q(&format!("{name}.new")), vals))
            }
            Some(Res::Variant { enum_name, variant }) => {
                let ety = self.ty(e);
                let Some((_, fts)) = self.variant_fields(variant, &ety) else { return self.unsup(e.span, "this constructor is") };
                let names: Vec<String> = fts.iter().map(|(n, _)| n.clone()).collect();
                let slots = self.arrange(&names, args, 0, e.span)?;
                let vals = self.fields(args, &slots, e, code)?;
                self.ctor(enum_name, variant, vals, e)
            }
            _ => self.unsup(e.span, "this call is"),
        }
    }

    fn record_invariants(&mut self, name: &str, vals: &[T], span: Span) -> R<()> {
        let r = self.p.records[name];
        if r.invariants.is_empty() || self.half {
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
    /// The sized integer type of `t` (`None` for `Int` and every other type).
    fn sized(&self, t: &Ty) -> Option<IntKind> {
        match self.p.root(t) {
            Ty::Sized(k) => Some(k),
            _ => None,
        }
    }

    /// Bounds and name of an integer type (`None` is `Int`).
    fn ibounds(k: Option<IntKind>) -> (i128, i128, &'static str) {
        match k {
            Some(k) => (k.min(), k.max(), k.name()),
            None => (i128::from(i64::MIN), i128::from(i64::MAX), "Int"),
        }
    }

    /// `x` reduced modulo 2^bits into the type's range (two's complement).
    fn wrap_to(x: T, k: Option<IntKind>) -> T {
        match k {
            None => T::app("wrap64", vec![x]),
            Some(k) => {
                let m = T::big(1i128 << k.bits());
                if k.signed() {
                    let h = T::big(1i128 << (k.bits() - 1));
                    T::app("-", vec![T::app("mod", vec![T::app("+", vec![x, h.clone()]), m]), h])
                } else {
                    T::app("mod", vec![x, m])
                }
            }
        }
    }

    /// The two's complement bit vector of `x` at the width of `k`.
    fn to_bv(x: T, k: Option<IntKind>) -> T {
        T::app(format!("(_ int2bv {})", k.map_or(64, IntKind::bits)), vec![x])
    }

    /// The value of bit vector `v` read in `k`'s range.
    fn from_bv(v: T, k: Option<IntKind>) -> T {
        Self::wrap_to(T::app("bv2nat", vec![v]), k)
    }

    /// `x` clamped into the type's range.
    fn clamp_to(x: T, k: Option<IntKind>) -> T {
        let (lo, hi, _) = Self::ibounds(k);
        T::ite(T::lt(x.clone(), T::big(lo)), T::big(lo), T::ite(T::lt(T::big(hi), x.clone()), T::big(hi), x))
    }

    /// A binary operator on operands of type `aty`: strings, floats and the rest.
    fn bin(&mut self, op: BinOp, aty: &Ty, a: T, b: T, code: bool, span: Span) -> R<T> {
        let rt = self.p.root(aty);
        match rt {
            Ty::Str => return self.str_op(op, a, b, span),
            Ty::Float => return Ok(float_op(op, a, b)),
            _ => {}
        }
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            if self.p.contains(&rt, &|t| matches!(t, Ty::Float)) {
                return self.unsup_hint(span, format!("`{}` on `{rt}` (it holds Float64 values, which compare by IEEE equality, not identity) is", op.symbol()), "compare the fields one by one");
            }
            if self.p.contains(&rt, &|t| matches!(t, Ty::Fn(..) | Ty::Dyn(_))) {
                return self.unsup(span, format!("`{}` on `{rt}` (function or `dyn` values) is", op.symbol()));
            }
        }
        if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) && !matches!(rt, Ty::Int | Ty::Sized(_)) {
            return self.unsup(span, format!("`{}` on `{rt}` is", op.symbol()));
        }
        let k = self.sized(aty);
        self.binop(op, a, b, code, span, k)
    }

    /// Integer arithmetic at the width of `k` (`None` is `Int`): checked operators carry an
    /// overflow obligation for that type's range, wrapping and saturating ones are total.
    fn binop(&mut self, op: BinOp, a: T, b: T, code: bool, span: Span, k: Option<IntKind>) -> R<T> {
        use BinOp::*;
        let ov = code && !self.math;
        let (lo, hi, tn) = Self::ibounds(k);
        Ok(match op {
            Add | Sub | Mul => {
                let r = T::app(op.symbol(), vec![a, b]);
                if ov {
                    let msg = format!("`{}` may overflow {tn}", self.snip(span));
                    self.check(Kind::Overflow, span, msg, T::in_range(&r, lo, hi));
                }
                r
            }
            Div | Rem => {
                if code {
                    let msg = format!("`{}` may divide by zero", self.snip(span));
                    self.check(Kind::DivZero, span, msg, T::app("distinct", vec![b.clone(), T::int(0)]));
                    if ov && lo < 0 {
                        let msg = format!("`{}` may overflow {tn} (minimum divided by -1)", self.snip(span));
                        let bad = T::and(vec![T::eq(a.clone(), T::big(lo)), T::eq(b.clone(), T::int(-1))]);
                        self.check(Kind::Overflow, span, msg, T::negate(bad));
                    }
                }
                T::app(if op == Div { "tdiv" } else { "trem" }, vec![a, b])
            }
            AddWrap => Self::wrap_to(T::app("+", vec![a, b]), k),
            SubWrap => Self::wrap_to(T::app("-", vec![a, b]), k),
            MulWrap => Self::wrap_to(T::app("*", vec![a, b]), k),
            AddSat => Self::clamp_to(T::app("+", vec![a, b]), k),
            SubSat => Self::clamp_to(T::app("-", vec![a, b]), k),
            MulSat => Self::clamp_to(T::app("*", vec![a, b]), k),
            Eq => T::eq(a, b),
            Ne => T::app("distinct", vec![a, b]),
            Lt | Le | Gt | Ge => T::app(op.symbol(), vec![a, b]),
            And => T::and(vec![a, b]),
            Or => T::or(a, b),
        })
    }

    // ----- pure mode (contracts, ghost definitions) -----
    pub fn pure(&mut self, e: &Expr) -> R<T> {
        if let Some(c @ (Res::FloatPi | Res::FloatE)) = self.res(e.id) {
            let v = if matches!(c, Res::FloatPi) { std::f64::consts::PI } else { std::f64::consts::E };
            return Ok(T::Atom(fp_lit(v)));
        }
        match &e.kind {
            ExprKind::Int(n) => Ok(T::big(*n)),
            ExprKind::Bool(b) => Ok(T::atom(b.to_string())),
            ExprKind::Unit => Ok(T::unit()),
            ExprKind::Str(segs) => self.string(segs, false),
            ExprKind::Ident(n) => match self.lookup(n) {
                Some(t) => Ok(t),
                None => match self.res(e.id) {
                    Some(Res::Variant { enum_name, variant }) => self.ctor(enum_name, variant, vec![], e),
                    _ => self.unsup(e.span, format!("the name `{n}` here is")),
                },
            },
            ExprKind::Float(f) => Ok(T::Atom(fp_lit(*f))),
            ExprKind::Unary(UnOp::Neg, x) if matches!(self.p.root(&self.ty(x)), Ty::Float) => Ok(T::app("fp.neg", vec![self.pure(x)?])),
            ExprKind::Unary(UnOp::Neg, x) => Ok(T::app("-", vec![self.pure(x)?])),
            ExprKind::Unary(UnOp::Not, x) => Ok(T::negate(self.pure(x)?)),
            ExprKind::Binary(op, a, b) => {
                let aty = self.ty(a);
                let (a, b) = (self.pure(a)?, self.pure(b)?);
                self.bin(*op, &aty, a, b, false, e.span)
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
            ExprKind::Block(_) if mizan_check::iterate::lowered(e).is_some() => {
                self.unsup_hint(e.span, "a loop over an iterator is", "loop over a list, a range or a map")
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
                    Some(Res::MapEmpty) => self.map_empty(e),
                    Some(Res::Record(_)) | Some(Res::Variant { .. }) => self.construct(e, args, false),
                    Some(r @ (Res::Fn { .. } | Res::Method { trait_name: None, .. })) => {
                        let key = self.p.callee_key(r).unwrap();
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
                Some(Res::MapEmpty) => self.map_empty(e),
                Some(Res::IntConv { to, mode }) => self.int_conv(*to, *mode, &args[0].value, e, false),
                Some(Res::Builtin(b)) => self.builtin(b, name, recv, args, e, false),
                Some(r @ Res::Method { trait_name: None, .. }) => {
                    let key = self.p.callee_key(r).unwrap();
                    self.app_pure(&key, Some(recv), args, e)
                }
                Some(Res::Method { self_ty, trait_name: Some(tr), trait_args, name: m, .. }) => {
                    let st = self.subst_self(self_ty);
                    let key = self.trait_key(&self.trait_ty(tr, trait_args), &st, m);
                    let has_self = self.p.fns.get(&key).is_some_and(|f| f.decl.params.first().is_some_and(|p| p.name == "self" && p.ty.is_none()));
                    if matches!(st, Ty::Param(_) | Ty::Dyn(_)) || !self.p.fns.contains_key(&key) {
                        return self.unsup(e.span, format!("calling the trait method `{tr}.{m}` on `{st}` in a contract or law is"));
                    }
                    self.app_pure(&key, has_self.then_some(&**recv), args, e)
                }
                _ => self.unsup(e.span, format!("method `.{name}()` is")),
            },
            ExprKind::Field { .. } if matches!(self.res(e.id), Some(Res::IntLimit { .. })) => {
                let Some(Res::IntLimit { kind, max }) = self.res(e.id) else { unreachable!() };
                let (lo, hi, _) = Self::ibounds(*kind);
                Ok(T::big(if *max { hi } else { lo }))
            }
            ExprKind::Field { recv, name, .. } => {
                let rt = self.ty(recv);
                let r = self.record_of(&rt, e.span)?;
                let rn = r.name.clone();
                let x = self.pure(recv)?;
                Ok(T::app(q(&format!("{rn}.{name}")), vec![x]))
            }
            ExprKind::Index { recv, index } => {
                if map_kv(&self.p.root(&self.ty(recv))).is_some() {
                    let (r, k) = (self.pure(recv)?, self.pure(index)?);
                    return Ok(T::app("Some.value", vec![T::app("select", vec![T::app("Map.arr", vec![r]), k])]));
                }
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
        let mut t = self.expr_kind(e)?;
        if let (true, T::Var(ir)) = (self.held.contains(&e.id), &t) {
            // The left side of `n += ...` has no type of its own.
            let ty = self.tys.get(ir).cloned().unwrap_or_else(|| self.ty(e));
            let c = self.temp(&ty, e.span)?;
            self.emit(S::Assign(c.clone(), t));
            t = T::var(c);
        }
        if let Some(target) = self.p.info.ann.narrow.get(&e.id) {
            let f = self.facts(target, &t, e.span)?;
            let msg = format!("`{}` may not satisfy refinement `{target}`", self.snip(e.span));
            self.check(Kind::Refinement, e.span, msg, f);
            self.sites.push(Site::Narrow(e.id));
        }
        if let Some((tr, _)) = self.p.info.ann.dyn_coerce.get(&e.id) {
            let d = self.temp(&Ty::Dyn(tr.clone()), e.span)?;
            self.emit(S::Havoc(d.clone()));
            return Ok(T::var(d));
        }
        Ok(t)
    }

    /// Record an `Int` `+ - *` whose overflow check is lowered here.
    fn arith_site(&mut self, op: BinOp, aty: &Ty, id: NodeId) {
        if !self.math && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) && matches!(self.p.root(aty), Ty::Int) {
            self.sites.push(Site::Arith(id));
        }
    }

    /// The trait of a call, with the types given for its parameters.
    fn trait_ty(&self, name: &str, args: &[Ty]) -> TraitTy {
        TraitTy { name: name.into(), args: args.iter().map(|t| self.subst_self(t)).collect() }
    }

    /// The key of the method `name` of the impl of `tr` for `st`.
    fn trait_key(&self, tr: &TraitTy, st: &Ty, name: &str) -> String {
        format!("{}.{}.{name}", crate::prog::type_name(st), self.p.info.traits.key(&tr.name, &tr.args, st))
    }

    fn subst_self(&self, t: &Ty) -> Ty {
        if self.self_sub.is_empty() { t.clone() } else { t.subst(&self.self_sub) }
    }

    /// A call of trait method `tr.name` on `Self = self_ty`. With a concrete type it is a call of
    /// that impl's method (its own contract and the trait's). On a `dyn` value or a type
    /// parameter the trait's `requires` is an obligation; the result is fresh, of its type, and
    /// satisfies the trait's `ensures` when every impl of the method in the program is proved
    /// against it.
    fn call_trait(&mut self, tr: &TraitTy, name: &str, self_ty: &Ty, recv: Option<&Expr>, args: &[Arg], e: &Expr) -> R<T> {
        let st = self.subst_self(self_ty);
        if !matches!(st, Ty::Param(_) | Ty::Dyn(_)) {
            let key = self.trait_key(tr, &st, name);
            if !self.p.fns.contains_key(&key) {
                return self.unsup(e.span, format!("calling `{tr}.{name}` on `{st}` (a generic or built-in impl) is"));
            }
            return self.call_user(&key, recv, args, e);
        }
        let Some(sig) = self.p.traits.get(&tr.name).and_then(|t| t.methods.iter().find(|m| m.name == name)) else {
            return self.unsup(e.span, format!("calling `{tr}.{name}` is"));
        };
        if sig.params.iter().any(|p| p.inout) {
            return self.unsup(e.span, "trait methods with `inout` parameters are");
        }
        let names: Vec<String> = sig.params.iter().map(|p| p.name.clone()).collect();
        let off = usize::from(recv.is_some());
        let slots = self.arrange(&names, args, off, e.span)?;
        let vals = self.args(recv, args, &slots, e)?.into_iter().map(|(_, v)| v).collect::<Vec<T>>();
        for (sp, t) in self.trait_clauses(tr, sig, &st, &vals, &vals, None)? {
            let msg = format!("precondition of `{tr}.{name}` may not hold: requires `{}`", self.snip(sp));
            self.check(Kind::Precondition, e.span, msg, t);
        }
        let ty = self.ty(e);
        if matches!(self.p.root(&ty), Ty::Unit) {
            return Ok(T::unit());
        }
        let r = self.temp(&ty, e.span)?;
        self.emit(S::Havoc(r.clone()));
        let f = self.facts(&ty, &T::var(&r), e.span)?;
        self.emit(S::Assume(f));
        if self.p.trait_method_proved(&tr.name, name) {
            if !sig.ensures.is_empty() {
                for prefix in self.p.trait_impls.get(&tr.name).into_iter().flatten().flatten() {
                    self.relies.push(format!("{prefix}.{name}"));
                }
            }
            for (_, t) in self.trait_clauses(tr, sig, &st, &vals, &vals, Some(&T::var(&r)))? {
                self.emit(S::Assume(t));
            }
        }
        Ok(T::var(r))
    }

    fn expr_kind(&mut self, e: &Expr) -> R<T> {
        if let Some(c @ (Res::FloatPi | Res::FloatE)) = self.res(e.id) {
            let v = if matches!(c, Res::FloatPi) { std::f64::consts::PI } else { std::f64::consts::E };
            return Ok(T::Atom(fp_lit(v)));
        }
        match &e.kind {
            ExprKind::Int(n) => {
                let t = T::big(*n);
                let ty = self.ty(e);
                if self.p.refinement(&ty).is_some() {
                    let f = self.facts(&ty, &t, e.span)?;
                    self.check(Kind::Refinement, e.span, format!("`{n}` may not satisfy refinement `{ty}`"), f);
                }
                Ok(t)
            }
            ExprKind::Ident(n) if self.lookup(n).is_none() && matches!(self.res(e.id), Some(Res::Fn { .. })) => {
                let key = self.res(e.id).and_then(|r| self.p.callee_key(r)).unwrap_or_default();
                if let Some(cur) = self.cur {
                    if self.p.fns.contains_key(&key) && self.p.same_group(&cur.key, &key) {
                        return self.unsup_hint(e.span, format!("using `{n}` (of the enclosing function's recursion group) as a function value is"), "termination through function values cannot be checked");
                    }
                }
                let f = self.temp(&self.ty(e), e.span)?;
                self.emit(S::Havoc(f.clone()));
                Ok(T::var(f))
            }
            ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) => self.pure(e),
            ExprKind::Str(segs) => self.string(segs, true),
            ExprKind::Float(f) => Ok(T::Atom(fp_lit(*f))),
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
            ExprKind::Unary(UnOp::Neg, x) if matches!(self.p.root(&self.ty(x)), Ty::Float) => Ok(T::app("fp.neg", vec![self.expr(x)?])),
            ExprKind::Unary(UnOp::Neg, x) => {
                let k = self.sized(&self.ty(x));
                let v = self.expr(x)?;
                if !self.math {
                    let (lo, _, tn) = Self::ibounds(k);
                    let msg = format!("`{}` may overflow {tn} (negating the minimum)", self.snip(e.span));
                    self.check(Kind::Overflow, e.span, msg, T::app("distinct", vec![v.clone(), T::big(lo)]));
                }
                Ok(T::app("-", vec![v]))
            }
            ExprKind::Unary(UnOp::Not, x) => Ok(T::negate(self.expr(x)?)),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), a, b) => {
                let a = self.expr(a)?;
                let (bs, bt) = self.block(|s| s.expr(b))?;
                if bs.is_empty() {
                    return self.binop(*op, a, bt, true, e.span, None);
                }
                let tmp = self.temp(&Ty::Bool, e.span)?;
                let mut with_b = bs;
                with_b.push(S::Assign(tmp.clone(), bt));
                let short = vec![S::Assign(tmp.clone(), T::atom(if *op == BinOp::And { "false" } else { "true" }))];
                self.emit(if *op == BinOp::And { S::If(a, with_b, short) } else { S::If(a, short, with_b) });
                Ok(T::var(tmp))
            }
            ExprKind::Binary(op, a, b) => {
                let aty = self.ty(a);
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                self.arith_site(*op, &aty, e.id);
                self.bin(*op, &aty, a, b, true, e.span)
            }
            ExprKind::Call { callee, args, .. } => match self.res(e.id) {
                Some(Res::MapEmpty) => self.map_empty(e),
                Some(Res::Record(_)) | Some(Res::Variant { .. }) => self.construct(e, args, true),
                Some(r @ (Res::Fn { .. } | Res::Method { trait_name: None, .. })) => {
                    let key = self.p.callee_key(r).unwrap();
                    if self.p.info.ann.piped_method.contains(&e.id) && !args.is_empty() {
                        self.call_user(&key, Some(&args[0].value), &args[1..], e)
                    } else {
                        self.call_user(&key, None, args, e)
                    }
                }
                Some(Res::Closure) => {
                    let f = self.expr(callee)?;
                    self.call_value(f, args, e)
                }
                Some(Res::Method { self_ty, trait_name: Some(tr), trait_args, name, .. }) => {
                    let piped = self.p.info.ann.piped_method.contains(&e.id) && !args.is_empty();
                    if piped {
                        self.call_trait(&self.trait_ty(tr, trait_args), name, self_ty, Some(&args[0].value), &args[1..], e)
                    } else {
                        self.call_trait(&self.trait_ty(tr, trait_args), name, self_ty, None, args, e)
                    }
                }
                Some(Res::Check { .. }) => self.unsup_hint(e.span, "`T.check(...)` is", "narrow with if-conditions instead"),
                _ => self.unsup(e.span, format!("calling `{}` is", self.snip(callee.span))),
            },
            ExprKind::MethodCall { recv, name, args, .. } => match self.res(e.id) {
                Some(Res::MapEmpty) => self.map_empty(e),
                Some(Res::IntConv { to, mode }) => self.int_conv(*to, *mode, &args[0].value, e, true),
                Some(Res::Closure) => {
                    let rn = self.record_of(&self.ty(recv), e.span)?.name.clone();
                    let x = self.expr(recv)?;
                    self.call_value(T::app(q(&format!("{rn}.{name}")), vec![x]), args, e)
                }
                Some(Res::BuiltinMut(b)) if (b == "insert" || b == "remove") && map_kv(&self.p.root(&self.ty(recv))).is_some() => self.map_mut(b, recv, args, e),
                Some(Res::BuiltinMut(b)) if b == "push" && list_elem(&self.p.root(&self.ty(recv))).is_some() => {
                    let r = self.expr(recv)?;
                    let v = self.expr(&args[0].value)?;
                    self.stable_place(recv, e)?;
                    let nv = T::app("seq.++", vec![r, T::app("seq.unit", vec![v])]);
                    self.change_place(recv, nv, true, e.span)?;
                    Ok(T::unit())
                }
                Some(Res::BuiltinMut(b)) if b == "pop" && list_elem(&self.p.root(&self.ty(recv))).is_some() => {
                    self.stable_place(recv, e)?;
                    let r = self.expr(recv)?;
                    let ty = self.ty(e);
                    let s = self.sort(&ty, e.span)?;
                    let last = T::app("-", vec![T::app("seq.len", vec![r.clone()]), T::int(1)]);
                    let some = T::le(T::int(0), last.clone());
                    let out = self.temp(&ty, e.span)?;
                    let val = T::app(format!("(as Some {s})"), vec![T::app("seq.nth", vec![r.clone(), last.clone()])]);
                    self.emit(S::Assign(out.clone(), T::app("ite", vec![some.clone(), val, T::Atom(format!("(as None {s})"))])));
                    let nv = T::app("ite", vec![some, T::app("seq.extract", vec![r.clone(), T::int(0), last]), r]);
                    self.change_place(recv, nv, true, e.span)?;
                    Ok(T::var(out))
                }
                Some(Res::Builtin(b)) => self.builtin(b, name, recv, args, e, true),
                Some(r @ Res::Method { trait_name: None, .. }) => {
                    let key = self.p.callee_key(r).unwrap();
                    self.call_user(&key, Some(recv), args, e)
                }
                Some(Res::Method { self_ty, trait_name: Some(tr), trait_args, name: m, .. }) => {
                    let has_self = self.p.traits.get(tr).and_then(|t| t.methods.iter().find(|x| x.name == *m)).is_some_and(|d| d.params.first().is_some_and(|p| p.name == "self"));
                    self.call_trait(&self.trait_ty(tr, trait_args), m, self_ty, has_self.then_some(&**recv), args, e)
                }
                _ => self.unsup(e.span, format!("method `.{name}()` is")),
            },
            ExprKind::Field { .. } if matches!(self.res(e.id), Some(Res::IntLimit { .. })) => {
                let Some(Res::IntLimit { kind, max }) = self.res(e.id) else { unreachable!() };
                let (lo, hi, _) = Self::ibounds(*kind);
                Ok(T::big(if *max { hi } else { lo }))
            }
            ExprKind::Field { recv, name, .. } => {
                let rt = self.ty(recv);
                let r = self.record_of(&rt, e.span)?;
                let rn = r.name.clone();
                let x = self.expr(recv)?;
                Ok(T::app(q(&format!("{rn}.{name}")), vec![x]))
            }
            ExprKind::Index { recv, index } => {
                if let Some((_, v)) = map_kv(&self.p.root(&self.ty(recv))) {
                    let (r, k) = (self.expr(recv)?, self.expr(index)?);
                    let cell = T::app("select", vec![T::app("Map.arr", vec![r]), k]);
                    let msg = format!("key may be missing in `{}`", self.snip(e.span));
                    let present = self.is_ctor("Some", cell.clone(), &Ty::option(v.clone()));
                    self.check(Kind::Index, e.span, msg, present);
                    let val = T::app("Some.value", vec![cell]);
                    let f = self.facts(&v, &val, e.span)?;
                    self.emit(S::Assume(f));
                    return Ok(val);
                }
                if list_elem(&self.p.root(&self.ty(recv))).is_none() {
                    return self.unsup(e.span, format!("indexing `{}` is", self.ty(recv)));
                }
                let (r, i) = (self.expr(recv)?, self.expr(index)?);
                let msg = format!("index may be out of bounds in `{}`", self.snip(e.span));
                let ok = T::and(vec![T::le(T::int(0), i.clone()), T::lt(i.clone(), T::app("seq.len", vec![r.clone()]))]);
                self.check(Kind::Index, e.span, msg, ok);
                self.sites.push(Site::Index(e.id));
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
                self.sites.push(Site::Construct(r.name.clone(), e.id));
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
            ExprKind::Block(_) if mizan_check::iterate::lowered(e).is_some() => {
                self.unsup_hint(e.span, "a loop over an iterator is", "loop over a list, a range or a map")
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
                self.loops += 1;
                let bs = self.block(|s| {
                    s.push();
                    let r = s.expr(body);
                    s.pop();
                    r
                });
                self.loops -= 1;
                let (bs, _) = bs?;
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
                self.sites.push(Site::Loop(e.id));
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
            ExprKind::Try(_) if matches!(self.p.info.ann.res.get(&e.id), Some(mizan_check::Res::Method { .. })) => self.unsup(e.span, "`?` with a `From` error conversion"),
            ExprKind::Try(inner) => self.try_op(inner, e),
            ExprKind::TypeArgs { .. } => self.unsup(e.span, "explicit type arguments outside a call"),
            ExprKind::Lambda { params, body, .. } => self.lambda(params, body, e),
            ExprKind::For { pat, iter, body } => self.for_loop(pat, iter, body, e),
            ExprKind::Loop(_) => self.unsup_hint(e.span, "`loop` is", "use `while true` with `invariant`, `decreases` and `break`"),
            ExprKind::Break(Some(_)) => self.unsup(e.span, "`break` with a value is"),
            ExprKind::Break(None) | ExprKind::Continue if self.loops > 0 => {
                self.emit(if matches!(e.kind, ExprKind::Continue) { S::Continue } else { S::Break });
                Ok(T::unit())
            }
            ExprKind::Break(None) | ExprKind::Continue => self.unsup(e.span, "`break` or `continue` outside a loop of the same function is"),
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
                    StmtKind::Let { pat, value, mutable, .. } => match &pat.kind {
                        PatKind::Bind(n) => {
                            let pty = self.p.info.ann.types.get(&pat.id).cloned().unwrap_or(Ty::Error);
                            let v = match value {
                                Some(v) => Some(self.expr(v)?),
                                None => None,
                            };
                            let ir = self.fresh_ir(n, &pty, pat.span)?;
                            if let (false, Some(T::Var(src))) = (*mutable, &v) {
                                if let Some(c) = self.known.get(src).cloned() {
                                    self.known.insert(ir.clone(), c);
                                }
                            }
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
                        self.stable_place(target, value)?;
                        let v = match op {
                            None => self.expr(value)?,
                            Some(o) => {
                                let tty = match self.ty(target) {
                                    Ty::Error => self.ty(value),
                                    t => t,
                                };
                                let cur = self.expr(target)?;
                                let rhs = self.expr(value)?;
                                self.arith_site(*o, &tty, target.id);
                                self.bin(*o, &tty, cur, rhs, true, s.span)?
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
                        self.change_place(target, v, false, target.span)?;
                    }
                    StmtKind::Expr(x) => {
                        let v = self.expr(x)?;
                        if i + 1 == stmts.len() && !self.p.info.ann.unwanted.contains(&x.id) {
                            last = v;
                        }
                    }
                    StmtKind::Assert(x) => {
                        let t = self.pure(x)?;
                        let msg = format!("assertion may fail: `{}`", self.snip(x.span));
                        self.check(Kind::Assert, x.span, msg, t);
                        self.sites.push(Site::Assert(x.id));
                    }
                }
            }
            Ok(last)
        })();
        self.pop();
        r
    }

    /// The place `target` was changed to `v` by the statement or call at `at`: the refinements
    /// of its parts must hold again, and with `whole` the one of the place itself, as in
    /// `Annotations::recheck`.
    fn change_place(&mut self, target: &Expr, v: T, whole: bool, at: Span) -> R<()> {
        if self.p.info.ann.recheck.contains_key(&target.id) {
            self.sites.push(Site::Place(target.id));
        }
        self.assign_place(target, v, whole, at)
    }

    /// The predicates of the refinement chain of `t` for `x` (`facts` without those of its base).
    fn refined_facts(&mut self, t: &Ty, x: &T) -> R<T> {
        let mut out = Vec::new();
        let mut t = t.clone();
        while let Some((_, base, lo, hi, pred)) = self.p.refinement(&t) {
            out.extend(lo.map(|l| T::le(T::int(l), x.clone())));
            out.extend(hi.map(|h| T::le(x.clone(), T::int(h))));
            if let Some(pr) = pred {
                self.push();
                self.bind("it", x.clone());
                let r = self.pure(pr);
                self.pop();
                out.push(r?);
            }
            t = base;
        }
        Ok(T::and(out))
    }

    fn assign_place(&mut self, target: &Expr, v: T, whole: bool, at: Span) -> R<()> {
        let tt = self.ty(target);
        let mut v = v;
        if whole && !self.half && self.p.refinement(&tt).is_some() {
            let n = self.temp(&tt, at)?;
            self.emit(S::Assign(n.clone(), v));
            v = T::var(n);
            let f = self.refined_facts(&tt, &v)?;
            let msg = format!("this change may break refinement `{tt}` of `{}`", self.snip(target.span));
            self.check(Kind::Refinement, at, msg, f);
        }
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
                let x = self.val(recv, !self.raw)?;
                let mut vals: Vec<T> = r.fields.iter().map(|f| T::app(q(&format!("{}.{}", r.name, f.name)), vec![x.clone()])).collect();
                let Some(i) = r.fields.iter().position(|f| f.name == *name) else { return self.unsup(target.span, "this field is") };
                vals[i] = v;
                self.record_invariants(&r.name, &vals, target.span)?;
                self.assign_place(recv, T::app(q(&format!("{}.new", r.name)), vals), true, at)
            }
            ExprKind::Index { recv, index } => {
                let rt = self.ty(recv);
                if let Some((_, vt)) = map_kv(&self.p.root(&rt)) {
                    let vs = self.sort(&vt, target.span)?;
                    let (r, k) = (self.val(recv, !self.raw)?, self.val(index, !self.raw)?);
                    let arr = T::app("Map.arr", vec![r.clone()]);
                    let size = T::app("Map.size", vec![r]);
                    let present = self.is_ctor("Some", T::app("select", vec![arr.clone(), k.clone()]), &Ty::option(vt.clone()));
                    let new = T::app(
                        "Map.mk",
                        vec![T::app("store", vec![arr, k, T::app(format!("(as Some (Option {vs}))"), vec![v])]), T::app("ite", vec![present, size.clone(), T::app("+", vec![size, T::int(1)])])],
                    );
                    return self.assign_place(recv, new, true, at);
                }
                if list_elem(&self.p.root(&rt)).is_none() {
                    return self.unsup(target.span, format!("assigning into `{rt}` is"));
                }
                let (r, i) = (self.val(recv, !self.raw)?, self.val(index, !self.raw)?);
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
                self.assign_place(recv, nv, true, at)
            }
            _ => self.unsup(target.span, "assigning to this is"),
        }
    }

    /// The arguments of a call by parameter, evaluated in written order (the receiver first).
    fn args<'e>(&mut self, recv: Option<&'e Expr>, args: &'e [Arg], slots: &[Option<&'e Arg>], e: &Expr) -> R<Vec<(&'e Expr, T)>> {
        let mut out: Vec<Option<(&'e Expr, T)>> = slots.iter().map(|_| None).collect();
        if let Some(r) = recv {
            out[0] = Some((r, self.expr(r)?));
        }
        for a in args {
            let v = self.expr(&a.value)?;
            if let Some(j) = slots.iter().position(|s| s.is_some_and(|s| std::ptr::eq(s, a))) {
                out[j] = Some((&a.value, v));
            }
        }
        match out.into_iter().collect() {
            Some(v) => Ok(v),
            None => self.unsup(e.span, "a call with missing arguments is"),
        }
    }

    /// `assign_place` reads the indices of `place` again when `by` stores into it, so nothing
    /// that `by` evaluates or changes may give them another value.
    fn stable_place(&mut self, place: &Expr, by: &Expr) -> R<()> {
        let ann = &self.p.info.ann;
        let mut names = HashSet::new();
        changed(ann, by, &mut names);
        if let Some(n) = root(place) {
            // Its own store happens after the indices are read.
            names.remove(n);
        }
        let mut p = place;
        loop {
            match &p.kind {
                ExprKind::Field { recv, .. } => p = recv,
                ExprKind::Index { recv, index } => {
                    let mut bad = ann.has_mut(index);
                    visit(index, &mut |x| bad |= matches!(&x.kind, ExprKind::Ident(n) if names.contains(n)));
                    if bad {
                        return self.unsup_hint(index.span, "an index that the same statement changes is", "compute the index first: `let i = ...`");
                    }
                    p = recv;
                }
                _ => return Ok(()),
            }
        }
    }

    fn call_user(&mut self, key: &str, recv: Option<&Expr>, args: &[Arg], e: &Expr) -> R<T> {
        let Some(fi) = self.p.fns.get(key) else { return self.unsup(e.span, format!("calling `{key}` is")) };
        let generic = !fi.decl.generics.is_empty();
        if generic {
            // A generic function is proved once, reading `==` on its type parameters as identity;
            // IEEE equality on floats is not identity (NaN, -0.0).
            let float = |t: &Ty| self.p.contains(t, &|t| matches!(t, Ty::Float));
            if float(&self.ty(e)) || recv.into_iter().chain(args.iter().map(|a| &a.value)).any(|a| float(&self.ty(a))) {
                return self.unsup_hint(e.span, format!("instantiating the generic function `{}` with a type that contains Float64 is", fi.decl.name), "its proof reads `==` on type parameters as identity, which IEEE equality is not");
            }
            let keyed = |t: &Ty| self.p.contains(t, &|t| self.p.has_order_key(t));
            if keyed(&self.ty(e)) || recv.into_iter().chain(args.iter().map(|a| &a.value)).any(|a| keyed(&self.ty(a))) {
                return self.unsup_hint(e.span, format!("instantiating the generic function `{}` with a type that defines an `order_key` is", fi.decl.name), "its proof reads map keys of a type parameter as distinct when they differ");
            }
        }
        let names: Vec<String> = fi.params.iter().map(|p| p.0.clone()).collect();
        let off = usize::from(recv.is_some());
        let slots = self.arrange(&names, args, off, e.span)?;
        let mut vals = Vec::new();
        let mut places: Vec<(usize, &Expr)> = Vec::new();
        for (j, (ae, v)) in self.args(recv, args, &slots, e)?.into_iter().enumerate() {
            vals.push(v);
            if fi.params[j].2 {
                self.stable_place(ae, e)?;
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
            self.bind(&format!("old!{pn}"), v.clone());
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
        if let (Some((tr, sig)), Some(st)) = (&fi.trait_sig, &fi.self_ty) {
            for (sp, t) in self.trait_clauses(tr, sig, st, &vals, &vals, None)? {
                let msg = format!("precondition of `{tr}.{}` may not hold: requires `{}`", sig.name, self.snip(sp));
                self.check(Kind::Precondition, e.span, msg, t);
            }
        }
        for (sp, t) in reqs {
            let msg = format!("precondition of `{callee}` may not hold: requires `{}`", self.snip(sp));
            self.check(Kind::Precondition, e.span, msg, t);
        }
        self.sites.push(Site::Call(key.to_string(), e.id));
        let res = if fi.decl.kind == FnKind::Lemma || matches!(self.p.root(&fi.ret), Ty::Unit) {
            T::unit()
        } else if self.p.appable(fi) {
            T::app(fi.sym.clone(), vals.clone())
        } else {
            let t = self.temp(&if generic { self.ty(e) } else { fi.ret.clone() }, e.span)?;
            self.emit(S::Havoc(t.clone()));
            T::var(t)
        };
        let mut new_vals = vals.clone();
        let mut writes = Vec::new();
        for (j, ae) in &places {
            let pt = if generic { self.ty(ae) } else { fi.params[*j].1.clone() };
            let nv = self.temp(&pt, ae.span)?;
            self.emit(S::Havoc(nv.clone()));
            let f = self.facts(&pt, &T::var(&nv), ae.span)?;
            self.emit(S::Assume(f));
            new_vals[*j] = T::var(&nv);
            writes.push((*ae, T::var(nv)));
        }
        let rty = if generic { self.ty(e) } else { fi.ret.clone() };
        let rf = self.facts(&rty, &res, e.span)?;
        self.emit(S::Assume(rf));
        self.push();
        for (j, pn) in names.iter().enumerate() {
            self.bind(pn, new_vals[j].clone());
            self.bind(&format!("old!{pn}"), vals[j].clone());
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
        if let (Some((tr, sig)), Some(st), Some(Level::Proved)) = (&fi.trait_sig, &fi.self_ty, fi.level) {
            if !sig.ensures.is_empty() {
                self.relies.push(fi.key.clone());
            }
            for (_, t) in self.trait_clauses(tr, sig, st, &new_vals, &vals, Some(&res))? {
                self.emit(S::Assume(t));
            }
        }
        // Storing into a field or an element checks the invariants of the records around it.
        // The call has written all its places by then, so two places of one variable are stored
        // first and checked together. Until then nothing is assumed of the values around them.
        let two = |p: &Expr| places.iter().filter(|(_, q)| root(q) == root(p)).count() > 1;
        let mut check = Vec::new();
        for (place, v) in writes {
            if two(place) {
                (self.half, self.raw) = (true, true);
                let r = self.assign_place(place, v, true, e.span);
                (self.half, self.raw) = (false, false);
                r?;
                check.push(place);
            } else {
                self.change_place(place, v, true, e.span)?;
            }
        }
        for place in check {
            let v = self.pure(place)?;
            self.raw = true;
            let r = self.change_place(place, v, true, e.span);
            self.raw = false;
            r?;
        }
        Ok(res)
    }

    // ----- strings, maps, lambdas, `for` loops, `?` -----
    fn val(&mut self, x: &Expr, code: bool) -> R<T> {
        if code {
            self.expr(x)
        } else {
            self.pure(x)
        }
    }

    /// A string literal with interpolations of `String`, `Int` and `Bool` values.
    fn string(&mut self, segs: &[StrSeg], code: bool) -> R<T> {
        let mut parts = Vec::new();
        for s in segs {
            match s {
                StrSeg::Lit(l) => {
                    if !l.is_empty() {
                        parts.push(T::Atom(smt_str(l)));
                    }
                }
                StrSeg::Expr(x) => {
                    let v = self.val(x, code)?;
                    match self.p.root(&self.ty(x)) {
                        Ty::Str => parts.push(v),
                        Ty::Int => parts.push(T::app("istr", vec![v])),
                        Ty::Bool => parts.push(T::app("ite", vec![v, T::atom("\"true\""), T::atom("\"false\"")])),
                        Ty::Float => parts.push(T::app("|fp!str|", vec![v])),
                        t => return self.unsup(x.span, format!("interpolating `{t}` values is")),
                    }
                }
            }
        }
        Ok(match parts.len() {
            0 => T::atom("\"\""),
            1 => parts.pop().unwrap(),
            _ => T::app("str.++", parts),
        })
    }

    fn str_op(&mut self, op: BinOp, a: T, b: T, span: Span) -> R<T> {
        use BinOp::*;
        Ok(match op {
            Add => T::app("str.++", vec![a, b]),
            Eq => T::eq(a, b),
            Ne => T::app("distinct", vec![a, b]),
            Lt => T::app("str.<", vec![a, b]),
            Le => T::app("str.<=", vec![a, b]),
            Gt => T::app("str.<", vec![b, a]),
            Ge => T::app("str.<=", vec![b, a]),
            _ => return self.unsup(span, format!("`{}` on String values is", op.symbol())),
        })
    }

    /// Built-in methods of List, String, Map, Option and Result.
    /// `T.from(x)`, `T.narrow(x)`, `T.try_from(x)`, `T.wrapping_from(x)`, `T.saturating_from(x)`:
    /// `narrow` carries an obligation that the value fits; the others are total.
    fn int_conv(&mut self, to: Option<IntKind>, mode: ConvMode, arg: &Expr, e: &Expr, code: bool) -> R<T> {
        let x = self.val(arg, code)?;
        let (lo, hi, tn) = Self::ibounds(to);
        Ok(match mode {
            ConvMode::From => x,
            ConvMode::Narrow => {
                if code {
                    let msg = format!("`{}` may be outside the range of {tn} ({lo}..={hi})", self.snip(e.span));
                    self.check(Kind::Refinement, e.span, msg, T::in_range(&x, lo, hi));
                }
                x
            }
            ConvMode::Wrapping => Self::wrap_to(x, to),
            ConvMode::Saturating => Self::clamp_to(x, to),
            ConvMode::Try => {
                let rt = self.ty(e);
                if !code {
                    return self.unsup_hint(e.span, "`T.try_from(...)` in a contract is", "compare with `T.MIN` and `T.MAX` instead");
                }
                // `Ok(x)` when it fits; otherwise an `Err` whose message is left unknown.
                let msg = self.temp(&Ty::Str, e.span)?;
                let okv = self.ctor("Result", "Ok", vec![x.clone()], e)?;
                let errv = self.ctor("Result", "Err", vec![T::var(msg)], e)?;
                let _ = rt;
                T::ite(T::in_range(&x, lo, hi), okv, errv)
            }
        })
    }

    fn builtin(&mut self, b: &str, name: &str, recv: &Expr, args: &[Arg], e: &Expr, code: bool) -> R<T> {
        let rt = self.p.root(&self.ty(recv));
        if let Ty::Sized(k) = rt {
            let k = Some(k);
            let r = self.val(recv, code)?;
            let a = match args.first() {
                Some(a) => Some(self.val(&a.value, code)?),
                None => None,
            };
            return Ok(match (b, a) {
                ("wrapping_add", Some(a)) => Self::wrap_to(T::app("+", vec![r, a]), k),
                ("wrapping_sub", Some(a)) => Self::wrap_to(T::app("-", vec![r, a]), k),
                ("wrapping_mul", Some(a)) => Self::wrap_to(T::app("*", vec![r, a]), k),
                ("bit_and" | "bit_or" | "bit_xor", Some(a)) => {
                    let f = match b {
                        "bit_and" => "bvand",
                        "bit_or" => "bvor",
                        _ => "bvxor",
                    };
                    Self::from_bv(T::app(f, vec![Self::to_bv(r, k), Self::to_bv(a, k)]), k)
                }
                ("bit_not", None) => Self::from_bv(T::app("bvnot", vec![Self::to_bv(r, k)]), k),
                ("shift_left" | "shift_right", Some(a)) => {
                    let n = k.map_or(64, IntKind::bits);
                    if code {
                        let msg = format!("shift amount in `{}` may be outside 0..{}", self.snip(e.span), n - 1);
                        self.check(Kind::Overflow, e.span, msg, T::in_range(&a, 0, i128::from(n) - 1));
                    }
                    let f = match (b, k.is_some_and(IntKind::signed)) {
                        ("shift_left", _) => "bvshl",
                        (_, true) => "bvashr",
                        _ => "bvlshr",
                    };
                    Self::from_bv(T::app(f, vec![Self::to_bv(r, k), Self::to_bv(a, k)]), k)
                }
                ("min", Some(a)) => T::ite(T::le(r.clone(), a.clone()), r, a),
                ("max", Some(a)) => T::ite(T::le(a.clone(), r.clone()), r, a),
                ("abs", None) => {
                    let (lo, _, tn) = Self::ibounds(k);
                    if code && !self.math {
                        let msg = format!("`{}` may overflow {tn} (abs of the minimum)", self.snip(e.span));
                        self.check(Kind::Overflow, e.span, msg, T::app("distinct", vec![r.clone(), T::big(lo)]));
                    }
                    T::ite(T::lt(r.clone(), T::int(0)), T::app("-", vec![r.clone()]), r)
                }
                _ => return self.unsup(e.span, format!("`.{name}()` on `{rt}` is")),
            });
        }
        match (&rt, b) {
            (Ty::List(_) | Ty::Str | Ty::Map(..), "len" | "is_empty") => {
                let r = self.val(recv, code)?;
                let len = match &rt {
                    Ty::List(_) => T::app("seq.len", vec![r]),
                    Ty::Str => T::app("str.len", vec![r]),
                    _ => T::app("Map.size", vec![r]),
                };
                Ok(if b == "len" { len } else { T::eq(len, T::int(0)) })
            }
            (Ty::Option(_), "is_some" | "is_none") | (Ty::Result(..), "is_ok" | "is_err") => {
                let r = self.val(recv, code)?;
                let tester = match b {
                    "is_some" => "Some",
                    "is_none" => "None",
                    "is_ok" => "Ok",
                    _ => "Err",
                };
                Ok(self.is_ctor(tester, r, &rt))
            }
            (Ty::Str, "contains" | "starts_with" | "ends_with") => {
                let r = self.val(recv, code)?;
                let a = self.val(&args[0].value, code)?;
                Ok(match b {
                    "contains" => T::app("str.contains", vec![r, a]),
                    "starts_with" => T::app("str.prefixof", vec![a, r]),
                    _ => T::app("str.suffixof", vec![a, r]),
                })
            }
            (Ty::Str, "slice" | "str_slice") => {
                let r = self.val(recv, code)?;
                let lo = self.val(&args[0].value, code)?;
                let hi = self.val(&args[1].value, code)?;
                if code {
                    let msg = format!("slice may be out of range in `{}`", self.snip(e.span));
                    let ok = T::and(vec![T::le(T::int(0), lo.clone()), T::le(lo.clone(), hi.clone()), T::le(hi.clone(), T::app("str.len", vec![r.clone()]))]);
                    self.check(Kind::Index, e.span, msg, ok);
                }
                Ok(T::app("str.substr", vec![r, lo.clone(), T::app("-", vec![hi, lo])]))
            }
            (Ty::Map(_, v), "get") => {
                let vt = (**v).clone();
                let r = self.val(recv, code)?;
                let k = self.val(&args[0].value, code)?;
                let cell = T::app("select", vec![T::app("Map.arr", vec![r]), k]);
                if code {
                    let f = self.facts(&Ty::option(vt), &cell, e.span)?;
                    self.emit(S::Assume(f));
                }
                Ok(cell)
            }
            (Ty::Map(_, v), "contains_key") => {
                let ot = Ty::option((**v).clone());
                let r = self.val(recv, code)?;
                let k = self.val(&args[0].value, code)?;
                Ok(self.is_ctor("Some", T::app("select", vec![T::app("Map.arr", vec![r]), k]), &ot))
            }
            (Ty::List(_), "any" | "all" | "map" | "filter" | "fold") => self.hof(b, recv, args, e, code),
            (Ty::Int, "to_float") => {
                let r = self.val(recv, code)?;
                Ok(T::app("|fp!of_int|", vec![r]))
            }
            (Ty::Float, _) => self.float_method(b, name, recv, args, e, code),
            _ => self.unsup(e.span, format!("`.{name}()` on `{rt}` is")),
        }
    }

    /// Methods of `Float64`, with the run-time checks of `to_int`, `clamp` and `format`.
    fn float_method(&mut self, b: &str, name: &str, recv: &Expr, args: &[Arg], e: &Expr, code: bool) -> R<T> {
        let x = self.val(recv, code)?;
        let mut a = Vec::new();
        for arg in args {
            a.push(self.val(&arg.value, code)?);
        }
        let rm = |m: &str, x: T| T::app("fp.roundToIntegral", vec![T::atom(m), x]);
        Ok(match (b, a.as_slice()) {
            ("abs", []) => T::app("fp.abs", vec![x]),
            ("sqrt", []) => T::app("fp.sqrt", vec![T::atom("RNE"), x]),
            ("floor", []) => rm("RTN", x),
            ("ceil", []) => rm("RTP", x),
            ("round", []) => rm("RNA", x),
            ("is_nan", []) => T::app("fp.isNaN", vec![x]),
            ("min", [y]) => T::app("|fp!min|", vec![x, y.clone()]),
            ("max", [y]) => T::app("|fp!max|", vec![x, y.clone()]),
            ("powf", [y]) => T::app("|fp!pow|", vec![x, y.clone()]),
            ("to_string", []) => T::app("|fp!str|", vec![x]),
            ("to_int", []) => {
                if code {
                    let lim = T::Atom(fp_lit(9_223_372_036_854_775_808.0));
                    let ok = T::and(vec![
                        T::negate(T::app("fp.isNaN", vec![x.clone()])),
                        T::negate(T::app("fp.isInfinite", vec![x.clone()])),
                        T::app("fp.lt", vec![x.clone(), lim.clone()]),
                        T::app("fp.leq", vec![T::app("fp.neg", vec![lim]), x.clone()]),
                    ]);
                    let msg = format!("`{}` may not fit in Int (NaN, infinite or out of range)", self.snip(e.span));
                    self.check(Kind::Overflow, e.span, msg, ok);
                }
                T::app("|fp!to_int|", vec![x])
            }
            ("clamp", [lo, hi]) => {
                if code {
                    let ok = T::and(vec![
                        T::negate(T::app("fp.isNaN", vec![lo.clone()])),
                        T::negate(T::app("fp.isNaN", vec![hi.clone()])),
                        T::negate(T::app("fp.gt", vec![lo.clone(), hi.clone()])),
                    ]);
                    let msg = format!("precondition of `clamp` may not hold in `{}`: the bounds must be numbers with lower <= upper", self.snip(e.span));
                    self.check(Kind::Precondition, e.span, msg, ok);
                }
                T::app("ite", vec![T::app("fp.lt", vec![x.clone(), lo.clone()]), lo.clone(), T::app("ite", vec![T::app("fp.gt", vec![x.clone(), hi.clone()]), hi.clone(), x])])
            }
            ("format_float", [p]) => {
                if code {
                    let ok = T::and(vec![T::le(T::int(0), p.clone()), T::le(p.clone(), T::int(30))]);
                    let msg = format!("precondition of `format` may not hold in `{}`: the precision must be in 0..=30", self.snip(e.span));
                    self.check(Kind::Precondition, e.span, msg, ok);
                }
                T::app("|fp!format|", vec![x, p.clone()])
            }
            _ => return self.unsup(e.span, format!("`.{name}()` on `Float64` is")),
        })
    }

    fn map_empty(&mut self, e: &Expr) -> R<T> {
        let Some((k, v)) = map_kv(&self.p.root(&self.ty(e))) else { return self.unsup(e.span, "this constructor is") };
        let (ks, vs) = (self.sort(&k, e.span)?, self.sort(&v, e.span)?);
        Ok(T::Atom(format!("(Map.mk ((as const (Array {ks} (Option {vs}))) (as None (Option {vs}))) 0)")))
    }

    /// `m.insert(k, v)` and `m.remove(k)`: the array is updated and the ghost size follows.
    fn map_mut(&mut self, b: &str, recv: &Expr, args: &[Arg], e: &Expr) -> R<T> {
        let Some((_, v)) = map_kv(&self.p.root(&self.ty(recv))) else { return self.unsup(e.span, "this call is") };
        let vs = self.sort(&v, e.span)?;
        let r = self.expr(recv)?;
        let k = self.expr(&args[0].value)?;
        self.stable_place(recv, e)?;
        let arr = T::app("Map.arr", vec![r.clone()]);
        let size = T::app("Map.size", vec![r]);
        let cell = T::app("select", vec![arr.clone(), k.clone()]);
        let present = self.is_ctor("Some", cell.clone(), &Ty::option(v.clone()));
        if b == "insert" {
            let nv = self.expr(&args[1].value)?;
            let new = T::app(
                "Map.mk",
                vec![T::app("store", vec![arr, k, T::app(format!("(as Some (Option {vs}))"), vec![nv])]), T::app("ite", vec![present, size.clone(), T::app("+", vec![size, T::int(1)])])],
            );
            self.change_place(recv, new, true, e.span)?;
            return Ok(T::unit());
        }
        let old = self.temp(&Ty::option(v.clone()), e.span)?;
        self.emit(S::Assign(old.clone(), cell));
        let f = self.facts(&Ty::option(v), &T::var(&old), e.span)?;
        self.emit(S::Assume(f));
        let new = T::app(
            "Map.mk",
            vec![T::app("store", vec![arr, k, T::Atom(format!("(as None (Option {vs}))"))]), T::app("ite", vec![present, T::app("-", vec![size.clone(), T::int(1)]), size])],
        );
        self.change_place(recv, new, true, e.span)?;
        Ok(T::var(old))
    }

    /// `xs.map/filter/any/all/fold(f)`. With a lambda literal, the lambda body's run-time checks
    /// are proved for an arbitrary element (and, for `fold`, an arbitrary accumulator of its type)
    /// and the result is described by quantified axioms over the body read as a pure expression.
    /// A closure created earlier in the function with a known body (a `let`-bound lambda) is read
    /// the same way; its checks were proved where it was created. Any other function value is
    /// opaque: the result has the right type and length (`map`) or is a sub-list (`filter`).
    /// `fold`'s result is only known to have its type, and to be the initial value for an
    /// empty list.
    fn hof(&mut self, b: &str, recv: &Expr, args: &[Arg], e: &Expr, code: bool) -> R<T> {
        let Some(elem) = list_elem(&self.p.root(&self.ty(recv))) else { return self.unsup(e.span, "this call is") };
        let Some(lam) = args.last() else { return self.unsup(e.span, "this call is") };
        let fold = b == "fold";
        let arity = if fold { 2 } else { 1 };
        if !code && !matches!(b, "any" | "all") {
            return self.unsup(e.span, format!("`.{b}()` in a contract is"));
        }
        let lit = match &lam.value.kind {
            ExprKind::Lambda { params, body, .. } => {
                if params.len() != arity {
                    return self.unsup(lam.value.span, "this lambda is");
                }
                Some((params.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), (**body).clone()))
            }
            _ => None,
        };
        if lit.is_none() && !code {
            return self.unsup_hint(lam.value.span, "function values other than lambda literals in a contract are", "write the function as `fn(x) => ...` at the call");
        }
        let init = if fold { Some(self.expr(&args[0].value)?) } else { None };
        let xs = if code {
            let x0 = self.expr(recv)?;
            let t = self.temp(&self.ty(recv), recv.span)?;
            self.emit(S::Assign(t.clone(), x0));
            T::var(t)
        } else {
            self.pure(recv)?
        };
        let len = T::app("seq.len", vec![xs.clone()]);
        let in_range = |k: &T| T::and(vec![T::le(T::int(0), k.clone()), T::lt(k.clone(), len.clone())]);
        // The body read as a pure function of its parameter, with the scope it sees.
        let known: Option<Closure> = match &lit {
            Some((ps, body)) => Some(Closure { params: ps.clone(), body: body.clone(), scope: None }),
            None => {
                let fv = self.expr(&lam.value)?;
                match &fv {
                    T::Var(ir) => self.known.get(ir).filter(|c| c.params.len() == arity).cloned(),
                    _ => None,
                }
            }
        };
        if code {
            if let Some((params, body)) = &lit {
                let saved = std::mem::replace(&mut self.loops, 0);
                let acc_ty = self.ty(e);
                let r = self.block(|s| {
                    s.push();
                    let r = (|| {
                        let ki = s.temp(&Ty::Int, e.span)?;
                        s.emit(S::Havoc(ki.clone()));
                        let k = T::var(&ki);
                        s.emit(S::Assume(in_range(&k)));
                        let x = T::app("seq.nth", vec![xs.clone(), k]);
                        let fx = s.facts(&elem, &x, e.span)?;
                        s.emit(S::Assume(fx));
                        if fold {
                            let ai = s.temp(&acc_ty, e.span)?;
                            s.emit(S::Havoc(ai.clone()));
                            let fa = s.facts(&acc_ty, &T::var(&ai), e.span)?;
                            s.emit(S::Assume(fa));
                            s.bind(&params[0], T::var(ai));
                            s.bind(&params[1], x);
                        } else {
                            s.bind(&params[0], x);
                        }
                        s.expr(body)
                    })();
                    s.pop();
                    r
                });
                self.loops = saved;
                let (stmts, _) = r?;
                if escapes(&stmts) {
                    return self.unsup(lam.value.span, "`return`, `break`, `continue` or `?` inside a lambda are");
                }
                self.emit(S::Scoped(stmts));
            }
        }
        // `pv(at)`: the body applied to `at`, when it is known and readable as a pure expression.
        let pv = |s: &mut Self, at: T, required: bool| -> R<Option<T>> {
            let Some(c) = &known else { return Ok(None) };
            if fold {
                return Ok(None);
            }
            let saved = c.scope.as_ref().map(|sc| std::mem::replace(&mut s.scopes, sc.clone()));
            let nd = s.diags.len();
            s.push();
            s.bind(&c.params[0], at);
            let r = s.pure(&c.body);
            s.pop();
            if let Some(sv) = saved {
                s.scopes = sv;
            }
            match r {
                Ok(t) => Ok(Some(t)),
                Err(()) if required => Err(()),
                Err(()) => {
                    s.diags.truncate(nd);
                    Ok(None)
                }
            }
        };
        let required = lit.is_some();
        match b {
            "all" | "any" => {
                let qv = self.bound();
                let k = T::var(&qv);
                match pv(self, T::app("seq.nth", vec![xs.clone(), k.clone()]), required)? {
                    Some(v) => Ok(if b == "all" { T::Quant(true, vec![qv], Box::new(T::imp(in_range(&k), v))) } else { T::Quant(false, vec![qv], Box::new(T::and(vec![in_range(&k), v]))) }),
                    None => {
                        let r = self.temp(&Ty::Bool, e.span)?;
                        self.emit(S::Havoc(r.clone()));
                        Ok(T::var(r))
                    }
                }
            }
            "map" => {
                let qv = self.bound();
                let k = T::var(&qv);
                let v = pv(self, T::app("seq.nth", vec![xs.clone(), k.clone()]), required)?;
                let ty = self.ty(e);
                let ys = self.temp(&ty, e.span)?;
                let y = T::var(&ys);
                self.emit(S::Havoc(ys.clone()));
                self.emit(S::Assume(T::eq(T::app("seq.len", vec![y.clone()]), len.clone())));
                match v {
                    Some(v) => self.emit(S::Assume(T::Quant(true, vec![qv], Box::new(T::imp(in_range(&k), T::eq(T::app("seq.nth", vec![y.clone(), k.clone()]), v)))))),
                    None => {
                        let f = self.facts(&ty, &y, e.span)?;
                        self.emit(S::Assume(f));
                    }
                }
                Ok(y)
            }
            "filter" => {
                let ys = self.temp(&self.ty(e), e.span)?;
                let y = T::var(&ys);
                self.emit(S::Havoc(ys.clone()));
                let ylen = T::app("seq.len", vec![y.clone()]);
                self.emit(S::Assume(T::le(ylen.clone(), len.clone())));
                let (qj, qk) = (self.bound(), self.bound());
                let (j, k) = (T::var(&qj), T::var(&qk));
                let yj = T::app("seq.nth", vec![y.clone(), j.clone()]);
                let pj = pv(self, yj.clone(), required)?.unwrap_or(T::tru());
                let jr = T::and(vec![T::le(T::int(0), j.clone()), T::lt(j, ylen)]);
                let from = T::Quant(false, vec![qk], Box::new(T::and(vec![in_range(&k), T::eq(yj, T::app("seq.nth", vec![xs.clone(), k.clone()]))])));
                self.emit(S::Assume(T::Quant(true, vec![qj], Box::new(T::imp(jr, T::and(vec![pj, from]))))));
                Ok(y)
            }
            _ => {
                let ty = self.ty(e);
                let r = self.temp(&ty, e.span)?;
                self.emit(S::Havoc(r.clone()));
                let f = self.facts(&ty, &T::var(&r), e.span)?;
                self.emit(S::Assume(f));
                if let Some(i) = init {
                    self.emit(S::Assume(T::imp(T::eq(len.clone(), T::int(0)), T::eq(T::var(&r), i))));
                }
                Ok(T::var(r))
            }
        }
    }

    /// A lambda that becomes a function value (stored, passed to a user function or returned).
    /// Its body is proved free of run-time errors for every argument of its parameter types, with
    /// the captured variables at their values here (closures capture by value). The value is an
    /// opaque `FnVal`; the body is remembered so that calls through a `let`-bound name in this
    /// function can read it.
    fn lambda(&mut self, params: &[Param], body: &Expr, e: &Expr) -> R<T> {
        let Ty::Fn(pts, _) = self.p.root(&self.ty(e)) else { return self.unsup(e.span, "this lambda is") };
        if let Some(cur) = self.cur {
            let mut calls = Vec::new();
            self.p.calls_in(body, &mut calls);
            for (k, sp) in calls {
                if self.p.same_group(&cur.key, &k) {
                    return self.unsup_hint(sp, format!("calling `{}` (of the enclosing function's recursion group) inside a closure is", self.p.fns[&k].decl.name), "termination through function values cannot be checked");
                }
            }
        }
        // Copy every captured name into a fresh constant: later assignments to the variable
        // outside the closure do not change what the closure sees.
        let pnames: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        let mut caps: Vec<(String, Ty)> = Vec::new();
        visit(body, &mut |x| {
            if let ExprKind::Ident(n) = &x.kind {
                if !pnames.contains(&n.as_str()) && !caps.iter().any(|(c, _)| c == n) {
                    caps.push((n.clone(), self.ty(x)));
                }
            }
        });
        let mut snap = Vec::new();
        for (n, t) in caps {
            let Some(v) = self.lookup(&n) else { continue };
            let c = self.temp(&t, e.span)?;
            self.emit(S::Assign(c.clone(), v));
            snap.push((n, T::var(c)));
        }
        let saved = std::mem::replace(&mut self.loops, 0);
        let r = self.block(|s| {
            s.push();
            let r = (|| {
                for (p, t) in params.iter().zip(&pts) {
                    let a = s.temp(t, p.span)?;
                    s.display.insert(a.clone(), p.name.clone());
                    s.emit(S::Havoc(a.clone()));
                    let f = s.facts(t, &T::var(&a), p.span)?;
                    s.emit(S::Assume(f));
                    s.bind(&p.name, T::var(a));
                }
                s.expr(body)
            })();
            s.pop();
            r
        });
        self.loops = saved;
        let (stmts, _) = r?;
        if escapes(&stmts) {
            return self.unsup(e.span, "`return`, `break`, `continue` or `?` inside a lambda are");
        }
        self.emit(S::Scoped(stmts));
        let f = self.temp(&self.ty(e), e.span)?;
        self.emit(S::Havoc(f.clone()));
        self.known.insert(f.clone(), Closure { params: pnames.iter().map(|s| s.to_string()).collect(), body: body.clone(), scope: Some(vec![snap]) });
        Ok(T::var(f))
    }

    /// `f(args)` where `f` is a function value. A closure whose body is known (a lambda bound
    /// with `let` in this function) gives the body read as a pure expression; any other call is
    /// opaque: a fresh result of the call's type (two calls may differ, since the function may
    /// perform effects).
    fn call_value(&mut self, fv: T, args: &[Arg], e: &Expr) -> R<T> {
        let mut vals = Vec::new();
        for a in args {
            if a.name.is_some() || a.inout {
                return self.unsup(a.value.span, "named or `inout` arguments to a function value are");
            }
            vals.push(self.expr(&a.value)?);
        }
        let ty = self.ty(e);
        let r = self.temp(&ty, e.span)?;
        let known = match &fv {
            T::Var(ir) => self.known.get(ir).filter(|c| c.params.len() == vals.len()).cloned(),
            _ => None,
        };
        let mut val = None;
        if let Some(c) = known {
            let saved = c.scope.as_ref().map(|sc| std::mem::replace(&mut self.scopes, sc.clone()));
            let nd = self.diags.len();
            self.push();
            for (pn, v) in c.params.iter().zip(&vals) {
                self.bind(pn, v.clone());
            }
            let t = self.pure(&c.body);
            self.pop();
            if let Some(sv) = saved {
                self.scopes = sv;
            }
            match t {
                Ok(t) => val = Some(t),
                Err(()) => self.diags.truncate(nd),
            }
        }
        match val {
            Some(t) => self.emit(S::Assign(r.clone(), t)),
            None => self.emit(S::Havoc(r.clone())),
        }
        let f = self.facts(&ty, &T::var(&r), e.span)?;
        self.emit(S::Assume(f));
        Ok(T::var(r))
    }

    /// `e?` on an Option or Result: returns early (through the function's postconditions) on
    /// `None`/`Err`.
    fn try_op(&mut self, inner: &Expr, e: &Expr) -> R<T> {
        let it = self.ty(inner);
        let v0 = self.expr(inner)?;
        let t = self.temp(&it, inner.span)?;
        self.emit(S::Assign(t.clone(), v0));
        let v = T::var(&t);
        let ret = self.cur.map(|c| self.p.root(&c.ret)).unwrap_or(Ty::Error);
        let rs = self.sort(&ret, e.span)?;
        match (self.p.root(&it), &ret) {
            (Ty::Option(_), Ty::Option(_)) => {
                self.emit(S::If(self.is_ctor("None", v.clone(), &it), vec![S::Return(T::Atom(format!("(as None {rs})")), e.span)], vec![]));
                Ok(T::app("Some.value", vec![v]))
            }
            (Ty::Result(_, a), Ty::Result(_, b)) if self.p.sort(&a).ok() == self.p.sort(b).ok() => {
                let err = T::app(format!("(as Err {rs})"), vec![T::app("Err.error", vec![v.clone()])]);
                self.emit(S::If(self.is_ctor("Err", v.clone(), &it), vec![S::Return(err, e.span)], vec![]));
                Ok(T::app("Ok.value", vec![v]))
            }
            _ => self.unsup(e.span, "`?` here (it needs the function's own Option, or Result with the same error type) is"),
        }
    }

    /// `for x in xs` / `for i in a..<b` / `for i in a..=b`, lowered to a loop over a hidden
    /// counter with an automatic measure. `assert`s at the start of the body are the loop's
    /// invariants; in a range loop the loop variable stands for the counter there.
    fn for_loop(&mut self, pat: &Pattern, iter: &Expr, body: &Expr, e: &Expr) -> R<T> {
        let name = match &pat.kind {
            PatKind::Bind(n) => Some(n.clone()),
            PatKind::Wild => None,
            _ => return self.unsup(pat.span, "destructuring in a `for` pattern is"),
        };
        let lead: Vec<&Expr> = match &body.kind {
            ExprKind::Block(stmts) => stmts
                .iter()
                .map_while(|s| match &s.kind {
                    StmtKind::Assert(x) => Some(x),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        self.n += 1;
        let c = format!("for!{}", self.n);
        self.sorts.insert(c.clone(), "Int".into());
        self.tys.insert(c.clone(), Ty::Error);
        let cv = T::var(&c);
        let (start, end, elem, seq) = match &iter.kind {
            ExprKind::Range { lo, hi, inclusive } => {
                let l = self.expr(lo)?;
                let h = self.expr(hi)?;
                let lt = self.temp(&Ty::Int, iter.span)?;
                self.emit(S::Assign(lt.clone(), l));
                let ht = self.temp(&Ty::Int, iter.span)?;
                self.emit(S::Assign(ht.clone(), h));
                let end = if *inclusive { T::app("+", vec![T::var(&ht), T::int(1)]) } else { T::var(&ht) };
                (T::var(lt), end, Ty::Int, None)
            }
            _ => {
                let it = self.ty(iter);
                let Some(el) = list_elem(&self.p.root(&it)) else { return self.unsup(iter.span, format!("iterating over `{it}` is")) };
                let x0 = self.expr(iter)?;
                let xt = self.temp(&it, iter.span)?;
                self.emit(S::Assign(xt.clone(), x0));
                let xs = T::var(&xt);
                (T::int(0), T::app("seq.len", vec![xs.clone()]), el, Some(xs))
            }
        };
        self.emit(S::Assign(c.clone(), start.clone()));
        let user = match &name {
            Some(n) => {
                let ir = self.fresh_ir(n, &elem, pat.span)?;
                self.display.insert(ir.clone(), n.clone());
                Some(ir)
            }
            None => None,
        };
        let bounds = T::or(T::eq(cv.clone(), start.clone()), T::and(vec![T::le(start, cv.clone()), T::le(cv.clone(), end.clone())]));
        let mut invs = vec![(iter.span, format!("{} (loop index bounds)", self.snip(iter.span)), bounds)];
        for x in &lead {
            self.push();
            if let (Some(n), None) = (&name, &seq) {
                self.bind(n, cv.clone());
            }
            let t = self.pure(x);
            self.pop();
            invs.push((x.span, self.snip(x.span), t?));
        }
        let cond = T::lt(cv.clone(), end.clone());
        let dec = Some((iter.span, format!("{} (remaining iterations)", self.snip(iter.span)), T::app("-", vec![end, cv.clone()])));
        self.loops += 1;
        let bs = self.block(|s| {
            s.push();
            let r = {
                if let (Some(ir), Some(n)) = (&user, &name) {
                    let v = match &seq {
                        Some(xs) => T::app("seq.nth", vec![xs.clone(), cv.clone()]),
                        None => cv.clone(),
                    };
                    s.emit(S::Assign(ir.clone(), v));
                    s.bind(n, T::var(ir));
                }
                s.emit(S::Assign(c.clone(), T::app("+", vec![cv.clone(), T::int(1)])));
                s.expr(body)
            };
            s.pop();
            r
        });
        self.loops -= 1;
        let (bs, _) = bs?;
        let mut names = Vec::new();
        collect_targets(&bs, &mut names);
        let mut modified = Vec::new();
        for n in names {
            let t = self.tys.get(&n).cloned().unwrap_or(Ty::Error);
            let f = self.facts(&t, &T::var(&n), e.span)?;
            modified.push((n, f));
        }
        self.emit(S::While(Box::new(Loop { pre: Vec::new(), cond, invs, dec, body: bs, modified })));
        Ok(T::unit())
    }


    /// Law `law` of trait `tn` for the impl on `target` (`@proved(laws)`): one obligation, the
    /// law's body read as a pure expression for arbitrary parameters of their types, with the
    /// trait's methods resolved to the impl's.
    pub fn lower_law(&mut self, tn: &TraitTy, target: &Ty, law: &Law) -> R<FnIr> {
        self.self_sub = self.p.info.trait_env(tn, target);
        let name = format!("{tn}.{} for {target}", law.name);
        let mut params = Vec::new();
        for pr in &law.params {
            let Some(te) = &pr.ty else { return self.unsup(pr.span, "a law parameter without a type is") };
            let t = crate::prog::te_to_ty(te, &self.self_sub, Some(target));
            let ir = self.fresh_ir(&pr.name, &t, pr.span)?;
            self.bind(&pr.name, T::var(&ir));
            let f = self.facts(&t, &T::var(&ir), pr.span)?;
            params.push((pr.name.clone(), ir, f));
        }
        let goal = self.pure(&law.body)?;
        self.sorts.insert("result".into(), "Unit".into());
        let ob = Ob { kind: Kind::Law, span: law.span, msg: format!("law `{tn}.{}` may not hold for `{target}`", law.name) };
        Ok(FnIr {
            key: name.clone(),
            name,
            span: law.span,
            sorts: std::mem::take(&mut self.sorts),
            params,
            inout: Vec::new(),
            pre: Vec::new(),
            dec_entry: None,
            posts: Vec::new(),
            body: vec![S::Assert(ob, goal)],
            display: std::mem::take(&mut self.display),
            relies: std::mem::take(&mut self.relies),
            sites: std::mem::take(&mut self.sites),
        })
    }

    // ----- functions -----
    pub fn lower_fn(&mut self, fi: &'p FnInfo<'a>) -> R<FnIr> {
        self.cur = Some(fi);
        let d = fi.decl;
        self.math = d.kind != FnKind::Normal;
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
        let pvals: Vec<T> = params.iter().map(|(_, ir, _)| T::var(ir)).collect();
        if let (Some((tr, sig)), Some(st)) = (&fi.trait_sig, &fi.self_ty) {
            for (_, t) in self.trait_clauses(tr, sig, st, &pvals, &pvals, None)? {
                pre.push(t);
            }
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
            if let (Some((tr, sig)), Some(st)) = (&fi.trait_sig, &fi.self_ty) {
                let entry: Vec<T> = params.iter().map(|(_, ir, _)| T::var(if inout.contains(ir) { format!("old!{ir}") } else { ir.clone() })).collect();
                for (sp, t) in self.trait_clauses(tr, sig, st, &pvals, &entry, Some(&T::var("result")))? {
                    let msg = format!("the impl of `{tr}.{}` for `{st}` may not satisfy the trait's `ensures {}`", sig.name, self.snip(sp));
                    posts.push((Ob { kind: Kind::Postcondition, span: d.name_span, msg }, t));
                }
            }
        }
        let Some(b) = &d.body else { return self.unsup(d.name_span, "functions without a body are") };
        self.held = held(&self.p.info.ann, b);
        let v = self.expr(b)?;
        if !matches!(self.ty(b), Ty::Never) {
            self.emit(S::Return(v, b.span));
        }
        Ok(FnIr {
            key: fi.key.clone(),
            name: match (&fi.trait_sig, &fi.self_ty) {
                (Some((tn, _)), Some(st)) => format!("{tn}.{} for {st}", d.name),
                _ => d.name.clone(),
            },
            relies: std::mem::take(&mut self.relies),
            sites: std::mem::take(&mut self.sites),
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
