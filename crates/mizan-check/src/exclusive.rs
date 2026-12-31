//! The law of exclusivity (docs/DESIGN.md, "Memory model"), checked statically after types and
//! ownership. A call that changes places (its `inout` arguments, and the receiver of an
//! `inout self` method or of a mutating built-in such as `push`) evaluates every argument and
//! every index in those places first, in written order; only then does it borrow the places. So
//! an argument may read a variable the call changes (`d.push(d.len())` passes the length before
//! the push), but `M0208` rejects a call that
//!
//! - changes two places of one variable that may overlap (`swap(inout x, b: inout x)`,
//!   `swap(inout xs[i], b: inout xs[j])`): only places that part at a field name are known to be
//!   apart (`swap(inout p.a, b: inout p.b)`), or
//! - has an argument or an index that itself changes, assigns or moves a variable the call
//!   changes (`add(inout a, x: a.pop().or(0))`): there is no one obvious order.
//!
//! The ownership pass rejects borrowing a resource in a call that also changes it.
use crate::{Annotations, CheckOutput};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, Span};

pub(crate) fn run(modules: &[Module], out: &CheckOutput, diags: &mut Vec<Diagnostic>) {
    let ann = &out.ann;
    for m in modules {
        for it in &m.items {
            item(it, &mut |e| {
                visit(e, &mut |x| {
                    if let ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } = &x.kind {
                        call(ann, ann.mut_recv(x), args, diags);
                    }
                })
            });
        }
    }
}

/// Every top-level expression of an item.
fn item(it: &Item, f: &mut dyn FnMut(&Expr)) {
    let func = |d: &FnDecl, f: &mut dyn FnMut(&Expr)| d.requires.iter().chain(&d.ensures).chain(&d.decreases).chain(&d.body).for_each(f);
    match &it.kind {
        ItemKind::Fn(d) => func(d, f),
        ItemKind::Impl(im) => im.methods.iter().for_each(|d| func(d, f)),
        ItemKind::Trait(t) => {
            t.methods.iter().for_each(|d| func(d, f));
            t.laws.iter().for_each(|l| f(&l.body));
        }
        ItemKind::Test(t) => f(&t.body),
        ItemKind::Record(r) => r.invariants.iter().chain(&r.drop).for_each(f),
        ItemKind::Alias(a) => {
            if let AliasKind::Refined { pred: Some(p), .. } = &a.kind {
                f(p);
            }
        }
        ItemKind::Actor(a) => {
            a.fields.iter().for_each(|x| f(&x.init));
            a.invariants.iter().for_each(&mut *f);
            a.handlers.iter().for_each(|d| func(d, f));
        }
        ItemKind::Attr { item: inner, .. } => item(inner, f),
        ItemKind::Enum(_) | ItemKind::Macro(_) | ItemKind::MacroItems(_) => {}
    }
}

/// The variable a place starts at, and the index expressions evaluated on the way.
fn split<'e>(place: &'e Expr, keys: &mut Vec<&'e Expr>) -> Option<&'e str> {
    match &place.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Field { recv, .. } => split(recv, keys),
        ExprKind::Index { recv, index } => {
            keys.push(index);
            split(recv, keys)
        }
        _ => None,
    }
}

fn root(place: &Expr) -> Option<&str> {
    split(place, &mut Vec::new())
}

/// The fields (`None`: an element) on the way from the variable to `place`.
fn steps<'e>(place: &'e Expr, out: &mut Vec<Option<&'e str>>) {
    match &place.kind {
        ExprKind::Field { recv, name, .. } => {
            steps(recv, out);
            out.push(Some(name));
        }
        ExprKind::Index { recv, .. } => {
            steps(recv, out);
            out.push(None);
        }
        _ => {}
    }
}

/// Do two places of one variable part at a field: `p.a.x` and `p.b`, `xs[i].a` and `xs[j].b`?
fn apart(a: &Expr, b: &Expr) -> bool {
    let (mut x, mut y) = (Vec::new(), Vec::new());
    steps(a, &mut x);
    steps(b, &mut y);
    x.iter().zip(&y).any(|(p, q)| p != q)
}

fn call<'e>(ann: &Annotations, recv: Option<&'e Expr>, args: &'e [Arg], diags: &mut Vec<Diagnostic>) {
    let mut roots: Vec<&str> = Vec::new();
    let mut seen: Vec<&'e Expr> = Vec::new();
    // Evaluated before the places are borrowed: the other arguments and the indices of places.
    let mut before: Vec<&'e Expr> = Vec::new();
    let is_recv = |a: &Arg| recv.is_some_and(|r| std::ptr::eq(r, &a.value));
    let places = recv.into_iter().chain(args.iter().filter(|a| a.inout && !is_recv(a)).map(|a| &a.value));
    for p in places {
        let Some(n) = split(p, &mut before) else { continue };
        if seen.iter().any(|q| root(q) == Some(n) && !apart(p, q)) {
            let msg = if recv.is_some_and(|r| root(r) == Some(n)) {
                format!("`{n}` is the receiver this call changes and also an `inout` argument of it; the places a call changes must be different variables, or different fields of one")
            } else {
                format!("`{n}` is passed as `inout` more than once; inout arguments must be different variables, or different fields of one")
            };
            diags.push(Diagnostic::new("M0208", p.span, msg));
        } else if !roots.contains(&n) {
            roots.push(n);
        }
        seen.push(p);
    }
    if roots.is_empty() {
        return;
    }
    before.extend(args.iter().filter(|a| !a.inout && !is_recv(a)).map(|a| &a.value));
    for e in before {
        for n in &roots {
            if let Some((span, call)) = changes(ann, e, n) {
                let msg = match call {
                    Some(c) => format!("`{c}` changes `{n}`, and so does the call around it; make it a statement of its own first: `let x = {c}`, then use `x` in its place"),
                    None => format!("this changes `{n}` inside the arguments of a call that also changes `{n}`; compute it first: `let x = ...`, then pass `x`"),
                };
                diags.push(Diagnostic::new("M0208", span, msg));
            }
        }
    }
}

fn binds(p: &Pattern, n: &str) -> bool {
    p.binders().iter().any(|b| matches!(&b.kind, PatKind::Bind(x) if x == n))
}

/// A variable or a field of one, as written.
fn path(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n.clone()),
        ExprKind::Field { recv, name, .. } => Some(format!("{}.{name}", path(recv)?)),
        _ => None,
    }
}

/// A call in short, for a message: `s.intern(...)`, `pop(...)`.
fn short(e: &Expr) -> Option<String> {
    let (name, empty) = match &e.kind {
        ExprKind::MethodCall { recv, name, args, .. } => (format!("{}.{name}", path(recv)?), args.is_empty()),
        ExprKind::Call { callee, args, .. } => (path(callee)?, args.is_empty()),
        _ => return None,
    };
    Some(format!("{name}({})", if empty { "" } else { "..." }))
}

/// Where evaluating `e` changes, assigns or moves the variable `n` of the scope around `e`, with
/// the call that does it, when it is a call.
fn changes(ann: &Annotations, e: &Expr, n: &str) -> Option<(Span, Option<String>)> {
    let go = |x: &Expr| changes(ann, x, n);
    match &e.kind {
        ExprKind::Ident(_) if ann.own.moves.contains(&e.id) && root(e) == Some(n) => return Some((e.span, None)),
        // A closure works on its own copies; only one given to `spawn` takes resources.
        ExprKind::Lambda { body, .. } => return ann.own.move_caps.get(&body.id).filter(|c| c.iter().any(|x| x == n)).map(|_| (e.span, None)),
        ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } => {
            let hit = |x: &Expr| root(x) == Some(n);
            if ann.mut_recv(e).is_some_and(hit) || args.iter().any(|a| a.inout && hit(&a.value)) {
                return Some((e.span, short(e)));
            }
        }
        ExprKind::Block(stmts) => {
            for s in stmts {
                match &s.kind {
                    StmtKind::Assign { target, .. } if root(target) == Some(n) => return Some((s.span, None)),
                    StmtKind::Assign { target, value, .. } => {
                        if let Some(x) = go(target).or_else(|| go(value)) {
                            return Some(x);
                        }
                    }
                    StmtKind::Let { pat, value, .. } => {
                        if let Some(x) = value.as_ref().and_then(go) {
                            return Some(x);
                        }
                        if binds(pat, n) {
                            return None;
                        }
                    }
                    StmtKind::Expr(x) | StmtKind::Assert(x) => {
                        if let Some(x) = go(x) {
                            return Some(x);
                        }
                    }
                }
            }
            return None;
        }
        ExprKind::Match { scrut, arms } => {
            let arm = |a: &Arm| if binds(&a.pat, n) { None } else { a.guard.as_ref().and_then(go).or_else(|| go(&a.body)) };
            return go(scrut).or_else(|| arms.iter().find_map(arm));
        }
        ExprKind::For { pat, iter, .. } if binds(pat, n) => return go(iter),
        ExprKind::Scope { deadline, param, .. } if param.0 == n => return deadline.as_deref().and_then(go),
        _ => {}
    }
    let mut found = None;
    each_child(e, &mut |x| {
        if found.is_none() {
            found = go(x);
        }
    });
    found
}
