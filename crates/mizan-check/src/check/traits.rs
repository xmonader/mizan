//! Traits with type arguments (docs/traits.md): resolving `Convert[Int]` in bounds, impls and
//! `dyn`, choosing the impl that a use means, and the coherence rules.

use super::*;

/// The type parameters of a declaration with their bounds, and what bounds say of associated types.
#[derive(Clone, Debug, Default)]
pub(super) struct Generics {
    pub params: Vec<(String, Vec<TraitTy>)>,
    /// `T: Iter[Item = Int]`: (parameter, trait, associated type, type).
    pub assoc_eq: Vec<(String, TraitTy, String, Ty)>,
}

impl<'a> Ck<'a> {
    /// The trait `tr` as written in a bound or after `dyn`, and what it says of associated types.
    pub(super) fn resolve_trait(&mut self, tr: &TraitRef, gn: &[String], self_ty: Option<&Ty>) -> Option<(TraitTy, Vec<(String, Ty)>)> {
        let args: Vec<Ty> = tr.args.iter().map(|t| self.resolve_te(t, gn, self_ty)).collect();
        let assoc: Vec<(String, Ty)> = tr.assoc.iter().map(|(n, t)| (n.clone(), self.resolve_te(t, gn, self_ty))).collect();
        if !self.trait_names.contains(&tr.name) {
            self.err("M0102", tr.span, format!("unknown trait `{}`", tr.name));
            return None;
        }
        self.trait_arity(&tr.name, args.len(), tr.span)?;
        let declared = self.trait_decls.get(&tr.name).map(|t| &t.assoc[..]).unwrap_or_default();
        if let Some((n, _)) = assoc.iter().find(|(n, _)| !declared.iter().any(|(a, _)| a == n)) {
            self.err("M0708", tr.span, format!("`{n}` is not an associated type of trait `{}`", tr.name));
            return None;
        }
        Some((TraitTy { name: tr.name.clone(), args }, assoc))
    }

    /// `trait` takes as many type arguments as it declares.
    pub(super) fn trait_arity(&mut self, name: &str, found: usize, span: Span) -> Option<()> {
        let want = self.trait_decls.get(name).map_or(0, |t| t.generics.len());
        if want == found {
            return Some(());
        }
        let params: Vec<&str> = self.trait_decls.get(name).map(|t| t.generics.iter().map(|g| g.name.as_str()).collect()).unwrap_or_default();
        let what = match want {
            0 => format!("trait `{name}` takes no type arguments"),
            _ => format!("trait `{name}` takes {want} type argument(s), found {found}: write `{name}[{}]`", params.join(", ")),
        };
        self.err("M0711", span, what);
        None
    }

    /// The type parameters `gs`, declared inside `outer` ones. The associated types that their
    /// bounds fix stay in scope until the caller truncates `assoc_scope`.
    pub(super) fn generics(&mut self, gs: &[Generic], outer: &[String], self_ty: Option<&Ty>) -> Generics {
        let mut gn = outer.to_vec();
        gn.extend(gs.iter().map(|g| g.name.clone()));
        let mut out = Generics::default();
        for g in gs {
            let mut bs = Vec::new();
            let mut with_assoc = Vec::new();
            for b in &g.bounds {
                let Some((tr, assoc)) = self.resolve_trait(b, &gn, self_ty) else { continue };
                let names = self.assoc_of_trait(&tr.name);
                if !names.is_empty() {
                    with_assoc.push(crate::Bound { tr: tr.clone(), names, assoc: assoc.clone() });
                }
                for (an, t) in assoc {
                    self.assoc_scope.push((format!("{}.{an}", g.name), t.clone()));
                    out.assoc_eq.push((g.name.clone(), tr.clone(), an, t));
                }
                bs.push(tr);
            }
            if !with_assoc.is_empty() {
                self.assoc_bounds.insert(g.span, with_assoc);
            }
            out.params.push((g.name.clone(), bs));
        }
        out
    }

    /// The impls of the trait named `name` for the type constructor `key`, by their keys.
    pub(super) fn impls_of(&self, name: &str, key: &str) -> Vec<&ImplInfo<'a>> {
        if self.trait_decls.get(name).is_none_or(|t| t.generics.is_empty()) {
            return self.impls.get(&(name.to_string(), key.to_string())).into_iter().collect();
        }
        let from = (format!("{name}["), String::new());
        self.impls.range(from..).take_while(|((t, _), _)| t.strip_prefix(name).is_some_and(|r| r.starts_with('['))).filter(|((_, k), _)| k == key).map(|(_, i)| i).collect()
    }

    /// Whether `pat` can be `t`, where the parameters `free` of an impl stand for any type. A type
    /// that is not known yet fits everything.
    fn fits(&self, pat: &Ty, t: &Ty, free: &[(String, Vec<TraitTy>)], map: &mut Vec<(String, Ty)>) -> bool {
        let t = self.resolve(t);
        if let Ty::Param(p) = pat {
            if free.iter().any(|(g, _)| g == p) {
                return match map.iter().find(|(n, _)| n == p).cloned() {
                    Some((_, old)) => self.fits(&old, &t, &[], map),
                    None => {
                        map.push((p.clone(), t));
                        true
                    }
                };
            }
        }
        let pat = self.resolve(pat);
        let mut all = |xs: &[Ty], ys: &[Ty]| xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.fits(x, y, free, map));
        match (&pat, &t) {
            (Ty::Var(_) | Ty::Error, _) | (_, Ty::Var(_) | Ty::Error) => true,
            (Ty::List(a), Ty::List(b)) | (Ty::Option(a), Ty::Option(b)) | (Ty::Task(a), Ty::Task(b)) => self.fits(a, b, free, map),
            (Ty::Map(a, b), Ty::Map(c, d)) | (Ty::Result(a, b), Ty::Result(c, d)) => self.fits(a, c, free, map) && self.fits(b, d, free, map),
            (Ty::Named(n, xs), Ty::Named(m, ys)) => n == m && all(xs, ys),
            (Ty::Dyn(a), Ty::Dyn(b)) => a.name == b.name && all(&a.args, &b.args),
            (Ty::Tuple(xs), Ty::Tuple(ys)) => all(xs, ys),
            (Ty::Fn(ps, r), Ty::Fn(qs, s)) => all(ps, qs) && self.fits(r, s, free, map),
            _ => pat == t,
        }
    }

    /// The impls of `tr` that fit the type `t` with what is known of the arguments, with the
    /// types of their parameters. An impl for a refinement comes before those of its base.
    fn matching(&self, tr: &TraitTy, t: &Ty) -> Vec<(&ImplInfo<'a>, Vec<(String, Ty)>)> {
        let mut t = self.zonk(t);
        loop {
            let Some(key) = self.type_key(&t) else { return Vec::new() };
            let found: Vec<_> = self
                .impls_of(&tr.name, &key)
                .into_iter()
                .filter_map(|i| {
                    let mut map = Vec::new();
                    let ok = self.fits(&i.self_ty, &t, &i.generics.params, &mut map) && i.args.iter().zip(&tr.args).all(|(p, a)| self.fits(p, a, &i.generics.params, &mut map));
                    ok.then_some((i, map))
                })
                .collect();
            if !found.is_empty() {
                return found;
            }
            match self.refined_base(&t) {
                Some(b) => t = self.zonk(&b),
                None => return Vec::new(),
            }
        }
    }

    /// The trait bounds `name[...]` that the parameter `p` or the value behind `dyn` declares.
    fn declared(&self, t: &Ty, name: &str) -> Option<Vec<TraitTy>> {
        match t {
            Ty::Param(p) => Some(self.cx.generics.iter().filter(|(g, _)| g == p).flat_map(|(_, bs)| bs).filter(|b| b.name == name).cloned().collect()),
            Ty::Dyn(d) => Some((d.name == name).then(|| TraitTy { name: d.name.clone(), args: d.params().to_vec() }).into_iter().collect()),
            _ => None,
        }
    }

    pub(super) fn satisfies(&self, t: &Ty, tr: &TraitTy) -> bool {
        if order::is_builtin_trait(&tr.name) {
            return self.why_not(t, &tr.name).is_none();
        }
        let t = self.resolve(t);
        if matches!(t, Ty::Error | Ty::Var(_) | Ty::Never) {
            return true;
        }
        if let Some(ds) = self.declared(&t, &tr.name) {
            return ds.iter().any(|d| d.args.iter().zip(&tr.args).all(|(a, b)| self.fits(a, b, &[], &mut Vec::new())));
        }
        let own = self.type_key(&t);
        self.matching(tr, &t).iter().any(|(i, map)| {
            // A value that an impl for the base type makes may not be one of the refinement.
            (self.type_key(&i.self_ty) == own || self.makes_self(&tr.name).is_none())
                && i.generics.params.iter().all(|(g, bs)| map.iter().find(|(n, _)| n == g).is_none_or(|(_, t)| bs.iter().all(|b| self.satisfies(t, &b.subst(map)))))
        })
    }

    /// For a type that lacks `tr` because of a bound of the impl: the impl's type, the parameter,
    /// its bound, and the type that lacks it.
    pub(super) fn failing_bound(&self, tr: &TraitTy, t: &Ty) -> Option<(Ty, String, TraitTy, Ty)> {
        self.matching(tr, t).iter().find_map(|(i, map)| {
            i.generics.params.iter().find_map(|(g, bs)| {
                let (_, x) = map.iter().find(|(n, _)| n == g)?;
                let b = bs.iter().map(|b| b.subst(map)).find(|b| !self.satisfies(x, b))?;
                Some((i.self_ty.clone(), g.clone(), b, x.clone()))
            })
        })
    }

    /// The impls or bounds that a use of `tr` on `t` can mean, as traits with their arguments.
    pub(super) fn meanings(&mut self, tr: &TraitTy, t: &Ty) -> Vec<TraitTy> {
        let t = self.zonk(t);
        if let Some(ds) = self.declared(&t, &tr.name) {
            return ds.into_iter().filter(|d| d.args.iter().zip(&tr.args).all(|(a, b)| self.fits(a, b, &[], &mut Vec::new()))).collect();
        }
        type Fit = (Vec<Ty>, Vec<String>, Vec<(String, Ty)>);
        let found: Vec<Fit> =
            self.matching(tr, &t).into_iter().map(|(i, map)| (i.args.clone(), i.generics.params.iter().map(|g| g.0.clone()).collect(), map)).collect();
        found
            .into_iter()
            .map(|(args, free, mut map)| {
                for g in free {
                    if !map.iter().any(|(n, _)| *n == g) {
                        map.push((g, self.fresh()));
                    }
                }
                TraitTy { name: tr.name.clone(), args: args.iter().map(|a| a.subst(&map)).collect() }
            })
            .collect()
    }

    /// What is not known yet of the arguments of `tr` follows when only one impl or bound fits.
    pub(super) fn settle(&mut self, tr: &TraitTy, t: &Ty) {
        if !tr.args.iter().any(|a| self.zonk(a).any(&|x| matches!(x, Ty::Var(_)))) {
            return;
        }
        if let [one] = &self.meanings(tr, t)[..] {
            for (a, b) in one.args.clone().iter().zip(&tr.args) {
                self.trial(|s| s.unify(a, b));
            }
        }
    }

    /// The impl that a use of `tr` on `t` means: its own type, and the types of its parameters
    /// with those of their associated types (`I.Item`).
    fn found_impl(&mut self, tr: &TraitTy, t: &Ty) -> Option<(FoundImpl, Vec<(String, Ty)>)> {
        let (i, map) = match &self.matching(tr, t)[..] {
            [(i, map)] => (FoundImpl { generics: i.generics.clone(), assoc: i.assoc.clone() }, map.clone()),
            _ => return None,
        };
        let map = self.complete(&i.generics, map);
        Some((i, map))
    }

    /// `map` with a type for every parameter of `gs` and for the associated types of each.
    pub(super) fn complete(&mut self, gs: &Generics, mut map: Vec<(String, Ty)>) -> Vec<(String, Ty)> {
        // `impl[I: Iter[Item = A], A]`: the type found for `I` says what `A` is.
        for (g, tr, an, want) in &gs.assoc_eq {
            let Some((_, t)) = map.iter().find(|(n, _)| n == g).cloned() else { continue };
            if let Some(got) = self.assoc_of(&tr.subst(&map), &t, an) {
                bind_params(want, &got, &mut map);
            }
        }
        map.retain(|(n, _)| gs.params.iter().any(|(g, _)| g == n));
        for (g, _) in &gs.params {
            if !map.iter().any(|(n, _)| n == g) {
                let v = self.fresh();
                if let Ty::Var(n) = v {
                    self.var_params.insert(n, g.clone());
                }
                map.push((g.clone(), v));
            }
        }
        for (g, bs) in &gs.params {
            let t = map.iter().find(|(n, _)| n == g).map(|(_, t)| t.clone()).expect("bound above");
            for b in bs {
                for an in self.assoc_of_trait(&b.name) {
                    if let Some(at) = self.assoc_of(&b.subst(&map), &t, &an) {
                        map.push((format!("{g}.{an}"), at));
                    }
                }
            }
        }
        map
    }

    pub(super) fn assoc_of_trait(&self, tr: &str) -> Vec<String> {
        self.trait_decls.get(tr).map(|t| t.assoc.iter().map(|(a, _)| a.clone()).collect()).unwrap_or_default()
    }

    /// The associated type `an` of trait `tr` for the type `t`, with the parameters of a generic
    /// impl taken from `t` (variables in it included, so unifying it solves them).
    pub(super) fn assoc_of(&mut self, tr: &TraitTy, t: &Ty, an: &str) -> Option<Ty> {
        match self.zonk(t) {
            Ty::Var(_) | Ty::Error => None,
            Ty::Param(p) => {
                let k = format!("{p}.{an}");
                Some(self.assoc_scope.iter().rev().find(|(n, _)| *n == k).map(|(_, t)| t.clone()).unwrap_or(Ty::Param(k)))
            }
            Ty::Dyn(d) => d.assoc_type(an).cloned(),
            t => {
                let (i, map) = self.found_impl(tr, &t)?;
                let at = i.assoc.iter().find(|(n, _)| n == an)?.1.subst(&map);
                Some(at)
            }
        }
    }

    /// The types that the names in the signature of a method of `tr` stand for, called on `t`:
    /// the parameters of the trait or of the impl, and the associated types.
    pub(super) fn trait_bindings(&mut self, tr: &TraitTy, t: &Ty, span: Span) -> Vec<(String, Ty)> {
        let mut out: Vec<(String, Ty)> = self.trait_decls.get(&tr.name).map(|d| d.generics.iter().map(|g| g.name.clone()).collect::<Vec<_>>()).unwrap_or_default().into_iter().zip(tr.args.iter().cloned()).collect();
        let found = self.found_impl(tr, t);
        self.pending.push((t.clone(), tr.clone(), span));
        if let Some((i, map)) = found {
            // A bound that fails is the reason why `t` lacks `tr`, not an error of its own.
            let first = self.pending.len();
            self.need_generics(&i.generics, &map, span);
            self.parts.extend(self.pending.drain(first..));
            for (an, at) in &i.assoc {
                out.push((format!("Self.{an}"), at.subst(&map)));
            }
            // Without type arguments the signature is the impl's own.
            if tr.args.is_empty() {
                out.extend(map);
            }
            return out;
        }
        for an in self.assoc_of_trait(&tr.name) {
            let at = self.assoc_of(tr, t, &an).unwrap_or_else(|| {
                let v = self.fresh();
                self.pending_assoc.push((t.clone(), tr.clone(), an.clone(), v.clone(), span));
                v
            });
            out.push((format!("Self.{an}"), at));
        }
        out
    }

    /// Whether two impls of one trait for one type constructor can both fit some arguments.
    pub(super) fn overlap(&mut self, a: (&[Ty], &Generics), b: (&[Ty], &Generics)) -> bool {
        let mark = self.mark();
        let mut open = |(args, gs): (&[Ty], &Generics)| -> Vec<Ty> {
            let map: Vec<(String, Ty)> = gs.params.iter().map(|(g, _)| (g.clone(), self.fresh())).collect();
            args.iter().map(|t| t.subst(&map)).collect()
        };
        let (x, y) = (open(a), open(b));
        let both = x.iter().zip(&y).all(|(x, y)| self.unify(x, y));
        self.undo(mark);
        both
    }

    /// Bounds with arguments that nothing has fixed: every impl that is left to choose from.
    pub(super) fn settle_pending(&mut self) {
        loop {
            let before: Vec<Ty> = self.pending.iter().chain(&self.parts).flat_map(|(_, tr, _)| &tr.args).map(|t| self.zonk(t)).collect();
            let mut any = false;
            for (t, tr, _) in self.pending.iter().chain(&self.parts).cloned().collect::<Vec<_>>() {
                if !tr.args.is_empty() {
                    any = true;
                    self.settle(&tr, &t);
                }
            }
            if !any || before == self.pending.iter().chain(&self.parts).flat_map(|(_, tr, _)| &tr.args).map(|t| self.zonk(t)).collect::<Vec<_>>() {
                return;
            }
        }
    }

    /// `t` has `tr`, but which one is meant stays open. Reported once for a place.
    pub(super) fn ambiguous(&mut self, t: &Ty, tr: &TraitTy, span: Span) -> bool {
        if matches!(t, Ty::Var(_)) || !tr.args.iter().any(|a| a.any(&|x| matches!(x, Ty::Var(_)))) {
            return false;
        }
        let ms = self.meanings(tr, t);
        if ms.len() < 2 {
            return false;
        }
        let list: Vec<String> = ms.iter().map(|m| format!("`{}`", self.show_trait(m))).collect();
        if !self.diags.iter().any(|d| d.code == "M0109" && d.span == span) {
            let d = Diagnostic::new("M0109", span, format!("which `{}` of `{t}` is meant is not known: it has {}", tr.name, list.join(" and ")));
            self.diags.push(d.with_note("give the type that should decide it, as in `let x: Celsius = f.convert()`"));
        }
        true
    }

    /// Methods found through impls of the receiver's type: inherent first, then traits. For a
    /// trait with type arguments, which its impls for one type tell apart, the signature is the
    /// trait's own and the arguments are open.
    pub(super) fn find_method(&mut self, key: &str, name: &str, span: Span) -> Option<(Option<TraitTy>, Sig)> {
        if let Some((s, _)) = self.impls.get(&(String::new(), key.to_string())).and_then(|i| i.methods.get(name)) {
            return Some((None, s.clone()));
        }
        let mut found: Vec<(String, Sig)> = Vec::new();
        for ((_, k), i) in &self.impls {
            if let Some((s, _)) = i.methods.get(name).filter(|_| k == key && !found.iter().any(|(t, _)| *t == i.trait_name)) {
                let own = if i.args.is_empty() { None } else { self.traits.get(&i.trait_name).and_then(|t| t.methods.get(name)) };
                found.push((i.trait_name.clone(), own.unwrap_or(s).clone()));
            }
        }
        if found.len() > 1 {
            let ts: Vec<&str> = found.iter().map(|(t, _)| t.as_str()).collect();
            self.err("M0105", span, format!("method `{name}` is ambiguous: it comes from traits {}", ts.join(" and ")));
        }
        let (t, s) = found.into_iter().next()?;
        Some((Some(self.open_trait(&t)), s))
    }

    /// The trait `name` with arguments that are not known yet.
    fn open_trait(&mut self, name: &str) -> TraitTy {
        let gs = self.trait_decls.get(name).map(|t| &t.generics[..]).unwrap_or_default();
        let args = gs
            .iter()
            .map(|g| {
                let v = self.fresh();
                if let Ty::Var(n) = v {
                    self.var_params.insert(n, g.name.clone());
                }
                v
            })
            .collect();
        TraitTy { name: name.into(), args }
    }

    /// The method `name` that the bounds of the type parameter `param` give it.
    pub(super) fn bound_method(&mut self, param: &str, name: &str) -> Option<(TraitTy, Sig)> {
        let bounds = self.cx.generics.iter().find(|(g, _)| g == param).map(|(_, b)| b.clone()).unwrap_or_default();
        let (b, sig) = bounds.iter().find_map(|b| self.traits.get(&b.name).and_then(|t| t.methods.get(name)).map(|s| (b.clone(), s.clone())))?;
        // `T: Convert[A] + Convert[B]`: the call decides which.
        let one = bounds.iter().filter(|x| x.name == b.name).count() == 1;
        Some((if one { b } else { self.open_trait(&b.name) }, sig))
    }

    /// What the names in the signature of the method `name` stand for, called on `t`.
    pub(super) fn method_bindings(&mut self, tr: Option<&TraitTy>, name: &str, t: &Ty, span: Span) -> Vec<(String, Ty)> {
        let mut out = vec![("Self".to_string(), t.clone())];
        let Some(tr) = tr else {
            let block = self.type_key(t).and_then(|k| self.impls.get(&(String::new(), k))).and_then(|i| i.blocks.get(name)).cloned();
            if let Some((pat, gs)) = block {
                let mut map = Vec::new();
                bind_params(&pat, &self.zonk(t), &mut map);
                let map = self.complete(&gs, map);
                self.need_generics(&gs, &map, span);
                out.extend(map);
            }
            return out;
        };
        self.settle(tr, t);
        out.extend(self.trait_bindings(tr, t, span));
        out
    }

    /// `map` gives the parameters `gs` types that have their bounds.
    fn need_generics(&mut self, gs: &Generics, map: &[(String, Ty)], span: Span) {
        for (g, bounds) in &gs.params {
            for b in bounds {
                self.pending.push((Ty::Param(g.clone()).subst(map), b.subst(map), span));
            }
        }
        for (g, tr, an, want) in &gs.assoc_eq {
            self.pending_assoc.push((Ty::Param(g.clone()).subst(map), tr.subst(map), an.clone(), want.subst(map), span));
        }
    }

    /// The arguments of a call are checked, so they can say which impl it means. An argument of a
    /// refinement type goes where its base type is expected.
    pub(super) fn settle_call(&mut self, tr: Option<TraitTy>, t: &Ty, mut map: Vec<(String, Ty)>) -> (Option<TraitTy>, Vec<(String, Ty)>) {
        let tr = match tr {
            Some(tr) if !tr.args.is_empty() => tr,
            tr => return (tr, map),
        };
        self.settle(&tr, t);
        if !self.meanings(&tr, t).is_empty() {
            return (Some(tr), map);
        }
        let base = TraitTy { name: tr.name.clone(), args: tr.args.iter().map(|a| self.root(a)).collect() };
        if self.meanings(&base, t).is_empty() {
            return (Some(tr), map);
        }
        self.settle(&base, t);
        self.pending.iter_mut().chain(&mut self.parts).filter(|(_, p, _)| *p == tr).for_each(|(_, p, _)| *p = base.clone());
        let names: Vec<String> = self.trait_decls.get(&tr.name).map(|d| d.generics.iter().map(|g| g.name.clone()).collect()).unwrap_or_default();
        for (n, a) in names.iter().zip(&base.args) {
            map.iter_mut().filter(|(m, _)| m == n).for_each(|(_, t)| *t = a.clone());
        }
        (Some(base), map)
    }

    /// The impl of `From` with which `?` turns the error `from` into `to`.
    pub(super) fn error_from(&mut self, from: &Ty, to: &Ty) -> Option<TraitTy> {
        let open = |t: &Ty| t.any(&|x| matches!(x, Ty::Var(_)));
        if from == to || open(from) || open(to) {
            return None;
        }
        let tr = TraitTy { name: "From".into(), args: vec![from.clone()] };
        self.satisfies(to, &tr).then_some(tr)
    }

    /// What `Self` and the parameters of the trait `t` have in its contracts and laws. Laws run
    /// on plain data only, so `Self` can be compared there.
    pub(super) fn trait_scope(&mut self, t: &TraitDecl) -> Vec<(String, Vec<TraitTy>)> {
        let params = self.traits.get(&t.name).map(|i| i.generics.params.clone()).unwrap_or_default();
        let own = TraitTy { name: t.name.clone(), args: params.iter().map(|g| Ty::Param(g.0.clone())).collect() };
        let mut out = vec![("Self".to_string(), vec![own, TraitTy::plain("Eq")])];
        out.extend(params.into_iter().map(|(g, mut bs)| {
            bs.push(TraitTy::plain("Eq"));
            (g, bs)
        }));
        out
    }

    pub(super) fn trait_table(&mut self) -> crate::Traits {
        let mut out = crate::Traits::default();
        for ((tkey, key), i) in self.impls.iter().filter(|(_, i)| !i.trait_name.is_empty()) {
            let head = crate::ImplHead { key: tkey.clone(), self_ty: i.self_ty.clone(), args: i.args.clone(), assoc: i.assoc.clone(), generics: i.decl.generics.clone() };
            out.impls.entry((i.trait_name.clone(), key.clone())).or_default().push(head);
        }
        out.params = self.trait_decls.iter().filter(|(_, t)| !t.generics.is_empty()).map(|(n, t)| (n.clone(), t.generics.iter().map(|g| g.name.clone()).collect())).collect();
        out.assoc = self.trait_decls.iter().filter(|(_, t)| !t.assoc.is_empty()).map(|(n, t)| (n.clone(), t.assoc.iter().map(|a| a.0.clone()).collect())).collect();
        out.bounds = std::mem::take(&mut self.assoc_bounds);
        out
    }

    pub(super) fn show_trait(&self, tr: &TraitTy) -> String {
        TraitTy { name: tr.name.clone(), args: tr.args.iter().map(|t| self.zonk(t)).collect() }.to_string()
    }

    /// The other impls of the trait for the type, when none fits the arguments.
    pub(super) fn other_impls(&mut self, tr: &TraitTy, t: &Ty) -> Option<String> {
        if tr.args.is_empty() {
            return None;
        }
        let open = TraitTy { name: tr.name.clone(), args: tr.args.iter().map(|_| self.fresh()).collect() };
        let ms: Vec<String> = self.meanings(&open, t).iter().map(|m| format!("`{}`", self.show_trait(m))).collect();
        (!ms.is_empty()).then(|| format!("it implements {}", ms.join(" and ")))
    }
}

/// What a use needs of an impl.
struct FoundImpl {
    generics: Generics,
    assoc: Vec<(String, Ty)>,
}
