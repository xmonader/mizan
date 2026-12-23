//! Desugaring between parsing (with macro expansion) and checking, so that the checker, the
//! interpreter, the C backend and the verifier all see the same plain program:
//!
//! - **Trait default methods.** A trait method with a body is a default: every `impl` of the
//!   trait that does not define the method gets a copy of it (with fresh node ids), checked and
//!   compiled with `Self` as the impl's type. The trait keeps only the signature.
//! - **Top-level constants.** `const LIMIT: Int = 10` parses as the nullary function
//!   `fn LIMIT() -> Int = 10`; here every bare use `LIMIT` becomes the call `LIMIT()`. A
//!   constant takes no capabilities, so it is pure; its initializer may not loop, start tasks or
//!   return early, and constants may not refer to themselves (M0130, M0131).
use mizan_syntax::ast::*;
use mizan_syntax::Diagnostic;
use std::collections::{HashMap, HashSet};

/// `SCREAMING_CASE`: at least one uppercase letter, and only uppercase letters, digits and `_`.
pub fn is_const_name(n: &str) -> bool {
    n.chars().any(|c| c.is_ascii_uppercase()) && n.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// A constant: a nullary, non-generic, expression-bodied function with a `SCREAMING_CASE` name.
pub fn is_const(f: &FnDecl) -> bool {
    f.params.is_empty() && f.generics.is_empty() && f.ret.is_some() && f.expr_body && f.kind == FnKind::Normal && is_const_name(&f.name)
}

// The parser hands out ids `*n + 1, *n + 2, ...` (`Parser::nid`), so `*n` itself is taken.
fn fresh(n: &mut u32) -> NodeId {
    *n += 1;
    *n
}

fn renumber_pat(p: &mut Pattern, n: &mut u32) {
    p.id = fresh(n);
    match &mut p.kind {
        PatKind::Tuple(ps) => ps.iter_mut().for_each(|q| renumber_pat(q, n)),
        PatKind::Variant { fields, positional, .. } => {
            fields.iter_mut().for_each(|f| renumber_pat(&mut f.pat, n));
            positional.iter_mut().for_each(|q| renumber_pat(q, n));
        }
        _ => {}
    }
}

fn renumber(e: &mut Expr, n: &mut u32) {
    visit_mut(e, &mut |x: &mut Expr| {
        x.id = fresh(n);
        match &mut x.kind {
            ExprKind::Block(ss) => {
                for s in ss {
                    if let StmtKind::Let { pat, .. } = &mut s.kind {
                        renumber_pat(pat, n);
                    }
                }
            }
            ExprKind::Match { arms, .. } => arms.iter_mut().for_each(|a| renumber_pat(&mut a.pat, n)),
            ExprKind::For { pat, .. } => renumber_pat(pat, n),
            ExprKind::Select { arms } => {
                for a in arms {
                    if let SelectKind::Recv { pat, .. } = &mut a.kind {
                        renumber_pat(pat, n);
                    }
                }
            }
            _ => {}
        }
    });
}

fn consts_in(e: &Expr, consts: &HashSet<String>, out: &mut Vec<String>) {
    visit(e, &mut |x: &Expr| {
        if let ExprKind::Ident(n) = &x.kind {
            if consts.contains(n) {
                out.push(n.clone());
            }
        }
    });
}

/// Desugar `mods` in place; `next_id` gives fresh node ids.
pub fn desugar(mods: &mut [Module], next_id: &mut u32) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    // Trait default methods.
    let mut defaults: HashMap<String, Vec<FnDecl>> = HashMap::new();
    for m in mods.iter_mut() {
        for it in &mut m.items {
            if let ItemKind::Trait(t) = &mut it.kind {
                for f in &mut t.methods {
                    if f.body.is_some() {
                        defaults.entry(t.name.clone()).or_default().push(f.clone());
                        f.body = None;
                        f.expr_body = false;
                    }
                }
            }
        }
    }
    if !defaults.is_empty() {
        for m in mods.iter_mut() {
            for it in &mut m.items {
                let ItemKind::Impl(im) = &mut it.kind else { continue };
                let Some(ds) = im.trait_name.as_ref().and_then(|(tn, _)| defaults.get(tn)) else { continue };
                for d in ds {
                    if im.methods.iter().any(|f| f.name == d.name) {
                        continue;
                    }
                    let mut f = d.clone();
                    for e in f.requires.iter_mut().chain(f.ensures.iter_mut()).chain(f.decreases.iter_mut()).chain(f.body.iter_mut()) {
                        renumber(e, next_id);
                    }
                    im.methods.push(f);
                }
            }
        }
    }
    // Constants.
    let mut consts: HashMap<String, &FnDecl> = HashMap::new();
    for m in mods.iter() {
        for it in &m.items {
            if let ItemKind::Fn(f) = &it.kind {
                if is_const(f) {
                    consts.insert(f.name.clone(), f);
                }
            }
        }
    }
    if consts.is_empty() {
        return diags;
    }
    let names: HashSet<String> = consts.keys().cloned().collect();
    let mut edges: HashMap<&str, Vec<String>> = HashMap::new();
    let mut sorted: Vec<&&FnDecl> = consts.values().collect();
    sorted.sort_by_key(|f| f.span.start);
    for f in &sorted {
        let body = f.body.as_ref().expect("a constant has a body");
        let mut refs = Vec::new();
        consts_in(body, &names, &mut refs);
        edges.insert(&f.name, refs);
        let mut bad = None;
        visit(body, &mut |x: &Expr| {
            if bad.is_none() {
                bad = match &x.kind {
                    ExprKind::While { .. } | ExprKind::For { .. } | ExprKind::Loop(_) => Some("a loop"),
                    ExprKind::Scope { .. } | ExprKind::Select { .. } | ExprKind::Channel { .. } => Some("concurrency"),
                    ExprKind::Return(_) | ExprKind::Try(_) => Some("an early return"),
                    _ => None,
                };
            }
        });
        if let Some(what) = bad {
            diags.push(Diagnostic::new("M0131", f.name_span, format!("the initializer of constant `{}` contains {what}; a constant is a pure expression", f.name)));
        }
    }
    // A constant reaching itself through other constants never finishes.
    for f in &sorted {
        let mut stack: Vec<(String, Vec<String>)> = vec![(f.name.clone(), vec![f.name.clone()])];
        let mut seen = HashSet::new();
        let mut cycle = None;
        while let Some((n, path)) = stack.pop() {
            for r in edges.get(n.as_str()).into_iter().flatten() {
                if *r == f.name {
                    cycle = Some(path.clone());
                    break;
                }
                if seen.insert(r.clone()) {
                    let mut p = path.clone();
                    p.push(r.clone());
                    stack.push((r.clone(), p));
                }
            }
            if cycle.is_some() {
                break;
            }
        }
        if let Some(mut p) = cycle {
            p.push(f.name.clone());
            diags.push(Diagnostic::new("M0130", f.name_span, format!("constant `{}` refers to itself: {}", f.name, p.join(" -> "))));
        }
    }
    if !diags.is_empty() {
        return diags;
    }
    // `NAME` becomes `NAME()`, except where it is already the callee of a call.
    for m in mods.iter_mut() {
        for it in &mut m.items {
            let mut callees: HashSet<NodeId> = HashSet::new();
            item_exprs_mut(it, &mut |e: &mut Expr| {
                visit_mut(e, &mut |x: &mut Expr| {
                    if let ExprKind::Call { callee, .. } = &x.kind {
                        callees.insert(callee.id);
                        return;
                    }
                    let ExprKind::Ident(n) = &x.kind else { return };
                    if !names.contains(n) || callees.contains(&x.id) {
                        return;
                    }
                    callees.insert(x.id);
                    let inner = Expr { id: x.id, kind: ExprKind::Ident(n.clone()), span: x.span };
                    *x = Expr { id: fresh(next_id), kind: ExprKind::Call { callee: Box::new(inner), args: Vec::new(), piped: false }, span: x.span };
                });
            });
        }
    }
    diags
}
