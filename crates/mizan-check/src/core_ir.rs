//! Translation of the Mizan Core subset of a checked program into the S-expression form that
//! the Lean reference checker and evaluator read (`proof/RefMain.lean`, `mizan-core-ref`).
//!
//! The translation starts at one top-level function (the entry, with no parameters) and takes
//! the functions it calls, directly or not. Everything it meets must be in the subset, else
//! [`translate`] returns a reason. The subset (see proof/README.md, "The link to the Rust
//! implementation"):
//!
//! * types: `Int`, `Bool`, `Unit`, `range` aliases of `Int` (and `Nat`, `Positive`), records
//!   and enums of these (not generic, no invariants, not resources), `Result[R, String]` for a
//!   range type `R` (the result of `R.check`);
//! * expressions: integer and Boolean literals, names, `+ - * / %` (checked), unary `-`,
//!   comparisons, `==`/`!=` on integers and Booleans, `and`/`or`/`not`, `if`, blocks, `let`,
//!   `var`, assignment (also `x.f = e` and `op=`), `while` without invariants, `assert`,
//!   calls of top-level functions (no mutual recursion), record and variant construction,
//!   field access, `with`, `R.check(x)` and `match` with constructor and `_` arms (no guards);
//! * functions: no generics, `inout`, `sink`, ghost code or lemmas; `requires`/`ensures`,
//!   no `decreases` (the interpreter checks measures at run time, Core has none).
//!
//! Translation choices, each checked again by the Lean checker:
//!
//! * Several parameters are passed as one record (Core functions take one argument).
//! * Records and enums are nominal in Mizan and structural in Core, so each record gets an
//!   extra first field of the singleton type `Int[k..k]` holding `k`, and each enum an extra
//!   last case of payload `Int[k..k]` (with a `trap` arm in every `match`), for a number `k`
//!   unique to the type. Two different records are then never the same Core type.
//! * Core gives a literal its singleton type, Mizan gives it `Int` unless a refinement is
//!   expected. Where Mizan fixes a type (a `let`/`var` binder, a parameter, a field) the term
//!   is ascribed to that type: `case (inj [T] 0 e) [var 0]`, which has exactly type `T` and
//!   evaluates to `e`. Binder types without an annotation come from the Rust checker's
//!   inference.
//! * Range aliases are nominal in Mizan (`A` widens only to the aliases it refines) and
//!   structural in Core (range inclusion), so a program that uses two range types where one's
//!   bounds lie inside the other's without being declared as its refinement is outside the
//!   subset.
use std::collections::{HashMap, HashSet};

use mizan_syntax::ast::*;
use mizan_syntax::Span;

use crate::types::Ty as RTy;
use crate::{CheckOutput, Res};

/// A Core type.
#[derive(Clone, Debug, PartialEq)]
pub enum CTy {
    Range(i64, i64),
    Bool,
    Unit,
    Record(Vec<CTy>),
    Variant(Vec<CTy>),
}

const INT: CTy = CTy::Range(i64::MIN, i64::MAX);

/// A Core term (de Bruijn indices, as in `proof/MizanCore/Syntax.lean`).
#[derive(Clone, Debug)]
enum CTm {
    Var(usize),
    Lit(i64),
    Bool(bool),
    Unit,
    Trap,
    Arith(&'static str, Box<CTm>, Box<CTm>),
    Cmp(&'static str, Box<CTm>, Box<CTm>),
    Ite(Box<CTm>, Box<CTm>, Box<CTm>),
    Let(Box<CTm>, Box<CTm>),
    Seq(Box<CTm>, Box<CTm>),
    Fn(CTy, CTy, Box<CTm>, Box<CTm>, Box<CTm>),
    App(Box<CTm>, Box<CTm>),
    Record(Vec<CTm>),
    Proj(usize, Box<CTm>),
    Upd(usize, Box<CTm>, Box<CTm>),
    Inj(Vec<CTy>, usize, Box<CTm>),
    Case(Box<CTm>, Vec<CTm>),
    TryNarrow(i64, i64, Box<CTm>),
    MVar(usize),
    MAssign(usize, Box<CTm>),
    DeclVar(Box<CTm>, Box<CTm>),
    While(Box<CTm>, Box<CTm>),
}

fn b(t: CTm) -> Box<CTm> {
    Box::new(t)
}

impl CTy {
    fn sexp(&self, out: &mut String) {
        match self {
            CTy::Range(lo, hi) if *lo == i64::MIN && *hi == i64::MAX => out.push_str("int"),
            CTy::Range(lo, hi) => out.push_str(&format!("(range {lo} {hi})")),
            CTy::Bool => out.push_str("bool"),
            CTy::Unit => out.push_str("unit"),
            CTy::Record(ts) | CTy::Variant(ts) => {
                out.push_str(if matches!(self, CTy::Record(_)) { "(record" } else { "(variant" });
                for t in ts {
                    out.push(' ');
                    t.sexp(out);
                }
                out.push(')');
            }
        }
    }
}

impl CTm {
    fn sexp(&self, out: &mut String) {
        let list = |head: &str, kids: &[&CTm], out: &mut String| {
            out.push('(');
            out.push_str(head);
            for k in kids {
                out.push(' ');
                k.sexp(out);
            }
            out.push(')');
        };
        match self {
            CTm::Var(i) => out.push_str(&format!("(var {i})")),
            CTm::Lit(n) => out.push_str(&format!("(lit {n})")),
            CTm::Bool(x) => out.push_str(if *x { "true" } else { "false" }),
            CTm::Unit => out.push_str("unit"),
            CTm::Trap => out.push_str("trap"),
            CTm::Arith(op, x, y) => list(&format!("arith {op} {} {}", i64::MIN, i64::MAX), &[x, y], out),
            CTm::Cmp(op, x, y) => list(&format!("cmp {op}"), &[x, y], out),
            CTm::Ite(c, x, y) => list("ite", &[c, x, y], out),
            CTm::Let(x, y) => list("let", &[x, y], out),
            CTm::Seq(x, y) => list("seq", &[x, y], out),
            CTm::Fn(d, c, p, q, body) => {
                out.push_str("(fn ");
                d.sexp(out);
                out.push(' ');
                c.sexp(out);
                for k in [p, q, body] {
                    out.push(' ');
                    k.sexp(out);
                }
                out.push(')');
            }
            CTm::App(f, a) => list("app", &[f, a], out),
            CTm::Record(es) => list("record", &es.iter().collect::<Vec<_>>(), out),
            CTm::Proj(i, e) => list(&format!("proj {i}"), &[e], out),
            CTm::Upd(i, x, y) => list(&format!("upd {i}"), &[x, y], out),
            CTm::Inj(ts, i, e) => {
                out.push_str(&format!("(inj {i} "));
                e.sexp(out);
                for t in ts {
                    out.push(' ');
                    t.sexp(out);
                }
                out.push(')');
            }
            CTm::Case(e, arms) => {
                let mut kids: Vec<&CTm> = vec![e];
                kids.extend(arms.iter());
                list("case", &kids, out)
            }
            CTm::TryNarrow(lo, hi, e) => list(&format!("trynarrow {lo} {hi}"), &[e], out),
            CTm::MVar(k) => out.push_str(&format!("(mvar {k})")),
            CTm::MAssign(k, e) => list(&format!("massign {k}"), &[e], out),
            CTm::DeclVar(x, y) => list("declvar", &[x, y], out),
            CTm::While(c, x) => list("while", &[c, x], out),
        }
    }
}

/// An enum variant's name and its field names.
pub type VariantFields = (String, Vec<String>);

/// A translated program and what is needed to compare its values with the interpreter's.
#[derive(Debug, Clone)]
pub struct CoreProgram {
    /// The Core term, one line: `let f1 = fn ...; ...; entry(())`.
    pub term: String,
    /// The type of the entry's result.
    pub result: CTy,
    /// Spans of the translated functions and of the types they use.
    pub spans: Vec<Span>,
    /// Record name: its tag and its fields in declaration order.
    pub records: HashMap<String, (i64, Vec<String>)>,
    /// Enum name: its tag and its variants (name, fields) in declaration order.
    pub enums: HashMap<String, (i64, Vec<VariantFields>)>,
}

impl CoreProgram {
    /// The result type in the S-expression syntax (as `mizan-core-ref` prints types).
    pub fn result_sexp(&self) -> String {
        let mut s = String::new();
        self.result.sexp(&mut s);
        s
    }
}

type R<T> = Result<T, String>;

struct Tr<'a> {
    info: &'a CheckOutput,
    fns: HashMap<&'a str, &'a FnDecl>,
    records: HashMap<&'a str, &'a RecordDecl>,
    enums: HashMap<&'a str, &'a EnumDecl>,
    aliases: HashMap<&'a str, &'a AliasDecl>,
    prelude_aliases: HashSet<&'a str>,
    tags: HashMap<String, i64>,
    /// Types being expanded (records and enums cannot be recursive in Core).
    expanding: Vec<String>,
    /// Range types used: the alias name (or `Int`) and its bounds.
    ranges: HashMap<String, (i64, i64)>,
    spans: Vec<Span>,
    /// Names in scope, innermost last: (name, mutable).
    env: Vec<(String, bool)>,
}

/// Translate the program `mods` (as returned by [`crate::analyze`]) starting at the function
/// `entry`, which must take no parameters. Returns why the program is outside the Core subset
/// otherwise. The program need not type-check: an ill-typed program is translated as far as
/// its syntax allows, and the Lean checker is expected to reject it.
pub fn translate(mods: &[Module], info: &CheckOutput, entry: &str) -> R<CoreProgram> {
    let mut t = Tr {
        info,
        fns: HashMap::new(),
        records: HashMap::new(),
        enums: HashMap::new(),
        aliases: HashMap::new(),
        prelude_aliases: HashSet::new(),
        tags: HashMap::new(),
        expanding: Vec::new(),
        ranges: HashMap::new(),
        spans: Vec::new(),
        env: Vec::new(),
    };
    // Module 0 is the prelude, module 1 the user file; std modules follow.
    for (mi, m) in mods.iter().enumerate().take(2) {
        for it in &m.items {
            match &it.kind {
                ItemKind::Fn(f) if mi == 1 => {
                    t.fns.insert(&f.name, f);
                }
                ItemKind::Record(r) if mi == 1 => {
                    t.records.insert(&r.name, r);
                }
                ItemKind::Enum(e) if mi == 1 => {
                    t.enums.insert(&e.name, e);
                }
                ItemKind::Alias(a) => {
                    if mi == 0 {
                        if !matches!(a.name.as_str(), "Nat" | "Positive") {
                            continue;
                        }
                        t.prelude_aliases.insert(&a.name);
                    }
                    t.aliases.insert(&a.name, a);
                }
                _ => {}
            }
        }
    }
    let Some(ef) = t.fns.get(entry).copied() else { return Err(format!("no function `{entry}`")) };
    if !ef.params.is_empty() {
        return Err(format!("the entry `{entry}` must take no parameters"));
    }
    let order = t.call_order(entry)?;
    let mut defs = Vec::new();
    for name in &order {
        let f = t.fns[name.as_str()];
        defs.push(t.function(f)?);
        t.env.push((name.clone(), false));
    }
    let result = match &ef.ret {
        Some(te) => t.ty_expr(te)?,
        None => CTy::Unit,
    };
    t.check_ranges()?;
    let entry_var = t.lookup(entry, false).expect("entry in scope");
    let mut term = CTm::App(b(CTm::Var(entry_var)), b(CTm::Record(Vec::new())));
    for d in defs.into_iter().rev() {
        term = CTm::Let(b(d), b(term));
    }
    let mut s = String::new();
    term.sexp(&mut s);
    let mut records = HashMap::new();
    let mut enums = HashMap::new();
    for (n, k) in &t.tags {
        if let Some(r) = t.records.get(n.as_str()) {
            records.insert(n.clone(), (*k, r.fields.iter().map(|f| f.name.clone()).collect()));
        } else if let Some(e) = t.enums.get(n.as_str()) {
            let vs = e.variants.iter().map(|v| (v.name.clone(), v.fields.iter().map(|f| f.name.clone()).collect())).collect();
            enums.insert(n.clone(), (*k, vs));
        }
    }
    Ok(CoreProgram { term: s, result, spans: t.spans, records, enums })
}

impl<'a> Tr<'a> {
    // ===== functions and their order =====

    /// The functions reachable from `entry`, callees first. Self-recursion is allowed (Core
    /// functions recurse on themselves); recursion through another function is not.
    fn call_order(&self, entry: &str) -> R<Vec<String>> {
        let mut order = Vec::new();
        let mut state: HashMap<String, u8> = HashMap::new();
        self.visit_fn(entry, &mut state, &mut order, &mut Vec::new())?;
        Ok(order)
    }

    fn visit_fn(&self, name: &str, state: &mut HashMap<String, u8>, order: &mut Vec<String>, stack: &mut Vec<String>) -> R<()> {
        match state.get(name) {
            Some(2) => return Ok(()),
            Some(_) => return Err(format!("mutual recursion through `{}` is outside Mizan Core", stack.join("` -> `"))),
            None => {}
        }
        state.insert(name.to_string(), 1);
        stack.push(name.to_string());
        let f = self.fns[name];
        let mut callees = Vec::new();
        let mut look = |e: &Expr| {
            visit(e, &mut |x| {
                if let Some(Res::Fn { name: n, .. }) = self.info.ann.res.get(&x.id) {
                    if self.fns.contains_key(n.as_str()) {
                        callees.push(n.clone());
                    }
                }
            })
        };
        for e in f.requires.iter().chain(&f.ensures).chain(f.body.iter()) {
            look(e);
        }
        for c in callees {
            if c != name {
                self.visit_fn(&c, state, order, stack)?;
            }
        }
        stack.pop();
        state.insert(name.to_string(), 2);
        order.push(name.to_string());
        Ok(())
    }

    fn function(&mut self, f: &'a FnDecl) -> R<CTm> {
        let n = &f.name;
        if !f.generics.is_empty() {
            return Err(format!("`{n}` is generic"));
        }
        if f.kind != FnKind::Normal || f.foreign.is_some() || f.export.is_some() {
            return Err(format!("`{n}` is not an ordinary function"));
        }
        if f.decreases.is_some() {
            return Err(format!("`{n}` has a `decreases` measure, which the interpreter checks at run time and Core does not have"));
        }
        let body = f.body.as_ref().ok_or_else(|| format!("`{n}` has no body"))?;
        self.spans.push(f.span);
        let mut ptys = Vec::new();
        for p in &f.params {
            if p.inout || p.sink {
                return Err(format!("parameter `{}` of `{n}` is `inout` or `sink`", p.name));
            }
            let te = p.ty.as_ref().ok_or_else(|| format!("parameter `{}` of `{n}` has no type", p.name))?;
            ptys.push(self.ty_expr(te)?);
        }
        let cod = match &f.ret {
            Some(te) => self.ty_expr(te)?,
            None => CTy::Unit,
        };
        let dom = CTy::Record(ptys);
        let mark = self.env.len();
        // pre: var 0 is the parameter record.
        self.env.push(("$p".into(), false));
        let pre = self.with_params(f, |s| s.conj(&f.requires))?;
        // post: var 0 is `result`, var 1 the parameter record.
        self.env.push(("result".into(), false));
        let post = self.with_params(f, |s| s.conj(&f.ensures))?;
        self.env.truncate(mark);
        // body: var 0 is the parameter record, var 1 the function itself.
        self.env.push((n.clone(), false));
        self.env.push(("$p".into(), false));
        let unit_body = cod == CTy::Unit;
        let body = self.with_params(f, |s| {
            let t = s.expr(body)?;
            Ok(if unit_body && !matches!(body.kind, ExprKind::Block(_)) { CTm::Seq(b(t), b(CTm::Unit)) } else { t })
        })?;
        self.env.truncate(mark);
        Ok(CTm::Fn(dom, cod, b(pre), b(post), b(body)))
    }

    /// Binds the parameters by name (projections of `$p`) around `k`.
    fn with_params(&mut self, f: &'a FnDecl, k: impl FnOnce(&mut Self) -> R<CTm>) -> R<CTm> {
        let mark = self.env.len();
        let mut inits = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let pv = self.lookup("$p", false).expect("$p in scope");
            inits.push(CTm::Proj(i, b(CTm::Var(pv))));
            self.env.push((p.name.clone(), false));
        }
        let r = k(self);
        self.env.truncate(mark);
        let mut t = r?;
        for init in inits.into_iter().rev() {
            t = CTm::Let(b(init), b(t));
        }
        Ok(t)
    }

    fn conj(&mut self, cs: &'a [Expr]) -> R<CTm> {
        let mut acc: Option<CTm> = None;
        for c in cs.iter().rev() {
            let t = self.expr(c)?;
            acc = Some(match acc {
                None => t,
                Some(rest) => CTm::Ite(b(t), b(rest), b(CTm::Bool(false))),
            });
        }
        Ok(acc.unwrap_or(CTm::Bool(true)))
    }

    // ===== scope =====

    /// De Bruijn index of the innermost binding of `name` of the given kind, counting only
    /// bindings of that kind (immutable and mutable variables have separate index spaces).
    fn lookup(&self, name: &str, mutable: bool) -> Option<usize> {
        let mut k = 0;
        for (n, m) in self.env.iter().rev() {
            if n == name {
                return if *m == mutable { Some(k) } else { None };
            }
            if *m == mutable {
                k += 1;
            }
        }
        None
    }

    fn is_mutable(&self, name: &str) -> Option<bool> {
        self.env.iter().rev().find(|(n, _)| n == name).map(|(_, m)| *m)
    }

    fn name(&self, name: &str) -> R<CTm> {
        match self.is_mutable(name) {
            Some(true) => Ok(CTm::MVar(self.lookup(name, true).unwrap())),
            Some(false) => Ok(CTm::Var(self.lookup(name, false).unwrap())),
            None => Err(format!("`{name}` is not a Core variable or function")),
        }
    }

    // ===== types =====

    fn tag(&mut self, name: &str) -> i64 {
        let next = self.tags.len() as i64 + 1;
        *self.tags.entry(name.to_string()).or_insert(next)
    }

    fn ty_expr(&mut self, te: &TypeExpr) -> R<CTy> {
        match &te.kind {
            TypeKind::Tuple(ts) if ts.is_empty() => Ok(CTy::Unit),
            TypeKind::Named(n, args) if n == "Result" && args.len() == 2 => {
                let r = self.ty_expr(&args[0])?;
                let is_str = matches!(&args[1].kind, TypeKind::Named(s, a) if s == "String" && a.is_empty());
                if !matches!(r, CTy::Range(..)) || !is_str {
                    return Err("only `Result[R, String]` for a range type `R` is in Core".into());
                }
                Ok(CTy::Variant(vec![r, CTy::Unit]))
            }
            TypeKind::Named(n, args) if args.is_empty() => self.named(n),
            _ => Err(format!("type `{}` is outside Mizan Core", crate::type_expr_text(te))),
        }
    }

    /// The Core type of a type the Rust checker inferred.
    fn rty(&mut self, t: &RTy) -> R<CTy> {
        match t {
            RTy::Int => self.named("Int"),
            RTy::Bool => Ok(CTy::Bool),
            RTy::Unit => Ok(CTy::Unit),
            RTy::Named(n, args) if args.is_empty() => self.named(n),
            RTy::Result(r, e) if **e == RTy::Str => {
                let r = self.rty(r)?;
                if !matches!(r, CTy::Range(..)) {
                    return Err("only `Result[R, String]` for a range type `R` is in Core".into());
                }
                Ok(CTy::Variant(vec![r, CTy::Unit]))
            }
            t => Err(format!("type `{t}` is outside Mizan Core")),
        }
    }

    fn named(&mut self, n: &str) -> R<CTy> {
        match n {
            "Int" => {
                self.ranges.insert("Int".into(), (i64::MIN, i64::MAX));
                return Ok(INT);
            }
            "Bool" => return Ok(CTy::Bool),
            "Unit" => return Ok(CTy::Unit),
            _ => {}
        }
        if let Some(a) = self.aliases.get(n).copied() {
            let (lo, hi) = self.alias_range(n)?;
            if !self.prelude_aliases.contains(n) {
                self.spans.push(a.span);
            }
            self.ranges.insert(n.to_string(), (lo, hi));
            return Ok(CTy::Range(lo, hi));
        }
        if self.expanding.iter().any(|x| x == n) {
            return Err(format!("recursive type `{n}` is outside Mizan Core"));
        }
        if let Some(r) = self.records.get(n).copied() {
            if !r.generics.is_empty() || r.resource || !r.invariants.is_empty() {
                return Err(format!("record `{n}` is generic, a resource or has invariants"));
            }
            self.spans.push(r.span);
            let k = self.tag(n);
            self.expanding.push(n.to_string());
            let mut ts = vec![CTy::Range(k, k)];
            for f in &r.fields {
                ts.push(self.ty_expr(&f.ty)?);
            }
            self.expanding.pop();
            return Ok(CTy::Record(ts));
        }
        if let Some(e) = self.enums.get(n).copied() {
            if !e.generics.is_empty() {
                return Err(format!("enum `{n}` is generic"));
            }
            self.spans.push(e.span);
            let k = self.tag(n);
            self.expanding.push(n.to_string());
            let mut ts = Vec::new();
            for v in &e.variants {
                ts.push(if v.fields.is_empty() {
                    CTy::Unit
                } else {
                    let mut fs = Vec::new();
                    for f in &v.fields {
                        fs.push(self.ty_expr(&f.ty)?);
                    }
                    CTy::Record(fs)
                });
            }
            ts.push(CTy::Range(k, k));
            self.expanding.pop();
            return Ok(CTy::Variant(ts));
        }
        Err(format!("type `{n}` is outside Mizan Core"))
    }

    /// Bounds of a range alias and the aliases it refines (itself first, `Int` excluded).
    fn alias_chain(&self, n: &str) -> R<(i64, i64, Vec<String>)> {
        let (mut lo, mut hi) = (i64::MIN, i64::MAX);
        let mut chain = Vec::new();
        let mut cur = n.to_string();
        loop {
            if cur == "Int" {
                return Ok((lo, hi, chain));
            }
            let Some(a) = self.aliases.get(cur.as_str()) else {
                return Err(format!("type `{cur}` is outside Mizan Core"));
            };
            if chain.contains(&cur) || !a.generics.is_empty() {
                return Err(format!("alias `{cur}` is outside Mizan Core"));
            }
            match &a.kind {
                AliasKind::Refined { base, lo: l, hi: h, pred: None } => {
                    if let Some(l) = l {
                        lo = lo.max(*l);
                    }
                    if let Some(h) = h {
                        hi = hi.min(*h);
                    }
                    chain.push(cur.clone());
                    match &base.kind {
                        TypeKind::Named(b, args) if args.is_empty() => cur = b.clone(),
                        _ => return Err(format!("alias `{cur}` is outside Mizan Core")),
                    }
                }
                _ => return Err(format!("alias `{cur}` is not a `range` refinement of `Int`")),
            }
        }
    }

    fn alias_range(&self, n: &str) -> R<(i64, i64)> {
        let (lo, hi, _) = self.alias_chain(n)?;
        if lo > hi {
            return Err(format!("alias `{n}` has an empty range"));
        }
        if lo == i64::MIN && hi == i64::MAX {
            return Err(format!("alias `{n}` has the bounds of `Int`, which Core cannot tell apart"));
        }
        Ok((lo, hi))
    }

    /// Core subtyping is range inclusion; Mizan widens an alias only to the aliases it refines.
    /// The two agree when every inclusion between used range types is a declared refinement.
    fn check_ranges(&self) -> R<()> {
        let names: Vec<&String> = self.ranges.keys().collect();
        for a in &names {
            for c in &names {
                if a == c || c.as_str() == "Int" {
                    continue;
                }
                let (alo, ahi) = self.ranges[*a];
                let (clo, chi) = self.ranges[*c];
                if clo <= alo && ahi <= chi {
                    let refines = a.as_str() != "Int" && self.alias_chain(a)?.2.iter().any(|x| x == *c);
                    if !refines {
                        return Err(format!(
                            "range types `{a}` and `{c}`: the bounds of `{a}` lie inside those of `{c}`, but `{a}` is not declared as a refinement of `{c}` (Core would widen it, Mizan does not)"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// The type the Rust checker gave a node, if it is a Core type.
    fn type_of(&mut self, id: NodeId) -> Option<CTy> {
        let t = self.info.ann.types.get(&id)?.clone();
        self.rty(&t).ok()
    }

    fn record_of(&self, id: NodeId) -> R<&'a RecordDecl> {
        match self.info.ann.types.get(&id) {
            Some(RTy::Named(n, args)) if args.is_empty() => {
                self.records.get(n.as_str()).copied().ok_or_else(|| format!("`{n}` is not a Core record"))
            }
            Some(t) => Err(format!("field access on `{t}` is outside Mizan Core")),
            None => Err("field access on an expression of unknown type".into()),
        }
    }

    // ===== terms =====

    /// `e` at exactly type `T`: `case (inj [T] 0 e) [var 0]`. Used where Mizan fixes a type
    /// (a binder, a parameter, a field): Core would otherwise infer a more precise range type,
    /// and a record literal is structural, so a field of the wrong type would go unnoticed
    /// when only another field is read.
    fn asc(t: Option<&CTy>, e: CTm) -> CTm {
        match t {
            Some(t) => CTm::Case(b(CTm::Inj(vec![t.clone()], 0, b(e))), vec![CTm::Var(0)]),
            None => e,
        }
    }

    fn expr(&mut self, e: &'a Expr) -> R<CTm> {
        let res = self.info.ann.res.get(&e.id);
        Ok(match &e.kind {
            ExprKind::Int(n) => CTm::Lit(i64::try_from(*n).map_err(|_| format!("the literal {n} is outside Int"))?),
            ExprKind::Bool(x) => CTm::Bool(*x),
            ExprKind::Unit => CTm::Unit,
            ExprKind::Ident(n) => match res {
                Some(Res::Variant { enum_name, variant }) => self.variant(enum_name, variant, &[], e)?,
                Some(Res::Local) | None => self.name(n)?,
                Some(Res::Fn { .. }) => return Err(format!("`{n}` used as a value: first-class functions are outside the subset")),
                Some(_) => return Err(format!("`{n}` is outside Mizan Core")),
            },
            ExprKind::Unary(UnOp::Neg, x) => CTm::Arith("sub", b(CTm::Lit(0)), b(self.expr(x)?)),
            ExprKind::Unary(UnOp::Not, x) => CTm::Ite(b(self.expr(x)?), b(CTm::Bool(false)), b(CTm::Bool(true))),
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r)?,
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond)?;
                let t = self.expr(then)?;
                match els {
                    Some(x) => CTm::Ite(b(c), b(t), b(self.expr(x)?)),
                    None => CTm::Ite(b(c), b(CTm::Seq(b(t), b(CTm::Unit))), b(CTm::Unit)),
                }
            }
            ExprKind::Block(stmts) => {
                let unit = matches!(self.info.ann.types.get(&e.id), Some(RTy::Unit));
                let mark = self.env.len();
                let r = self.stmts(stmts, unit);
                self.env.truncate(mark);
                r?
            }
            ExprKind::While { cond, invariants, decreases, body } => {
                if !invariants.is_empty() || decreases.is_some() {
                    return Err("loop invariants and measures are outside Mizan Core".into());
                }
                let c = self.expr(cond)?;
                let body = self.expr(body)?;
                CTm::While(b(c), b(CTm::Seq(b(body), b(CTm::Unit))))
            }
            ExprKind::Call { args, piped: false, .. } => match res {
                Some(Res::Fn { name, targs }) if targs.is_empty() && self.fns.contains_key(name.as_str()) => {
                    let f = self.fns[name.as_str()];
                    let vals = self.args(&f.params.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), args, &format!("`{name}`"))?;
                    let mut es = Vec::new();
                    for (p, v) in f.params.iter().zip(vals) {
                        let pt = match &p.ty {
                            Some(te) => Some(self.ty_expr(te)?),
                            None => None,
                        };
                        es.push(Self::asc(pt.as_ref(), v));
                    }
                    CTm::App(b(self.name(name)?), b(CTm::Record(es)))
                }
                Some(Res::Record(n)) => {
                    let r = self.records.get(n.as_str()).copied().ok_or_else(|| format!("`{n}` is not a Core record"))?;
                    let ty = self.named(n)?;
                    let names: Vec<String> = r.fields.iter().map(|f| f.name.clone()).collect();
                    let vals = self.args(&names, args, &format!("record `{n}`"))?;
                    let CTy::Record(fts) = ty else { unreachable!() };
                    let mut es = vec![CTm::Lit(self.tags[n.as_str()])];
                    for (ft, v) in fts[1..].iter().zip(vals) {
                        es.push(Self::asc(Some(ft), v));
                    }
                    CTm::Record(es)
                }
                Some(Res::Variant { enum_name, variant }) => self.variant(enum_name, variant, args, e)?,
                _ => return Err("this call is outside Mizan Core".into()),
            },
            ExprKind::MethodCall { args, .. } => match res {
                // `E.V(fields)`
                Some(Res::Variant { enum_name, variant }) => self.variant(enum_name, variant, args, e)?,
                Some(Res::Check { alias, targs }) if targs.is_empty() && args.len() == 1 && args[0].name.is_none() => {
                    let CTy::Range(lo, hi) = self.named(alias)? else {
                        return Err(format!("`{alias}.check` is outside Mizan Core"));
                    };
                    CTm::TryNarrow(lo, hi, b(self.expr(&args[0].value)?))
                }
                _ => return Err("method calls are outside Mizan Core".into()),
            },
            // `E.V` for a variant without fields
            ExprKind::Field { .. } if matches!(res, Some(Res::Variant { .. })) => {
                let Some(Res::Variant { enum_name, variant }) = res else { unreachable!() };
                self.variant(enum_name, variant, &[], e)?
            }
            ExprKind::Field { recv, name, .. } => {
                let r = self.record_of(recv.id)?;
                self.named(&r.name)?;
                let i = r.fields.iter().position(|f| &f.name == name).ok_or_else(|| format!("record `{}` has no field `{name}`", r.name))?;
                CTm::Proj(i + 1, b(self.expr(recv)?))
            }
            ExprKind::With { recv, updates } => {
                let r = self.record_of(recv.id)?;
                let CTy::Record(fts) = self.named(&r.name)? else { unreachable!() };
                let mut t = self.expr(recv)?;
                for u in updates {
                    let Update::Field(f, _, v) = u else { return Err("map updates are outside Mizan Core".into()) };
                    let i = r.fields.iter().position(|x| &x.name == f).ok_or_else(|| format!("record `{}` has no field `{f}`", r.name))?;
                    let v = self.expr(v)?;
                    t = CTm::Upd(i + 1, b(t), b(Self::asc(Some(&fts[i + 1]), v)));
                }
                t
            }
            ExprKind::Match { scrut, arms } => self.match_expr(scrut, arms)?,
            _ => return Err("this expression is outside Mizan Core".into()),
        })
    }

    /// Arguments in parameter order: positional first, then by name.
    fn args(&mut self, params: &[String], args: &'a [Arg], what: &str) -> R<Vec<CTm>> {
        if args.len() != params.len() {
            return Err(format!("{what} takes {} arguments, {} given", params.len(), args.len()));
        }
        let mut slots: Vec<Option<&'a Expr>> = vec![None; params.len()];
        for (i, a) in args.iter().enumerate() {
            if a.inout {
                return Err("`inout` arguments are outside Mizan Core".into());
            }
            let k = match &a.name {
                None => i,
                Some((n, _)) => params.iter().position(|p| p == n).ok_or_else(|| format!("{what} has no parameter `{n}`"))?,
            };
            if slots[k].is_some() {
                return Err(format!("{what}: argument `{}` given twice", params[k]));
            }
            slots[k] = Some(&a.value);
        }
        let reordered = args.iter().enumerate().any(|(i, a)| a.name.as_ref().is_some_and(|(n, _)| params[i] != *n));
        if reordered && args.iter().any(|a| has_assign(&a.value)) {
            return Err("arguments out of parameter order that assign variables are outside Mizan Core".into());
        }
        slots.into_iter().map(|s| self.expr(s.expect("all slots filled"))).collect()
    }

    fn variant(&mut self, en: &str, vn: &str, args: &'a [Arg], e: &Expr) -> R<CTm> {
        let ed = self.enums.get(en).copied().ok_or_else(|| format!("`{en}.{vn}` is outside Mizan Core"))?;
        let CTy::Variant(ts) = self.named(en)? else { unreachable!() };
        let i = ed.variants.iter().position(|v| v.name == vn).ok_or_else(|| format!("enum `{en}` has no variant `{vn}`"))?;
        let v = &ed.variants[i];
        let payload = if v.fields.is_empty() {
            if !args.is_empty() || matches!(e.kind, ExprKind::Call { .. }) && !args.is_empty() {
                return Err(format!("`{vn}` takes no fields"));
            }
            CTm::Unit
        } else {
            let names: Vec<String> = v.fields.iter().map(|f| f.name.clone()).collect();
            let vals = self.args(&names, args, &format!("variant `{vn}`"))?;
            let CTy::Record(fts) = &ts[i] else { unreachable!() };
            CTm::Record(fts.iter().zip(vals).map(|(ft, x)| Self::asc(Some(ft), x)).collect())
        };
        Ok(CTm::Inj(ts, i, b(payload)))
    }

    fn binary(&mut self, op: BinOp, l: &'a Expr, r: &'a Expr) -> R<CTm> {
        use BinOp::*;
        let arith = |s: &'static str| Some(s);
        let a = match op {
            Add => arith("add"),
            Sub => arith("sub"),
            Mul => arith("mul"),
            Div => arith("div"),
            Rem => arith("rem"),
            _ => None,
        };
        if let Some(a) = a {
            return Ok(CTm::Arith(a, b(self.expr(l)?), b(self.expr(r)?)));
        }
        let x = self.expr(l)?;
        let y = self.expr(r)?;
        let not = |t: CTm| CTm::Ite(b(t), b(CTm::Bool(false)), b(CTm::Bool(true)));
        Ok(match op {
            And => CTm::Ite(b(x), b(y), b(CTm::Bool(false))),
            Or => CTm::Ite(b(x), b(CTm::Bool(true)), b(y)),
            Eq | Ne => {
                let lt = self.info.ann.types.get(&l.id).cloned();
                let eq = match lt {
                    Some(RTy::Bool) => {
                        // `x == y` on Booleans: `if x { y } else { not y }`.
                        CTm::Ite(b(x), b(y.clone()), b(not(y)))
                    }
                    Some(RTy::Named(n, _)) if self.records.contains_key(n.as_str()) || self.enums.contains_key(n.as_str()) => {
                        return Err(format!("`==` on `{n}` is outside Mizan Core"));
                    }
                    _ => CTm::Cmp("eq", b(x), b(y)),
                };
                if op == Eq {
                    eq
                } else if let CTm::Cmp(_, x, y) = eq {
                    CTm::Cmp("ne", x, y)
                } else {
                    not(eq)
                }
            }
            Lt => CTm::Cmp("lt", b(x), b(y)),
            Le => CTm::Cmp("le", b(x), b(y)),
            Gt => CTm::Cmp("gt", b(x), b(y)),
            Ge => CTm::Cmp("ge", b(x), b(y)),
            _ => return Err(format!("operator `{}` is outside Mizan Core", op.symbol())),
        })
    }

    fn stmts(&mut self, ss: &'a [Stmt], unit: bool) -> R<CTm> {
        let Some((s, rest)) = ss.split_first() else { return Ok(CTm::Unit) };
        Ok(match &s.kind {
            StmtKind::Expr(x) if rest.is_empty() => {
                let t = self.expr(x)?;
                if unit {
                    CTm::Seq(b(t), b(CTm::Unit))
                } else {
                    t
                }
            }
            StmtKind::Expr(x) => CTm::Seq(b(self.expr(x)?), b(self.stmts(rest, unit)?)),
            StmtKind::Assert(x) => {
                let c = self.expr(x)?;
                CTm::Seq(b(CTm::Ite(b(c), b(CTm::Unit), b(CTm::Trap))), b(self.stmts(rest, unit)?))
            }
            StmtKind::Let { pat, ty, value, mutable } => {
                let Some(v) = value else { return Err("a `var` without a value is outside Mizan Core".into()) };
                let t = match ty {
                    Some(te) => Some(self.ty_expr(te)?),
                    None => self.type_of(pat.id),
                };
                let v = Self::asc(t.as_ref(), self.expr(v)?);
                match &pat.kind {
                    PatKind::Bind(n) => {
                        self.env.push((n.clone(), *mutable));
                        let body = self.stmts(rest, unit)?;
                        if *mutable {
                            CTm::DeclVar(b(v), b(body))
                        } else {
                            CTm::Let(b(v), b(body))
                        }
                    }
                    PatKind::Wild if !*mutable => CTm::Seq(b(v), b(self.stmts(rest, unit)?)),
                    _ => return Err("this binding pattern is outside Mizan Core".into()),
                }
            }
            StmtKind::Assign { target, op, value } => {
                let a = self.assign(target, *op, value)?;
                CTm::Seq(b(a), b(self.stmts(rest, unit)?))
            }
        })
    }

    /// `x = e`, `x op= e`, `x.f.g = e`: a whole-variable assignment of the updated value.
    fn assign(&mut self, target: &'a Expr, op: Option<BinOp>, value: &'a Expr) -> R<CTm> {
        // The path from the variable to the assigned field: [(record, field index)].
        let mut path: Vec<(usize, CTy)> = Vec::new();
        let mut cur = target;
        while let ExprKind::Field { recv, name, .. } = &cur.kind {
            let r = self.record_of(recv.id)?;
            let CTy::Record(fts) = self.named(&r.name)? else { unreachable!() };
            let i = r.fields.iter().position(|f| &f.name == name).ok_or_else(|| format!("record `{}` has no field `{name}`", r.name))?;
            path.push((i + 1, fts[i + 1].clone()));
            cur = recv;
        }
        path.reverse();
        let ExprKind::Ident(x) = &cur.kind else { return Err("this assignment target is outside Mizan Core".into()) };
        let Some(k) = self.lookup(x, true) else {
            return Err(format!("assignment to `{x}`, which is not a `var` in scope"));
        };
        // Values of the prefixes of the path: x, x.f, x.f.g, ...
        let mut reads = vec![CTm::MVar(k)];
        for (i, _) in &path {
            let last = reads.last().unwrap().clone();
            reads.push(CTm::Proj(*i, b(last)));
        }
        let v = self.expr(value)?;
        let mut new = match op {
            None => v,
            Some(o) => {
                let name = match o {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    BinOp::Mul => "mul",
                    BinOp::Div => "div",
                    BinOp::Rem => "rem",
                    _ => return Err(format!("`{}=` is outside Mizan Core", o.symbol())),
                };
                CTm::Arith(name, b(reads.last().unwrap().clone()), b(v))
            }
        };
        if let Some((_, ft)) = path.last() {
            new = Self::asc(Some(ft), new);
        }
        for (j, (i, _)) in path.iter().enumerate().rev() {
            new = CTm::Upd(*i, b(reads[j].clone()), b(new));
        }
        Ok(CTm::MAssign(k, b(new)))
    }

    fn match_expr(&mut self, scrut: &'a Expr, arms: &'a [Arm]) -> R<CTm> {
        // Cases: (name, field names, payload type); the tag case of an enum is extra.
        let st = self.info.ann.types.get(&scrut.id).cloned();
        let (cases, tagged): (Vec<(String, Vec<String>)>, bool) = match &st {
            Some(RTy::Named(n, args)) if args.is_empty() && self.enums.contains_key(n.as_str()) => {
                self.named(n)?;
                let ed = self.enums[n.as_str()];
                (ed.variants.iter().map(|v| (v.name.clone(), v.fields.iter().map(|f| f.name.clone()).collect())).collect(), true)
            }
            Some(t @ RTy::Result(..)) => {
                self.rty(t)?;
                (vec![("Ok".into(), vec!["$0".into()]), ("Err".into(), vec!["$0".into()])], false)
            }
            Some(t) => return Err(format!("`match` on `{t}` is outside Mizan Core")),
            None => return Err("`match` on an expression of unknown type".into()),
        };
        let s = self.expr(scrut)?;
        let mut slots: Vec<Option<CTm>> = vec![None; cases.len()];
        let mut extra = 0;
        for arm in arms {
            if arm.guard.is_some() {
                return Err("match guards are outside Mizan Core".into());
            }
            // An or-pattern gives each case it names the same body.
            for pat in arm.pat.alternatives() {
                match &pat.kind {
                    PatKind::Wild => {
                        let open: Vec<usize> = (0..cases.len()).filter(|i| slots[*i].is_none()).collect();
                        if open.is_empty() {
                            extra += 1;
                        }
                        for i in open {
                            self.env.push(("$payload".into(), false));
                            let body = self.expr(&arm.body);
                            self.env.pop();
                            slots[i] = Some(body?);
                        }
                    }
                    PatKind::Variant { name, fields, positional, .. } => {
                        let i = cases.iter().position(|c| &c.0 == name).ok_or_else(|| format!("`{name}` is not a case of this match"))?;
                        if slots[i].is_some() {
                            extra += 1;
                            continue;
                        }
                        let direct = !tagged; // `Ok(p)`: the payload is the value itself
                        let mut binds: Vec<(Option<usize>, String)> = Vec::new();
                        for (k, p) in positional.iter().enumerate() {
                            match &p.kind {
                                PatKind::Bind(x) => binds.push((if direct { None } else { Some(k) }, x.clone())),
                                PatKind::Wild => {}
                                _ => return Err("nested patterns are outside Mizan Core".into()),
                            }
                        }
                        for pf in fields {
                            let k = cases[i].1.iter().position(|f| f == &pf.name).ok_or_else(|| format!("`{name}` has no field `{}`", pf.name))?;
                            match &pf.pat.kind {
                                PatKind::Bind(x) => binds.push((Some(k), x.clone())),
                                PatKind::Wild => {}
                                _ => return Err("nested patterns are outside Mizan Core".into()),
                            }
                        }
                        let mark = self.env.len();
                        self.env.push(("$payload".into(), false));
                        let mut inits = Vec::new();
                        for (k, x) in &binds {
                            let pv = self.lookup("$payload", false).unwrap();
                            inits.push(match k {
                                Some(k) => CTm::Proj(*k, b(CTm::Var(pv))),
                                None => CTm::Var(pv),
                            });
                            self.env.push((x.clone(), false));
                        }
                        let body = self.expr(&arm.body);
                        self.env.truncate(mark);
                        let mut t = body?;
                        for init in inits.into_iter().rev() {
                            t = CTm::Let(b(init), b(t));
                        }
                        slots[i] = Some(t);
                    }
                    _ => return Err("this pattern is outside Mizan Core".into()),
                }
            }
        }
        // Core needs exactly one arm per case: a missing arm gives fewer arms, an unreachable
        // one more, and Core rejects both, as Mizan does.
        let mut out: Vec<CTm> = Vec::new();
        if slots.iter().any(|s| s.is_none()) {
            out.extend(slots.into_iter().flatten());
        } else {
            out.extend(slots.into_iter().flatten());
            if tagged {
                out.push(CTm::Trap);
            }
            out.extend(std::iter::repeat_n(CTm::Trap, extra));
        }
        Ok(CTm::Case(b(s), out))
    }
}

fn has_assign(e: &Expr) -> bool {
    let mut found = false;
    visit(e, &mut |x| {
        if let ExprKind::Block(ss) = &x.kind {
            if ss.iter().any(|s| matches!(s.kind, StmtKind::Assign { .. })) {
                found = true;
            }
        }
    });
    found
}
