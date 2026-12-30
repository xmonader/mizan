//! Renaming of top-level names, used to keep names of different packages apart.
//!
//! [`module`] rewrites every reference to a name in `map` (items, types, traits, variants and
//! imported names) to its new spelling. Local bindings (parameters, `let`, pattern variables,
//! loop and quantifier variables) and generic type parameters shadow top-level names, so they and
//! their uses are left alone.
use mizan_syntax::ast::*;
use std::collections::{HashMap, HashSet};

pub(crate) fn module(m: &mut Module, map: &HashMap<String, String>) {
    let mut r = Ren { map, locals: Vec::new(), tparams: Vec::new() };
    for imp in &mut m.imports {
        for (n, _) in &mut imp.names {
            r.global(n);
        }
    }
    for it in &mut m.items {
        r.item(it);
    }
}

struct Ren<'a> {
    map: &'a HashMap<String, String>,
    locals: Vec<HashSet<String>>,
    tparams: Vec<HashSet<String>>,
}

fn upper(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase())
}

impl Ren<'_> {
    fn global(&self, n: &mut String) {
        if let Some(x) = self.map.get(n.as_str()) {
            *n = x.clone();
        }
    }

    fn is_local(&self, n: &str) -> bool {
        self.locals.iter().any(|s| s.contains(n))
    }

    fn value(&self, n: &mut String) {
        if !self.is_local(n) {
            self.global(n);
        }
    }

    fn ty_name(&self, n: &mut String) {
        if !self.tparams.iter().any(|s| s.contains(n.as_str())) {
            self.global(n);
        }
    }

    fn bind(&mut self, n: &str) {
        if let Some(s) = self.locals.last_mut() {
            s.insert(n.to_string());
        }
    }

    fn push(&mut self) {
        self.locals.push(HashSet::new());
    }

    fn pop(&mut self) {
        self.locals.pop();
    }

    fn ty(&mut self, t: &mut TypeExpr) {
        match &mut t.kind {
            TypeKind::Named(n, args) => {
                self.ty_name(n);
                for a in args {
                    self.ty(a);
                }
            }
            TypeKind::Tuple(ts) => ts.iter_mut().for_each(|x| self.ty(x)),
            TypeKind::Fn(ps, r) => {
                ps.iter_mut().for_each(|x| self.ty(x));
                self.ty(r);
            }
            TypeKind::Dyn(tr) => self.global(tr),
            TypeKind::Macro(_) => {}
        }
    }

    /// Enter the scope of generic parameters; the caller leaves it with `tparams.pop()`.
    fn generics(&mut self, gs: &mut [Generic]) {
        self.tparams.push(gs.iter().map(|g| g.name.clone()).collect());
        for g in gs {
            for (b, _) in &mut g.bounds {
                self.global(b);
            }
        }
    }

    fn pat(&mut self, p: &mut Pattern) {
        match &mut p.kind {
            // A capitalized name that is a known top-level name is a unit variant, not a binding.
            PatKind::Bind(n) if upper(n) && self.map.contains_key(n.as_str()) => self.global(n),
            PatKind::Bind(n) => {
                let n = n.clone();
                self.bind(&n);
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter_mut().for_each(|x| self.pat(x)),
            PatKind::Variant { qual, name, fields, positional, .. } => {
                if let Some(q) = qual {
                    self.ty_name(q);
                }
                self.global(name);
                for f in fields {
                    self.pat(&mut f.pat);
                }
                for x in positional {
                    self.pat(x);
                }
            }
            PatKind::Wild | PatKind::Int(_) | PatKind::Str(_) | PatKind::Bool(_) | PatKind::Range(..) | PatKind::Macro(_) => {}
        }
    }

    fn params(&mut self, ps: &mut [Param]) {
        // A default value sees no parameter.
        ps.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|e| self.expr(e));
        for p in ps {
            if let Some(t) = &mut p.ty {
                self.ty(t);
            }
            let n = p.name.clone();
            self.bind(&n);
        }
    }

    fn args(&mut self, args: &mut [Arg]) {
        for a in args {
            self.expr(&mut a.value);
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Continue => {}
            // Macro uses are expanded before renaming; quote bodies inside macro definitions are left as written.
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => {}
            ExprKind::Ident(n) => self.value(n),
            ExprKind::Str(segs) => {
                for s in segs {
                    if let StrSeg::Expr(x) = s {
                        self.expr(x);
                    }
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter_mut().for_each(|x| self.expr(x)),
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Loop(x) | ExprKind::TypeArgs { callee: x, .. } => self.expr(x),
            ExprKind::Field { recv, name, .. } => {
                // `Enum.Variant`: the variant is a top-level name too.
                if let ExprKind::Ident(r) = &recv.kind {
                    if upper(r) && upper(name) && !self.is_local(r) {
                        self.global(name);
                    }
                }
                self.expr(recv);
            }
            ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } | ExprKind::Index { recv: a, index: b } => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Call { callee, args, .. } => {
                self.expr(callee);
                self.args(args);
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.expr(recv);
                self.args(args);
            }
            ExprKind::With { recv, updates } => {
                self.expr(recv);
                for u in updates {
                    match u {
                        Update::Field(_, _, v) => self.expr(v),
                        Update::Key(k, v) => {
                            self.expr(k);
                            self.expr(v);
                        }
                    }
                }
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.expr(then);
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut);
                for a in arms {
                    self.push();
                    self.pat(&mut a.pat);
                    if let Some(g) = &mut a.guard {
                        self.expr(g);
                    }
                    self.expr(&mut a.body);
                    self.pop();
                }
            }
            ExprKind::Block(stmts) => {
                self.push();
                for s in stmts {
                    match &mut s.kind {
                        StmtKind::Let { pat, ty, value, .. } => {
                            if let Some(v) = value {
                                self.expr(v);
                            }
                            if let Some(t) = ty {
                                self.ty(t);
                            }
                            self.pat(pat);
                        }
                        StmtKind::Assign { target, value, .. } => {
                            self.expr(target);
                            self.expr(value);
                        }
                        StmtKind::Expr(x) | StmtKind::Assert(x) => self.expr(x),
                    }
                }
                self.pop();
            }
            ExprKind::Lambda { params, ret, body } => {
                self.push();
                self.params(params);
                if let Some(r) = ret {
                    self.ty(r);
                }
                self.expr(body);
                self.pop();
            }
            ExprKind::While { cond, invariants, decreases, body } => {
                self.expr(cond);
                invariants.iter_mut().for_each(|x| self.expr(x));
                if let Some(d) = decreases {
                    self.expr(d);
                }
                self.expr(body);
            }
            ExprKind::For { pat, iter, body } => {
                self.expr(iter);
                self.push();
                self.pat(pat);
                self.expr(body);
                self.pop();
            }
            ExprKind::Quant { var, iter, body, .. } => {
                self.expr(iter);
                self.push();
                self.bind(&var.0.clone());
                self.expr(body);
                self.pop();
            }
            ExprKind::Scope { deadline, param, body } => {
                if let Some(d) = deadline {
                    self.expr(d);
                }
                self.push();
                self.bind(&param.0.clone());
                self.expr(body);
                self.pop();
            }
            ExprKind::Break(x) | ExprKind::Return(x) => {
                if let Some(x) = x {
                    self.expr(x);
                }
            }
            ExprKind::Channel { elem, capacity } => {
                self.ty(elem);
                self.expr(capacity);
            }
            ExprKind::Select { arms } => {
                for a in arms {
                    self.push();
                    match &mut a.kind {
                        SelectKind::Recv { pat, chan } => {
                            self.expr(chan);
                            self.pat(pat);
                        }
                        SelectKind::After(d) => self.expr(d),
                        SelectKind::Closed => {}
                    }
                    self.expr(&mut a.body);
                    self.pop();
                }
            }
        }
    }

    fn func(&mut self, f: &mut FnDecl, top: bool) {
        if top {
            self.global(&mut f.name);
        }
        self.generics(&mut f.generics);
        self.push();
        self.params(&mut f.params);
        if let Some(r) = &mut f.ret {
            self.ty(r);
        }
        for e in f.requires.iter_mut().chain(f.ensures.iter_mut()).chain(f.decreases.iter_mut()).chain(f.body.iter_mut()) {
            self.expr(e);
        }
        self.pop();
        self.tparams.pop();
    }

    fn item(&mut self, it: &mut Item) {
        match &mut it.kind {
            ItemKind::Fn(f) => self.func(f, true),
            ItemKind::Attr { item, .. } => self.item(item),
            ItemKind::Macro(_) | ItemKind::MacroItems(_) => {}
            ItemKind::Record(r) => {
                self.global(&mut r.name);
                self.generics(&mut r.generics);
                r.fields.iter_mut().for_each(|f| self.ty(&mut f.ty));
                r.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|e| self.expr(e));
                self.locals.push(r.fields.iter().map(|f| f.name.clone()).chain(["self".to_string()]).collect());
                r.invariants.iter_mut().for_each(|e| self.expr(e));
                self.pop();
                self.tparams.pop();
            }
            ItemKind::Enum(en) => {
                self.global(&mut en.name);
                self.generics(&mut en.generics);
                for v in &mut en.variants {
                    self.global(&mut v.name);
                    v.fields.iter_mut().for_each(|f| self.ty(&mut f.ty));
                }
                self.tparams.pop();
            }
            ItemKind::Alias(a) => {
                self.global(&mut a.name);
                self.generics(&mut a.generics);
                match &mut a.kind {
                    AliasKind::Plain(t) | AliasKind::Distinct(t) => self.ty(t),
                    AliasKind::Refined { base, pred, .. } => {
                        self.ty(base);
                        if let Some(p) = pred {
                            self.expr(p);
                        }
                    }
                }
                self.tparams.pop();
            }
            ItemKind::Trait(t) => {
                self.global(&mut t.name);
                t.methods.iter_mut().for_each(|f| self.func(f, false));
                for l in &mut t.laws {
                    self.push();
                    self.params(&mut l.params);
                    self.expr(&mut l.body);
                    self.pop();
                }
            }
            ItemKind::Impl(im) => {
                if let Some((t, _)) = &mut im.trait_name {
                    self.global(t);
                }
                self.ty(&mut im.target);
                im.methods.iter_mut().for_each(|f| self.func(f, false));
            }
            ItemKind::Test(t) => {
                self.push();
                self.expr(&mut t.body);
                self.pop();
            }
            ItemKind::Actor(a) => {
                self.global(&mut a.name);
                for f in &mut a.fields {
                    if let Some(t) = &mut f.ty {
                        self.ty(t);
                    }
                    self.expr(&mut f.init);
                }
                self.locals.push(a.fields.iter().map(|f| f.name.clone()).chain(["self".to_string()]).collect());
                a.invariants.iter_mut().for_each(|e| self.expr(e));
                a.handlers.iter_mut().for_each(|f| self.func(f, false));
                self.pop();
            }
        }
    }
}
