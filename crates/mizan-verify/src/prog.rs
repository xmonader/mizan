//! The program as the verifier sees it: functions with their effective verification level,
//! datatypes, refinement aliases, SMT sorts and the call graph used for termination.
use mizan_check::{CheckOutput, Res, TraitTy, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::SourceMap;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub struct FnInfo<'a> {
    pub decl: &'a FnDecl,
    /// `gcd` for free functions, `Account.deposit` for inherent methods.
    pub key: String,
    /// SMT function symbol.
    pub sym: String,
    pub level: Option<Level>,
    pub params: Vec<(String, Ty, bool)>,
    pub ret: Ty,
    /// Declared in the user's file (not the prelude).
    pub user: bool,
    /// For a method of a trait impl: the trait, with the types given for its parameters, and its
    /// declaration of the method.
    pub trait_sig: Option<(TraitTy, &'a FnDecl)>,
    /// For a method of a trait impl: the impl's type (`Self`).
    pub self_ty: Option<Ty>,
}

pub struct Prog<'a> {
    pub fns: BTreeMap<String, FnInfo<'a>>,
    pub records: HashMap<String, &'a RecordDecl>,
    pub enums: HashMap<String, &'a EnumDecl>,
    pub aliases: HashMap<String, &'a AliasDecl>,
    pub variants: HashMap<String, String>,
    /// Records and enums that have an SMT datatype (non-generic, every field supported).
    pub dts: BTreeSet<String>,
    pub info: &'a CheckOutput,
    pub sm: &'a SourceMap,
    /// Functions reachable from each function through calls in its body.
    pub reach: HashMap<String, HashSet<String>>,
    /// Trait-impl methods of verified user modules that are not verified (their trait method
    /// has no contract and the impl is not `@proved(laws)`).
    pub trait_methods: Vec<String>,
    pub traits: HashMap<String, &'a TraitDecl>,
    /// Every impl of each trait: the key prefix (`Int.Monoid`) of a non-generic impl, `None` for
    /// a generic one (not verified).
    pub trait_impls: HashMap<String, Vec<Option<String>>>,
    /// Impls whose trait laws are to be proved: (trait, impl type).
    pub law_impls: Vec<(TraitTy, Ty)>,
    /// `@proved(laws)` impls that cannot be proved (generic impls).
    pub law_unsupported: Vec<(mizan_syntax::Span, String)>,
}

pub fn te_to_ty(te: &TypeExpr, subst: &[(String, Ty)], self_ty: Option<&Ty>) -> Ty {
    match &te.kind {
        TypeKind::Tuple(v) if v.is_empty() => Ty::Unit,
        TypeKind::Tuple(v) => Ty::Tuple(v.iter().map(|t| te_to_ty(t, subst, self_ty)).collect()),
        TypeKind::Fn(ps, r) => Ty::func(ps.iter().map(|t| te_to_ty(t, subst, self_ty)).collect(), te_to_ty(r, subst, self_ty)),
        TypeKind::Dyn(tr) => {
            let args = tr.args.iter().map(|t| te_to_ty(t, subst, self_ty));
            let assoc = tr.assoc.iter().map(|(n, t)| TraitTy::assoc(n, te_to_ty(t, subst, self_ty)));
            Ty::Dyn(TraitTy { name: tr.name.clone(), args: args.chain(assoc).collect() })
        }
        // Macros are expanded before verification.
        TypeKind::Macro(_) => Ty::Unit,
        TypeKind::Named(n, args) => {
            if let Some((_, t)) = subst.iter().find(|(k, _)| k == n) {
                return t.clone();
            }
            let a: Vec<Ty> = args.iter().map(|t| te_to_ty(t, subst, self_ty)).collect();
            match (n.as_str(), a.len()) {
                ("Int", 0) => Ty::Int,
                (s, 0) if mizan_check::IntKind::from_name(s).is_some() => Ty::Sized(mizan_check::IntKind::from_name(s).unwrap()),
                ("Bool", 0) => Ty::Bool,
                ("String", 0) => Ty::Str,
                ("Float64", 0) => Ty::Float,
                ("Unit", 0) => Ty::Unit,
                ("Self", 0) => self_ty.cloned().unwrap_or(Ty::Error),
                ("List", 1) => Ty::list(a[0].clone()),
                ("Option", 1) => Ty::option(a[0].clone()),
                ("Result", 2) => Ty::result(a[0].clone(), a[1].clone()),
                ("Map", 2) => Ty::Map(Box::new(a[0].clone()), Box::new(a[1].clone())),
                _ => Ty::Named(n.clone(), a),
            }
        }
    }
}

pub fn type_name(t: &Ty) -> String {
    match t {
        Ty::Named(n, _) => n.clone(),
        Ty::Int => "Int".into(),
        Ty::Bool => "Bool".into(),
        Ty::Str => "String".into(),
        Ty::Float => "Float64".into(),
        t => t.to_string(),
    }
}

/// The SMT sort of `Float64`: IEEE binary64.
pub const FP: &str = "(_ FloatingPoint 11 53)";

/// `|name|`, the quoted SMT symbol for a user-level name.
pub fn q(s: &str) -> String {
    format!("|{s}|")
}

impl<'a> Prog<'a> {
    pub fn new(mods: &'a [Module], info: &'a CheckOutput, sm: &'a SourceMap) -> Self {
        let mut p = Prog {
            fns: BTreeMap::new(),
            records: HashMap::new(),
            enums: HashMap::new(),
            aliases: HashMap::new(),
            variants: HashMap::new(),
            dts: BTreeSet::new(),
            info,
            sm,
            reach: HashMap::new(),
            trait_methods: Vec::new(),
            traits: HashMap::new(),
            trait_impls: HashMap::new(),
            law_impls: Vec::new(),
            law_unsupported: Vec::new(),
        };
        for m in mods {
            for it in &m.items {
                match &it.kind {
                    ItemKind::Record(r) => {
                        p.records.insert(r.name.clone(), r);
                    }
                    ItemKind::Enum(e) => {
                        for v in &e.variants {
                            p.variants.insert(v.name.clone(), e.name.clone());
                        }
                        p.enums.insert(e.name.clone(), e);
                    }
                    ItemKind::Alias(a) => {
                        p.aliases.insert(a.name.clone(), a);
                    }
                    ItemKind::Trait(t) => {
                        p.traits.insert(t.name.clone(), t);
                    }
                    _ => {}
                }
            }
        }
        for (mi, m) in mods.iter().enumerate() {
            for it in &m.items {
                match &it.kind {
                    ItemKind::Fn(f) => {
                        let level = if f.kind != FnKind::Normal { Some(Level::Proved) } else { f.level.max(m.level) };
                        p.add_fn(f, f.name.clone(), None, &[], level, mi > 0);
                    }
                    ItemKind::Impl(im) if im.trait_name.is_none() => {
                        let target = te_to_ty(&im.target, &[], None);
                        for f in &im.methods {
                            let key = format!("{}.{}", type_name(&target), f.name);
                            p.add_fn(f, key, Some(&target), &[], f.level.max(m.level), mi > 0);
                        }
                    }
                    ItemKind::Impl(im) if mi == 0 => {
                        if let Some((tn, _)) = &im.trait_name {
                            p.trait_impls.entry(tn.clone()).or_default().push(None);
                        }
                    }
                    ItemKind::Impl(im) => {
                        let tn = im.trait_name.as_ref().map(|t| t.0.clone()).unwrap_or_default();
                        if !im.generics.is_empty() {
                            if im.laws || m.laws {
                                p.law_unsupported.push((im.span, format!("proving the laws of the generic impl of `{tn}` for `{}`", mizan_check::type_expr_text(&im.target))));
                            }
                            p.trait_impls.entry(tn).or_default().push(None);
                            continue;
                        }
                        let target = te_to_ty(&im.target, &[], None);
                        let tr = TraitTy { name: tn.clone(), args: im.trait_args.iter().map(|t| te_to_ty(t, &[], Some(&target))).collect() };
                        let prefix = format!("{}.{}", type_name(&target), mizan_check::impl_trait_key(im));
                        let sub = info.trait_env(&tr, &target);
                        p.trait_impls.entry(tn.clone()).or_default().push(Some(prefix.clone()));
                        let laws = mi > 0 && (im.laws || m.laws);
                        if laws {
                            p.law_impls.push((tr.clone(), target.clone()));
                        }
                        let tdecl = p.traits.get(&tn).copied();
                        for f in &im.methods {
                            let sig = tdecl.and_then(|t| t.methods.iter().find(|x| x.name == f.name));
                            let contract = sig.is_some_and(|s| !s.requires.is_empty() || !s.ensures.is_empty());
                            // Impls of methods with a contract are proved against it wherever they
                            // are; `@proved(laws)` proves the whole impl.
                            let level = if laws || contract {
                                Some(Level::Proved)
                            } else {
                                if m.level.is_some() {
                                    p.trait_methods.push(format!("{tr}.{} for {}", f.name, type_name(&target)));
                                }
                                None
                            };
                            let key = format!("{prefix}.{}", f.name);
                            p.add_fn(f, key.clone(), Some(&target), &sub, level, mi > 0);
                            if let Some(fi) = p.fns.get_mut(&key) {
                                fi.trait_sig = sig.map(|s| (tr.clone(), s));
                                fi.self_ty = Some(target.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        p.compute_dts();
        p.compute_reach();
        p
    }

    fn add_fn(&mut self, f: &'a FnDecl, key: String, self_ty: Option<&Ty>, sub: &[(String, Ty)], level: Option<Level>, user: bool) {
        let own = f.generics.iter().map(|g| (g.name.clone(), Ty::Param(g.name.clone())));
        let gs: Vec<(String, Ty)> = own.chain(sub.iter().cloned()).collect();
        let params = f
            .params
            .iter()
            .map(|pr| {
                let t = match &pr.ty {
                    Some(te) => te_to_ty(te, &gs, self_ty),
                    None => self_ty.cloned().unwrap_or(Ty::Error),
                };
                (pr.name.clone(), t, pr.inout)
            })
            .collect();
        let ret = f.ret.as_ref().map(|t| te_to_ty(t, &gs, self_ty)).unwrap_or(Ty::Unit);
        let sym = q(&format!("f.{key}"));
        self.fns.insert(key.clone(), FnInfo { decl: f, key, sym, level, params, ret, user, trait_sig: None, self_ty: None });
    }

    fn compute_dts(&mut self) {
        let mut set: BTreeSet<String> = self.records.keys().cloned().collect();
        set.extend(self.enums.iter().filter(|(_, e)| !e.variants.is_empty()).map(|(n, _)| n.clone()));
        loop {
            self.dts = set.clone();
            let bad: Vec<String> = set
                .iter()
                .filter(|n| {
                    let fields: Vec<&Field> = match (self.records.get(*n), self.enums.get(*n)) {
                        (Some(r), _) => r.fields.iter().collect(),
                        (_, Some(e)) => e.variants.iter().flat_map(|v| v.fields.iter()).collect(),
                        _ => vec![],
                    };
                    fields.iter().any(|f| self.sort(&self.field_ty(n, &f.ty, &[])).is_err())
                })
                .cloned()
                .collect();
            if bad.is_empty() {
                break;
            }
            for b in bad {
                set.remove(&b);
            }
        }
    }

    /// Type parameters of a record or enum.
    pub fn generics_of(&self, owner: &str) -> Vec<String> {
        match (self.records.get(owner), self.enums.get(owner)) {
            (Some(r), _) => r.generics.iter().map(|g| g.name.clone()).collect(),
            (_, Some(e)) => e.generics.iter().map(|g| g.name.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// The type of a field of record or enum `owner`, with its type parameters replaced by
    /// `args` (by type-parameter sorts where `args` is shorter).
    pub fn field_ty(&self, owner: &str, te: &TypeExpr, args: &[Ty]) -> Ty {
        let subst: Vec<(String, Ty)> = self
            .generics_of(owner)
            .into_iter()
            .enumerate()
            .map(|(i, g)| {
                let t = args.get(i).cloned().unwrap_or_else(|| Ty::Param(g.clone()));
                (g, t)
            })
            .collect();
        te_to_ty(te, &subst, None)
    }

    pub fn callee_key(&self, res: &Res) -> Option<String> {
        match res {
            Res::Fn { name, .. } => Some(name.clone()),
            Res::Method { self_ty, trait_name: None, name, .. } => Some(format!("{}.{}", type_name(self_ty), name)),
            Res::Method { self_ty, trait_name: Some(t), trait_args, name, .. } if !matches!(self_ty, Ty::Param(_) | Ty::Dyn(_)) => {
                Some(format!("{}.{}.{name}", type_name(self_ty), self.info.traits.key(t, trait_args, self_ty)))
            }
            _ => None,
        }
    }

    /// Keys of user functions called anywhere inside `e`, or used there as function values.
    pub fn calls_in(&self, e: &Expr, out: &mut Vec<(String, mizan_syntax::Span)>) {
        visit(e, &mut |x| {
            if matches!(x.kind, ExprKind::Call { .. } | ExprKind::MethodCall { .. } | ExprKind::Ident(_)) {
                if let Some(k) = self.info.ann.res.get(&x.id).and_then(|r| self.callee_key(r)) {
                    if self.fns.contains_key(&k) {
                        out.push((k, x.span));
                    }
                }
            }
        });
    }

    fn compute_reach(&mut self) {
        let mut edges: HashMap<String, HashSet<String>> = HashMap::new();
        for (k, f) in &self.fns {
            let mut v = Vec::new();
            if let Some(b) = &f.decl.body {
                self.calls_in(b, &mut v);
            }
            edges.insert(k.clone(), v.into_iter().map(|(c, _)| c).collect());
        }
        for k in self.fns.keys() {
            let mut seen: HashSet<String> = HashSet::new();
            let mut stack: Vec<String> = edges[k].iter().cloned().collect();
            while let Some(c) = stack.pop() {
                if seen.insert(c.clone()) {
                    stack.extend(edges.get(&c).into_iter().flatten().cloned());
                }
            }
            self.reach.insert(k.clone(), seen);
        }
    }

    /// Whether every impl of trait method `tr.name` is proved against the trait's contract, so
    /// that a dynamic or generic call may assume the trait's `ensures`.
    pub fn trait_method_proved(&self, tr: &str, name: &str) -> bool {
        let impls = self.trait_impls.get(tr).map(Vec::as_slice).unwrap_or(&[]);
        impls.iter().all(|i| match i {
            Some(prefix) => self.fns.get(&format!("{prefix}.{name}")).is_some_and(|f| f.level == Some(Level::Proved)),
            None => false,
        })
    }

    /// Whether `a` and `b` are in one recursion group (for `a == b`: `a` is recursive).
    pub fn same_group(&self, a: &str, b: &str) -> bool {
        let r = |x: &str, y: &str| self.reach.get(x).is_some_and(|s| s.contains(y));
        if a == b {
            r(a, a)
        } else {
            r(a, b) && r(b, a)
        }
    }

    /// Expand plain (non-refining) aliases.
    pub fn norm(&self, t: &Ty) -> Ty {
        if let Ty::Named(n, args) = t {
            if let Some(a) = self.aliases.get(n) {
                if let AliasKind::Plain(te) = &a.kind {
                    let subst: Vec<(String, Ty)> = a.generics.iter().map(|g| g.name.clone()).zip(args.iter().cloned()).collect();
                    return self.norm(&te_to_ty(te, &subst, None));
                }
            }
        }
        t.clone()
    }

    /// For a refinement alias: (alias, base type, lo, hi, predicate).
    #[allow(clippy::type_complexity)]
    pub fn refinement(&self, t: &Ty) -> Option<(&'a AliasDecl, Ty, Option<i64>, Option<i64>, Option<&'a Expr>)> {
        let Ty::Named(n, args) = self.norm(t) else { return None };
        let a = *self.aliases.get(&n)?;
        let AliasKind::Refined { base, lo, hi, pred } = &a.kind else { return None };
        let subst: Vec<(String, Ty)> = a.generics.iter().map(|g| g.name.clone()).zip(args.iter().cloned()).collect();
        Some((a, te_to_ty(base, &subst, None), *lo, *hi, pred.as_ref()))
    }

    /// The type with every refinement removed.
    pub fn root(&self, t: &Ty) -> Ty {
        match self.refinement(t) {
            Some((_, b, ..)) => self.root(&b),
            None => self.norm(t),
        }
    }

    /// SMT sort of a type, or a description of why values of the type are unsupported.
    pub fn sort(&self, t: &Ty) -> Result<String, String> {
        let t = self.root(t);
        Ok(match &t {
            Ty::Int | Ty::Sized(_) => "Int".into(),
            Ty::Bool => "Bool".into(),
            Ty::Unit | Ty::Never => "Unit".into(),
            Ty::List(e) => format!("(Seq {})", self.sort(e)?),
            Ty::Option(e) => format!("(Option {})", self.sort(e)?),
            Ty::Result(a, b) => format!("(Result {} {})", self.sort(a)?, self.sort(b)?),
            Ty::Named(n, args) if args.is_empty() && self.dts.contains(n) => q(n),
            Ty::Named(n, args) if self.dts.contains(n) => {
                let mut v = Vec::new();
                for a in args {
                    v.push(self.sort(a)?);
                }
                format!("({} {})", q(n), v.join(" "))
            }
            Ty::Named(n, _) if self.aliases.get(n).is_some_and(|a| matches!(a.kind, AliasKind::Distinct(_))) => {
                return Err(format!("distinct type `{n}`"))
            }
            Ty::Named(_, _) if t.lent().is_some() => return Err(format!("`{t}` in a function value")),
            Ty::Named(n, a) if !a.is_empty() => return Err(format!("generic type `{t}` (`{n}` with type arguments)")),
            Ty::Named(n, _) if self.records.contains_key(n) || self.enums.contains_key(n) => {
                return Err(format!("type `{n}` (it has a field of an unsupported type)"))
            }
            Ty::Str => "String".into(),
            Ty::Float => FP.into(),
            Ty::Map(k, _) if self.contains(k, &|t| self.has_order_key(t)) => {
                return Err(format!("map keys of type `{k}` (ordered by an `order_key`, so keys that differ can be the same entry)"))
            }
            Ty::Map(k, v) => format!("(Map {} {})", self.sort(k)?, self.sort(v)?),
            Ty::Tuple(_) => return Err("tuples".into()),
            Ty::Fn(..) => "FnVal".into(),
            Ty::Dyn(_) => "DynVal".into(),
            Ty::Param(p) => q(&format!("tp.{p}")),
            other => return Err(format!("values of type `{other}`")),
        })
    }

    /// Does `t` define its own order (`impl Ord` with an `order_key`)?
    pub fn has_order_key(&self, t: &Ty) -> bool {
        matches!(t, Ty::Named(n, _) if self.info.order_keys.contains(n))
    }

    /// Calls to this function can be written as an SMT function application. A function that
    /// takes a function value or a `dyn` value (directly or inside a record, list, ...) is not:
    /// calling such a value may perform effects, so two calls with equal arguments need not give
    /// equal results.
    pub fn appable(&self, f: &FnInfo) -> bool {
        f.decl.kind != FnKind::Lemma
            && f.decl.generics.is_empty()
            && f.params.iter().all(|(_, t, io)| !io && self.sort(t).is_ok() && !self.contains(t, &|t| matches!(t, Ty::Fn(..) | Ty::Dyn(_))))
            && self.sort(&f.ret).is_ok()
    }

    /// Whether `t` (through aliases, refinements, records, enums and type arguments) contains a
    /// type for which `pred` holds.
    pub fn contains(&self, t: &Ty, pred: &dyn Fn(&Ty) -> bool) -> bool {
        fn go(p: &Prog, t: &Ty, pred: &dyn Fn(&Ty) -> bool, seen: &mut Vec<String>) -> bool {
            let t = p.root(t);
            if pred(&t) {
                return true;
            }
            match &t {
                Ty::List(a) | Ty::Option(a) => go(p, a, pred, seen),
                Ty::Result(a, b) | Ty::Map(a, b) => go(p, a, pred, seen) || go(p, b, pred, seen),
                Ty::Tuple(v) => v.iter().any(|x| go(p, x, pred, seen)),
                Ty::Fn(ps, r) => ps.iter().any(|x| go(p, x, pred, seen)) || go(p, r, pred, seen),
                Ty::Named(n, args) => {
                    if args.iter().any(|x| go(p, x, pred, seen)) {
                        return true;
                    }
                    if seen.contains(n) {
                        return false;
                    }
                    seen.push(n.clone());
                    let fields: Vec<&Field> = match (p.records.get(n), p.enums.get(n)) {
                        (Some(r), _) => r.fields.iter().collect(),
                        (_, Some(e)) => e.variants.iter().flat_map(|v| v.fields.iter()).collect(),
                        _ => vec![],
                    };
                    fields.iter().any(|f| go(p, &p.field_ty(n, &f.ty, args), pred, seen))
                }
                _ => false,
            }
        }
        go(self, t, pred, &mut Vec::new())
    }

    pub fn snippet(&self, sp: mizan_syntax::Span) -> String {
        self.sm.snippet(sp).split_whitespace().collect::<Vec<_>>().join(" ")
    }
}
