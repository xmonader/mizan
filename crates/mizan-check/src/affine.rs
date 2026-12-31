//! Ownership of affine resources (docs/resources.md). Runs after type checking, only when the
//! program declares a `resource record`. It rejects copies and uses after a move (M0480-M0488)
//! and records in `Annotations::own` where values move and where the backends drop them.
//!
//! The analysis is flow-sensitive over "maybe moved" locals: a branch that moves a local makes it
//! unusable after the branch, and a loop body is analysed a second time with the moves of the
//! first iteration to catch a move repeated by the next one. The backends keep the matching
//! run-time state in the local itself: a moved local holds `Unit`, and dropping `Unit` does
//! nothing, so a local moved on only some paths is dropped exactly when it still holds a value.
use crate::types::Ty;
use crate::{CheckOutput, Ownership, Res};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, Span};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// The binding owns its value: it may be moved out, and is dropped at scope end.
    Owned,
    /// A read-only view (a parameter without `sink`, `self`, a loop variable, a field in `drop`).
    Borrowed,
    /// An `inout` parameter: may be assigned, never moved out.
    Inout,
}

#[derive(Clone, Debug)]
struct Bind {
    name: String,
    key: u32,
    kind: Kind,
    affine: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cx {
    /// The value flows into a new owner (a binding, a `sink` parameter, a constructor, ...).
    Move,
    /// The value is only read; an affine value must then be a place (a local or a field of one).
    Borrow,
}

#[derive(Clone, Default)]
struct State {
    moved: HashMap<u32, Span>,
    dead: bool,
}

#[derive(Default)]
struct LoopFrame {
    breaks: Vec<State>,
    conts: Vec<State>,
}

struct TypeDecl<'a> {
    generics: Vec<String>,
    /// Record fields, or every variant's fields.
    variants: Vec<(String, Vec<(&'a str, &'a TypeExpr)>)>,
}

struct Ax<'a> {
    ann: &'a crate::Annotations,
    traits: &'a crate::Traits,
    /// Copies of the default methods of a trait in its impls for resource types.
    copies: HashSet<*const FnDecl>,
    resources: HashSet<&'a str>,
    types: HashMap<&'a str, TypeDecl<'a>>,
    aliases: HashMap<&'a str, (Vec<String>, &'a TypeExpr)>,
    memo: RefCell<HashMap<(String, Vec<bool>), bool>>,
    binds: Vec<Bind>,
    st: State,
    loops: Vec<LoopFrame>,
    rets: Vec<Vec<State>>,
    next_key: u32,
    own: Ownership,
    diags: Vec<Diagnostic>,
    seen: HashSet<(&'static str, u32, u32)>,
    /// Type parameters treated as affine while a generic body is checked for an instantiation
    /// with resources (see `trial`).
    aparams: HashSet<String>,
    fns: HashMap<&'a str, &'a FnDecl>,
    /// Impl methods by (type name, trait name or "", method name), with the impl's target.
    methods: HashMap<(String, String, String), (&'a FnDecl, &'a TypeExpr)>,
    /// Generic bodies checked with some type parameters affine: `None` when the body uses them
    /// affinely, else the first reason it does not.
    trials: HashMap<(usize, Vec<bool>), Option<String>>,
    /// Ownership facts of the generic bodies that passed a trial, merged in at the end.
    extra: Ownership,
}

pub(crate) fn run(modules: &[Module], out: &mut CheckOutput, diags: &mut Vec<Diagnostic>) {
    let mut any = false;
    for m in modules {
        for it in &m.items {
            if let ItemKind::Record(r) = &it.kind {
                if r.resource {
                    any = true;
                } else if let Some(d) = &r.drop {
                    diags.push(Diagnostic::new("M0488", d.span, format!("only a `resource record` can have a `drop` block; write `resource record {}`", r.name)));
                }
            }
        }
    }
    if !any {
        return;
    }
    let mut ax = Ax {
        ann: &out.ann,
        traits: &out.traits,
        copies: HashSet::new(),
        resources: HashSet::new(),
        types: HashMap::new(),
        aliases: HashMap::new(),
        memo: RefCell::new(HashMap::new()),
        binds: Vec::new(),
        st: State::default(),
        loops: Vec::new(),
        rets: Vec::new(),
        next_key: u32::MAX,
        own: Ownership::default(),
        diags: Vec::new(),
        seen: HashSet::new(),
        aparams: HashSet::new(),
        fns: HashMap::new(),
        methods: HashMap::new(),
        trials: HashMap::new(),
        extra: Ownership::default(),
    };
    for m in modules {
        for it in &m.items {
            match &it.kind {
                ItemKind::Record(r) => {
                    if r.resource {
                        ax.resources.insert(&r.name);
                        if r.drop.is_some() {
                            ax.own.droppers.insert(r.name.clone());
                        }
                    }
                    let fs = r.fields.iter().map(|f| (f.name.as_str(), &f.ty)).collect();
                    ax.types.insert(&r.name, TypeDecl { generics: r.generics.iter().map(|g| g.name.clone()).collect(), variants: vec![(r.name.clone(), fs)] });
                }
                ItemKind::Enum(e) => {
                    let vs = e.variants.iter().map(|v| (v.name.clone(), v.fields.iter().map(|f| (f.name.as_str(), &f.ty)).collect())).collect();
                    ax.types.insert(&e.name, TypeDecl { generics: e.generics.iter().map(|g| g.name.clone()).collect(), variants: vs });
                }
                ItemKind::Fn(f) => {
                    ax.fns.insert(&f.name, f);
                }
                ItemKind::Impl(im) => {
                    if let TypeKind::Named(tn, _) = &im.target.kind {
                        let tr = crate::impl_trait_key(im);
                        for f in &im.methods {
                            ax.methods.insert((tn.clone(), tr.clone(), f.name.clone()), (f, &im.target));
                        }
                    }
                }
                ItemKind::Alias(a) => {
                    let te = match &a.kind {
                        AliasKind::Plain(t) | AliasKind::Distinct(t) => t,
                        AliasKind::Refined { base, .. } => base,
                    };
                    ax.aliases.insert(&a.name, (a.generics.iter().map(|g| g.name.clone()).collect(), te));
                }
                _ => {}
            }
        }
    }
    for it in modules.iter().flat_map(|m| &m.items) {
        if let ItemKind::Impl(im) = &it.kind {
            if ax.te_affine(&im.target, &HashMap::new()) {
                // A method written in the impl stands inside it.
                let own = |f: &&FnDecl| f.span.file == it.span.file && f.span.start >= it.span.start && f.span.end <= it.span.end;
                ax.copies.extend(im.methods.iter().filter(|f| !own(f)).map(|f| f as *const FnDecl));
            }
        }
    }
    for m in modules {
        for it in &m.items {
            ax.item(it);
        }
    }
    let Ax { mut own, diags: d, extra, .. } = ax;
    merge_own(&mut own, extra);
    diags.extend(d);
    out.ann.own = own;
}

fn merge_own(into: &mut Ownership, o: Ownership) {
    into.moves.extend(o.moves);
    into.owners.extend(o.owners);
    into.owner_params.extend(o.owner_params);
    into.drop_now.extend(o.drop_now);
    into.drop_old.extend(o.drop_old);
    into.droppers.extend(o.droppers);
    for (k, v) in o.move_caps {
        let e = into.move_caps.entry(k).or_default();
        for n in v {
            if !e.contains(&n) {
                e.push(n);
            }
        }
    }
}

fn root_name(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Field { recv, .. } | ExprKind::Index { recv, .. } => root_name(recv),
        _ => None,
    }
}

impl<'a> Ax<'a> {
    fn err(&mut self, code: &'static str, span: Span, msg: impl Into<String>) {
        self.err_note(code, span, msg, None);
    }

    fn err_note(&mut self, code: &'static str, span: Span, msg: impl Into<String>, note: Option<&str>) {
        if self.seen.insert((code, span.start, span.end)) {
            let mut d = Diagnostic::new(code, span, msg);
            if let Some(n) = note {
                d = d.with_note(n);
            }
            self.diags.push(d);
        }
    }

    // ===== types =====
    fn ty(&self, id: NodeId) -> Ty {
        self.ann.types.get(&id).cloned().unwrap_or(Ty::Error)
    }

    fn affine(&self, t: &Ty) -> bool {
        match t {
            Ty::List(a) | Ty::Option(a) => self.affine(a),
            Ty::Result(a, b) | Ty::Map(a, b) => self.affine(a) || self.affine(b),
            Ty::Tuple(ts) => ts.iter().any(|t| self.affine(t)),
            Ty::Named(n, args) => self.named_affine(n, args.iter().map(|a| self.affine(a)).collect()),
            Ty::Param(n) => self.aparams.contains(n),
            _ => false,
        }
    }

    fn named_affine(&self, n: &str, args: Vec<bool>) -> bool {
        if self.resources.contains(n) {
            return true;
        }
        match n {
            "List" | "Option" | "Result" | "Map" | "Set" => return args.iter().any(|b| *b),
            "Sender" | "Receiver" | "Task" | "Ptr" => return false,
            _ => {}
        }
        let key = (n.to_string(), args.clone());
        if let Some(b) = self.memo.borrow().get(&key) {
            return *b;
        }
        // Assume "not affine" while computing, so recursive types terminate.
        self.memo.borrow_mut().insert(key.clone(), false);
        let r = if let Some(d) = self.types.get(n) {
            let env: HashMap<&str, bool> = d.generics.iter().map(|g| g.as_str()).zip(args.iter().copied()).collect();
            d.variants.iter().any(|(_, fs)| fs.iter().any(|(_, te)| self.te_affine(te, &env)))
        } else if let Some((gs, te)) = self.aliases.get(n) {
            let env: HashMap<&str, bool> = gs.iter().map(|g| g.as_str()).zip(args.iter().copied()).collect();
            self.te_affine(te, &env)
        } else {
            false
        };
        self.memo.borrow_mut().insert(key, r);
        r
    }

    fn te_affine(&self, te: &TypeExpr, env: &HashMap<&str, bool>) -> bool {
        match &te.kind {
            TypeKind::Named(n, args) => {
                if args.is_empty() {
                    if let Some(b) = env.get(n.as_str()) {
                        return *b;
                    }
                    if self.aparams.contains(n.as_str()) {
                        return true;
                    }
                }
                self.named_affine(n, args.iter().map(|a| self.te_affine(a, env)).collect())
            }
            TypeKind::Tuple(ts) => ts.iter().any(|t| self.te_affine(t, env)),
            TypeKind::Fn(..) | TypeKind::Dyn(_) | TypeKind::Macro(_) => false,
        }
    }

    /// A type that may not hold a resource, with the reason.
    fn bad_type(&self, t: &Ty) -> Option<String> {
        let here = match t {
            Ty::Map(..) if self.affine(t) => Some(format!("a `Map` cannot hold resources (`{t}`)")),
            Ty::Named(n, _) if n == "Set" && self.affine(t) => Some(format!("a `Set` cannot hold resources (`{t}`)")),
            Ty::Fn(ps, r) if ps.iter().any(|x| x.lent().is_none() && self.affine(x)) || self.affine(r) => Some(format!("a function value cannot take or return a resource (`{t}`)")),
            Ty::Task(r) if self.affine(r) => Some(format!("a task cannot return a resource (`{t}`); send it over a channel")),
            Ty::Named(n, a) if self.types.get(n.as_str()).is_some_and(|d| !d.generics.is_empty()) && a.iter().any(|x| self.affine(x)) => {
                Some(format!("the generic type `{n}` cannot hold a resource (`{t}`); only List, Option, Result and tuples can"))
            }
            _ => None,
        };
        if here.is_some() {
            return here;
        }
        match t {
            Ty::List(a) | Ty::Option(a) | Ty::Task(a) => self.bad_type(a),
            Ty::Map(a, b) | Ty::Result(a, b) => self.bad_type(a).or_else(|| self.bad_type(b)),
            Ty::Tuple(ts) | Ty::Named(_, ts) => ts.iter().find_map(|x| self.bad_type(x)),
            Ty::Fn(ps, r) => ps.iter().find_map(|x| self.bad_type(x)).or_else(|| self.bad_type(r)),
            _ => None,
        }
    }

    fn check_type(&mut self, t: &Ty, span: Span) {
        if let Some(why) = self.bad_type(t) {
            self.err("M0486", span, why);
        }
    }

    /// A call of a generic function or method. Type arguments may be resource types only when
    /// the body uses those type parameters affinely (docs/resources.md, "Generic functions").
    fn check_targs(&mut self, decl: Option<(&'a FnDecl, Option<&'a TypeExpr>)>, name: &str, targs: &[Ty], span: Span) {
        let pattern: Vec<bool> = targs.iter().map(|t| self.affine(t)).collect();
        if !pattern.iter().any(|b| *b) {
            return;
        }
        let Some((d, self_te)) = decl.filter(|(d, _)| d.generics.len() == targs.len() && d.body.is_some()) else {
            let t = targs.iter().find(|t| self.affine(t)).cloned().unwrap_or(Ty::Error);
            self.err("M0486", span, format!("`{name}` is generic, and its type parameter cannot be the resource type `{t}` here"));
            return;
        };
        if let Some(why) = self.trial(d, self_te, &pattern) {
            let (g, t) = d.generics.iter().zip(targs).find(|(_, t)| self.affine(t)).map(|(g, t)| (g.name.clone(), t.clone())).unwrap_or((String::new(), Ty::Error));
            let msg = format!("`{name}` cannot take the resource type `{t}` for `{g}`: its body does not use `{g}` as a resource");
            let note = format!("checked with `{g}` as a resource, the body of `{name}` fails: {why}; a generic body may move, borrow and drop a `{g}` value, but not copy it");
            self.err_note("M0486", span, msg, Some(&note));
        }
    }

    /// Check the body of `d` with the type parameters marked in `pattern` treated as affine.
    /// Returns the first ownership error, or `None` (then its ownership facts are kept, so the
    /// backends move and drop those values; for an instantiation with a plain type the extra
    /// moves and drops do nothing).
    fn trial(&mut self, d: &'a FnDecl, self_te: Option<&'a TypeExpr>, pattern: &[bool]) -> Option<String> {
        let key = (d as *const FnDecl as usize, pattern.to_vec());
        if let Some(r) = self.trials.get(&key) {
            return r.clone();
        }
        // A recursive call with the same pattern is assumed fine while the body is checked.
        self.trials.insert(key.clone(), None);
        let aparams: HashSet<String> = d.generics.iter().zip(pattern).filter(|(_, b)| **b).map(|(g, _)| g.name.clone()).collect();
        let saved = (
            std::mem::take(&mut self.binds),
            std::mem::take(&mut self.st),
            std::mem::take(&mut self.loops),
            std::mem::take(&mut self.rets),
            std::mem::take(&mut self.own),
            std::mem::take(&mut self.diags),
            std::mem::take(&mut self.seen),
            std::mem::replace(&mut self.aparams, aparams),
        );
        self.func(d, self_te);
        let own = std::mem::take(&mut self.own);
        let diags = std::mem::take(&mut self.diags);
        (self.binds, self.st, self.loops, self.rets, self.own, self.diags, self.seen, self.aparams) = saved;
        let r = diags.first().map(|x| format!("{} [{}]", x.message, x.code));
        if r.is_none() {
            merge_own(&mut self.extra, own);
        }
        self.trials.insert(key, r.clone());
        r
    }

    /// A call of a default method on the resource type `t`: its body must not copy the value.
    fn default_method(&mut self, decl: Option<(&'a FnDecl, Option<&'a TypeExpr>)>, t: &Ty, name: &str, span: Span) {
        let Some((d, self_te)) = decl.filter(|(d, _)| self.copies.contains(&(*d as *const FnDecl))) else { return };
        if let Some(why) = self.trial(d, self_te, &[]) {
            let note = format!("with `Self` as `{t}`, the default body of `{name}` fails: {why}");
            self.err_note("M0486", span, format!("`{name}` cannot be called on the resource type `{t}`: the trait's default method copies the value"), Some(&note));
        }
    }

    /// The types given for a trait's parameters are values that generic code copies.
    fn trait_types(&mut self, args: &[Ty], span: Span) {
        if let Some(t) = args.iter().find(|t| self.affine(t)).cloned() {
            self.err("M0486", span, format!("the type argument of a trait cannot be the resource type `{t}`"));
        }
    }

    fn method_decl(&self, self_ty: &Ty, trait_name: &Option<String>, trait_args: &[Ty], name: &str) -> Option<(&'a FnDecl, Option<&'a TypeExpr>)> {
        let Ty::Named(tn, _) = self_ty else { return None };
        let tr = trait_name.as_ref().map(|t| self.traits.key(t, trait_args, self_ty)).unwrap_or_default();
        let k = (tn.clone(), tr, name.to_string());
        self.methods.get(&k).map(|(f, t)| (*f, Some(*t)))
    }

    fn param_affine(&self, p: &Param, self_te: Option<&TypeExpr>) -> bool {
        let env = HashMap::new();
        match (&p.ty, self_te) {
            (Some(te), _) => self.te_affine(te, &env),
            (None, Some(te)) if p.name == "self" => self.te_affine(te, &env),
            _ => false,
        }
    }

    // ===== items =====
    fn item(&mut self, it: &'a Item) {
        match &it.kind {
            ItemKind::Fn(f) => self.func(f, None),
            ItemKind::Impl(im) => {
                let env = im.generics.iter().map(|g| (g.name.as_str(), false)).collect();
                for t in im.trait_args.iter().chain(im.assoc.iter().map(|a| &a.1)) {
                    if self.te_affine(t, &env) {
                        self.err("M0486", t.span, format!("`{}` is a resource type, which cannot stand for a trait's type parameter or associated type: generic code copies such values", crate::type_expr_text(t)));
                    }
                }
                for f in &im.methods {
                    // A default method that would copy the resource is not one of its methods:
                    // `default_method` reports the calls.
                    if self.copies.contains(&(f as *const FnDecl)) {
                        self.trial(f, Some(&im.target), &[]);
                    } else {
                        self.func(f, Some(&im.target));
                    }
                }
            }
            ItemKind::Record(r) => {
                let env: HashMap<&str, bool> = r.generics.iter().map(|g| (g.name.as_str(), false)).collect();
                if let Some(body) = &r.drop {
                    self.reset();
                    let base = self.binds.len();
                    self.push("self", Kind::Borrowed, true);
                    for f in &r.fields {
                        let a = self.te_affine(&f.ty, &env);
                        self.push(&f.name, Kind::Borrowed, a);
                    }
                    self.expr(body, Cx::Move);
                    self.binds.truncate(base);
                }
            }
            ItemKind::Actor(a) => {
                for f in &a.fields {
                    if self.affine(&self.ty(f.init.id)) {
                        self.err("M0486", f.span, format!("actor `{}` cannot hold a resource in `{}`; actors own plain data", a.name, f.name));
                    }
                }
                for h in &a.handlers {
                    for p in &h.params {
                        if self.param_affine(p, None) {
                            self.err("M0486", p.span, format!("actor messages cannot carry resources (`{}`)", p.name));
                        }
                    }
                    self.func(h, None);
                }
            }
            ItemKind::Test(t) => {
                self.reset();
                self.expr(&t.body, Cx::Move);
            }
            ItemKind::Trait(_) | ItemKind::Enum(_) | ItemKind::Alias(_) | ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
        }
    }

    fn reset(&mut self) {
        self.binds.clear();
        self.st = State::default();
        self.loops.clear();
        self.rets = vec![Vec::new()];
    }

    fn func(&mut self, f: &'a FnDecl, self_te: Option<&TypeExpr>) {
        let Some(body) = &f.body else { return };
        if crate::desugar::is_const(f) && f.ret.as_ref().is_some_and(|t| self.te_affine(t, &HashMap::new())) {
            let code = if crate::is_default(&f.name) { "M0132" } else { "M0131" };
            self.err(code, f.name_span, format!("{} is a resource, which has one owner; a constant is shared by every use", crate::desugar::const_label(f)));
        }
        self.reset();
        for p in &f.params {
            let a = self.param_affine(p, self_te);
            let kind = if p.inout {
                Kind::Inout
            } else if p.sink {
                if a {
                    self.own.owner_params.insert(p.span);
                }
                Kind::Owned
            } else {
                Kind::Borrowed
            };
            self.push(&p.name, kind, a);
        }
        if let Some(r) = &f.ret {
            let env = HashMap::new();
            if f.foreign.is_some() && self.te_affine(r, &env) {
                self.err("M0486", r.span, "a foreign function cannot return a resource");
            }
        }
        self.expr(body, Cx::Move);
    }

    // ===== bindings and flow state =====
    fn push(&mut self, name: &str, kind: Kind, affine: bool) -> u32 {
        self.next_key -= 1;
        let key = self.next_key;
        self.binds.push(Bind { name: name.to_string(), key, kind, affine });
        key
    }

    fn lookup(&self, n: &str) -> Option<usize> {
        self.binds.iter().rposition(|b| b.name == n)
    }

    fn merge(&mut self, states: Vec<State>) {
        let live: Vec<State> = states.into_iter().filter(|s| !s.dead).collect();
        if live.is_empty() {
            self.st.dead = true;
            return;
        }
        let mut m = HashMap::new();
        for s in live {
            for (k, v) in s.moved {
                m.entry(k).or_insert(v);
            }
        }
        self.st = State { moved: m, dead: false };
    }

    /// Bind the names of a pattern. `owner`: the bindings own what they bind (`let`, a moving
    /// `match`, `select`); otherwise they borrow it (`for` over resources).
    fn bind_pat(&mut self, p: &Pattern, owner: bool) {
        match &p.kind {
            PatKind::Bind(n) => {
                let a = self.affine(&self.ty(p.id));
                let kind = if owner || !a { Kind::Owned } else { Kind::Borrowed };
                if a && kind == Kind::Owned {
                    self.own.owners.insert(p.id);
                }
                let k = self.push(n, kind, a);
                self.st.moved.remove(&k);
            }
            PatKind::Tuple(ps) => ps.iter().for_each(|x| self.bind_pat(x, owner)),
            PatKind::Or(ps) => self.bind_pat(&ps[0], owner),
            PatKind::Variant { fields, positional, .. } => {
                for x in positional {
                    self.bind_pat(x, owner);
                }
                for f in fields {
                    self.bind_pat(&f.pat, owner);
                }
            }
            _ => {}
        }
    }

    fn binds_affine(&self, p: &Pattern) -> bool {
        match &p.kind {
            PatKind::Bind(_) => self.affine(&self.ty(p.id)),
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().any(|x| self.binds_affine(x)),
            PatKind::Variant { fields, positional, .. } => positional.iter().any(|x| self.binds_affine(x)) || fields.iter().any(|f| self.binds_affine(&f.pat)),
            _ => false,
        }
    }

    /// M0485: a pattern that takes ownership must not throw a resource away with `_` or `..`.
    fn discards(&mut self, p: &Pattern) {
        let t = self.ty(p.id);
        match &p.kind {
            PatKind::Wild if self.affine(&t) => {
                self.err("M0485", p.span, format!("`_` here would discard a resource of type `{t}`; bind it to a name (it is then dropped at the end of its scope)"));
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|x| self.discards(x)),
            PatKind::Variant { name, fields, positional, rest, .. } => {
                for x in positional {
                    self.discards(x);
                }
                for f in fields {
                    self.discards(&f.pat);
                }
                if *rest {
                    if let Ty::Named(en, args) = &t {
                        let aff: Vec<bool> = args.iter().map(|a| self.affine(a)).collect();
                        let mut lost = Vec::new();
                        if let Some(d) = self.types.get(en.as_str()) {
                            let env: HashMap<&str, bool> = d.generics.iter().map(|g| g.as_str()).zip(aff).collect();
                            if let Some((_, fs)) = d.variants.iter().find(|(v, _)| v == name) {
                                for (fname, te) in fs {
                                    if !fields.iter().any(|f| f.name == *fname) && self.te_affine(te, &env) {
                                        lost.push(*fname);
                                    }
                                }
                            }
                        }
                        if !lost.is_empty() {
                            self.err("M0485", p.span, format!("`..` here would discard the resource field(s) {}; name them in the pattern", lost.join(", ")));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // ===== expressions =====
    fn is_place(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Ident(n) => self.lookup(n).is_some(),
            ExprKind::Field { recv, .. } | ExprKind::Index { recv, .. } => !self.ann.res.contains_key(&e.id) && self.is_place(recv),
            _ => false,
        }
    }

    fn expr(&mut self, e: &'a Expr, cx: Cx) {
        if let Some((tr, t)) = self.ann.dyn_coerce.get(&e.id) {
            if self.affine(t) {
                let msg = format!("a `dyn {tr}` value cannot hold the resource type `{t}`: `dyn` values are shared and copied, so a resource inside one could be dropped twice");
                self.err("M0486", e.span, msg);
            }
        }
        let t = self.ty(e.id);
        self.check_type(&t, e.span);
        let aff = self.affine(&t);
        let cx = if cx == Cx::Borrow && aff && !self.is_place(e) {
            if !matches!(e.kind, ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_)) {
                self.err("M0484", e.span, format!("this is a temporary resource of type `{t}`; bind it with `let` before borrowing it, so it has an owner that drops it"));
            }
            Cx::Move
        } else {
            cx
        };
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Continue | ExprKind::MacroCall(_) | ExprKind::Quote(_) => {
                if matches!(e.kind, ExprKind::Continue) {
                    let s = self.st.clone();
                    if let Some(l) = self.loops.last_mut() {
                        l.conts.push(s);
                    }
                    self.st.dead = true;
                }
            }
            ExprKind::Str(segs) => {
                for s in segs {
                    if let StrSeg::Expr(x) = s {
                        self.expr(x, Cx::Borrow);
                    }
                }
            }
            ExprKind::Ident(n) => self.ident(e, n, cx, aff),
            ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().for_each(|x| self.expr(x, Cx::Move)),
            ExprKind::Unary(_, x) => self.expr(x, Cx::Borrow),
            ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } => {
                if let ExprKind::Binary(BinOp::And | BinOp::Or, ..) = &e.kind {
                    self.expr(a, Cx::Borrow);
                    let s0 = self.st.clone();
                    self.expr(b, Cx::Borrow);
                    let s1 = std::mem::replace(&mut self.st, s0.clone());
                    self.merge(vec![s0, s1]);
                } else {
                    self.expr(a, Cx::Borrow);
                    self.expr(b, Cx::Borrow);
                }
            }
            ExprKind::Call { callee, args, .. } => self.call(e, callee, args),
            ExprKind::MethodCall { recv, args, .. } => self.method(e, recv, args),
            ExprKind::Field { recv, name, .. } => {
                if !self.ann.res.contains_key(&e.id) && aff && cx == Cx::Move {
                    self.err("M0482", e.span, format!("cannot move the resource field `{name}` out of its record; borrow it, or move the whole record"));
                }
                self.expr(recv, Cx::Borrow);
            }
            ExprKind::Index { recv, index } => {
                if aff && cx == Cx::Move {
                    self.err("M0482", e.span, format!("indexing copies the element, and `{t}` is a resource; use `pop()` or `match` to take it out"));
                }
                self.expr(recv, Cx::Borrow);
                self.expr(index, Cx::Borrow);
            }
            ExprKind::Try(x) => {
                self.expr(x, Cx::Move);
                let s = self.st.clone();
                if let Some(r) = self.rets.last_mut() {
                    r.push(s);
                }
            }
            ExprKind::TypeArgs { callee, .. } => self.expr(callee, Cx::Borrow),
            ExprKind::With { recv, updates } => {
                let rt = self.ty(recv.id);
                if self.affine(&rt) {
                    self.err("M0487", e.span, format!("`with` copies the other fields of `{rt}`, which holds a resource; build a new value instead"));
                }
                self.expr(recv, Cx::Borrow);
                for u in updates {
                    match u {
                        Update::Field(_, _, v) => self.expr(v, Cx::Move),
                        Update::Key(k, v) => {
                            self.expr(k, Cx::Borrow);
                            self.expr(v, Cx::Move);
                        }
                    }
                }
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond, Cx::Borrow);
                let s0 = self.st.clone();
                self.expr(then, cx);
                let s1 = std::mem::replace(&mut self.st, s0);
                if let Some(x) = els {
                    self.expr(x, cx);
                }
                let s2 = std::mem::take(&mut self.st);
                self.merge(vec![s1, s2]);
            }
            ExprKind::Match { scrut, arms } => self.match_expr(e, scrut, arms, cx),
            ExprKind::Block(stmts) => {
                self.block(stmts, cx);
                if let Some(StmtKind::Expr(x)) = stmts.last().map(|s| &s.kind) {
                    self.unwanted(e, x);
                }
            }
            ExprKind::Lambda { params, body, .. } => self.lambda(e, params, body, false),
            ExprKind::While { cond, invariants, decreases, body } => {
                self.run_loop(false, &mut |s| {
                    for i in invariants {
                        s.expr(i, Cx::Borrow);
                    }
                    s.expr(cond, Cx::Borrow);
                    if let Some(d) = decreases {
                        s.expr(d, Cx::Borrow);
                    }
                    s.expr(body, Cx::Move);
                });
            }
            ExprKind::For { pat, iter, body } => {
                self.expr(iter, Cx::Borrow);
                self.run_loop(false, &mut |s| {
                    let mark = s.binds.len();
                    s.bind_pat(pat, false);
                    s.expr(body, Cx::Move);
                    s.binds.truncate(mark);
                });
            }
            ExprKind::Loop(body) => self.run_loop(true, &mut |s| s.expr(body, Cx::Move)),
            ExprKind::Break(v) => {
                if let Some(x) = v {
                    self.expr(x, Cx::Move);
                }
                let s = self.st.clone();
                if let Some(l) = self.loops.last_mut() {
                    l.breaks.push(s);
                }
                self.st.dead = true;
            }
            ExprKind::Return(v) => {
                if let Some(x) = v {
                    self.expr(x, Cx::Move);
                }
                let s = self.st.clone();
                if let Some(r) = self.rets.last_mut() {
                    r.push(s);
                }
                self.st.dead = true;
            }
            ExprKind::Scope { deadline, param, body } => {
                if let Some(d) = deadline {
                    self.expr(d, Cx::Borrow);
                }
                let mark = self.binds.len();
                self.push(&param.0, Kind::Owned, false);
                self.rets.push(Vec::new());
                self.expr(body, cx);
                let mut rs = self.rets.pop().unwrap_or_default();
                rs.push(std::mem::take(&mut self.st));
                self.merge(rs);
                self.binds.truncate(mark);
            }
            ExprKind::Quant { var, iter, body, .. } => {
                self.expr(iter, Cx::Borrow);
                let mark = self.binds.len();
                let a = matches!(self.ty(iter.id), Ty::List(ref x) if self.affine(x));
                self.push(&var.0, Kind::Borrowed, a);
                self.expr(body, Cx::Borrow);
                self.binds.truncate(mark);
            }
            ExprKind::Channel { capacity, .. } => self.expr(capacity, Cx::Borrow),
            ExprKind::Select { arms } => {
                let s0 = self.st.clone();
                let mut outs = Vec::new();
                for a in arms {
                    self.st = s0.clone();
                    let mark = self.binds.len();
                    match &a.kind {
                        SelectKind::Recv { pat, chan } => {
                            self.expr(chan, Cx::Borrow);
                            self.discards(pat);
                            self.bind_pat(pat, true);
                        }
                        SelectKind::After(d) => self.expr(d, Cx::Borrow),
                        SelectKind::Closed => {}
                    }
                    self.expr(&a.body, cx);
                    self.binds.truncate(mark);
                    outs.push(std::mem::take(&mut self.st));
                }
                self.merge(outs);
            }
        }
    }

    fn ident(&mut self, e: &Expr, n: &str, cx: Cx, aff: bool) {
        let Some(i) = self.lookup(n) else { return };
        let b = self.binds[i].clone();
        if self.st.moved.contains_key(&b.key) {
            if !self.st.dead {
                self.err_note("M0480", e.span, format!("`{n}` is used after its resource was moved"), Some("a resource has one owner; the move may be on another branch or in an earlier iteration of a loop"));
            }
            return;
        }
        if !(b.affine && aff && cx == Cx::Move) {
            return;
        }
        match b.kind {
            Kind::Owned => {
                self.st.moved.insert(b.key, e.span);
                self.own.moves.insert(e.id);
            }
            Kind::Borrowed => self.err_note(
                "M0481",
                e.span,
                format!("cannot move `{n}`: it is only borrowed here"),
                Some("parameters and `self` without `sink`, `for` variables over resources and fields inside `drop` borrow; write `sink` on a parameter to take ownership"),
            ),
            Kind::Inout => self.err("M0481", e.span, format!("cannot move out of the `inout` parameter `{n}`; assign it a new value instead")),
        }
    }

    fn root_key(&self, e: &Expr) -> Option<u32> {
        root_name(e).and_then(|n| self.lookup(n)).map(|i| self.binds[i].key)
    }

    /// Arguments of a user function or method: `sink` parameters take the value, the others
    /// borrow it. A local may not be both moved into and borrowed by the same call, nor borrowed
    /// by a call that changes it: the callee could drop the resource while it still reads it.
    /// `inout_self`: the receiver is changed by the call.
    fn args(&mut self, recv: Option<(&'a Expr, bool)>, args: &'a [Arg], inout_self: bool) {
        let mut changed: Vec<u32> = args.iter().filter(|a| a.inout).filter_map(|a| self.root_key(&a.value)).collect();
        if let Some((r, _)) = recv.filter(|_| inout_self) {
            changed.extend(self.root_key(r));
        }
        let reads = recv.iter().filter(|(_, sink)| !inout_self && !sink).map(|(r, _)| *r).chain(args.iter().filter(|a| !a.inout && !self.ann.sink_args.contains(&a.value.id)).map(|a| &a.value));
        for x in reads.collect::<Vec<_>>() {
            if self.affine(&self.ty(x.id)) && self.root_key(x).is_some_and(|k| changed.contains(&k)) {
                let n = root_name(x).unwrap_or_default();
                self.err("M0208", x.span, format!("`{n}` holds a resource, and this call both changes `{n}` and borrows it here"));
            }
        }
        let mut borrowed = HashSet::new();
        let mut items: Vec<(&'a Expr, Cx)> = Vec::new();
        if let Some((r, sink)) = recv {
            items.push((r, if sink { Cx::Move } else { Cx::Borrow }));
        }
        for a in args {
            let sink = !a.inout && self.ann.sink_args.contains(&a.value.id);
            items.push((&a.value, if sink { Cx::Move } else { Cx::Borrow }));
        }
        for (x, c) in &items {
            if *c == Cx::Borrow && self.affine(&self.ty(x.id)) {
                if let Some(k) = self.root_key(x) {
                    borrowed.insert(k);
                }
            }
        }
        for (x, c) in items {
            if c == Cx::Move {
                if let (ExprKind::Ident(n), Some(k)) = (&x.kind, self.root_key(x)) {
                    if borrowed.contains(&k) && self.affine(&self.ty(x.id)) {
                        self.err("M0480", x.span, format!("`{n}` is moved into this call while the call also borrows it"));
                    }
                }
            }
            self.expr(x, c);
        }
    }

    fn call(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [Arg]) {
        if self.ann.piped_method.contains(&e.id) {
            if let Some((first, rest)) = args.split_first() {
                return self.method_on(e, &first.value, rest);
            }
        }
        self.result(e, args);
        match self.ann.res.get(&e.id) {
            Some(Res::Fn { name, targs }) => {
                let (name, targs) = (name.clone(), targs.clone());
                let d = self.fns.get(name.as_str()).map(|d| (*d, None));
                self.check_targs(d, &name, &targs, e.span);
                self.args(None, args, false);
            }
            Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                let (name, targs) = (name.clone(), targs.clone());
                let d = self.method_decl(self_ty, trait_name, trait_args, &name);
                self.default_method(d, self_ty, &name, e.span);
                self.trait_types(trait_args, e.span);
                self.check_targs(d, &name, &targs, e.span);
                self.args(None, args, false);
            }
            Some(Res::Builtin(b)) if b == "old" => args.iter().for_each(|a| self.expr(&a.value, Cx::Borrow)),
            Some(Res::Builtin(m) | Res::BuiltinMut(m)) => {
                let m = m.clone();
                self.builtin(e, &m, None, args);
            }
            Some(Res::Record(_) | Res::Variant { .. } | Res::ActorNew(_)) => args.iter().for_each(|a| self.expr(&a.value, Cx::Move)),
            _ => {
                self.expr(callee, Cx::Borrow);
                self.value_args(args);
            }
        }
    }

    /// The arguments of a function value: it takes no resource except as `inout`, which lends.
    fn value_args(&mut self, args: &'a [Arg]) {
        if args.iter().any(|a| a.inout) {
            self.args(None, args, false);
        } else {
            args.iter().for_each(|a| self.expr(&a.value, Cx::Move));
        }
    }

    /// Note a call that changes places and returns a resource.
    fn result(&mut self, e: &'a Expr, args: &'a [Arg]) {
        if (self.ann.mut_recv(e).is_some() || args.iter().any(|a| a.inout)) && self.affine(&self.ty(e.id)) {
            self.own.results.insert(e.id);
        }
    }

    fn method(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg]) {
        self.method_on(e, recv, args)
    }

    fn method_on(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg]) {
        self.result(e, args);
        match self.ann.res.get(&e.id) {
            Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                let (name, targs) = (name.clone(), targs.clone());
                let d = self.method_decl(self_ty, trait_name, trait_args, &name);
                self.default_method(d, self_ty, &name, e.span);
                self.trait_types(trait_args, e.span);
                self.check_targs(d, &name, &targs, e.span);
                let is_static = matches!(&recv.applied().kind, ExprKind::Ident(n) if self.lookup(n).is_none());
                if is_static {
                    self.args(None, args, false);
                } else {
                    let sink = self.ann.sink_recv.contains(&e.id);
                    self.args(Some((recv, sink)), args, self.ann.inout_self.contains(&e.id));
                }
            }
            Some(Res::Builtin(m) | Res::BuiltinMut(m)) => {
                let m = m.clone();
                self.builtin(e, &m, Some(recv), args);
            }
            Some(Res::Send(_) | Res::Ask(_)) => {
                self.expr(recv, Cx::Borrow);
                for a in args {
                    if let ExprKind::Call { args: margs, .. } = &a.value.kind {
                        margs.iter().for_each(|x| self.expr(&x.value, Cx::Move));
                    }
                }
            }
            Some(Res::StaticBuiltin(_) | Res::Variant { .. } | Res::Check { .. } | Res::Parse { .. } | Res::From | Res::MapEmpty | Res::ListEmpty | Res::ArgsFrom) => {
                args.iter().for_each(|a| self.expr(&a.value, Cx::Move));
            }
            _ => {
                self.expr(recv, Cx::Borrow);
                self.value_args(args);
            }
        }
    }

    /// Built-in methods and functions. With resources involved only those that move each value
    /// exactly once are allowed: `len`, `is_empty`, `push`, `pop`, `insert`, `send`, `spawn`, ...
    fn builtin(&mut self, e: &'a Expr, m: &str, recv: Option<&'a Expr>, args: &'a [Arg]) {
        let (recv, args): (Option<&'a Expr>, &'a [Arg]) = match recv {
            Some(r) => (Some(r), args),
            None => match args.split_first() {
                Some((f, rest)) => (Some(&f.value), rest),
                None => (None, args),
            },
        };
        let rt = recv.map(|r| self.ty(r.id)).unwrap_or(Ty::Unit);
        let involved = self.affine(&rt) || args.iter().any(|a| self.affine(&self.ty(a.value.id)));
        if matches!(m, "spawn" | "spawn_isolated") {
            if let Some(r) = recv {
                self.expr(r, Cx::Borrow);
            }
            for a in args {
                match &a.value.kind {
                    ExprKind::Lambda { params, body, .. } => self.lambda(&a.value, params, body, true),
                    _ => self.expr(&a.value, Cx::Move),
                }
            }
            return;
        }
        let ok = !involved
            || matches!(
                m,
                "len" | "is_empty" | "is_some" | "is_none" | "is_ok" | "is_err" | "indices" | "push" | "pop" | "send" | "recv" | "close" | "insert" | "remove"
            ) && (!matches!(m, "insert" | "remove") || matches!(rt, Ty::List(_)));
        if !ok {
            self.err("M0487", e.span, format!("`{m}` would copy or drop a resource without its owner (on `{rt}`); move values with `push`, `pop`, `send` or `match` instead"));
        }
        if let Some(r) = recv {
            self.expr(r, Cx::Borrow);
        }
        for a in args {
            self.expr(&a.value, Cx::Move);
        }
    }

    fn match_expr(&mut self, e: &'a Expr, scrut: &'a Expr, arms: &'a [Arm], cx: Cx) {
        let st = self.ty(scrut.id);
        let moving = self.affine(&st) && (arms.iter().any(|a| self.binds_affine(&a.pat)) || !self.is_place(scrut));
        self.expr(scrut, if moving { Cx::Move } else { Cx::Borrow });
        let s0 = self.st.clone();
        let mut outs = Vec::new();
        for a in arms {
            self.st = s0.clone();
            let mark = self.binds.len();
            if moving {
                self.discards(&a.pat);
            }
            self.bind_pat(&a.pat, true);
            if let Some(g) = &a.guard {
                self.expr(g, Cx::Borrow);
            }
            self.expr(&a.body, cx);
            self.unwanted(e, &a.body);
            self.binds.truncate(mark);
            outs.push(std::mem::take(&mut self.st));
        }
        self.merge(outs);
    }

    /// `x` gives the value of the block or match `e`. When `e` is `Unit`, `x` is a statement, and a
    /// resource it returns (`xs.pop()`) drops at once.
    fn unwanted(&mut self, e: &Expr, x: &Expr) {
        if self.ty(e.id) == Ty::Unit && self.affine(&self.ty(x.id)) {
            self.own.drop_now.insert(x.id);
        }
    }

    fn block(&mut self, stmts: &'a [Stmt], cx: Cx) {
        let mark = self.binds.len();
        for (i, s) in stmts.iter().enumerate() {
            let last = i + 1 == stmts.len();
            match &s.kind {
                StmtKind::Let { pat, value, .. } => {
                    match value {
                        Some(v) => {
                            self.expr(v, Cx::Move);
                            if matches!(pat.kind, PatKind::Wild) {
                                if self.affine(&self.ty(v.id)) {
                                    self.own.drop_now.insert(v.id);
                                }
                            } else {
                                self.discards(pat);
                            }
                            self.bind_pat(pat, true);
                        }
                        None => {
                            self.bind_pat(pat, true);
                            if let PatKind::Bind(_) = pat.kind {
                                if let Some(b) = self.binds.last() {
                                    if b.affine {
                                        let k = b.key;
                                        self.st.moved.insert(k, pat.span);
                                    }
                                }
                            }
                        }
                    }
                }
                StmtKind::Assign { target, value, .. } => {
                    self.expr(value, Cx::Move);
                    let tt = self.ty(target.id);
                    match &target.kind {
                        ExprKind::Ident(n) if self.lookup(n).is_some() => {
                            let b = self.binds[self.lookup(n).unwrap()].clone();
                            if b.affine {
                                self.own.drop_old.insert(target.id);
                                self.st.moved.remove(&b.key);
                            }
                        }
                        _ => {
                            // `p.h = r`, `xs[i] = r`: the old value drops, then `r` moves in.
                            if self.affine(&tt) {
                                self.own.drop_old.insert(target.id);
                            }
                            self.expr(target, Cx::Borrow);
                        }
                    }
                }
                StmtKind::Expr(x) => {
                    if last {
                        self.expr(x, cx);
                    } else {
                        self.expr(x, Cx::Move);
                        if self.affine(&self.ty(x.id)) {
                            self.own.drop_now.insert(x.id);
                        }
                    }
                }
                StmtKind::Assert(x) => self.expr(x, Cx::Borrow),
            }
        }
        self.binds.truncate(mark);
    }

    fn run_loop(&mut self, is_loop: bool, f: &mut dyn FnMut(&mut Self)) {
        if self.st.dead {
            return;
        }
        let entry = self.st.clone();
        self.loops.push(LoopFrame::default());
        f(self);
        let fr = self.loops.pop().unwrap_or_default();
        let mut back = fr.conts;
        back.push(std::mem::take(&mut self.st));
        self.merge(back);
        let after_one = self.st.clone();
        let mut fr = fr.breaks;
        let grew = !after_one.dead && after_one.moved.keys().any(|k| !entry.moved.contains_key(k));
        let mut back_state = after_one;
        if grew {
            let mut s = entry.clone();
            for (k, v) in &back_state.moved {
                s.moved.entry(*k).or_insert(*v);
            }
            self.st = s;
            self.loops.push(LoopFrame::default());
            f(self);
            let fr2 = self.loops.pop().unwrap_or_default();
            let mut back = fr2.conts;
            back.push(std::mem::take(&mut self.st));
            self.merge(back);
            back_state = self.st.clone();
            fr = fr2.breaks;
        }
        let mut exits = fr;
        if !is_loop {
            exits.push(entry);
            exits.push(back_state);
        }
        self.merge(exits);
    }

    fn lambda(&mut self, e: &'a Expr, params: &'a [Param], body: &'a Expr, spawn: bool) {
        let mut frees = Vec::new();
        let mut bound: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
        free_vars(body, &mut bound, &mut frees);
        let mut caps = Vec::new();
        for n in &frees {
            let Some(i) = self.lookup(n) else { continue };
            let b = self.binds[i].clone();
            if !b.affine {
                continue;
            }
            if self.st.moved.contains_key(&b.key) {
                if !self.st.dead {
                    self.err("M0480", e.span, format!("this closure captures `{n}`, which was already moved"));
                }
                continue;
            }
            if !spawn {
                self.err("M0483", e.span, format!("this closure captures the resource `{n}`; closures copy what they capture, so only a closure passed to `spawn` may take a resource (by moving it into the task)"));
            } else if b.kind != Kind::Owned {
                self.err("M0481", e.span, format!("cannot move the borrowed `{n}` into a task; only a resource this function owns can move into `spawn`"));
            } else {
                self.st.moved.insert(b.key, e.span);
                caps.push(n.clone());
            }
        }
        let outer = std::mem::take(&mut self.st);
        let loops = std::mem::take(&mut self.loops);
        let rets = std::mem::replace(&mut self.rets, vec![Vec::new()]);
        let mark = self.binds.len();
        for n in &caps {
            self.push(n, Kind::Owned, true);
        }
        let ps: Vec<Ty> = match self.ty(e.id) {
            Ty::Fn(ps, _) => ps,
            _ => Vec::new(),
        };
        for (i, p) in params.iter().enumerate() {
            let a = ps.get(i).is_some_and(|t| self.affine(t.lent().unwrap_or(t)));
            self.push(&p.name, if p.inout { Kind::Inout } else { Kind::Borrowed }, a);
        }
        self.expr(body, Cx::Move);
        self.binds.truncate(mark);
        self.st = outer;
        self.loops = loops;
        self.rets = rets;
        if !caps.is_empty() {
            self.own.move_caps.insert(body.id, caps);
        }
    }
}

/// Names a closure body reads from its surroundings, in first-use order.
fn free_vars(e: &Expr, bound: &mut Vec<String>, out: &mut Vec<String>) {
    fn pat_names(p: &Pattern, out: &mut Vec<String>) {
        for b in p.binders() {
            if let PatKind::Bind(n) = &b.kind {
                out.push(n.clone());
            }
        }
    }
    let go = |x: &Expr, bound: &mut Vec<String>, out: &mut Vec<String>| free_vars(x, bound, out);
    match &e.kind {
        ExprKind::Ident(n) => {
            if !bound.contains(n) && !out.contains(n) {
                out.push(n.clone());
            }
        }
        ExprKind::Block(stmts) => {
            let mark = bound.len();
            for s in stmts {
                match &s.kind {
                    StmtKind::Let { pat, value, .. } => {
                        if let Some(v) = value {
                            go(v, bound, out);
                        }
                        pat_names(pat, bound);
                    }
                    StmtKind::Assign { target, value, .. } => {
                        go(target, bound, out);
                        go(value, bound, out);
                    }
                    StmtKind::Expr(x) | StmtKind::Assert(x) => go(x, bound, out),
                }
            }
            bound.truncate(mark);
        }
        ExprKind::Lambda { params, body, .. } => {
            let mark = bound.len();
            bound.extend(params.iter().map(|p| p.name.clone()));
            go(body, bound, out);
            bound.truncate(mark);
        }
        ExprKind::Match { scrut, arms } => {
            go(scrut, bound, out);
            for a in arms {
                let mark = bound.len();
                pat_names(&a.pat, bound);
                if let Some(g) = &a.guard {
                    go(g, bound, out);
                }
                go(&a.body, bound, out);
                bound.truncate(mark);
            }
        }
        ExprKind::For { pat, iter, body } => {
            go(iter, bound, out);
            let mark = bound.len();
            pat_names(pat, bound);
            go(body, bound, out);
            bound.truncate(mark);
        }
        ExprKind::Quant { var, iter, body, .. } => {
            go(iter, bound, out);
            bound.push(var.0.clone());
            go(body, bound, out);
            bound.pop();
        }
        ExprKind::Scope { deadline, param, body } => {
            if let Some(d) = deadline {
                go(d, bound, out);
            }
            bound.push(param.0.clone());
            go(body, bound, out);
            bound.pop();
        }
        ExprKind::Select { arms } => {
            for a in arms {
                let mark = bound.len();
                match &a.kind {
                    SelectKind::Recv { pat, chan } => {
                        go(chan, bound, out);
                        pat_names(pat, bound);
                    }
                    SelectKind::After(d) => go(d, bound, out),
                    SelectKind::Closed => {}
                }
                go(&a.body, bound, out);
                bound.truncate(mark);
            }
        }
        _ => direct_children(e, &mut |x| free_vars(x, bound, out)),
    }
}

fn direct_children<'e>(e: &'e Expr, f: &mut dyn FnMut(&'e Expr)) {
    match &e.kind {
        ExprKind::Str(segs) => segs.iter().for_each(|s| {
            if let StrSeg::Expr(x) = s {
                f(x)
            }
        }),
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().for_each(&mut *f),
        ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Loop(x) | ExprKind::Field { recv: x, .. } | ExprKind::TypeArgs { callee: x, .. } => f(x),
        ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } | ExprKind::Index { recv: a, index: b } => {
            f(a);
            f(b);
        }
        ExprKind::Call { callee, args, .. } => {
            f(callee);
            args.iter().for_each(|a| f(&a.value));
        }
        ExprKind::MethodCall { recv, args, .. } => {
            f(recv);
            args.iter().for_each(|a| f(&a.value));
        }
        ExprKind::With { recv, updates } => {
            f(recv);
            for u in updates {
                match u {
                    Update::Field(_, _, v) => f(v),
                    Update::Key(k, v) => {
                        f(k);
                        f(v);
                    }
                }
            }
        }
        ExprKind::If { cond, then, els } => {
            f(cond);
            f(then);
            if let Some(x) = els {
                f(x);
            }
        }
        ExprKind::While { cond, invariants, decreases, body } => {
            f(cond);
            invariants.iter().for_each(&mut *f);
            if let Some(d) = decreases {
                f(d);
            }
            f(body);
        }
        ExprKind::Break(x) | ExprKind::Return(x) => {
            if let Some(x) = x {
                f(x)
            }
        }
        ExprKind::Channel { capacity, .. } => f(capacity),
        _ => {}
    }
}
