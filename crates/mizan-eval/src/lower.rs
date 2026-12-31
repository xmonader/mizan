//! From the syntax tree to the form the interpreter runs (`code.rs`).
//!
//! [`Lower`] walks one function, or one other piece of code with a frame of its own, and follows
//! which variable is in which slot: a binding takes the next slot, and the end of its scope gives
//! it back. The arguments of a call are evaluated right into the frame of the callee, on top of the
//! caller's, so they take slots too while the ones after them are evaluated.
use super::{free_idents, ints, type_key, Pure};
use crate::code::*;
use crate::coverage::{expr_key, no_else, stmt_key, way_keys};
use mizan_check::{Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::Span;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

/// What a slot of the frame holds.
#[derive(Clone, Copy, PartialEq)]
enum Name<'a> {
    Var(&'a str),
    /// A copy of an `inout` parameter from the entry of the function, for `old(...)`.
    Old(&'a str),
    /// The value that this `old(...)` had at the entry.
    OldValue(NodeId),
    /// An argument of a call that is being built.
    Temp,
}

fn env_key(t: &TyEnv) -> String {
    if t.is_empty() {
        String::new()
    } else {
        format!("{t:?}")
    }
}

impl<'a> Program<'a> {
    pub(crate) fn new(modules: &'a [Module], info: &'a mizan_check::CheckOutput, sm: &'a mizan_syntax::SourceMap) -> Arc<Program<'a>> {
        let mut p = Program {
            fns: HashMap::new(),
            impls: HashMap::new(),
            impl_of: HashMap::new(),
            records: HashMap::new(),
            aliases: HashMap::new(),
            actors: HashMap::new(),
            variants: HashMap::new(),
            order_keys: false,
            laws: HashMap::new(),
            traits: HashMap::new(),
            tests: Vec::new(),
            info,
            sm,
            coverage: OnceLock::new(),
            parts: Mutex::default(),
        };
        for item in modules.iter().flat_map(|m| &m.items) {
            match &item.kind {
                ItemKind::Fn(f) => {
                    p.fns.insert(&f.name, f);
                }
                ItemKind::Record(r) => {
                    p.records.insert(&r.name, r);
                }
                ItemKind::Alias(a) => {
                    p.aliases.insert(&a.name, a);
                }
                ItemKind::Actor(a) => {
                    p.actors.insert(&a.name, a);
                }
                ItemKind::Enum(e) => {
                    for (i, v) in e.variants.iter().enumerate() {
                        p.variants.insert(&v.name, (&e.name, i, v.fields.iter().map(|f| f.name.as_str()).collect()));
                    }
                }
                ItemKind::Trait(t) => {
                    p.traits.insert(&t.name, t);
                    for l in &t.laws {
                        p.laws.insert((t.name.clone(), l.name.clone()), l);
                    }
                }
                ItemKind::Test(t) => p.tests.push(t),
                ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
                ItemKind::Impl(im) => {
                    let TypeKind::Named(key, _) = &im.target.kind else { continue };
                    let tn = mizan_check::impl_trait_key(im);
                    p.order_keys |= tn == "Ord" && !im.methods.is_empty();
                    let e = p.impls.entry((tn, key.clone())).or_default();
                    for f in &im.methods {
                        e.insert(&f.name, f);
                        p.impl_of.insert(f as *const FnDecl as usize, im);
                    }
                }
            }
        }
        Arc::new(p)
    }

    /// Another owner of this program.
    pub(crate) fn keep(&self) -> Arc<Program<'a>> {
        // SAFETY: a program is only made in an `Arc`, by `new`, and `self` is alive.
        unsafe {
            Arc::increment_strong_count(self);
            Arc::from_raw(self)
        }
    }

    /// Keep `code`, which belongs to no function, as long as the program.
    pub(crate) fn hold<T: Send + Sync + 'a>(&self, code: T) -> Ref<T> {
        let code = Box::new(code);
        let at = Ref::new(&*code);
        self.parts().others.push(code);
        at
    }

    fn parts(&self) -> std::sync::MutexGuard<'_, Parts<'a>> {
        self.parts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `d` with the types that `tyenv` gives its type parameters.
    pub(crate) fn inst(&self, d: &'a FnDecl, tyenv: TyEnv) -> Ref<Inst<'a>> {
        self.inst_with(d, tyenv, &[])
    }

    /// The handler `d` of an actor with `fields`.
    pub(crate) fn inst_with(&self, d: &'a FnDecl, tyenv: TyEnv, fields: &'a [ActorField]) -> Ref<Inst<'a>> {
        let key = (d as *const FnDecl as usize, env_key(&tyenv));
        let core = d.name.starts_with(mizan_check::CORE_PREFIX);
        Ref::new(self.parts().insts.entry(key).or_insert_with(|| Box::new(Inst { program: Ref::new(self), decl: d, tyenv, fields, core, code: OnceLock::new() })))
    }

    fn refine(&self, alias: &str, targs: Vec<Ty>) -> Ref<Refine<'a>> {
        let key = (alias.to_string(), if targs.is_empty() { String::new() } else { format!("{targs:?}") });
        if let Some(r) = self.parts().refines.get(&key) {
            return Ref::new(r);
        }
        let decl = self.aliases.get(alias).copied();
        let base = match self.info.refined.get(alias) {
            Some(Ty::Named(b, _)) if self.info.refined.contains_key(b) => Some(self.refine(b, Vec::new())),
            _ => None,
        };
        let r = Box::new(Refine { program: Ref::new(self), alias: alias.to_string(), targs, base, decl, pred: OnceLock::new() });
        Ref::new(self.parts().refines.entry(key).or_insert(r))
    }

    fn inv(&self, decl: &'a RecordDecl, tyenv: TyEnv) -> Option<Ref<Inv<'a>>> {
        if decl.invariants.is_empty() {
            return None;
        }
        let key = (decl as *const RecordDecl as usize, env_key(&tyenv));
        Some(Ref::new(self.parts().invs.entry(key).or_insert_with(|| Box::new(Inv { program: Ref::new(self), decl, tyenv, code: OnceLock::new() }))))
    }

    /// The invariants of the record type `name`, whatever its type arguments are.
    pub(crate) fn inv_of(&self, name: &str) -> Option<Ref<Inv<'a>>> {
        self.inv(self.records.get(name)?, Vec::new())
    }

    pub(crate) fn record(&self, name: &str) -> Option<Ref<RecordCode<'a>>> {
        if let Some(r) = self.parts().records.get(name) {
            return Some(Ref::new(r));
        }
        let d = *self.records.get(name)?;
        let drop = d.drop.as_ref().map(|b| {
            let names = std::iter::once("self").chain(d.fields.iter().map(|f| f.name.as_str()));
            Lower::new(self, &Vec::new(), names).expr(b)
        });
        Some(Ref::new(self.parts().records.entry(&d.name).or_insert_with(|| Box::new(RecordCode { drop }))))
    }

    pub(crate) fn actor(&self, name: &str) -> Option<Ref<ActorCode<'a>>> {
        if let Some(a) = self.parts().actors.get(name) {
            return Some(Ref::new(a));
        }
        let d = *self.actors.get(name)?;
        let none = Vec::new();
        let inits = d.fields.iter().map(|f| Lower::new(self, &none, []).expr(&f.init)).collect();
        let mut l = Lower::new(self, &none, d.fields.iter().map(|f| f.name.as_str()));
        let invariants = d.invariants.iter().map(|e| l.contract(e)).collect();
        Some(Ref::new(self.parts().actors.entry(&d.name).or_insert_with(|| Box::new(ActorCode { decl: d, inits, invariants }))))
    }

    pub(crate) fn find_impl(&self, self_ty: &Ty, trait_name: &str, trait_args: &[Ty], name: &str) -> Option<&'a FnDecl> {
        let mut t = self_ty.clone();
        for _ in 0..32 {
            let key = type_key(&t)?;
            if let Some(f) = self.impls.get(&(self.info.traits.key(trait_name, trait_args, &t), key.clone())).and_then(|m| m.get(name)) {
                return Some(f);
            }
            t = self.info.refined.get(&key)?.clone();
        }
        None
    }

    /// The types of the type parameters of `d`, called with `targs`, as a method of `self_ty`.
    pub(crate) fn generic_env(&self, d: &FnDecl, targs: &[Ty], self_ty: Option<&Ty>, trait_args: &[Ty]) -> TyEnv {
        self.info.type_env(self.impl_of.get(&(d as *const FnDecl as usize)).copied(), self_ty, trait_args, d, targs)
    }

    /// Method `name` of `trait_name` for `self_ty`, whose types mention no type parameter.
    pub(crate) fn method(&self, self_ty: &Ty, trait_name: &str, trait_args: &[Ty], name: &str) -> Option<Ref<Inst<'a>>> {
        let d = self.find_impl(self_ty, trait_name, trait_args, name)?;
        Some(self.inst(d, self.generic_env(d, &[], Some(self_ty), trait_args)))
    }
}

impl<'a> Inst<'a> {
    pub(crate) fn code(&self) -> &FnCode<'a> {
        self.code.get_or_init(|| self.lower(&self.program))
    }

    fn lower(&self, p: &Program<'a>) -> FnCode<'a> {
        let d = self.decl;
        let np = self.fields.len();
        let names = self.fields.iter().map(|f| f.name.as_str()).chain(d.params.iter().map(|x| x.name.as_str()));
        let mut l = Lower::new(p, &self.tyenv, names);
        let slots = l.names.len();
        let owned: Box<[u32]> = (0..d.params.len()).filter(|&i| d.params[i].sink && p.info.ann.own.owner_params.contains(&d.params[i].span)).map(|i| (np + i) as u32).collect();
        let requires: Box<[_]> = d.requires.iter().map(|e| l.contract(e)).collect();
        let plan = p.info.old_plan(d, &|n| p.records.contains_key(n));
        let copies: Box<[u32]> = (0..d.params.len()).filter(|&i| plan.copies.contains(d.params[i].name.as_str())).map(|i| (np + i) as u32).collect();
        for &i in &copies {
            l.names.push(Name::Old(&d.params[i as usize - np].name));
        }
        let mut values = Vec::new();
        for e in plan.values {
            if let ExprKind::Call { args, .. } = &e.kind {
                values.push(l.expr(&args[0].value));
                l.names.push(Name::OldValue(e.id));
            }
        }
        let body = match &d.body {
            _ if d.name.ends_with("pw_fill") && p.sm.location(d.span).starts_with("<std.password>") => Body::PwFill,
            _ if d.foreign.is_some() => Body::Foreign,
            Some(b) => Body::Code(l.expr(b)),
            None => Body::Code(l.fail(d.span, "function without a body")),
        };
        l.names.push(Name::Var("result"));
        let ensures: Box<[_]> = d.ensures.iter().map(|e| l.contract(e)).collect();
        let plain = requires.is_empty() && copies.is_empty() && values.is_empty() && ensures.is_empty() && owned.is_empty();
        let extra = (!plain).then(|| Box::new(Extra { requires, old_copies: copies, old_values: values.into(), ensures, owned }));
        FnCode { slots, body, extra }
    }
}

impl<'a> Refine<'a> {
    pub(crate) fn pred(&self) -> Option<&Node<'a>> {
        let code = self.pred.get_or_init(|| {
            let d = self.decl?;
            let AliasKind::Refined { pred: Some(e), .. } = &d.kind else { return None };
            let tyenv = d.generics.iter().map(|g| g.name.clone()).zip(self.targs.iter().cloned()).collect();
            Some(Lower::new(&self.program, &tyenv, ["it"]).expr(e))
        });
        code.as_ref()
    }
}

impl<'a> Inv<'a> {
    pub(crate) fn code(&self) -> &[Contract<'a>] {
        self.code.get_or_init(|| {
            let mut l = Lower::new(&self.program, &self.tyenv, self.decl.fields.iter().map(|f| f.name.as_str()));
            self.decl.invariants.iter().map(|e| l.contract(e)).collect()
        })
    }
}

/// Lowers code that runs on one frame.
pub(crate) struct Lower<'p, 'a> {
    p: &'p Program<'a>,
    tyenv: &'p TyEnv,
    /// The slots in use.
    names: Vec<Name<'a>>,
    /// In the argument of an `old(...)`.
    in_old: bool,
}

impl<'p, 'a> Lower<'p, 'a> {
    /// A frame that starts with the variables `names`.
    pub(crate) fn new(p: &'p Program<'a>, tyenv: &'p TyEnv, names: impl IntoIterator<Item = &'a str>) -> Self {
        Lower { p, tyenv, names: names.into_iter().map(Name::Var).collect(), in_old: false }
    }

    /// The variables in the frame now.
    pub(crate) fn variables(&self) -> Vec<&'a str> {
        self.names.iter().map(|n| if let Name::Var(n) = n { n } else { "" }).collect()
    }

    fn slot(&self, n: Name<'a>) -> Option<u32> {
        self.names.iter().rposition(|x| *x == n).map(|i| i as u32)
    }

    fn var(&self, n: &str) -> Option<u32> {
        self.names.iter().rposition(|x| matches!(x, Name::Var(v) if *v == n)).map(|i| i as u32)
    }

    fn res(&self, id: NodeId) -> Option<&'a Res> {
        self.p.info.ann.res.get(&id)
    }

    fn ty(&self, t: &Ty) -> Ty {
        if self.tyenv.is_empty() {
            t.clone()
        } else {
            t.subst(self.tyenv)
        }
    }

    fn tys(&self, ts: &[Ty]) -> Vec<Ty> {
        ts.iter().map(|t| self.ty(t)).collect()
    }

    /// The type of `e`, with a refinement read as what it refines.
    fn base_type(&self, e: &Expr) -> Option<Ty> {
        let mut t = self.ty(self.p.info.ann.types.get(&e.id)?);
        for _ in 0..32 {
            match &t {
                Ty::Named(n, _) => match self.p.info.refined.get(n) {
                    Some(b) => t = b.clone(),
                    None => break,
                },
                _ => break,
            }
        }
        Some(t)
    }

    fn is_int(&self, e: &Expr) -> bool {
        self.base_type(e) == Some(Ty::Int)
    }

    fn node(&self, op: Op<'a>, span: Span) -> Node<'a> {
        Node { quick: false, op, span }
    }

    fn fail(&self, span: Span, why: impl Into<String>) -> Node<'a> {
        Node { quick: false, op: Op::Fail(why.into().into()), span }
    }

    fn func(&self, f: FuncRef<'a>) -> Op<'a> {
        Op::Func(Box::new((Ref::new(self.p), f)))
    }

    /// Run `f` and give back the slots it took.
    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let mark = self.names.len();
        let r = f(self);
        self.names.truncate(mark);
        r
    }

    fn point(&self, key: usize) -> Option<u32> {
        self.p.coverage.get().and_then(|c| c.point_of(key))
    }

    /// `n`, counting which of the two ways of `e` its value takes. With `swapped`, a true value
    /// takes the second way.
    fn split(&self, e: &'a Expr, n: Node<'a>, swapped: bool) -> Node<'a> {
        let [a, b] = way_keys(e);
        match (self.point(a), self.point(b)) {
            (Some(a), Some(b)) => {
                let ways = if swapped { [b, a] } else { [a, b] };
                let span = n.span;
                self.node(Op::Split(ways, Box::new(n)), span)
            }
            _ => n,
        }
    }

    pub(crate) fn expr(&mut self, e: &'a Expr) -> Node<'a> {
        let ann = &self.p.info.ann;
        let mut n = match self.inner(e) {
            Some(n) => n,
            None => {
                let op = self.op(e);
                self.quicken(e, op)
            }
        };
        if let Some(Ty::Named(alias, targs)) = ann.narrow.get(&e.id) {
            let r = self.p.refine(alias, self.tys(targs));
            n = self.node(Op::Narrow(Box::new((n, r))), e.span);
        }
        if let Some((_, t)) = ann.dyn_coerce.get(&e.id) {
            n = self.node(Op::MakeDyn(Box::new((n, Arc::new(self.ty(t))))), e.span);
        }
        match self.point(expr_key(e)) {
            Some(i) => self.node(Op::Hit(i, Box::new(n)), e.span),
            None => n,
        }
    }

    /// The node of `op`, the code of `e`. It is quick (quick.rs) if its parts are, which then are no
    /// quick expressions of their own.
    fn quicken(&self, e: &Expr, op: Op<'a>) -> Node<'a> {
        let mut node = self.node(op, e.span);
        // A part that is read where it is stored.
        let place = |n: &Node| matches!(n.op, Op::Local(_)) || n.quick && matches!(n.op, Op::Field(_) | Op::Index(_));
        let quick = |n: &Node| n.quick || matches!(n.op, Op::Local(_) | Op::Int(_) | Op::Bool(_) | Op::Str(_));
        let ty = |e: &Expr| self.base_type(e);
        let parts: Vec<&mut Node<'a>> = match (&mut node.op, &e.kind) {
            (Op::IntBin(_, x) | Op::IntCmp(_, x) | Op::And(x) | Op::Or(x), _) if x.iter().all(quick) => x.iter_mut().collect(),
            (Op::Bin(BinOp::Eq | BinOp::Ne, x), ExprKind::Binary(_, l, r)) if x.iter().all(quick) && ty(l) == Some(Ty::Str) && ty(r) == Some(Ty::Str) => x.iter_mut().collect(),
            (Op::Not(x), _) if quick(x) => vec![x],
            (Op::Field(x), ExprKind::Field { recv, .. }) if place(&x.0) => match ty(recv) {
                Some(Ty::Tuple(_)) => vec![&mut x.0],
                Some(Ty::Named(n, _)) if self.p.records.contains_key(n.as_str()) => vec![&mut x.0],
                _ => return node,
            },
            (Op::Index(x), ExprKind::Index { recv, .. }) if place(&x[0]) && quick(&x[1]) => match ty(recv) {
                Some(Ty::List(_)) => x.iter_mut().collect(),
                Some(Ty::Map(..)) if !self.p.order_keys => x.iter_mut().collect(),
                _ => return node,
            },
            (Op::Builtin(b), _) if b.pure != Pure::No && b.args.iter().all(quick) && (place(&b.recv) || matches!(b.pure, Pure::Int(_)) && quick(&b.recv)) => {
                std::iter::once(&mut b.recv).chain(b.args.iter_mut()).collect()
            }
            _ => return node,
        };
        parts.into_iter().for_each(|n| n.quick = false);
        node.quick = true;
        node
    }

    /// The code of an expression that only stands for another one, whose place it panics at.
    fn inner(&mut self, e: &'a Expr) -> Option<Node<'a>> {
        match &e.kind {
            ExprKind::TypeArgs { callee, .. } => Some(self.expr(callee)),
            ExprKind::Field { recv, .. } if self.res(e.id) == Some(&Res::Unwrap) => Some(self.expr(recv)),
            ExprKind::Call { args, .. } if matches!(self.res(e.id), Some(Res::Builtin(b)) if b == "old") => {
                if let Some(i) = self.slot(Name::OldValue(e.id)) {
                    return Some(self.node(Op::Local(i), e.span)); // computed at entry
                }
                let prev = std::mem::replace(&mut self.in_old, true);
                let n = self.expr(&args[0].value);
                self.in_old = prev;
                Some(n)
            }
            _ => None,
        }
    }

    fn exprs(&mut self, es: impl IntoIterator<Item = &'a Expr>) -> Box<[Node<'a>]> {
        es.into_iter().map(|e| self.expr(e)).collect()
    }

    fn two(&mut self, a: &'a Expr, b: &'a Expr) -> Two<'a> {
        Box::new([self.expr(a), self.expr(b)])
    }

    /// `x` as a statement: a resource nobody wants drops at once.
    fn statement(&mut self, x: &'a Expr) -> Node<'a> {
        let n = self.expr(x);
        let ann = &self.p.info.ann;
        if ann.own.drop_now.contains(&x.id) {
            self.node(Op::DropNow(Box::new(n)), x.span)
        } else if ann.unwanted.contains(&x.id) {
            self.node(Op::Unwanted(Box::new(n)), x.span)
        } else {
            n
        }
    }

    pub(crate) fn contract(&mut self, e: &'a Expr) -> Contract<'a> {
        let mut names = Vec::new();
        free_idents(e, &mut names);
        let shown = names.into_iter().filter_map(|n| self.var(&n).map(|i| (n, i))).collect();
        Contract { cond: self.expr(e), shown, span: e.span }
    }

    fn unit_variant(&self, enum_name: &'a str, name: &'a str) -> Op<'a> {
        let idx = match self.p.variants.get(name) {
            Some((e, idx, _)) if *e == enum_name => *idx,
            _ => usize::from(matches!(name, "Some" | "Ok")),
        };
        Op::UnitVariant(Box::new(VariantRef { enum_name, name, idx }))
    }

    fn op(&mut self, e: &'a Expr) -> Op<'a> {
        let ann = &self.p.info.ann;
        let fail = |m: String| Op::Fail(m.into());
        match &e.kind {
            ExprKind::Int(n) => match ann.types.get(&e.id) {
                Some(Ty::Sized(k)) => Op::Sized(*k, *n as i64),
                _ => Op::Int(*n as i64),
            },
            ExprKind::Float(f) => Op::Float(*f),
            ExprKind::Bool(b) => Op::Bool(*b),
            ExprKind::Unit => Op::Unit,
            ExprKind::Str(segs) => match &segs[..] {
                [] => Op::Str(""),
                [StrSeg::Lit(l)] => Op::Str(l),
                _ => Op::Text(
                    segs.iter()
                        .map(|s| match s {
                            StrSeg::Lit(l) => Seg::Lit(l),
                            StrSeg::Expr(x) => Seg::Node(self.expr(x)),
                        })
                        .collect(),
                ),
            },
            ExprKind::Ident(n) => {
                if self.in_old {
                    if let Some(i) = self.slot(Name::Old(n)) {
                        return Op::Local(i);
                    }
                }
                if let Some(i) = self.var(n) {
                    return if ann.own.moves.contains(&e.id) { Op::Move(i) } else { Op::Local(i) };
                }
                match self.res(e.id) {
                    Some(Res::Fn { name, targs }) => match self.p.fns.get(name.as_str()) {
                        Some(d) => self.func(FuncRef::Inst(self.p.inst(d, self.p.generic_env(d, &self.tys(targs), None, &[])))),
                        None => fail(format!("no function `{name}`")),
                    },
                    Some(Res::Variant { enum_name, variant }) => self.unit_variant(enum_name, variant),
                    _ => fail(format!("unbound name `{n}`")),
                }
            }
            ExprKind::List(items) => Op::List(self.exprs(items)),
            ExprKind::Tuple(items) => Op::Tuple(self.exprs(items)),
            ExprKind::Unary(op, x) => {
                let n = self.expr(x);
                match (op, &n.op) {
                    (UnOp::Neg, Op::Int(i)) if *i != i64::MIN => Op::Int(-i),
                    (UnOp::Neg, _) => Op::Neg(Box::new(n)),
                    (UnOp::Not, _) => Op::Not(Box::new(n)),
                }
            }
            ExprKind::Binary(op, l, r) => {
                use BinOp::*;
                let ints = self.is_int(l) && self.is_int(r);
                let mut two = self.two(l, r);
                if matches!(op, And | Or) {
                    // The first way of both is that the right side is looked at.
                    let [l, r] = *two;
                    two = Box::new([self.split(e, l, *op == Or), r]);
                }
                match op {
                    And => Op::And(two),
                    Or => Op::Or(two),
                    Eq | Ne | Lt | Le | Gt | Ge if ints => Op::IntCmp(*op, two),
                    _ if ints => Op::IntBin(*op, two),
                    _ => Op::Bin(*op, two),
                }
            }
            ExprKind::Range { lo, hi, inclusive } => Op::Range(self.two(lo, hi), *inclusive),
            ExprKind::Call { callee, args, .. } => self.call(e, callee, args),
            ExprKind::MethodCall { recv, args, .. } => {
                let is_static = matches!(&recv.applied().kind, ExprKind::Ident(n) if self.var(n).is_none()) && self.res(recv.id).is_none();
                self.method(e, recv, args, is_static)
            }
            ExprKind::Field { recv, name, .. } => self.field(e, recv, name),
            ExprKind::Index { recv, index } => Op::Index(self.two(recv, index)),
            ExprKind::TypeArgs { .. } => fail("type arguments".into()), // `inner`
            ExprKind::Try(inner) => {
                let n = self.expr(inner);
                let n = self.split(e, n, false);
                // `impl From[E1] for E2`: convert the error before returning it.
                let from = match self.res(e.id) {
                    Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => match self.impl_method(self_ty, trait_name, trait_args, name, targs) {
                        Some((i, _)) => Some(i),
                        None => return fail(format!("no implementation of `{name}`")),
                    },
                    _ => None,
                };
                Op::Try(Box::new((n, from)))
            }
            ExprKind::With { recv, updates } => {
                let n = self.expr(recv);
                let (mut fields, mut keys) = (Vec::new(), Vec::new());
                for u in updates {
                    match u {
                        Update::Field(f, _, x) => fields.push((f.as_str(), self.expr(x))),
                        Update::Key(k, x) => keys.push((self.expr(k), self.expr(x))),
                    }
                }
                let inv = self.inv_at(recv).or_else(|| self.inv_at(e));
                Op::With(Box::new(With { recv: n, fields: fields.into(), keys: keys.into(), inv }))
            }
            ExprKind::If { cond, then, els } => {
                let els_code = |l: &mut Self| match els {
                    Some(x) => l.expr(x),
                    None => {
                        let unit = l.node(Op::Unit, e.span);
                        match l.point(no_else(e)) {
                            Some(i) => l.node(Op::Hit(i, Box::new(unit)), e.span),
                            None => unit,
                        }
                    }
                };
                Op::If(Box::new([self.expr(cond), self.expr(then), els_code(self)]))
            }
            ExprKind::Match { scrut, arms } => {
                let v = self.expr(scrut);
                let arms = arms
                    .iter()
                    .map(|a| {
                        self.scoped(|l| {
                            let pat = l.pattern(&a.pat);
                            let guard = a.guard.as_ref().map(|g| l.expr(g));
                            ArmCode { pat, guard, body: l.statement(&a.body) }
                        })
                    })
                    .collect();
                Op::Match(Box::new((v, arms)))
            }
            ExprKind::Block(stmts) => Op::Block(self.scoped(|l| l.steps(stmts))),
            ExprKind::Lambda { params, body, .. } => self.lambda(params, body),
            ExprKind::While { cond, invariants, decreases, body } => Op::While(Box::new(While {
                invariants: invariants.iter().map(|i| self.contract(i)).collect(),
                cond: {
                    let c = self.expr(cond);
                    self.split(e, c, false)
                },
                decreases: decreases.as_ref().map(|d| self.contract(d)),
                body: self.expr(body),
            })),
            ExprKind::For { pat, iter, body } => {
                let it = self.expr(iter);
                self.scoped(|l| {
                    let p = l.pattern(pat);
                    Op::For(Box::new((p, it, l.expr(body))))
                })
            }
            ExprKind::Loop(body) => Op::Loop(Box::new(self.expr(body))),
            ExprKind::Break(v) => Op::Break(v.as_ref().map(|x| Box::new(self.expr(x)))),
            ExprKind::Continue => Op::Continue,
            ExprKind::Return(v) => Op::Return(v.as_ref().map(|x| Box::new(self.expr(x)))),
            ExprKind::Scope { deadline, param, body } => {
                let d = match deadline.as_deref() {
                    Some(Expr { kind: ExprKind::Ident(n), .. }) if n == "none" => None,
                    d => d.map(|x| self.expr(x)),
                };
                self.scoped(|l| {
                    l.names.push(Name::Var(&param.0));
                    Op::Scope(Box::new((d, l.expr(body))))
                })
            }
            ExprKind::Channel { capacity, .. } => Op::Channel(Box::new(self.expr(capacity))),
            ExprKind::Select { arms } => {
                let arms = arms
                    .iter()
                    .map(|a| {
                        self.scoped(|l| {
                            let kind = match &a.kind {
                                SelectKind::Recv { pat, chan } => {
                                    let c = l.expr(chan);
                                    SelectArmCode::Recv(l.pattern(pat), c)
                                }
                                SelectKind::After(d) => SelectArmCode::After(l.expr(d)),
                                SelectKind::Closed => SelectArmCode::Closed,
                            };
                            (kind, l.expr(&a.body))
                        })
                    })
                    .collect();
                Op::Select(Box::new(SelectCode { id: e.id, arms }))
            }
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => fail("macro use was not expanded".into()),
            ExprKind::Quant { forall, var, iter, body } => {
                let it = self.expr(iter);
                self.scoped(|l| {
                    l.names.push(Name::Var(&var.0));
                    Op::Quant(Box::new((*forall, it, l.expr(body))))
                })
            }
        }
    }

    // ===== patterns =====
    /// A pattern; its variables take the next slots.
    fn pattern(&mut self, p: &'a Pattern) -> Pat<'a> {
        match &p.kind {
            PatKind::Wild | PatKind::Macro(_) => Pat::Wild,
            PatKind::Bind(n) => {
                self.names.push(Name::Var(n));
                Pat::Bind(self.owns(p))
            }
            PatKind::Int(n) => Pat::Int(*n),
            PatKind::Str(s) => Pat::Str(s),
            PatKind::Bool(b) => Pat::Bool(*b),
            PatKind::Range(a, b) => Pat::Range(*a, *b),
            PatKind::Tuple(ps) => Pat::Tuple(ps.iter().map(|p| self.pattern(p)).collect()),
            PatKind::Variant { name, fields, positional, .. } => Pat::Variant(Box::new(VariantPat {
                name,
                positional: positional.iter().map(|p| self.pattern(p)).collect(),
                fields: fields.iter().map(|f| (f.name.as_str(), self.pattern(&f.pat))).collect(),
            })),
            PatKind::Or(alts) => {
                let mark = self.names.len();
                let first = p.binders();
                let codes = alts
                    .iter()
                    .map(|a| {
                        self.names.truncate(mark);
                        let code = self.pattern(a);
                        let at = |b: &&Pattern| match &b.kind {
                            PatKind::Bind(n) => self.names[mark..].iter().position(|x| *x == Name::Var(n)).map(|i| i as u32),
                            _ => None,
                        };
                        (code, first.iter().filter_map(at).collect())
                    })
                    .collect();
                self.names.truncate(mark);
                for b in &first {
                    if let PatKind::Bind(n) = &b.kind {
                        self.names.push(Name::Var(n));
                    }
                }
                Pat::Or(Box::new(OrPat { alts: codes, owners: first.iter().map(|b| self.owns(b)).collect() }))
            }
        }
    }

    /// Does the variable that `p` binds own a resource?
    fn owns(&self, p: &Pattern) -> bool {
        self.p.info.ann.own.owners.contains(&p.id)
    }

    // ===== statements =====
    pub(crate) fn steps(&mut self, stmts: &'a [Stmt]) -> Box<[Step<'a>]> {
        let ann = &self.p.info.ann;
        let mut out = Vec::with_capacity(stmts.len());
        for s in stmts {
            if let Some(i) = self.point(stmt_key(s)) {
                out.push(Step::Hit(i));
            }
            out.push(match &s.kind {
                StmtKind::Expr(x) => Step::Expr(self.statement(x)),
                StmtKind::Let { value: Some(x), .. } if ann.own.drop_now.contains(&x.id) => Step::Drop(self.expr(x)),
                StmtKind::Let { pat, value: Some(x), .. } => {
                    let v = self.expr(x);
                    Step::Let(self.pattern(pat), v)
                }
                StmtKind::Let { pat, value: None, .. } => {
                    if let PatKind::Bind(n) = &pat.kind {
                        self.names.push(Name::Var(n));
                        Step::Declare(self.owns(pat))
                    } else {
                        continue;
                    }
                }
                StmtKind::Assign { target, op, value } => self.assign(target, *op, value, s.span),
                StmtKind::Assert(x) => Step::Assert(Box::new(self.contract(x))),
            });
        }
        out.into()
    }

    fn assign(&mut self, target: &'a Expr, op: Option<BinOp>, value: &'a Expr, span: Span) -> Step<'a> {
        let place = match self.place(target) {
            Ok(p) => p,
            Err(m) => return Step::Expr(self.fail(target.span, m)),
        };
        let ann = &self.p.info.ann;
        let drop_old = ann.own.drop_old.contains(&target.id);
        if op.is_none() {
            if let Some(parts) = self.appended(target, value) {
                return Step::Append(Box::new((place, parts)));
            }
        }
        let bare = place.path.is_empty() && place.checks.is_empty() && !drop_old;
        let slot = place.slot;
        match op {
            None if bare => return Step::Set(slot, self.expr(value)),
            // The checker notes no type for a target that is a variable: `SetInt` looks.
            Some(op) if bare && self.is_int(value) => return Step::SetInt(slot, op, self.expr(value), span),
            _ => {}
        }
        // The keys of the place are not in slots, so the value finds its variables where they were.
        let simple = match &*place.path {
            _ if drop_old || !place.checks.is_empty() => Simple::No,
            [Way::Index(_)] => Simple::Element,
            path if path.iter().all(|w| matches!(w, Way::Field(_))) => Simple::Fields,
            _ => Simple::No,
        };
        Step::Assign(Box::new(Assign { place, op, value: self.expr(value), drop_old, simple, span }))
    }

    /// `x = x + a + b` on a `String` variable: `a` and `b`, which are added to `x` in place, as the
    /// native backends do.
    fn appended(&mut self, target: &'a Expr, value: &'a Expr) -> Option<Box<[Node<'a>]>> {
        let ExprKind::Ident(name) = &target.kind else { return None };
        let ann = &self.p.info.ann;
        let checked = |e: &Expr| ann.narrow.contains_key(&e.id) || ann.dyn_coerce.contains_key(&e.id);
        let (mut e, mut parts) = (value, Vec::new());
        while let ExprKind::Binary(BinOp::Add, l, r) = &e.kind {
            if checked(e) {
                return None;
            }
            parts.push(&**r);
            e = l;
        }
        let same = matches!(&e.kind, ExprKind::Ident(n) if n == name) && !ann.narrow.contains_key(&e.id);
        if parts.is_empty() || !same || self.base_type(value) != Some(Ty::Str) {
            return None;
        }
        Some(self.exprs(parts.into_iter().rev()))
    }

    // ===== places =====
    fn place(&mut self, e: &'a Expr) -> Result<PlaceCode<'a>, String> {
        // From the place inwards to its variable.
        let (mut at, mut path, mut levels) = (e, Vec::new(), vec![Vec::new()]);
        let slot = loop {
            levels.last_mut().expect("a level").push(at);
            match &at.kind {
                ExprKind::Ident(n) => break self.var(n).ok_or_else(|| format!("unbound variable `{n}`"))?,
                ExprKind::Field { recv, .. } => {
                    if self.res(at.id) != Some(&Res::Unwrap) {
                        path.push(at);
                        levels.push(Vec::new());
                    }
                    at = recv;
                }
                ExprKind::Index { recv, .. } => {
                    path.push(at);
                    levels.push(Vec::new());
                    at = recv;
                }
                _ => return Err("not a place".into()),
            }
        };
        path.reverse();
        levels.reverse();
        let ways = path
            .iter()
            .map(|e| match &e.kind {
                ExprKind::Field { recv, name, .. } => Way::Field(self.field_ref(recv, name)),
                ExprKind::Index { index, .. } => Way::Index(self.expr(index)),
                _ => unreachable!("a step of a place"),
            })
            .collect();
        // After a change: the invariants of the records around the place and the refinements of its
        // parts (`Annotations::recheck`), innermost first.
        let info = self.p.info;
        let parts = info.ann.recheck.get(&e.id).map_or(&[][..], |v| v);
        let mut checks = Vec::new();
        for k in (0..=path.len()).rev() {
            if k < path.len() {
                checks.extend(levels[k].iter().find_map(|x| self.inv_at(x)).map(|i| (k as u32, Check::Inv(i))));
            }
            for (_, t) in parts.iter().filter(|(d, _)| *d == k) {
                if let Ty::Named(alias, targs) = self.ty(t) {
                    if info.refined.contains_key(&alias) {
                        checks.push((k as u32, Check::Refine(self.p.refine(&alias, targs))));
                    }
                }
            }
        }
        Ok(PlaceCode { slot, path: ways, checks: checks.into(), span: e.span })
    }

    fn field_ref(&self, recv: &Expr, name: &'a str) -> FieldRef<'a> {
        if let Ok(at) = name.parse() {
            return FieldRef { name, at };
        }
        if let Some(Ty::Named(n, _)) = self.base_type(recv) {
            let fields = self.p.records.get(n.as_str()).map_or(&[][..], |d| &d.fields);
            if let Some(at) = fields.iter().position(|f| f.name == *name) {
                return FieldRef { name: &fields[at].name, at };
            }
        }
        FieldRef { name, at: 0 }
    }

    /// The invariants of the record that `e` is.
    fn inv_at(&self, e: &Expr) -> Option<Ref<Inv<'a>>> {
        let Ty::Named(n, targs) = self.base_type(e)? else { return None };
        let d = *self.p.records.get(n.as_str())?;
        self.p.inv(d, d.generics.iter().map(|g| g.name.clone()).zip(targs).collect())
    }

    // ===== calls =====
    /// The arguments of a call, with the receiver first when there is one, for `params`, which do
    /// not include the receiver's.
    fn args(&mut self, recv: Option<(&'a Expr, bool)>, params: &'a [Param], args: &'a [Arg]) -> Result<Args<'a>, String> {
        let first = usize::from(recv.is_some());
        let n = first + params.len().max(args.len());
        let at = |i: usize, a: &Arg| match &a.name {
            Some((n, _)) => params.iter().position(|p| p.name == *n).unwrap_or(i),
            None => i,
        };
        let list = recv.map(|(e, lent)| (0, lent, e)).into_iter();
        let list: Vec<(usize, bool, &'a Expr)> = list.chain(args.iter().enumerate().map(|(i, a)| (first + at(i, a), a.inout, &a.value))).collect();
        let in_order = list.len() == n && list.iter().enumerate().all(|(i, a)| a.0 == i);
        let lends = list.iter().any(|a| a.1);
        self.scoped(|l| {
            if !in_order {
                l.names.resize(l.names.len() + n, Name::Temp);
            }
            let mut items = Vec::with_capacity(list.len());
            for (p, inout, e) in list {
                items.push((p as u32, if inout { ArgCode::Place(l.place(e)?) } else { ArgCode::Value(l.expr(e)) }));
                if in_order {
                    l.names.push(Name::Temp);
                }
            }
            let variables = items.iter().all(|(_, a)| !matches!(a, ArgCode::Place(p) if !p.path.is_empty() || !p.checks.is_empty()));
            Ok(Args { n, in_order, lends, variables, items: items.into() })
        })
    }

    /// A call of `d` with the types `tyenv`.
    fn call_of(&mut self, e: &'a Expr, d: &'a FnDecl, tyenv: TyEnv, recv: Option<&'a Expr>, args: &'a [Arg]) -> Op<'a> {
        let recv = recv.map(|r| (r, self.lends_self(e, &d.params)));
        let params = &d.params[usize::from(recv.is_some())..];
        match self.args(recv, params, args) {
            Ok(args) => Op::Call(Box::new(Call { inst: self.p.inst(d, tyenv), args, owned: self.p.info.ann.own.results.contains(&e.id) })),
            Err(m) => Op::Fail(m.into()),
        }
    }

    /// Does the method call `e` change its receiver in place?
    fn lends_self(&self, e: &Expr, params: &[Param]) -> bool {
        params.first().is_some_and(|p| p.inout) || self.p.info.ann.inout_self.contains(&e.id)
    }

    fn call(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [Arg]) -> Op<'a> {
        if self.p.info.ann.piped_method.contains(&e.id) {
            return self.method(e, &args[0].value, &args[1..], false);
        }
        match self.res(e.id) {
            Some(Res::Fn { name, targs }) => match self.p.fns.get(name.as_str()) {
                Some(d) if mizan_check::is_const(d) => Op::Const(self.p.inst(d, Vec::new())),
                Some(d) => self.call_of(e, d, self.p.generic_env(d, &self.tys(targs), None, &[]), None, args),
                None => Op::Fail(format!("no function `{name}`").into()),
            },
            Some(Res::Record(n)) => self.record(e, n, args),
            Some(Res::Variant { enum_name, variant }) => self.variant(enum_name, variant, args),
            Some(Res::ActorNew(n)) => Op::ActorNew(n),
            Some(Res::Method { .. }) => self.method(e, callee, args, true),
            _ => {
                let f = self.expr(callee);
                self.call_value(f, args)
            }
        }
    }

    /// A call of the function value `f`, whose arguments go by position.
    fn call_value(&mut self, f: Node<'a>, args: &'a [Arg]) -> Op<'a> {
        let mut items = Vec::with_capacity(args.len());
        let r = self.scoped(|l| {
            for (i, a) in args.iter().enumerate() {
                items.push((i as u32, if a.inout { ArgCode::Place(l.place(&a.value)?) } else { ArgCode::Value(l.expr(&a.value)) }));
                l.names.push(Name::Temp);
            }
            Ok::<(), String>(())
        });
        match r {
            Ok(()) => Op::CallValue(Box::new((f, Args { n: args.len(), in_order: true, lends: args.iter().any(|a| a.inout), variables: false, items: items.into() }))),
            Err(m) => Op::Fail(m.into()),
        }
    }

    /// The impl method for a method that the checker resolved.
    fn impl_method(&self, self_ty: &Ty, trait_name: &Option<String>, trait_args: &[Ty], name: &str, targs: &[Ty]) -> Option<(Ref<Inst<'a>>, &'a FnDecl)> {
        let st = self.ty(self_ty);
        let trait_args = self.tys(trait_args);
        let d = self.p.find_impl(&st, trait_name.as_deref().unwrap_or(""), &trait_args, name)?;
        Some((self.p.inst(d, self.p.generic_env(d, &self.tys(targs), Some(&st), &trait_args)), d))
    }

    /// The checker's resolution of a method-like node.
    fn method(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg], is_static: bool) -> Op<'a> {
        let res = self.res(e.id);
        let ann = &self.p.info.ann;
        let owned = ann.own.results.contains(&e.id);
        if let Some((name, targs)) = ann.core_calls.get(&e.id) {
            let Some(d) = self.p.fns.get(name.as_str()) else { return Op::Fail(format!("no function `{name}`").into()) };
            let tyenv = self.p.generic_env(d, &self.tys(targs), None, &[]);
            let recv = if matches!(res, Some(Res::StaticBuiltin(_))) { None } else { Some(recv) };
            return self.call_of(e, d, tyenv, recv, args);
        }
        let values = |l: &mut Self| l.exprs(args.iter().map(|a| &a.value));
        match res {
            // A function in a field: `r.f(x)`.
            Some(Res::Closure) => {
                let ExprKind::MethodCall { name, .. } = &e.kind else { return Op::Fail("not a field call".into()) };
                let field = Op::Field(Box::new((self.expr(recv), self.field_ref(recv, name))));
                let f = self.node(field, e.span);
                self.call_value(f, args)
            }
            Some(Res::StaticBuiltin(m)) => match literal_bytes(m, args) {
                Some(bytes) => Op::Bytes(bytes.into()),
                None => Op::StaticBuiltin(Box::new((m, values(self)))),
            },
            Some(Res::Builtin(m)) => {
                let r = self.expr(recv);
                let pure = self.base_type(recv).map_or(Pure::No, |t| Pure::of(&t, m, self.p.order_keys));
                Op::Builtin(Box::new(Builtin { name: m, pure, recv: r, args: values(self) }))
            }
            Some(Res::BuiltinMut(m)) => match self.place(recv) {
                Ok(place) => {
                    let list_end = matches!(m.as_str(), "push" | "pop") && place.checks.is_empty() && place.path.iter().all(|w| matches!(w, Way::Field(_)));
                    Op::BuiltinMut(Box::new(BuiltinMut { name: m, list_end, place, args: values(self), owned }))
                }
                Err(m) => Op::Fail(m.into()),
            },
            Some(Res::Method { self_ty, trait_name: Some(tr), trait_args, name, .. }) if matches!(self.ty(self_ty), Ty::Dyn(_)) => {
                let Some(tm) = self.p.traits.get(tr.as_str()).and_then(|t| t.methods.iter().find(|m| m.name == *name)) else {
                    return Op::Fail(format!("trait `{tr}` has no method `{name}`").into());
                };
                let recv = if is_static { None } else { Some((recv, self.lends_self(e, &tm.params))) };
                match self.args(recv, &tm.params[usize::from(!is_static)..], args) {
                    Ok(args) => Op::CallDyn(Box::new(CallDyn { trait_name: tr, name, targs: self.tys(trait_args), args: Args { variables: false, ..args }, owned })),
                    Err(m) => Op::Fail(m.into()),
                }
            }
            Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                let Some((inst, d)) = self.impl_method(self_ty, trait_name, trait_args, name, targs) else {
                    return Op::Fail(format!("no implementation of `{name}` for `{}`", self.ty(self_ty)).into());
                };
                let has_self = d.params.first().is_some_and(|p| p.name == "self" && p.ty.is_none());
                self.call_of(e, d, inst.tyenv.clone(), if is_static || !has_self { None } else { Some(recv) }, args)
            }
            Some(Res::Variant { enum_name, variant }) => self.variant(enum_name, variant, args),
            Some(r @ (Res::Check { .. } | Res::Parse { .. } | Res::From | Res::MapEmpty | Res::ListEmpty | Res::ArgsFrom | Res::IntConv { .. } | Res::IntParse(_))) => {
                Op::Static(Box::new((self.static_fn(r), values(self))))
            }
            Some(Res::Send(h) | Res::Ask(h)) => {
                let r = self.expr(recv);
                let ExprKind::Call { args: margs, .. } = &args[0].value.kind else { return Op::Fail("bad message".into()) };
                let actor = match self.base_type(recv) {
                    Some(Ty::Named(n, _)) => self.p.actors.get(n.as_str()).copied(),
                    _ => None,
                };
                let Some((actor, hd)) = actor.and_then(|a| Some((a, a.handlers.iter().find(|x| x.name == *h)?))) else {
                    return Op::Fail(format!("no handler `{h}`").into());
                };
                match self.args(None, &hd.params, margs) {
                    Ok(args) => Op::Message(Box::new(Message { recv: r, handler: self.p.inst_with(hd, Vec::new(), &actor.fields), args, ask: matches!(res, Some(Res::Ask(_))) })),
                    Err(m) => Op::Fail(m.into()),
                }
            }
            _ => Op::Fail("unresolved method call".into()),
        }
    }

    fn static_fn(&self, r: &'a Res) -> StaticFn<'a> {
        match r {
            Res::Check { alias, targs } => StaticFn::Check(self.p.refine(alias, self.tys(targs))),
            Res::Parse { alias } => StaticFn::Parse(alias.as_ref().map(|a| self.p.refine(a, Vec::new()))),
            r => StaticFn::Res(r),
        }
    }

    /// Fields by position, from arguments in written order.
    fn make(&mut self, enum_name: &'a str, name: &'a str, idx: usize, names: Box<[&'a str]>, args: &'a [Arg], inv: Option<Ref<Inv<'a>>>) -> Make<'a> {
        let at = |a: &Arg| {
            let n = a.name.as_ref().map_or("", |n| n.0.as_str());
            names.iter().position(|f| *f == n).unwrap_or(0) as u32
        };
        let args: Box<[_]> = args.iter().map(|a| (at(a), self.expr(&a.value))).collect();
        let in_order = args.len() == names.len() && args.iter().enumerate().all(|(i, a)| a.0 as usize == i);
        Make { enum_name, name, idx, names, args, in_order, inv }
    }

    fn record(&mut self, e: &'a Expr, name: &'a str, args: &'a [Arg]) -> Op<'a> {
        let Some(d) = self.p.records.get(name).copied() else { return Op::Fail(format!("no record `{name}`").into()) };
        let inv = self.inv_at(e).or_else(|| self.p.inv(d, self.tyenv.clone()));
        let names = d.fields.iter().map(|f| f.name.as_str()).collect();
        Op::Record(Box::new(self.make("", name, 0, names, args, inv)))
    }

    fn variant(&mut self, enum_name: &'a str, name: &'a str, args: &'a [Arg]) -> Op<'a> {
        let make = if matches!(enum_name, "Option" | "Result") {
            let field = if name == "Err" { "error" } else { "value" };
            let v = self.expr(&args[0].value);
            let idx = usize::from(matches!(name, "Some" | "Ok"));
            Make { enum_name, name, idx, names: [field].into(), args: [(0, v)].into(), in_order: true, inv: None }
        } else {
            let (idx, names) = self.p.variants.get(name).map(|v| (v.1, v.2.clone())).unwrap_or_default();
            self.make(enum_name, name, idx, names.into(), args, None)
        };
        Op::Variant(Box::new(make))
    }

    fn field(&mut self, e: &'a Expr, recv: &'a Expr, name: &'a str) -> Op<'a> {
        match self.res(e.id) {
            Some(Res::FloatPi) => return Op::Float(std::f64::consts::PI),
            Some(Res::FloatE) => return Op::Float(std::f64::consts::E),
            Some(Res::IntLimit { kind, max }) => {
                let (lo, hi) = ints::bounds(*kind);
                let v = if *max { hi } else { lo };
                return match kind {
                    Some(k) => Op::Sized(*k, v as i64),
                    None => Op::Int(v as i64),
                };
            }
            Some(Res::Builtin(b)) => return Op::Property(Box::new((self.expr(recv), b))),
            Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                if let (Ty::Dyn(_), Some(tr)) = (self.ty(self_ty), trait_name) {
                    return self.func(FuncRef::Dyn { trait_name: tr, name, targs: self.tys(trait_args) });
                }
                return match self.impl_method(self_ty, trait_name, trait_args, name, targs) {
                    Some((i, _)) => self.func(FuncRef::Inst(i)),
                    None => Op::Fail(format!("no implementation of `{name}` for `{}`", self.ty(self_ty)).into()),
                };
            }
            Some(Res::Variant { enum_name, variant }) => return self.unit_variant(enum_name, variant),
            Some(r @ (Res::Check { .. } | Res::Parse { .. } | Res::From)) => return self.func(FuncRef::Static(self.static_fn(r))),
            _ => {}
        }
        Op::Field(Box::new((self.expr(recv), self.field_ref(recv, name))))
    }

    fn lambda(&mut self, params: &'a [Param], body: &'a Expr) -> Op<'a> {
        let moves: &[String] = self.p.info.ann.own.move_caps.get(&body.id).map_or(&[], |v| v);
        let mut used: HashSet<&str> = moves.iter().map(|n| n.as_str()).collect();
        let mut old = self.in_old;
        let mut stack = vec![body];
        while let Some(e) = stack.pop() {
            if let ExprKind::Ident(n) = &e.kind {
                used.insert(n);
            }
            old |= matches!(self.res(e.id), Some(Res::Builtin(b)) if b == "old");
            each_child(e, &mut |x| stack.push(x));
        }
        // A parameter hides the variable around the lambda that has its name.
        let hidden = |n: &str| params.iter().any(|p| p.name == n);
        let mut inner: Vec<Name<'a>> = params.iter().map(|p| Name::Var(&p.name)).collect();
        let mut captures = Vec::new();
        let mut moved = vec![None; moves.len()];
        for (i, n) in self.names.iter().enumerate() {
            let taken = match n {
                Name::Var(v) => used.contains(v),
                Name::Old(v) => old && used.contains(v),
                Name::OldValue(_) | Name::Temp => false,
            };
            if !taken || self.names[i + 1..].contains(n) {
                continue;
            }
            let shadowed = matches!(n, Name::Var(v) if hidden(v));
            let mv = match n {
                Name::Var(v) => moves.iter().position(|m| m == v),
                _ => None,
            };
            if shadowed && mv.is_none() {
                continue;
            }
            if let Some(m) = mv {
                moved[m] = Some(captures.len() as u32);
            }
            captures.push(i as u32);
            inner.push(if shadowed { Name::Temp } else { *n });
        }
        let outer = std::mem::replace(&mut self.names, inner);
        let code = self.expr(body);
        self.names = outer;
        Op::Lambda(Box::new(Lambda { program: Ref::new(self.p), params, captures: captures.into(), moved: moved.into_iter().flatten().collect(), body: code, source: body }))
    }
}

/// The bytes that the static built-in `m` makes of a literal, when it can do so without failing.
fn literal_bytes(m: &str, args: &[Arg]) -> Option<Vec<u8>> {
    let text = match args {
        [a] => match &a.value.kind {
            ExprKind::Str(segs) => match &segs[..] {
                [] => "",
                [StrSeg::Lit(l)] => l,
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    match m {
        "bytes_from_text" => Some(text.as_bytes().to_vec()),
        "bytes_from_latin1" => super::bytes::latin1(text).ok(),
        _ => None,
    }
}
