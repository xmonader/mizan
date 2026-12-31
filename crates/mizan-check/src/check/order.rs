//! The built-in traits `Eq`, `Ord` and `Hash` (docs/stdlib.md, "Comparing values").
//!
//! - `Eq` is structural equality. Every type has it, except those holding a function, a `dyn`
//!   value, a task or a capability. It cannot be implemented.
//! - `Ord` is a total order. Built-in types and `distinct` types have it when their parts do. A
//!   record or enum gets it from `@derive(Ord)`, which is `impl Ord for T {}`: fields in order,
//!   variants in declaration order. Or it gives a sort key: `impl Ord for T { fn order_key(self)
//!   -> K }` orders its values by `K`'s order. Ordering by a key is a total order whatever the
//!   key computes, so no program can break `sort` or `Map`, and every backend agrees.
//! - `Hash` is a structural hash (`.hash()`), from `@derive(Hash)` for records and enums.
//!   `Float64` has none: `0.0 == -0.0`, but they print differently.

use super::*;

pub(super) const BUILTIN_TRAITS: &[&str] = &["Eq", "Ord", "Hash"];

pub(super) fn is_builtin_trait(n: &str) -> bool {
    BUILTIN_TRAITS.contains(&n)
}

impl<'a> Ck<'a> {
    /// Require `t: tr` once inference is done, for `what` (an operator, a method, a map key).
    pub(super) fn need(&mut self, t: &Ty, tr: &'static str, what: &str, span: Span) {
        self.pending_need.push((t.clone(), tr, what.to_string(), span));
    }

    pub(super) fn flush_needs(&mut self) {
        for (t, tr, what, span) in std::mem::take(&mut self.pending_need) {
            let z = self.zonk(&t);
            if self.why_not(&z, tr).is_some() {
                let d = Diagnostic::new("M0305", span, format!("{what} needs `{tr}`, which `{z}` does not implement"));
                let d = self.with_why(d, &z, &TraitTy { name: tr.into(), args: Vec::new() });
                self.diags.push(d);
            }
        }
    }

    /// Why `t` lacks the built-in trait `tr`; `None` when it has it (or for any other trait).
    pub(super) fn why_not(&self, t: &Ty, tr: &str) -> Option<String> {
        if !is_builtin_trait(tr) {
            return None;
        }
        self.why_not_in(&self.zonk(t), tr, &mut HashSet::new())
    }

    fn why_not_in(&self, t: &Ty, tr: &str, seen: &mut HashSet<String>) -> Option<String> {
        match t {
            Ty::Error | Ty::Var(_) | Ty::Never => None,
            Ty::Int | Ty::Sized(_) | Ty::Bool | Ty::Str | Ty::Unit | Ty::Duration | Ty::Range => None,
            Ty::Float if tr == "Hash" => Some("`Float64` has no hash: `0.0` and `-0.0` are equal but not the same value".into()),
            Ty::Float => None,
            Ty::List(a) | Ty::Option(a) => self.why_not_in(a, tr, seen),
            Ty::Map(a, b) | Ty::Result(a, b) => self.why_not_in(a, tr, seen).or_else(|| self.why_not_in(b, tr, seen)),
            Ty::Tuple(ts) => ts.iter().find_map(|x| self.why_not_in(x, tr, seen)),
            Ty::Param(p) => {
                let has = self.cx.generics.iter().any(|(n, bs)| n == p && bs.iter().any(|b| b.name == tr || (tr == "Eq" && is_builtin_trait(&b.name))));
                (!has).then(|| format!("`{p}` can be any type here; add the bound `{p}: {tr}`"))
            }
            Ty::Fn(..) => Some("functions cannot be compared".into()),
            Ty::Dyn(_) => Some(format!("`{t}` values cannot be compared: they may hold values of different types")),
            Ty::Task(_) | Ty::ActorInit(_) => Some(format!("`{t}` is not data")),
            Ty::Named(n, args) => {
                if n == "Bytes" {
                    return None;
                }
                if n == "Set" {
                    return args.iter().find_map(|x| self.why_not_in(x, tr, seen));
                }
                match self.types.get(n) {
                    Some(TDef::Refined { .. }) => self.refined_base(t).and_then(|b| self.why_not_in(&self.zonk(&b), tr, seen)),
                    Some(TDef::Distinct { base }) => self.why_not_in(base, tr, seen),
                    Some(TDef::Record { .. } | TDef::Enum { .. }) if tr != "Eq" => {
                        let Some(info) = self.impls.get(&(tr.to_string(), n.clone())) else {
                            return Some(format!("add `@derive({tr})` to `{n}`{}", if tr == "Ord" { ", or give it an `impl Ord` with an `order_key`" } else { "" }));
                        };
                        let mut b = Vec::new();
                        bind_params(&info.self_ty, t, &mut b);
                        info.generics.params.iter().filter(|(_, bs)| bs.iter().any(|x| x.name == tr)).find_map(|(g, _)| b.iter().find(|(n, _)| n == g).and_then(|(_, x)| self.why_not_in(x, tr, seen)))
                    }
                    Some(TDef::Record { generics, fields }) => {
                        if !seen.insert(t.to_string()) {
                            return None;
                        }
                        let map: Vec<(String, Ty)> = generics.iter().cloned().zip(args.iter().cloned()).collect();
                        fields.iter().find_map(|(f, x)| self.why_not_in(&x.subst(&map), tr, seen).map(|w| format!("field `{f}` of `{n}`: {w}")))
                    }
                    Some(TDef::Enum { generics, variants }) => {
                        if !seen.insert(t.to_string()) {
                            return None;
                        }
                        let map: Vec<(String, Ty)> = generics.iter().cloned().zip(args.iter().cloned()).collect();
                        variants.iter().find_map(|(v, fs)| fs.iter().find_map(|(f, x)| self.why_not_in(&x.subst(&map), tr, seen).map(|w| format!("field `{f}` of `{v}`: {w}"))))
                    }
                    _ => Some(format!("`{t}` is not data")),
                }
            }
        }
    }

    /// Does ordering a `t` order a value of the type named `target`?
    fn orders_by(&self, t: &Ty, target: &str, seen: &mut HashSet<String>) -> bool {
        match t {
            Ty::List(a) | Ty::Option(a) => self.orders_by(a, target, seen),
            Ty::Map(a, b) | Ty::Result(a, b) => self.orders_by(a, target, seen) || self.orders_by(b, target, seen),
            Ty::Tuple(ts) => ts.iter().any(|x| self.orders_by(x, target, seen)),
            Ty::Named(n, args) => {
                if n == target || args.iter().any(|x| self.orders_by(x, target, seen)) {
                    return true;
                }
                if !seen.insert(n.clone()) {
                    return false;
                }
                if let Some((s, _)) = self.impls.get(&("Ord".to_string(), n.clone())).and_then(|i| i.methods.get("order_key")) {
                    return self.orders_by(&s.ret, target, seen);
                }
                match self.types.get(n) {
                    Some(TDef::Record { fields, .. }) => fields.iter().any(|(_, x)| self.orders_by(x, target, seen)),
                    Some(TDef::Enum { variants, .. }) => variants.iter().any(|(_, fs)| fs.iter().any(|(_, x)| self.orders_by(x, target, seen))),
                    Some(TDef::Refined { base, .. } | TDef::Distinct { base }) => self.orders_by(base, target, seen),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// `x.compare(y)` on every `Ord` type and `x.hash()` on every `Hash` type.
    pub(super) fn order_method(&mut self, e: &'a Expr, rt: &Ty, name: &str, args: &'a [Arg]) -> Option<Ty> {
        let (tr, params, ret) = match name {
            "compare" => ("Ord", vec![rt.clone()], Ty::Int),
            "hash" => ("Hash", vec![], Ty::Int),
            _ => return None,
        };
        // A type without the trait has no such method, but `T` only misses a bound.
        if self.is_refined(rt) || (self.why_not(rt, tr).is_some() && !matches!(rt, Ty::Param(_))) {
            return None;
        }
        self.need(rt, tr, &format!("`.{name}()`"), e.span);
        if args.len() != params.len() || args.iter().any(|a| a.name.is_some() || a.inout) {
            self.err("M0202", e.span, format!("`.{name}()` takes {} positional argument(s)", params.len()));
        }
        for (a, p) in args.iter().zip(&params) {
            self.check(&a.value, Some(p));
        }
        self.ann.res.insert(e.id, Res::Builtin(name.into()));
        Some(ret)
    }

    /// `impl Ord for T {}`, `impl Ord for T { fn order_key(self) -> K }` and `impl Hash for T {}`.
    /// The parts of the type are checked by `check_builtin_impls`, once every impl is known.
    pub(super) fn builtin_trait_impl(&mut self, im: &'a ImplDecl, tn: &str, target: Ty, key: String, generics: Generics, gn: &[String]) {
        if tn == "Eq" {
            self.err("M0701", im.span, "`Eq` cannot be implemented: `==` compares every type by its contents (name another comparison differently)");
            return;
        }
        if !matches!(self.types.get(&key), Some(TDef::Record { .. } | TDef::Enum { .. })) {
            self.err("M0701", im.span, format!("`{tn}` can be implemented only for a record or an enum; `{target}` has the `{tn}` of its parts"));
            return;
        }
        if self.impls.contains_key(&(tn.to_string(), key.clone())) {
            self.err("M0702", im.span, format!("`{target}` already implements `{tn}`"));
            return;
        }
        if let Some((an, _, sp)) = im.assoc.first() {
            self.err("M0708", *sp, format!("`{an}` is not an associated type of trait `{tn}`"));
        }
        let mut methods = BTreeMap::new();
        for f in &im.methods {
            let sig = self.sig_of(f, Some(&target), gn);
            if tn != "Ord" || f.name != "order_key" {
                let hint = if tn == "Ord" { "; `impl Ord` defines the order with `fn order_key(self) -> K`, or by the fields when it is empty" } else { ": the hash is always over the contents" };
                self.err("M0701", f.name_span, format!("`{}` is not a method of trait `{tn}`{hint}", f.name));
            } else if !generics.params.is_empty() {
                self.err("M0701", f.name_span, "a generic type cannot define `order_key`; leave the impl empty to order it by its fields");
            } else if !sig.has_self || sig.params.len() != 1 || sig.params[0].sink || !sig.generics.is_empty() {
                self.err("M0701", f.name_span, "`order_key` must be `fn order_key(self) -> K`");
            } else if !f.requires.is_empty() {
                self.err("M0701", f.requires[0].span, "`order_key` cannot have a precondition: `sort` and `Map` call it on every value");
            } else if methods.insert(f.name.clone(), (sig, f)).is_some() {
                self.err("M0104", f.name_span, "method `order_key` is declared twice");
            }
        }
        self.impls.insert((tn.to_string(), key), ImplInfo { self_ty: target, trait_name: tn.to_string(), args: Vec::new(), generics, decl: im, assoc: Vec::new(), methods, blocks: BTreeMap::new() });
    }

    /// Every part of a type with a derived `Ord` or `Hash` must have it too, and so must the
    /// type of an `order_key`.
    pub(super) fn check_builtin_impls(&mut self, modules: &'a [Module]) {
        for m in modules {
            for it in &m.items {
                let ItemKind::Impl(im) = &it.kind else { continue };
                let (Some((tn, _)), TypeKind::Named(key, _)) = (&im.trait_name, &im.target.kind) else { continue };
                if !is_builtin_trait(tn) {
                    continue;
                }
                let Some(info) = self.impls.get(&(tn.clone(), key.clone())) else { continue };
                let (target, generics) = (info.self_ty.clone(), info.generics.clone());
                let own = match tn.as_str() {
                    "Ord" => "compare",
                    _ => "hash",
                };
                // Two answers to `x.compare(y)`, one of them ignored by `sort`, would be a trap.
                // std.bigint and std.decimal keep their proved `compare`, which agrees with their key.
                if !is_std_module(m) {
                    if let Some((_, f)) = self.impls.get(&(String::new(), key.clone())).and_then(|i| i.methods.get(own)) {
                        self.err("M0104", f.name_span, format!("`{key}` implements `{tn}`, which already gives it `{own}`"));
                    }
                }
                let Some(info) = self.impls.get(&(tn.clone(), key.clone())) else { continue };
                let order_key = info.methods.get("order_key").map(|(s, f)| (s.ret.clone(), f.name_span));
                self.new_cx(generics.params, None, Ty::Unit);
                // Only data can be ordered: a key computed from a function value could differ from
                // one call to the next.
                if let Some(why) = self.why_not(&target, "Eq") {
                    self.diags.push(Diagnostic::new("M0701", im.span, format!("`{target}` cannot implement `{tn}`")).with_note(why));
                    continue;
                }
                if let Some((k, sp)) = order_key {
                    if self.why_not(&k, tn).is_some() {
                        let d = Diagnostic::new("M0701", sp, format!("the key type `{k}` does not implement `Ord`"));
                        let d = self.with_why(d, &k, &TraitTy { name: tn.clone(), args: Vec::new() });
                        self.diags.push(d);
                    }
                    if self.orders_by(&k, key, &mut HashSet::new()) {
                        self.err("M0701", sp, format!("the key of `{target}` cannot hold a `{target}`: ordering it might never finish"));
                    }
                    continue;
                }
                let Ty::Named(_, args) = &target else { continue };
                let parts: Vec<(String, Ty)> = match self.types.get(key).cloned() {
                    Some(TDef::Record { generics, fields }) => {
                        let map: Vec<(String, Ty)> = generics.into_iter().zip(args.iter().cloned()).collect();
                        fields.into_iter().map(|(f, t)| (f, t.subst(&map))).collect()
                    }
                    Some(TDef::Enum { generics, variants }) => {
                        let map: Vec<(String, Ty)> = generics.into_iter().zip(args.iter().cloned()).collect();
                        variants.into_iter().flat_map(|(_, fs)| fs).map(|(f, t)| (f, t.subst(&map))).collect()
                    }
                    _ => continue,
                };
                for (f, t) in parts {
                    if self.why_not(&t, tn).is_some() {
                        let d = Diagnostic::new("M0701", im.span, format!("`{target}` cannot implement `{tn}`: its field `{f}` has type `{t}`, which does not"));
                        let d = self.with_why(d, &t, &TraitTy { name: tn.clone(), args: Vec::new() });
                        self.diags.push(d);
                    }
                }
            }
        }
    }
}
