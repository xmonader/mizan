//! Desugaring between parsing (with macro expansion) and checking, so that the checker, the
//! interpreter, the C backend and the verifier all see the same plain program:
//!
//! - **Trait default methods.** A trait method with a body is a default: every `impl` of the
//!   trait that does not define the method gets a copy of it (with fresh node ids), checked and
//!   compiled with `Self` as the impl's type. The trait keeps only the signature.
//! - **Default values.** `fn f(a: Int, b: Int = 2)` declares the hidden constant
//!   `f::default b` with the value 2, generic when the type of `b` is; the same for the fields of
//!   records. The checker finds the arguments that a call leaves out ([`crate::fill_defaults`]).
//! - **Top-level constants.** `const LIMIT: Int = 10` parses as the nullary function
//!   `fn LIMIT() -> Int = 10`; here every bare use `LIMIT` becomes the call `LIMIT()`. A
//!   constant takes no capabilities, so it is pure; its initializer may not loop, start tasks or
//!   return early, and constants may not refer to themselves (M0130, M0131). `NAME()` means the
//!   same, unless the constant holds a function, which is then called. The interpreter and the
//!   native backends keep the value of the first use.
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};

/// `SCREAMING_CASE`: at least one uppercase letter, and only uppercase letters, digits and `_`.
pub fn is_const_name(n: &str) -> bool {
    // Two modules with one constant: `text::WIDTH`.
    let n = crate::names::plain(n);
    n.chars().any(|c| c.is_ascii_uppercase()) && n.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// A constant: a nullary, non-generic, expression-bodied function with a `SCREAMING_CASE` name,
/// or the default value of a parameter or field.
pub fn is_const(f: &FnDecl) -> bool {
    f.params.is_empty() && f.generics.is_empty() && f.ret.is_some() && f.expr_body && f.kind == FnKind::Normal && (is_const_name(&f.name) || is_default(&f.name))
}

/// No program can write this name.
const DEFAULT: &str = "::default ";

/// Is `name` the hidden function of a default value?
pub fn is_default(name: &str) -> bool {
    name.contains(DEFAULT)
}

/// What messages call constant `f`: "constant `LIMIT`", or "the default value of `b`".
pub(crate) fn const_label(f: &FnDecl) -> String {
    match f.name.split_once(DEFAULT) {
        Some((_, p)) => format!("the default value of `{p}`"),
        None => format!("constant `{}`", f.name),
    }
}

/// Does `t` name one of `names`?
fn mentions(t: &TypeExpr, names: &[&str]) -> bool {
    match &t.kind {
        TypeKind::Named(n, ts) => names.contains(&n.split('.').next().unwrap_or(n)) || ts.iter().any(|t| mentions(t, names)),
        TypeKind::Tuple(ts) => ts.iter().any(|t| mentions(t, names)),
        TypeKind::Fn(ps, r) => ps.iter().any(|t| mentions(t, names)) || mentions(r, names),
        TypeKind::Dyn(tr) => tr.types().any(|t| mentions(t, names)),
        TypeKind::Macro(_) => false,
    }
}

/// `t` with `to` for `Self`.
fn with_self(t: &mut TypeExpr, to: &TypeExpr) {
    match &mut t.kind {
        TypeKind::Named(n, _) if n == "Self" => t.kind = to.kind.clone(),
        TypeKind::Named(_, ts) | TypeKind::Tuple(ts) => ts.iter_mut().for_each(|t| with_self(t, to)),
        TypeKind::Fn(ps, r) => ps.iter_mut().chain([&mut **r]).for_each(|t| with_self(t, to)),
        TypeKind::Dyn(tr) => tr.types_mut().for_each(|t| with_self(t, to)),
        TypeKind::Macro(_) => {}
    }
}

/// The declaration that default values are moved out of.
struct Owner<'o> {
    name: String,
    generics: Vec<&'o Generic>,
    /// The names around a default value that it cannot use: parameters, or fields.
    siblings: Vec<String>,
    /// Where to compute a value that depends on them.
    place: &'static str,
    /// What `Self` is, in an `impl`.
    self_ty: Option<&'o TypeExpr>,
}

impl Owner<'_> {
    /// Move the default value `d` of `name: ty` into a function; `d` becomes a reference to it.
    fn lift(&self, name: &str, name_span: Span, ty: &TypeExpr, d: &mut Expr, next_id: &mut u32, diags: &mut Vec<Diagnostic>) -> Item {
        let hidden = format!("{}{DEFAULT}{name}", self.name);
        let span = d.span;
        let mut body = std::mem::replace(d, Expr { id: fresh(next_id), kind: ExprKind::Ident(hidden.clone()), span });
        let mut callees = HashSet::new();
        let mut bound = HashSet::new();
        let mut used = None;
        visit(&body, &mut |x: &Expr| match &x.kind {
            ExprKind::Call { callee, .. } => {
                callees.insert(callee.id);
            }
            ExprKind::Lambda { params, .. } => bound.extend(params.iter().map(|p| p.name.clone())),
            ExprKind::Ident(n) if used.is_none() && !callees.contains(&x.id) && !bound.contains(n) && (n == "self" || self.siblings.contains(n)) => used = Some((n.clone(), x.span)),
            _ => {}
        });
        if let Some((n, sp)) = used {
            let d = Diagnostic::new("M0132", sp, format!("the default value of `{name}` cannot use `{n}`: it is a constant, the same for every call"));
            diags.push(d.with_note(format!("to compute it from `{n}`, declare `{name}` as an `Option` with the default `None`, and choose the value in {}", self.place)));
            body.kind = ExprKind::Unit;
        }
        let mut ret = ty.clone();
        if let Some(t) = self.self_ty {
            with_self(&mut ret, t);
            visit_mut(&mut body, &mut |x: &mut Expr| {
                if let (ExprKind::Ident(n), TypeKind::Named(tn, _)) = (&mut x.kind, &t.kind) {
                    if n == "Self" {
                        n.clone_from(tn);
                    }
                }
            });
        }
        let names: Vec<&str> = self.generics.iter().map(|g| g.name.as_str()).collect();
        let generics = if mentions(&ret, &names) { self.generics.iter().map(|g| (*g).clone()).collect() } else { Vec::new() };
        let f = FnDecl {
            name: hidden,
            name_span,
            generics,
            params: Vec::new(),
            ret: Some(ret),
            requires: Vec::new(),
            ensures: Vec::new(),
            decreases: None,
            level: None,
            kind: FnKind::Normal,
            body: Some(body),
            expr_body: true,
            is_pub: false,
            span,
            foreign: None,
            symbol: None,
            export: None,
            cabi: None,
        };
        Item { kind: ItemKind::Fn(f), is_pub: false, span }
    }

    fn params(&self, ps: &mut [Param], next_id: &mut u32, diags: &mut Vec<Diagnostic>, out: &mut Vec<Item>) {
        for p in ps {
            match (&p.ty, &mut p.default) {
                (Some(t), Some(d)) => out.push(self.lift(&p.name, p.span, t, d, next_id, diags)),
                // The missing type is an error already.
                _ => p.default = None,
            }
        }
    }
}

/// Move every default value of `m` into a hidden function.
fn default_values(m: &mut Module, next_id: &mut u32, diags: &mut Vec<Diagnostic>) {
    let mut out = Vec::new();
    let siblings = |f: &FnDecl| f.params.iter().map(|p| p.name.clone()).collect();
    for it in &mut m.items {
        match &mut it.kind {
            ItemKind::Fn(f) if f.params.iter().any(|p| p.default.is_some()) => {
                let o = Owner { name: f.name.clone(), generics: f.generics.iter().collect(), siblings: siblings(f), place: "the function", self_ty: None };
                o.params(&mut f.params, next_id, diags, &mut out);
            }
            ItemKind::Impl(im) => {
                for f in &mut im.methods {
                    if im.trait_name.is_some() {
                        for d in f.params.iter_mut().filter_map(|p| p.default.take()) {
                            diags.push(Diagnostic::new("M0132", d.span, format!("the default values of `{}` stand in the trait's declaration, not in an `impl`: a call through the trait uses them too", f.name)));
                        }
                    }
                    let name = format!("{}.{}", crate::type_expr_text(&im.target), f.name);
                    let o = Owner { name, generics: im.generics.iter().chain(&f.generics).collect(), siblings: siblings(f), place: "the function", self_ty: Some(&im.target) };
                    o.params(&mut f.params, next_id, diags, &mut out);
                }
            }
            ItemKind::Trait(t) => {
                let mut open = vec!["Self"];
                open.extend(t.generics.iter().map(|g| g.name.as_str()));
                for f in &mut t.methods {
                    for p in &mut f.params {
                        if let (Some(ty), Some(d)) = (&p.ty, &p.default) {
                            if mentions(ty, &open) {
                                diags.push(Diagnostic::new("M0132", d.span, format!("`{}` cannot have a default value: its type depends on the type that implements `{}`", p.name, t.name)));
                                p.default = None;
                            }
                        }
                    }
                    let o = Owner { name: format!("{}.{}", t.name, f.name), generics: f.generics.iter().collect(), siblings: siblings(f), place: "the function", self_ty: None };
                    o.params(&mut f.params, next_id, diags, &mut out);
                }
            }
            ItemKind::Record(r) => {
                let o = Owner { name: r.name.clone(), generics: r.generics.iter().collect(), siblings: r.fields.iter().map(|f| f.name.clone()).collect(), place: "a function that makes the record", self_ty: None };
                for f in &mut r.fields {
                    if let Some(d) = &mut f.default {
                        out.push(o.lift(&f.name, f.span, &f.ty, d, next_id, diags));
                    }
                }
            }
            _ => {}
        }
    }
    m.items.append(&mut out);
}

/// A constant whose initializer is a literal: as cheap to write out as to keep.
pub fn is_literal_const(f: &FnDecl) -> bool {
    fn lit(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) => true,
            ExprKind::Unary(UnOp::Neg, x) => lit(x),
            _ => false,
        }
    }
    is_const(f) && f.body.as_ref().is_some_and(lit)
}

/// The counter holds the last id given out, as in the parser.
fn fresh(n: &mut u32) -> NodeId {
    *n += 1;
    *n
}

fn renumber_pat(p: &mut Pattern, n: &mut u32) {
    p.id = fresh(n);
    match &mut p.kind {
        PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter_mut().for_each(|q| renumber_pat(q, n)),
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

/// Uses of a parameter or an actor field that has the name of a constant: they mean the parameter
/// or the field.
fn shadowed(it: &mut Item, names: &HashSet<String>) -> HashSet<NodeId> {
    let mut out = HashSet::new();
    let mut mark = |params: &[&str], e: &Expr| {
        if params.iter().any(|p| names.contains(*p)) {
            visit(e, &mut |x: &Expr| {
                if matches!(&x.kind, ExprKind::Ident(n) if params.contains(&n.as_str())) {
                    out.insert(x.id);
                }
            });
        }
    };
    let fns: &[FnDecl] = match &it.kind {
        ItemKind::Fn(f) => std::slice::from_ref(f),
        ItemKind::Impl(im) => &im.methods,
        ItemKind::Trait(t) => &t.methods,
        ItemKind::Actor(a) => &a.handlers,
        _ => &[],
    };
    for f in fns {
        f.requires.iter().chain(&f.ensures).chain(&f.decreases).chain(&f.body).for_each(|e| mark(&param_names(&f.params), e));
    }
    if let ItemKind::Actor(a) = &it.kind {
        let fields: Vec<&str> = a.fields.iter().map(|f| f.name.as_str()).collect();
        let handlers = a.handlers.iter().flat_map(|h| h.requires.iter().chain(&h.ensures).chain(&h.decreases).chain(&h.body));
        a.invariants.iter().chain(handlers).for_each(|e| mark(&fields, e));
    }
    item_exprs_mut(it, &mut |e: &mut Expr| {
        visit(e, &mut |x: &Expr| {
            if let ExprKind::Lambda { params, body, .. } = &x.kind {
                mark(&param_names(params), body);
            }
        });
    });
    out
}

fn param_names(params: &[Param]) -> Vec<&str> {
    params.iter().map(|p| p.name.as_str()).collect()
}

fn initializer(f: &FnDecl) -> String {
    if is_default(&f.name) { const_label(f) } else { format!("the initializer of {}", const_label(f)) }
}

/// The name that the type parameter `p` of `tr`, or of a method of it, has in the copies of
/// default methods, where an impl can have a parameter `p` of its own.
pub(crate) fn copied_param(tr: &str, p: &str) -> String {
    format!("{tr}::{p}")
}

/// Rename the type parameters `names` in the default method `f` of `tr` ([`copied_param`]).
fn rename_params(f: &mut FnDecl, tr: &str, names: &[String]) {
    fn in_name(n: &mut String, tr: &str, names: &[String]) {
        let head = n.split('.').next().unwrap_or_default();
        if names.iter().any(|x| x == head) {
            *n = copied_param(tr, n);
        }
    }
    fn in_type(t: &mut TypeExpr, tr: &str, names: &[String]) {
        match &mut t.kind {
            TypeKind::Named(n, ts) => {
                in_name(n, tr, names);
                ts.iter_mut().for_each(|t| in_type(t, tr, names));
            }
            TypeKind::Tuple(ts) => ts.iter_mut().for_each(|t| in_type(t, tr, names)),
            TypeKind::Fn(ps, r) => ps.iter_mut().chain([&mut **r]).for_each(|t| in_type(t, tr, names)),
            TypeKind::Dyn(d) => d.types_mut().for_each(|t| in_type(t, tr, names)),
            TypeKind::Macro(_) => {}
        }
    }
    let params = |ps: &mut [Param]| ps.iter_mut().filter_map(|p| p.ty.as_mut()).for_each(|t| in_type(t, tr, names));
    for g in &mut f.generics {
        in_name(&mut g.name, tr, names);
        g.bounds.iter_mut().flat_map(TraitRef::types_mut).for_each(|t| in_type(t, tr, names));
    }
    params(&mut f.params);
    f.ret.iter_mut().for_each(|t| in_type(t, tr, names));
    for e in f.requires.iter_mut().chain(&mut f.ensures).chain(&mut f.decreases).chain(&mut f.body) {
        visit_mut(e, &mut |x: &mut Expr| match &mut x.kind {
            ExprKind::Block(ss) => {
                for s in ss {
                    if let StmtKind::Let { ty: Some(t), .. } = &mut s.kind {
                        in_type(t, tr, names);
                    }
                }
            }
            ExprKind::Lambda { params: ps, ret, .. } => {
                params(ps);
                ret.iter_mut().for_each(|t| in_type(t, tr, names));
            }
            ExprKind::TypeArgs { targs, .. } => targs.iter_mut().for_each(|t| in_type(t, tr, names)),
            ExprKind::Channel { elem, .. } => in_type(elem, tr, names),
            // `T.from(x)`
            ExprKind::MethodCall { recv, .. } | ExprKind::Field { recv, .. } => {
                if let ExprKind::Ident(n) = &mut recv.kind {
                    in_name(n, tr, names);
                }
            }
            _ => {}
        });
    }
}

/// Desugar `mods` in place; `next_id` gives fresh node ids.
pub fn desugar(mods: &mut [Module], next_id: &mut u32) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    crate::cstruct::expand(mods, next_id, &mut diags);
    for m in mods.iter_mut() {
        default_values(m, next_id, &mut diags);
    }
    // Trait default methods.
    let mut defaults: HashMap<String, Vec<FnDecl>> = HashMap::new();
    for m in mods.iter_mut() {
        for it in &mut m.items {
            if let ItemKind::Trait(t) = &mut it.kind {
                for f in &mut t.methods {
                    if f.body.is_some() {
                        let mut copy = f.clone();
                        let names: Vec<String> = t.generics.iter().chain(&f.generics).map(|g| g.name.clone()).collect();
                        if !names.is_empty() {
                            rename_params(&mut copy, &t.name, &names);
                        }
                        defaults.entry(t.name.clone()).or_default().push(copy);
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
                if is_const(f) || is_default(&f.name) {
                    consts.insert(f.name.clone(), f);
                }
            }
        }
    }
    if consts.is_empty() {
        return diags;
    }
    let names: HashSet<String> = consts.keys().filter(|n| !is_default(n)).cloned().collect();
    let mut aliases: HashMap<&str, &TypeExpr> = HashMap::new();
    for it in mods.iter().flat_map(|m| &m.items) {
        if let ItemKind::Alias(AliasDecl { name, kind: AliasKind::Plain(t), .. }) = &it.kind {
            aliases.insert(name, t);
        }
    }
    let holds_function = |f: &&FnDecl| {
        let mut t = f.ret.as_ref();
        // An alias chain is no longer than the number of aliases, unless it is a cycle (an error).
        for _ in 0..=aliases.len() {
            match t.map(|t| &t.kind) {
                Some(TypeKind::Fn(..)) => return true,
                Some(TypeKind::Named(n, _)) => t = aliases.get(n.as_str()).copied(),
                _ => return false,
            }
        }
        false
    };
    let functions: HashSet<String> = consts.values().copied().filter(holds_function).map(|f| f.name.clone()).collect();
    let mut edges: HashMap<&str, Vec<String>> = HashMap::new();
    let mut sorted: Vec<&&FnDecl> = consts.values().collect();
    sorted.sort_by_key(|f| f.span.start);
    for f in &sorted {
        let body = f.body.as_ref().expect("a constant has a body");
        let mut refs = Vec::new();
        consts_in(body, &names, &mut refs);
        edges.insert(&f.name, refs);
        let mut bad = None;
        // What a function literal does happens when it is called, not in the initializer.
        let mut later: HashSet<NodeId> = HashSet::new();
        visit(body, &mut |x: &Expr| {
            if let ExprKind::Lambda { body, .. } = &x.kind {
                visit(body, &mut |y: &Expr| {
                    later.insert(y.id);
                });
            }
            if bad.is_none() && !later.contains(&x.id) {
                bad = match &x.kind {
                    ExprKind::While { .. } | ExprKind::For { .. } | ExprKind::Loop(_) => Some("a loop"),
                    ExprKind::Scope { .. } | ExprKind::Select { .. } | ExprKind::Channel { .. } => Some("concurrency"),
                    ExprKind::Return(_) | ExprKind::Try(_) => Some("an early return"),
                    _ => None,
                };
            }
        });
        if let Some(what) = bad {
            diags.push(Diagnostic::new("M0131", f.name_span, format!("{} contains {what}; a constant is a pure expression", initializer(f))));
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
    // `NAME` becomes `NAME()`, except where it is already the callee of a call and holds no function.
    for m in mods.iter_mut() {
        for it in &mut m.items {
            let mut callees = shadowed(it, &names);
            item_exprs_mut(it, &mut |e: &mut Expr| {
                visit_mut(e, &mut |x: &mut Expr| {
                    if let ExprKind::Call { callee, .. } = &x.kind {
                        if !matches!(&callee.kind, ExprKind::Ident(n) if functions.contains(n)) {
                            callees.insert(callee.id);
                        }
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
