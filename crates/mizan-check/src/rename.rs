//! Renaming of top-level names, used to keep names of different modules apart (`names.rs`).
//!
//! [`module`] rewrites every reference to a name of its [`Scope`] (items, types, traits, variants
//! and imported names) to its new spelling. Local bindings (parameters, `let`, pattern variables,
//! loop and quantifier variables) and generic type parameters shadow top-level names, so they and
//! their uses are left alone.
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};

/// The names a module sees, with their new spelling.
#[derive(Default)]
pub(crate) struct Scope {
    /// Types, traits, functions and constants, declared here or imported.
    pub items: HashMap<String, String>,
    /// The variants of the enums among them.
    pub variants: HashMap<String, String>,
    pub own_variants: HashSet<String>,
    /// The variants of each enum, for `Enum.Variant`.
    pub enums: HashMap<String, HashMap<String, String>>,
    /// Variants that two imported enums have.
    pub unclear: HashMap<String, [String; 2]>,
    /// Variants imported by themselves.
    pub named_variants: HashSet<String>,
    /// Imported names that have another name here: `Url as WebUrl`.
    pub renamed: HashMap<String, String>,
    /// Names of other modules that this one does not import.
    pub stray: HashMap<String, String>,
}

pub(crate) fn module(m: &mut Module, scope: &Scope, diags: &mut Vec<Diagnostic>) {
    let mut r = Ren { scope, locals: Vec::new(), tparams: Vec::new(), diags };
    for imp in &mut m.imports {
        for n in &mut imp.names {
            let map = if scope.named_variants.contains(n.local()) { &scope.variants } else { &scope.items };
            if let Some(x) = map.get(n.local()).cloned() {
                n.name = x;
            }
        }
    }
    for it in &mut m.items {
        r.item(it);
    }
}

struct Ren<'a> {
    scope: &'a Scope,
    locals: Vec<HashSet<String>>,
    tparams: Vec<HashSet<String>>,
    diags: &'a mut Vec<Diagnostic>,
}

fn upper(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase())
}

impl Ren<'_> {
    /// A type, trait or function.
    fn global(&self, n: &mut String) {
        if let Some(x) = self.scope.items.get(n.as_str()).or_else(|| self.scope.stray.get(n.as_str())) {
            *n = x.clone();
        }
    }

    fn variant(&mut self, n: &mut String, span: Span) {
        if let Some([a, b]) = self.scope.unclear.get(n.as_str()) {
            if !self.diags.iter().any(|d| d.code == "M0123" && d.span == span) {
                self.diags.push(
                    Diagnostic::new("M0123", span, format!("both `{a}` and `{b}`, which this module imports, have a variant `{n}`"))
                        .with_note(format!("write `{a}.{n}` or `{b}.{n}`")),
                );
            }
        }
        self.not_renamed(n, span);
        if let Some(x) = self.scope.variants.get(n.as_str()).or_else(|| self.scope.stray.get(n.as_str())) {
            *n = x.clone();
        }
    }

    fn is_local(&self, n: &str) -> bool {
        self.locals.iter().any(|s| s.contains(n))
    }

    fn is_tparam(&self, n: &str) -> bool {
        self.tparams.iter().any(|s| s.contains(n))
    }

    fn value(&mut self, n: &mut String, span: Span) {
        if self.is_local(n) || self.is_tparam(n) {
            return;
        }
        let item = self.scope.items.contains_key(n.as_str()) && !self.scope.own_variants.contains(n.as_str());
        if item || !self.scope.variants.contains_key(n.as_str()) {
            self.item_name(n, span);
        } else {
            self.variant(n, span);
        }
    }

    fn ty_name(&mut self, n: &mut String, span: Span) {
        if !self.is_tparam(n) {
            self.item_name(n, span);
        }
    }

    /// The name of an item where a name is used.
    fn item_name(&mut self, n: &mut String, span: Span) {
        self.not_renamed(n, span);
        self.global(n);
    }

    /// M0113: an imported name used although this module gave it another one.
    fn not_renamed(&mut self, n: &str, span: Span) {
        let Some(new) = self.scope.renamed.get(n) else { return };
        let known = self.scope.items.contains_key(n) || self.scope.variants.contains_key(n);
        if !known && !self.diags.iter().any(|d| d.span == span) {
            self.diags.push(Diagnostic::new("M0113", span, format!("this module imports `{n}` as `{new}`")).with_note(format!("write `{new}`")));
        }
    }

    /// `Enum.name`: whether `recv` names an enum of the scope that has the variant `name`, which
    /// gets its new spelling.
    fn qualified(&self, recv: &str, name: &mut String) -> bool {
        let new = self.scope.enums.get(recv).and_then(|vs| vs.get(name.as_str()));
        if let Some(x) = new {
            *name = x.clone();
        }
        new.is_some()
    }

    /// The receiver of `.name`: a type rather than a variant.
    fn recv(&mut self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::TypeArgs { callee, targs } => {
                self.recv(callee);
                targs.iter_mut().for_each(|t| self.ty(t));
            }
            ExprKind::Ident(n) if !self.is_local(n) && self.scope.items.contains_key(n.as_str()) => self.ty_name(n, e.span),
            _ => self.expr(e),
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
                self.ty_name(n, t.span);
                for a in args {
                    self.ty(a);
                }
            }
            TypeKind::Tuple(ts) => ts.iter_mut().for_each(|x| self.ty(x)),
            TypeKind::Fn(ps, r) => {
                ps.iter_mut().for_each(|x| self.ty(x));
                self.ty(r);
            }
            TypeKind::Dyn(tr) => self.trait_ref(tr),
            TypeKind::Macro(_) => {}
        }
    }

    /// Enter the scope of generic parameters; the caller leaves it with `tparams.pop()`.
    fn generics(&mut self, gs: &mut [Generic]) {
        self.tparams.push(gs.iter().map(|g| g.name.clone()).collect());
        for g in gs {
            g.bounds.iter_mut().for_each(|b| self.trait_ref(b));
        }
    }

    fn trait_ref(&mut self, t: &mut TraitRef) {
        self.item_name(&mut t.name, t.span);
        t.types_mut().for_each(|t| self.ty(t));
    }

    fn pat(&mut self, p: &mut Pattern) {
        let span = p.span;
        match &mut p.kind {
            // A capitalized name that is a known variant is that variant, not a binding.
            PatKind::Bind(n) if upper(n) && (self.scope.variants.contains_key(n.as_str()) || self.scope.stray.contains_key(n.as_str())) => self.variant(n, span),
            PatKind::Bind(n) => {
                let n = n.clone();
                self.bind(&n);
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter_mut().for_each(|x| self.pat(x)),
            PatKind::Variant { qual, name, fields, positional, .. } => {
                if !qual.as_ref().is_some_and(|q| self.qualified(q, name)) {
                    self.variant(name, span);
                }
                if let Some(q) = qual {
                    self.ty_name(q, span);
                }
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
        let span = e.span;
        match &mut e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Continue => {}
            // Macro uses are expanded before renaming; quote bodies inside macro definitions are left as written.
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => {}
            ExprKind::Ident(n) => self.value(n, span),
            ExprKind::Str(segs) => {
                for s in segs {
                    if let StrSeg::Expr(x) = s {
                        self.expr(x);
                    }
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter_mut().for_each(|x| self.expr(x)),
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Loop(x) => self.expr(x),
            ExprKind::TypeArgs { callee, targs } => {
                self.expr(callee);
                targs.iter_mut().for_each(|t| self.ty(t));
            }
            ExprKind::Field { recv, name, .. } => {
                if let ExprKind::Ident(r) = &recv.applied().kind {
                    if !self.is_local(r) {
                        self.qualified(r, name);
                    }
                }
                self.recv(recv);
            }
            ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } | ExprKind::Index { recv: a, index: b } => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Call { callee, args, .. } => {
                self.expr(callee);
                self.args(args);
            }
            ExprKind::MethodCall { recv, name, args, .. } => {
                if let ExprKind::Ident(r) = &recv.applied().kind {
                    if !self.is_local(r) {
                        self.qualified(r, name);
                    }
                }
                self.recv(recv);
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
            let name = f.name.clone();
            self.global(&mut f.name);
            // The C symbol stays the name in the source.
            if f.name != name && (f.foreign.is_some() || f.export.is_some()) {
                f.symbol.get_or_insert(name);
            }
        }
        self.generics(&mut f.generics);
        self.push();
        self.params(&mut f.params);
        if let Some(r) = &mut f.ret {
            self.ty(r);
        }
        if let Some(sig) = &mut f.cabi {
            sig.params.iter_mut().map(|p| &mut p.ty).chain(sig.ret.as_mut()).for_each(|t| self.ty(t));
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
                match r.c.as_deref_mut() {
                    Some(CDecl::Struct(s)) => s.fields.iter_mut().for_each(|f| self.ty(&mut f.ty)),
                    Some(CDecl::Callback(c)) => c.params.iter_mut().map(|p| &mut p.ty).chain(c.ret.as_mut()).for_each(|t| self.ty(t)),
                    None => {}
                }
                r.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|e| self.expr(e));
                self.locals.push(r.fields.iter().map(|f| f.name.clone()).chain(["self".to_string()]).collect());
                r.invariants.iter_mut().chain(r.drop.iter_mut()).for_each(|e| self.expr(e));
                self.pop();
                self.tparams.pop();
            }
            ItemKind::Enum(en) => {
                let name = en.name.clone();
                self.global(&mut en.name);
                self.generics(&mut en.generics);
                for v in &mut en.variants {
                    if let Some(x) = self.scope.enums.get(&name).and_then(|vs| vs.get(&v.name)) {
                        v.name = x.clone();
                    }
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
                self.generics(&mut t.generics);
                t.methods.iter_mut().for_each(|f| self.func(f, false));
                for l in &mut t.laws {
                    self.push();
                    self.params(&mut l.params);
                    self.expr(&mut l.body);
                    self.pop();
                }
                self.tparams.pop();
            }
            ItemKind::Impl(im) => {
                self.generics(&mut im.generics);
                if let Some((t, sp)) = &mut im.trait_name {
                    self.item_name(t, *sp);
                }
                im.trait_args.iter_mut().chain(im.assoc.iter_mut().map(|a| &mut a.1)).for_each(|t| self.ty(t));
                self.ty(&mut im.target);
                im.methods.iter_mut().for_each(|f| self.func(f, false));
                self.tparams.pop();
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
