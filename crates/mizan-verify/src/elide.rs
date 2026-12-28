//! `--elide-proved-checks`: run proved code without the run-time checks its proofs discharged.
//!
//! The plan is computed from the proof cache only (no solver runs), counting an entry only when
//! it records the SHA-256 of the exact query text, so a check is omitted only when `mizan prove`
//! proved that very obligation for this source. The granularity is the function: a function's
//! checks are omitted only when every one of its obligations is proved, when everything its
//! proof assumes without a run-time check is proved too (trait-contract impls, lemmas, ghost
//! functions, callees with ghost `ensures`), when it is not generic, and when its `requires`
//! hold at run time (they are checked, or every call of the function is a proved call from such
//! a function), and when no `drop` block can run it (`run_by_drops`). The plan is applied to the checked AST, so the interpreter and every backend
//! omit the same checks:
//!
//! - `+ - *` on `Int` (and compound assignments) become the wrapping operators, which agree
//!   with the checked ones when there is no overflow;
//! - implicit narrowings lose their refinement check (`ann.narrow` entries are dropped);
//! - places changed in place lose the refinement checks after the change (`ann.recheck`);
//! - `assert e` becomes `assert true`; a `while` loop loses its invariants and measure;
//! - `ensures` of `@proved` functions are cleared, and `requires` when every call is proved;
//! - a record type's invariants are cleared when every construction and `with` of the type in
//!   the program is in such a function and no field of it is ever assigned;
//! - list reads `xs[i]` are listed in `CheckOutput::elided_bounds` for the native backends.
//!
//! Division, remainder and negation keep their checks (the language has no unchecked spelling
//! for them), as do string slicing, map lookups and the checks inside built-in functions.
use crate::lower::Site;
use crate::prog::Prog;
use crate::{prove, Options, DEFAULT_RLIMIT};
use mizan_check::{CheckOutput, Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{SourceMap, Span};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Default, Debug)]
pub struct Plan {
    /// Functions whose checks are omitted (by key, sorted).
    pub fns: Vec<String>,
    pub arith: HashSet<NodeId>,
    pub index: HashSet<NodeId>,
    pub narrow: HashSet<NodeId>,
    pub places: HashSet<NodeId>,
    pub asserts: HashSet<NodeId>,
    pub loops: HashSet<NodeId>,
    /// Name spans of functions whose `requires` / `ensures` are cleared.
    pub requires: HashSet<Span>,
    pub ensures: HashSet<Span>,
    /// Record types whose invariants are cleared.
    pub records: HashSet<String>,
}

impl Plan {
    /// One line for the user: what was omitted.
    pub fn summary(&self) -> String {
        format!(
            "run-time checks omitted in {} proved function(s): {} arithmetic, {} bounds, {} refinement, {} assert, {} loop, {} requires, {} ensures, {} record invariant",
            self.fns.len(),
            self.arith.len(),
            self.index.len(),
            self.narrow.len() + self.places.len(),
            self.asserts.len(),
            self.loops.len(),
            self.requires.len(),
            self.ensures.len(),
            self.records.len()
        )
    }
}

/// Every expression of the program (function bodies and contracts, methods, tests, actors,
/// record invariants, refinement predicates, trait contracts and laws).
fn each_expr(mods: &[Module], f: &mut dyn FnMut(&Expr)) {
    fn fnd(d: &FnDecl, f: &mut dyn FnMut(&Expr)) {
        for e in d.requires.iter().chain(&d.ensures).chain(&d.decreases).chain(&d.body) {
            walk(e, f);
        }
    }
    fn walk(e: &Expr, f: &mut dyn FnMut(&Expr)) {
        visit(e, f);
    }
    fn item(it: &Item, f: &mut dyn FnMut(&Expr)) {
        match &it.kind {
            ItemKind::Fn(d) => fnd(d, f),
            ItemKind::Impl(im) => im.methods.iter().for_each(|d| fnd(d, f)),
            ItemKind::Trait(t) => {
                t.methods.iter().for_each(|d| fnd(d, f));
                t.laws.iter().for_each(|l| walk(&l.body, f));
            }
            ItemKind::Test(t) => walk(&t.body, f),
            ItemKind::Record(r) => r.invariants.iter().chain(&r.drop).for_each(|e| walk(e, f)),
            ItemKind::Alias(a) => {
                if let AliasKind::Refined { pred: Some(p), .. } = &a.kind {
                    walk(p, f);
                }
            }
            ItemKind::Actor(a) => {
                a.fields.iter().for_each(|x| walk(&x.init, f));
                a.invariants.iter().for_each(|e| walk(e, f));
                a.handlers.iter().for_each(|d| fnd(d, f));
            }
            ItemKind::Attr { item: inner, .. } => item(inner, f),
            ItemKind::Enum(_) | ItemKind::Macro(_) | ItemKind::MacroItems(_) => {}
        }
    }
    for m in mods {
        for it in &m.items {
            item(it, f);
        }
    }
}

/// The functions that a `drop` block can run, by key; `None` when a call cannot be resolved
/// (through a function value, a type parameter or `dyn`). A panic runs `drop` blocks after a
/// failed check, on values that may break the refinement or invariant their type promises, which
/// is what the proof of a function assumes about its parameters.
fn run_by_drops(mods: &[Module], info: &CheckOutput, p: &Prog) -> Option<HashSet<String>> {
    fn drops<'a>(it: &'a Item, out: &mut Vec<&'a Expr>) {
        match &it.kind {
            ItemKind::Record(r) => out.extend(&r.drop),
            ItemKind::Attr { item, .. } => drops(item, out),
            _ => {}
        }
    }
    let mut todo = Vec::new();
    mods.iter().flat_map(|m| &m.items).for_each(|it| drops(it, &mut todo));
    let mut seen = HashSet::new();
    let mut known = true;
    while let Some(e) = todo.pop() {
        visit(e, &mut |x| match info.ann.res.get(&x.id) {
            Some(Res::Closure) => known = false,
            Some(r @ (Res::Fn { .. } | Res::Method { .. })) => match Prog::callee_key(r).and_then(|k| p.fns.get(&k)) {
                Some(f) => {
                    if seen.insert(f.key.clone()) {
                        let d = f.decl;
                        todo.extend(d.requires.iter().chain(&d.ensures).chain(&d.body));
                    }
                }
                None => known = false,
            },
            _ => {}
        });
    }
    known.then_some(seen)
}

/// Compute what `--elide-proved-checks` omits, from the proof cache in `cache_dir`.
pub fn plan(mods: &[Module], info: &CheckOutput, sm: &SourceMap, cache_dir: PathBuf) -> Plan {
    let opts = Options { cache_only: true, strict_cache: true, ..Options::new(DEFAULT_RLIMIT, Some(cache_dir)) };
    let o = prove(mods, info, sm, &opts);
    let p = Prog::new(mods, info, sm);
    let special = |k: &str| p.fns.get(k).is_some_and(|f| f.decl.kind != FnKind::Normal);
    let mentions_special = |es: &[Expr]| {
        let mut calls = Vec::new();
        for e in es {
            p.calls_in(e, &mut calls);
        }
        calls.iter().any(|(c, _)| special(c))
    };
    // What each function's proof assumes without a run-time check.
    let mut deps: HashMap<&str, Vec<String>> = HashMap::new();
    for fp in &o.fn_proofs {
        let mut d = fp.relies.clone();
        if let Some(fi) = p.fns.get(&fp.key) {
            let mut calls = Vec::new();
            for e in fi.decl.requires.iter().chain(&fi.decl.ensures).chain(&fi.decl.decreases).chain(&fi.decl.body) {
                p.calls_in(e, &mut calls);
            }
            for (c, _) in calls {
                if special(&c) || p.fns.get(&c).is_some_and(|g| mentions_special(&g.decl.ensures)) {
                    d.push(c);
                }
            }
        }
        deps.insert(fp.key.as_str(), d);
    }
    // Fully proved: proved, and so is everything it depends on (greatest fixed point).
    let mut fully: HashMap<&str, bool> = o.fn_proofs.iter().map(|f| (f.key.as_str(), f.proved)).collect();
    loop {
        let mut changed = false;
        for fp in &o.fn_proofs {
            let k = fp.key.as_str();
            if fully[k] && !deps[k].iter().all(|d| fully.get(d.as_str()).copied().unwrap_or(false)) {
                fully.insert(k, false);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let dropping = run_by_drops(mods, info, &p);
    let base = |k: &str| -> bool {
        let Some(fi) = p.fns.get(k) else { return false };
        if dropping.as_ref().is_none_or(|d| d.contains(k)) {
            return false;
        }
        fully.get(k).copied().unwrap_or(false)
            && fi.user
            && fi.decl.kind == FnKind::Normal
            && fi.decl.generics.is_empty()
            && fi.trait_sig.as_ref().is_none_or(|(_, s)| s.requires.is_empty())
    };
    // Every reference to each function: call nodes, and other uses (as a value).
    let mut callee_pos: HashSet<NodeId> = HashSet::new();
    let mut calls: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut value_uses: HashSet<String> = HashSet::new();
    let mut constructs: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut mutated: HashSet<String> = HashSet::new();
    let root_name = |t: Option<&Ty>| match t.map(|t| p.root(t)) {
        Some(Ty::Named(n, _)) => Some(n),
        _ => None,
    };
    let types = &info.ann.types;
    let place = |mut e: &Expr, mutated: &mut HashSet<String>| loop {
        match &e.kind {
            ExprKind::Field { recv, .. } => {
                if let Some(n) = root_name(types.get(&recv.id)) {
                    mutated.insert(n);
                }
                e = recv;
            }
            ExprKind::Index { recv, .. } => e = recv,
            _ => break,
        }
    };
    each_expr(mods, &mut |e| {
        match &e.kind {
            ExprKind::Call { callee, args, .. } => {
                callee_pos.insert(callee.id);
                for a in args.iter().filter(|a| a.inout) {
                    place(&a.value, &mut mutated);
                }
                info.ann.mut_recv(e).into_iter().for_each(|r| place(r, &mut mutated));
            }
            ExprKind::MethodCall { args, .. } => {
                info.ann.mut_recv(e).into_iter().for_each(|r| place(r, &mut mutated));
                for a in args.iter().filter(|a| a.inout) {
                    place(&a.value, &mut mutated);
                }
            }
            ExprKind::Block(stmts) => {
                for s in stmts {
                    if let StmtKind::Assign { target, .. } = &s.kind {
                        place(target, &mut mutated);
                    }
                }
            }
            ExprKind::With { .. } => {
                if let Some(n) = root_name(types.get(&e.id)) {
                    constructs.entry(n).or_default().push(e.id);
                }
            }
            _ => {}
        }
        match (&e.kind, info.ann.res.get(&e.id)) {
            (ExprKind::Call { .. } | ExprKind::MethodCall { .. }, Some(Res::Record(r))) => constructs.entry(r.clone()).or_default().push(e.id),
            (ExprKind::Call { .. } | ExprKind::MethodCall { .. }, Some(r)) => {
                if let Some(k) = Prog::callee_key(r) {
                    calls.entry(k).or_default().push(e.id);
                }
            }
            (ExprKind::Ident(_), Some(r @ Res::Fn { .. })) if !callee_pos.contains(&e.id) => {
                if let Some(k) = Prog::callee_key(r) {
                    value_uses.insert(k);
                }
            }
            _ => {}
        }
    });
    // Owner of each proved call site.
    let mut call_owner: HashMap<NodeId, &str> = HashMap::new();
    for fp in &o.fn_proofs {
        for s in &fp.sites {
            if let Site::Call(_, id) = s {
                call_owner.insert(*id, fp.key.as_str());
            }
        }
    }
    let kept_ok = |k: &str| p.fns.get(k).is_some_and(|f| !mentions_special(&f.decl.requires));
    let candidate = |k: &str| -> bool {
        let Some(fi) = p.fns.get(k) else { return false };
        !fi.decl.requires.is_empty()
            && fi.decl.name != "main"
            && fi.decl.export.is_none()
            && fi.trait_sig.is_none()
            && !value_uses.contains(k)
            && calls.get(k).is_some_and(|cs| cs.iter().all(|c| call_owner.contains_key(c)))
    };
    // `R(g)`: g's requires hold at every call; `E(f)`: f's checks can go. Greatest fixed point
    // (a call chain always starts outside proved code, where no call counts as proved).
    let keys: Vec<&str> = o.fn_proofs.iter().map(|f| f.key.as_str()).collect();
    let mut req: HashMap<&str, bool> = keys.iter().map(|k| (*k, candidate(k))).collect();
    let mut el: HashMap<&str, bool> = HashMap::new();
    loop {
        for k in &keys {
            el.insert(k, base(k) && (kept_ok(k) || req[k]));
        }
        let mut changed = false;
        for k in &keys {
            if req[k] {
                let ok = calls.get(*k).into_iter().flatten().all(|c| call_owner.get(c).is_some_and(|o| el.get(o).copied().unwrap_or(false)));
                if !ok {
                    req.insert(k, false);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut plan = Plan::default();
    let mut construct_ok: HashSet<NodeId> = HashSet::new();
    for fp in &o.fn_proofs {
        let k = fp.key.as_str();
        if !el.get(k).copied().unwrap_or(false) {
            continue;
        }
        let fi = &p.fns[k];
        plan.fns.push(k.to_string());
        for s in &fp.sites {
            match s {
                Site::Arith(id) => {
                    plan.arith.insert(*id);
                }
                Site::Index(id) => {
                    plan.index.insert(*id);
                }
                Site::Narrow(id) => {
                    plan.narrow.insert(*id);
                }
                Site::Place(id) => {
                    plan.places.insert(*id);
                }
                Site::Assert(id) => {
                    plan.asserts.insert(*id);
                }
                Site::Loop(id) => {
                    plan.loops.insert(*id);
                }
                Site::Construct(_, id) => {
                    construct_ok.insert(*id);
                }
                Site::Call(..) => {}
            }
        }
        if fi.level == Some(Level::Proved) && !fi.decl.ensures.is_empty() {
            plan.ensures.insert(fi.decl.name_span);
        }
        if req[k] {
            plan.requires.insert(fi.decl.name_span);
        }
    }
    for (name, r) in &p.records {
        if r.invariants.is_empty() || mutated.contains(name) {
            continue;
        }
        if constructs.get(name).into_iter().flatten().all(|id| construct_ok.contains(id)) {
            plan.records.insert(name.clone());
        }
    }
    plan.fns.sort();
    plan
}

/// Apply `plan` to the (ghost-erased) program and its annotations.
pub fn apply(plan: &Plan, mods: &mut [Module], info: &mut CheckOutput) {
    fn wrap(op: BinOp) -> BinOp {
        match op {
            BinOp::Add => BinOp::AddWrap,
            BinOp::Sub => BinOp::SubWrap,
            BinOp::Mul => BinOp::MulWrap,
            o => o,
        }
    }
    let mut fix = |e: &mut Expr| match &mut e.kind {
        ExprKind::Binary(op, ..) if plan.arith.contains(&e.id) => *op = wrap(*op),
        ExprKind::While { invariants, decreases, .. } if plan.loops.contains(&e.id) => {
            invariants.clear();
            *decreases = None;
        }
        ExprKind::Block(stmts) => {
            for s in stmts.iter_mut() {
                match &mut s.kind {
                    StmtKind::Assign { target, op: Some(o), .. } if plan.arith.contains(&target.id) => *o = wrap(*o),
                    StmtKind::Assert(x) if plan.asserts.contains(&x.id) => x.kind = ExprKind::Bool(true),
                    _ => {}
                }
            }
        }
        _ => {}
    };
    let mut fnd = |d: &mut FnDecl| {
        if plan.requires.contains(&d.name_span) {
            d.requires.clear();
        }
        if plan.ensures.contains(&d.name_span) {
            d.ensures.clear();
        }
        if let Some(b) = &mut d.body {
            visit_mut(b, &mut fix);
        }
    };
    fn item(it: &mut Item, plan: &Plan, fnd: &mut dyn FnMut(&mut FnDecl)) {
        match &mut it.kind {
            ItemKind::Fn(d) => fnd(d),
            ItemKind::Impl(im) => im.methods.iter_mut().for_each(fnd),
            ItemKind::Record(r) if plan.records.contains(&r.name) => r.invariants.clear(),
            ItemKind::Attr { item: inner, .. } => item(inner, plan, fnd),
            _ => {}
        }
    }
    for m in mods.iter_mut() {
        for it in m.items.iter_mut() {
            item(it, plan, &mut fnd);
        }
    }
    info.ann.narrow.retain(|id, _| !plan.narrow.contains(id));
    info.ann.recheck.retain(|id, _| !plan.places.contains(id));
    info.elided_bounds = plan.index.clone();
}
