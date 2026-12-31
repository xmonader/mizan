//! Chains of lazy iterators written in one expression, as loops (docs/iteration.md, "What a chain
//! costs"):
//!
//! ```text
//! xs.iter().filter(fn(x) => x > 1).map(fn(y) => y * 2).fold(0, f: fn(a, b) => a + b)
//! ```
//!
//! asks three records for each value, each through a function value. It becomes
//!
//! ```text
//! { var acc = 0; for x in xs { if x > 1 { let y = x * 2; acc = acc + y } }; acc }
//! ```
//!
//! and so does a `for` loop over a chain. The values, the order in which the functions run and
//! where a panic is reported stay the same. This runs after every check, on programs without
//! errors, and only where it cannot be told apart: a chain that moves resources, whose iterator has
//! methods of its own for `map` and the like, or that has a stage not listed in [`Fuse::stage`]
//! before the end keeps its iterators up to there.
//!
//! The names made here (`iter::1`) cannot be written in a program, and each is used once.
use crate::iterate::{self, Ids, ITER};
use crate::{Annotations, CheckOutput, Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::Span;
use std::collections::HashSet;

/// Did [`run`] make this name?
pub fn is_hidden(name: &str) -> bool {
    name.strip_prefix(HIDDEN).is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()))
}

/// Did the checker make this node, so that nobody wrote it? The block that stands for a chain has the
/// id of the chain.
pub fn is_made(e: &Expr) -> bool {
    let new = |id| id > NodeId::MAX / 2;
    let first = match &e.kind {
        ExprKind::Block(ss) => ss.first().map(|s| &s.kind),
        _ => None,
    };
    new(e.id)
        || match first {
            Some(StmtKind::Let { pat, .. }) => new(pat.id),
            Some(StmtKind::Expr(x)) => new(x.id),
            _ => false,
        }
}

const HIDDEN: &str = "iter::";

struct Fuse<'c> {
    ann: &'c mut Annotations,
    next: NodeId,
    names: u32,
    /// Types with a base that is a refinement, whose values are checked where they are given.
    refined: HashSet<String>,
    /// Types that may hold a resource, if the program has any.
    resources: HashSet<String>,
    /// Types whose `impl Iter` replaces methods that the trait gives.
    own_methods: HashSet<String>,
}

/// One step between the source of a chain and its end.
enum Stage {
    Map(Func, Ty),
    Filter(Func),
    TakeWhile(Func),
    FlatMap(Func, Ty),
    Enumerate(String),
    /// The variable that counts down.
    Take(String),
    Skip(String),
}

/// A function given to a stage: written there, and so usable in place, or a variable's name.
#[derive(Clone)]
enum Func {
    Here(Vec<String>, Expr),
    Var(String, Ty),
}

/// A chain taken apart.
struct Chain {
    /// What the loop runs over: a list, range or map, or an iterator.
    source: Expr,
    /// The type of its elements.
    item: Ty,
    lazy: bool,
    stages: Vec<Stage>,
    /// The variables of the stages, set before the loop.
    lets: Vec<Stmt>,
}

pub(crate) fn run(mods: &mut [Module], out: &mut CheckOutput) {
    if !mods.iter().any(|m| m.name.as_deref().is_some_and(|n| n == ["std", "iter"])) {
        return;
    }
    let items = || mods.iter().flat_map(|m| &m.items);
    let own_methods = items()
        .filter_map(|it| match &it.kind {
            ItemKind::Impl(im) if im.trait_name.as_ref().is_some_and(|(n, _)| n == ITER) && im.methods.iter().any(|m| m.name != iterate::NEXT && inside(it, m)) => Some(outer(&im.target)),
            _ => None,
        })
        .collect();
    let resources = holders(items());
    let mut fuse = Fuse { ann: &mut out.ann, next: out.next_id, names: 0, refined: out.refined.keys().cloned().collect(), resources, own_methods };
    for it in mods.iter_mut().flat_map(|m| &mut m.items) {
        bodies_mut(it, &mut |e| fuse.expr(e));
    }
    out.next_id = fuse.next;
}

/// Is the method written in the impl (and not a copy of the trait's)?
fn inside(it: &Item, f: &FnDecl) -> bool {
    f.span.file == it.span.file && f.span.start >= it.span.start && f.span.end <= it.span.end
}

fn outer(t: &TypeExpr) -> String {
    match &t.kind {
        TypeKind::Named(n, _) => n.clone(),
        _ => String::new(),
    }
}

/// The types that are resources or mention one.
fn holders<'m>(items: impl Iterator<Item = &'m Item>) -> HashSet<String> {
    let mut found = HashSet::new();
    let mut rest: Vec<(&str, HashSet<String>)> = Vec::new();
    for it in items {
        let (name, resource) = match &it.kind {
            ItemKind::Record(r) => (&r.name, r.resource),
            ItemKind::Enum(e) => (&e.name, false),
            ItemKind::Alias(a) => (&a.name, false),
            _ => continue,
        };
        if resource {
            found.insert(name.clone());
            continue;
        }
        let mut used = HashSet::new();
        let mut it = it.clone();
        item_types_mut(&mut it, &mut |t| type_names(t, &mut used));
        rest.push((name, used));
    }
    loop {
        let n = found.len();
        for (name, used) in &rest {
            if !found.contains(*name) && used.iter().any(|u| found.contains(u)) {
                found.insert(name.to_string());
            }
        }
        if found.len() == n {
            return found;
        }
    }
}

fn type_names(t: &TypeExpr, out: &mut HashSet<String>) {
    match &t.kind {
        TypeKind::Named(n, ts) => {
            out.insert(n.clone());
            ts.iter().for_each(|t| type_names(t, out));
        }
        TypeKind::Tuple(ts) => ts.iter().for_each(|t| type_names(t, out)),
        // A function or a `dyn` value holds no resource.
        TypeKind::Fn(..) | TypeKind::Dyn(_) | TypeKind::Macro(_) => {}
    }
}

/// The code of an item that runs, which leaves out its contracts.
fn bodies_mut(it: &mut Item, g: &mut dyn FnMut(&mut Expr)) {
    match &mut it.kind {
        ItemKind::Fn(f) => f.body.iter_mut().for_each(g),
        ItemKind::Trait(t) => t.methods.iter_mut().flat_map(|m| &mut m.body).for_each(g),
        ItemKind::Impl(im) => im.methods.iter_mut().flat_map(|m| &mut m.body).for_each(g),
        ItemKind::Test(t) => g(&mut t.body),
        ItemKind::Actor(a) => a.handlers.iter_mut().flat_map(|m| &mut m.body).for_each(g),
        ItemKind::Attr { item, .. } => bodies_mut(item, g),
        _ => {}
    }
}

/// Everything a pattern binds.
fn bound(p: &Pattern, out: &mut Vec<String>) {
    match &p.kind {
        PatKind::Bind(n) => out.push(n.clone()),
        PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|p| bound(p, out)),
        PatKind::Variant { fields, positional, .. } => fields.iter().map(|f| &f.pat).chain(positional).for_each(|p| bound(p, out)),
        _ => {}
    }
}

/// Everything bound somewhere in `e`.
fn binds(e: &Expr) -> Vec<String> {
    let mut out = Vec::new();
    visit(e, &mut |x| match &x.kind {
        ExprKind::Block(ss) => ss.iter().for_each(|s| if let StmtKind::Let { pat, .. } = &s.kind { bound(pat, &mut out) }),
        ExprKind::Match { arms, .. } => arms.iter().for_each(|a| bound(&a.pat, &mut out)),
        ExprKind::For { pat, .. } => bound(pat, &mut out),
        ExprKind::Lambda { params, .. } => out.extend(params.iter().map(|p| p.name.clone())),
        ExprKind::Quant { var, .. } | ExprKind::Scope { param: var, .. } => out.push(var.0.clone()),
        ExprKind::Select { arms } => arms.iter().for_each(|a| if let SelectKind::Recv { pat, .. } = &a.kind { bound(pat, &mut out) }),
        _ => {}
    });
    out
}

fn mentions(e: &Expr, name: &str) -> bool {
    let mut found = false;
    visit(e, &mut |x| found |= matches!(&x.kind, ExprKind::Ident(n) if n == name));
    found
}

fn root(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Field { recv, .. } | ExprKind::Index { recv, .. } => root(recv),
        _ => None,
    }
}

/// Does `e` leave the loop around it?
fn breaks(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Break(_) => true,
        ExprKind::For { .. } | ExprKind::While { .. } | ExprKind::Loop(_) | ExprKind::Lambda { .. } => false,
        _ => {
            let mut found = false;
            each_child(e, &mut |x| found |= breaks(x));
            found
        }
    }
}

fn bind(id: NodeId, name: &str, span: Span) -> Pattern {
    Pattern { id, kind: PatKind::Bind(name.into()), span }
}

fn arg(value: Expr) -> Arg {
    Arg { name: None, inout: false, value }
}

fn stmt(e: Expr) -> Stmt {
    Stmt { span: e.span, kind: StmtKind::Expr(e) }
}

impl Fuse<'_> {
    fn expr(&mut self, e: &mut Expr) {
        // Invariants belong to the prover, as contracts do.
        if let ExprKind::While { cond, body, .. } = &mut e.kind {
            self.expr(cond);
            self.expr(body);
            return;
        }
        self.one(e);
        each_child_mut(e, &mut |x| self.expr(x));
    }

    fn id(&mut self, t: Ty) -> NodeId {
        self.next -= 1;
        self.ann.types.insert(self.next, t);
        self.next
    }

    fn mk(&mut self, kind: ExprKind, t: Ty, span: Span) -> Expr {
        Expr { id: self.id(t), kind, span }
    }

    fn name(&mut self) -> String {
        self.names += 1;
        format!("{HIDDEN}{}", self.names)
    }

    fn var(&mut self, name: &str, t: Ty, span: Span) -> Expr {
        let e = self.mk(ExprKind::Ident(name.into()), t, span);
        self.ann.res.insert(e.id, Res::Local);
        e
    }

    fn int(&mut self, n: i128, span: Span) -> Expr {
        self.mk(ExprKind::Int(n), Ty::Int, span)
    }

    fn truth(&mut self, b: bool, span: Span) -> Expr {
        self.mk(ExprKind::Bool(b), Ty::Bool, span)
    }

    fn block(&mut self, ss: Vec<Stmt>, t: Ty, span: Span) -> Expr {
        self.mk(ExprKind::Block(ss), t, span)
    }

    fn set(&mut self, name: &str, value: Expr, mutable: bool) -> Stmt {
        let (span, t) = (value.span, self.ty(&value));
        Stmt { span, kind: StmtKind::Let { pat: bind(self.id(t), name, span), ty: None, value: Some(value), mutable } }
    }

    fn assign(&mut self, name: &str, op: Option<BinOp>, value: Expr) -> Stmt {
        let (span, t) = (value.span, self.ty(&value));
        Stmt { span, kind: StmtKind::Assign { target: self.var(name, t, span), op, value } }
    }

    fn when(&mut self, cond: Expr, then: Vec<Stmt>, els: Option<Vec<Stmt>>) -> Stmt {
        let span = cond.span;
        let then = Box::new(self.block(then, Ty::Unit, span));
        let els = els.map(|ss| Box::new(self.block(ss, Ty::Unit, span)));
        stmt(self.mk(ExprKind::If { cond: Box::new(cond), then, els }, Ty::Unit, span))
    }

    /// `if f(args) { then } else { els }`. The answer gets a name, so that the code of `f` stands in
    /// a statement of its own (for `mizan test --coverage`).
    fn ask(&mut self, f: Func, args: &[(String, Ty)], then: Vec<Stmt>, els: Option<Vec<Stmt>>, span: Span) -> Vec<Stmt> {
        let (value, n) = (self.apply(f, args, Ty::Bool, span), self.name());
        let given = self.set(&n, value, false);
        let holds = self.var(&n, Ty::Bool, span);
        vec![given, self.when(holds, then, els)]
    }

    /// `name = name +% 1`: no count of values gets as far as the largest `Int`.
    fn up(&mut self, name: &str, span: Span) -> Stmt {
        let (n, one) = (self.var(name, Ty::Int, span), self.int(1, span));
        let more = self.mk(ExprKind::Binary(BinOp::AddWrap, Box::new(n), Box::new(one)), Ty::Int, span);
        self.assign(name, None, more)
    }

    fn stop(&mut self, span: Span) -> Stmt {
        stmt(self.mk(ExprKind::Break(None), Ty::Never, span))
    }

    fn ty(&self, e: &Expr) -> Ty {
        self.ann.types.get(&e.id).cloned().unwrap_or(Ty::Error)
    }

    /// May a value of this type be copied and dropped freely?
    fn plain(&self, t: &Ty) -> bool {
        let mut ok = true;
        t.walk(&mut |x| {
            match x {
                Ty::Named(n, _) if self.resources.contains(n) => ok = false,
                Ty::Param(_) if !self.resources.is_empty() => ok = false,
                Ty::Error | Ty::Var(_) => ok = false,
                _ => {}
            }
            None
        });
        ok
    }

    fn is_refined(&self, t: &Ty) -> bool {
        matches!(t, Ty::Named(n, _) if self.refined.contains(n)) || matches!(t, Ty::Param(_))
    }

    /// The function that `e` gives to a stage. What is not written there goes into a variable.
    fn func(&mut self, e: &Expr, changed: &HashSet<String>, lets: &mut Vec<Stmt>) -> Option<(Func, Vec<Ty>, Ty)> {
        let t = self.ty(e);
        let Ty::Fn(ps, r) = &t else { return None };
        let (ps, r) = (ps.clone(), (**r).clone());
        if ps.iter().any(|p| p.lent().is_some()) || !ps.iter().chain([&r]).all(|t| self.plain(t)) {
            return None;
        }
        if let ExprKind::Lambda { params, body, .. } = &e.kind {
            let mut leaves = false;
            let mut old = false;
            visit(body, &mut |x| {
                leaves |= matches!(x.kind, ExprKind::Return(_) | ExprKind::Try(_));
                old |= matches!(&x.kind, ExprKind::Ident(n) if changed.contains(n));
            });
            let checked = ps.iter().chain([&r]).any(|t| self.is_refined(t));
            if !leaves && !old && !checked && !self.ann.dyn_coerce.contains_key(&e.id) {
                return Some((Func::Here(params.iter().map(|p| p.name.clone()).collect(), (**body).clone()), ps, r));
            }
        } else if !matches!(e.kind, ExprKind::Ident(_)) {
            return None;
        }
        let n = self.name();
        lets.push(self.set(&n, e.clone(), false));
        Some((Func::Var(n, t.clone()), ps, r))
    }

    /// `f` of the variables `args`.
    fn apply(&mut self, f: Func, args: &[(String, Ty)], t: Ty, span: Span) -> Expr {
        match f {
            Func::Var(n, ft) => {
                let callee = Box::new(self.var(&n, ft, span));
                let args = args.iter().map(|(n, t)| arg(self.var(n, t.clone(), span))).collect();
                let e = self.mk(ExprKind::Call { callee, args, piped: false }, t, span);
                self.ann.res.insert(e.id, Res::Closure);
                e
            }
            Func::Here(params, mut body) => {
                let inner = binds(&body);
                let mut ss = Vec::new();
                for (p, (n, t)) in params.iter().zip(args) {
                    if p == "_" || p == n {
                        continue;
                    }
                    if inner.contains(p) {
                        let v = self.var(n, t.clone(), body.span);
                        ss.push(self.set(p, v, false));
                    } else {
                        visit_mut(&mut body, &mut |x| {
                            if matches!(&x.kind, ExprKind::Ident(m) if m == p) {
                                x.kind = ExprKind::Ident(n.clone());
                            }
                        });
                    }
                }
                if ss.is_empty() {
                    return body;
                }
                ss.push(stmt(body));
                self.block(ss, t, span)
            }
        }
    }

    /// The method of `Iter` that `e` calls, with its receiver and arguments.
    fn method<'e>(&self, e: &'e Expr) -> Option<(&'e str, &'e Expr, &'e [Arg])> {
        let ExprKind::MethodCall { recv, name, args, .. } = &e.kind else { return None };
        let Some(Res::Method { self_ty, trait_name: Some(tr), .. }) = self.ann.res.get(&e.id) else { return None };
        let own = match self_ty {
            Ty::Named(n, _) => self.own_methods.contains(n),
            _ => !self.own_methods.is_empty(),
        };
        let params: &[&str] = match name.as_str() {
            "map" | "flat_map" | "count" | "find" | "any" | "all" => &["f"],
            "filter" | "take_while" => &["keep"],
            "take" | "skip" => &["n"],
            "fold" => &["start", "f"],
            _ => &[],
        };
        let in_order = args.len() == params.len() && args.iter().zip(params).all(|(a, p)| !a.inout && a.name.as_ref().is_none_or(|(n, _)| n == p));
        (tr == ITER && !own && in_order).then_some((name, recv, args))
    }

    /// Take the chain `e` apart. `changed` are the variables that the loop's body changes.
    fn chain(&mut self, e: &Expr, changed: &HashSet<String>) -> Option<Chain> {
        if let Some((name, recv, args)) = self.method(e) {
            if let Some(mut c) = self.chain(recv, changed) {
                if self.stage(&mut c, name, args, changed).is_some() {
                    return Some(c);
                }
            }
        }
        let t = self.ty(e);
        if !self.plain(&t) {
            return None;
        }
        if let (ExprKind::MethodCall { recv, name, args, .. }, Some(Res::Method { trait_name: None, .. })) = (&e.kind, self.ann.res.get(&e.id)) {
            let item = match self.ty(recv) {
                Ty::List(t) => Some(*t),
                Ty::Range => Some(Ty::Int),
                Ty::Map(k, v) => Some(Ty::Tuple(vec![*k, *v])),
                _ => None,
            };
            if let (Some(item), "iter", true) = (item, name.as_str(), args.is_empty()) {
                return self.plain(&item).then(|| Chain { source: (**recv).clone(), item, lazy: false, stages: Vec::new(), lets: Vec::new() });
            }
        }
        // Any other iterator is asked for its values, whose type its first stage tells.
        Some(Chain { source: e.clone(), item: Ty::Error, lazy: true, stages: Vec::new(), lets: Vec::new() })
    }

    /// Add the stage `.name(args)` to the chain, if it is one that a loop can do.
    fn stage(&mut self, c: &mut Chain, name: &str, args: &[Arg], changed: &HashSet<String>) -> Option<()> {
        let count = |s: &mut Self, c: &mut Chain, start: Expr| {
            let n = s.name();
            c.lets.push(s.set(&n, start, true));
            n
        };
        let known = !matches!(c.item(), Ty::Error);
        let stage = match (name, args) {
            ("map" | "filter" | "take_while" | "flat_map", [f]) => {
                let (f, ps, r) = self.func(&f.value, changed, &mut c.lets)?;
                if !known {
                    c.item = ps[0].clone();
                }
                match (name, r) {
                    ("map", r) => Stage::Map(f, r),
                    ("filter", _) => Stage::Filter(f),
                    ("flat_map", Ty::List(t)) => Stage::FlatMap(f, *t),
                    ("take_while", _) => Stage::TakeWhile(f),
                    _ => return None,
                }
            }
            ("enumerate", []) if known => {
                let zero = self.int(0, c.source.span);
                Stage::Enumerate(count(self, c, zero))
            }
            // The count is looked at before a value is asked for, which only the first loop can do,
            // and only if asking has no effect.
            ("take", [n]) if known && !c.lazy && simple(&n.value) => {
                if c.stages.iter().any(|s| matches!(s, Stage::FlatMap(..))) {
                    return None;
                }
                Stage::Take(count(self, c, n.value.clone()))
            }
            ("skip", [n]) if known && simple(&n.value) => Stage::Skip(count(self, c, n.value.clone())),
            _ => return None,
        };
        if matches!(stage, Stage::TakeWhile(_)) && c.stages.iter().any(|s| matches!(s, Stage::FlatMap(..))) {
            return None;
        }
        c.stages.push(stage);
        Some(())
    }

    /// The loop over the chain, with `body` for each value, which is bound by `pat`.
    fn turn(&mut self, c: Chain, pat: Pattern, body: Expr, span: Span) -> Vec<Stmt> {
        let Chain { source, item, lazy, stages, mut lets } = c;
        let at = source.span;
        // The value that the body gets keeps its name, unless a function after it means another.
        let last = stages.iter().rposition(|s| matches!(s, Stage::Map(..) | Stage::FlatMap(..) | Stage::Enumerate(_)));
        let named = match &pat.kind {
            PatKind::Bind(n) => {
                let taken = stages[last.map_or(0, |i| i + 1)..].iter().any(|s| match s {
                    Stage::Filter(Func::Here(ps, b)) | Stage::TakeWhile(Func::Here(ps, b)) => ps[0] != *n && (mentions(b, n) || binds(b).contains(n)),
                    _ => false,
                });
                (!taken).then(|| n.clone())
            }
            _ => None,
        };
        let first = match &named {
            Some(n) if last.is_none() => n.clone(),
            _ => self.name(),
        };
        let mut tops = Vec::new();
        for s in stages.iter().rev() {
            if let Stage::Take(n) = s {
                let (left, zero) = (self.var(n, Ty::Int, at), self.int(0, at));
                let none = self.mk(ExprKind::Binary(BinOp::Le, Box::new(left), Box::new(zero)), Ty::Bool, at);
                let stop = self.stop(at);
                tops.push(self.when(none, vec![stop], None));
            }
        }
        let direct = stages.is_empty() && named.is_none();
        let inner = if direct {
            body
        } else {
            let end = (pat.clone(), body, named, last);
            let inside = self.rest(stages.into_iter().enumerate().collect::<Vec<_>>().into(), (first.clone(), item.clone()), end, at);
            tops.extend(inside);
            self.block(tops, Ty::Unit, span)
        };
        let pat = if direct { pat } else { bind(self.id(item.clone()), &first, at) };
        let turns = self.mk(ExprKind::For { pat, iter: Box::new(source), body: Box::new(inner) }, Ty::Unit, span);
        if lazy {
            let ExprKind::For { iter, .. } = &turns.kind else { unreachable!() };
            let t = self.ty(iter);
            self.next -= Ids::COUNT;
            let ids = Ids(self.next);
            ids.note(turns.id, &t, self.ann);
            self.ann.types.extend(ids.types(&t, &item));
        }
        lets.push(stmt(turns));
        lets
    }

    /// What happens to the value `v` from the first of `stages` on.
    fn rest(&mut self, mut stages: std::collections::VecDeque<(usize, Stage)>, v: (String, Ty), end: End, at: Span) -> Vec<Stmt> {
        let Some((i, s)) = stages.pop_front() else {
            let (pat, body, named, _) = end;
            let mut ss = Vec::new();
            if named.is_none() && !matches!(pat.kind, PatKind::Wild) {
                let value = self.var(&v.0, v.1, at);
                ss.push(Stmt { span: pat.span, kind: StmtKind::Let { pat, ty: None, value: Some(value), mutable: false } });
            }
            ss.push(stmt(body));
            return ss;
        };
        let new = match &end.2 {
            Some(n) if end.3 == Some(i) => n.clone(),
            _ => self.name(),
        };
        let args = std::slice::from_ref(&v);
        match s {
            Stage::Map(f, t) => {
                let y = self.apply(f, args, t.clone(), at);
                let mut ss = vec![self.set(&new, y, false)];
                ss.extend(self.rest(stages, (new, t), end, at));
                ss
            }
            Stage::Filter(f) => {
                let args = [v.clone()];
                let then = self.rest(stages, v, end, at);
                self.ask(f, &args, then, None, at)
            }
            Stage::TakeWhile(f) => {
                let args = [v.clone()];
                let then = self.rest(stages, v, end, at);
                let stop = self.stop(at);
                self.ask(f, &args, then, Some(vec![stop]), at)
            }
            Stage::FlatMap(f, t) => {
                let ys = self.apply(f, args, Ty::List(Box::new(t.clone())), at);
                let inner = self.rest(stages, (new.clone(), t.clone()), end, at);
                let body = Box::new(self.block(inner, Ty::Unit, at));
                let pat = bind(self.id(t), &new, at);
                vec![stmt(self.mk(ExprKind::For { pat, iter: Box::new(ys), body }, Ty::Unit, at))]
            }
            Stage::Enumerate(n) => {
                let t = Ty::Tuple(vec![Ty::Int, v.1.clone()]);
                let (i, x) = (self.var(&n, Ty::Int, at), self.var(&v.0, v.1, at));
                let pair = self.mk(ExprKind::Tuple(vec![i, x]), t.clone(), at);
                let mut ss = vec![self.set(&new, pair, false), self.up(&n, at)];
                ss.extend(self.rest(stages, (new, t), end, at));
                ss
            }
            Stage::Take(n) => {
                let one = self.int(1, at);
                let mut ss = vec![self.assign(&n, Some(BinOp::Sub), one)];
                ss.extend(self.rest(stages, v, end, at));
                ss
            }
            Stage::Skip(n) => {
                let (left, zero, one) = (self.var(&n, Ty::Int, at), self.int(0, at), self.int(1, at));
                let more = self.mk(ExprKind::Binary(BinOp::Gt, Box::new(left), Box::new(zero)), Ty::Bool, at);
                let less = self.assign(&n, Some(BinOp::Sub), one);
                let then = self.rest(stages, v, end, at);
                vec![self.when(more, vec![less], Some(then))]
            }
        }
    }

    fn one(&mut self, e: &mut Expr) {
        match &e.kind {
            ExprKind::For { .. } if self.ann.iter_loops.contains_key(&e.id) => self.for_loop(e),
            ExprKind::MethodCall { .. } => {
                if let Some(kind) = self.ended(e) {
                    self.ann.res.remove(&e.id);
                    e.kind = kind;
                }
            }
            _ => {}
        }
    }

    fn for_loop(&mut self, e: &mut Expr) {
        let ExprKind::For { pat, iter, body } = &e.kind else { return };
        let mut changed = HashSet::new();
        visit(body, &mut |x| {
            let mut add = |p: &Expr| changed.extend(root(p).map(String::from));
            match &x.kind {
                ExprKind::Block(ss) => ss.iter().for_each(|s| if let StmtKind::Assign { target, .. } = &s.kind { add(target) }),
                ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } => args.iter().filter(|a| a.inout).for_each(|a| add(&a.value)),
                _ => {}
            }
            if let Some(p) = self.ann.mut_recv(x) {
                add(p);
            }
        });
        let Some(c) = self.chain(iter, &changed) else { return };
        if self.ann.has_mut(&c.source) {
            return;
        }
        // An iterator without a stage stays the loop it is.
        if c.lazy && c.stages.is_empty() || !self.plain(&c.item()) || breaks(body) && c.stages.iter().any(|s| matches!(s, Stage::FlatMap(..))) {
            return;
        }
        let ss = self.turn(c, pat.clone(), (**body).clone(), e.span);
        self.ann.iter_loops.remove(&e.id);
        e.kind = ExprKind::Block(ss);
    }

    /// The method call `e` that asks a chain for all its values, as a loop.
    fn ended(&mut self, e: &Expr) -> Option<ExprKind> {
        let (name, recv, args) = self.method(e)?;
        if !matches!((name, args.len()), ("fold", 2) | ("to_list" | "len", 0) | ("count" | "find" | "any" | "all", 1)) {
            return None;
        }
        let (at, t) = (e.span, self.ty(e));
        let none = HashSet::new();
        let mut c = self.chain(recv, &none)?;
        // Nothing may come before the source that it could change, or that could be seen after it.
        if self.ann.has_mut(&c.source) || args.iter().any(|a| self.ann.has_mut(&a.value)) || !simple(&c.source) && args.iter().any(|a| !simple(&a.value)) {
            return None;
        }
        let stops = matches!(name, "find" | "any" | "all");
        if !self.plain(&t) || stops && c.stages.iter().any(|s| matches!(s, Stage::FlatMap(..))) {
            return None;
        }
        let f = match args.last() {
            Some(f) => {
                let (f, ps, _) = self.func(&f.value, &none, &mut c.lets)?;
                if matches!(c.item(), Ty::Error) {
                    c.item = ps.last()?.clone();
                }
                Some(f)
            }
            None => None,
        };
        let item = c.item();
        if !self.plain(&item) {
            return None;
        }
        let (x, acc) = (self.name(), self.name());
        let v = (x.clone(), item.clone());
        let pat = match name {
            "len" => Pattern { id: self.id(item.clone()), kind: PatKind::Wild, span: at },
            _ => bind(self.id(item.clone()), &x, at),
        };
        let (start, body) = match (name, f) {
            ("fold", Some(f)) => {
                let sum = self.apply(f, &[(acc.clone(), t.clone()), v], t.clone(), at);
                (args[0].value.clone(), vec![self.assign(&acc, None, sum)])
            }
            ("to_list", None) => {
                let (out, value) = (self.var(&acc, t.clone(), at), self.var(&x, item, at));
                let push = ExprKind::MethodCall { recv: Box::new(out), name: "push".into(), name_span: at, args: vec![arg(value)] };
                let push = self.mk(push, Ty::Unit, at);
                self.ann.res.insert(push.id, Res::BuiltinMut("push".into()));
                (self.mk(ExprKind::List(Vec::new()), t.clone(), at), vec![stmt(push)])
            }
            ("len", None) => {
                (self.int(0, at), vec![self.up(&acc, at)])
            }
            ("count", Some(f)) => {
                let more = self.up(&acc, at);
                (self.int(0, at), self.ask(f, &[v], vec![more], None, at))
            }
            ("find", Some(f)) => {
                let given = self.var(&x, item, at);
                let variant = |v: &str| Res::Variant { enum_name: "Option".into(), variant: v.into() };
                let callee = Box::new(self.mk(ExprKind::Ident("Some".into()), t.clone(), at));
                let some = self.mk(ExprKind::Call { callee, args: vec![arg(given)], piped: false }, t.clone(), at);
                self.ann.res.insert(some.id, variant("Some"));
                let (found, stop) = (self.assign(&acc, None, some), self.stop(at));
                let none = self.mk(ExprKind::Ident("None".into()), t.clone(), at);
                self.ann.res.insert(none.id, variant("None"));
                (none, self.ask(f, &[v], vec![found, stop], None, at))
            }
            (_, Some(f)) => {
                let any = name == "any";
                let (yes, stop) = (self.truth(any, at), self.stop(at));
                let end = vec![self.assign(&acc, None, yes), stop];
                let (then, els) = if any { (end, None) } else { (Vec::new(), Some(end)) };
                (self.truth(!any, at), self.ask(f, &[v], then, els, at))
            }
            _ => return None,
        };
        let body = self.block(body, Ty::Unit, at);
        let mut ss = vec![self.set(&acc, start, true)];
        ss.extend(self.turn(c, pat, body, at));
        ss.push(stmt(self.var(&acc, t, at)));
        Some(ExprKind::Block(ss))
    }
}

/// The pattern and body of a loop, the name the value keeps, and the stage that makes it.
type End = (Pattern, Expr, Option<String>, Option<usize>);

impl Chain {
    /// The type of the values that come out of the last stage.
    fn item(&self) -> Ty {
        let mut t = self.item.clone();
        for s in &self.stages {
            match s {
                Stage::Map(_, u) | Stage::FlatMap(_, u) => t = u.clone(),
                Stage::Enumerate(_) => t = Ty::Tuple(vec![Ty::Int, t]),
                _ => {}
            }
        }
        t
    }
}

/// Can `e` be evaluated earlier or later without anyone noticing?
fn simple(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Ident(_) | ExprKind::Unit | ExprKind::Lambda { .. } => true,
        ExprKind::Str(s) => s.iter().all(|s| matches!(s, StrSeg::Lit(_))),
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().all(simple),
        ExprKind::Field { recv, .. } => simple(recv),
        ExprKind::Range { lo, hi, .. } => simple(lo) && simple(hi),
        _ => false,
    }
}
