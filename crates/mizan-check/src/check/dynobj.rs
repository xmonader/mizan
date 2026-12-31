//! `dyn Trait` (docs/dyn.md): object safety of the traits used as `dyn`, and the coercion of a
//! value of a concrete type into a `dyn Trait` where that type is expected.

use super::*;

impl<'a> Ck<'a> {
    /// `dyn Trait` written in a type: the trait must exist. Object safety is checked once all
    /// traits are known (`check_dyn_uses`).
    pub(super) fn resolve_dyn(&mut self, tr: &TraitRef, span: Span, gn: &[String], self_ty: Option<&Ty>) -> Ty {
        let Some((mut t, assoc)) = self.resolve_trait(tr, gn, self_ty) else { return Ty::Error };
        let tr = &tr.name;
        if order::is_builtin_trait(tr) {
            self.err("M0721", span, format!("trait `{tr}` cannot be used as `dyn {tr}`: it relates two values of one type, and the type behind a `dyn` value is not known"));
            return Ty::Error;
        }
        // Every associated type is written out, always in the order of the declaration.
        for an in self.assoc_of_trait(tr) {
            match assoc.iter().find(|(n, _)| *n == an) {
                Some((n, a)) => t.args.push(TraitTy::assoc(n, a.clone())),
                None => {
                    self.err("M0723", span, format!("`dyn {tr}` must say what the associated type `{an}` is: `dyn {tr}[{an} = Type]`"));
                    return Ty::Error;
                }
            }
        }
        self.dyn_uses.push((tr.to_string(), span));
        Ty::Dyn(t)
    }

    /// Object safety of every trait used as `dyn`, reported at each place `dyn Trait` is written:
    /// every method takes `self` (M0722) and has no type parameters (M0720), `Self` appears in no
    /// other parameter and not in the result (M0721).
    pub(super) fn check_dyn_uses(&mut self) {
        let mut seen = HashSet::new();
        for (tr, span) in std::mem::take(&mut self.dyn_uses) {
            if !seen.insert(span) {
                continue;
            }
            let Some(info) = self.traits.get(&tr) else { continue };
            let decl = info.decl;
            let mut errs: Vec<(&'static str, String)> = Vec::new();
            for f in &decl.methods {
                let Some(sig) = info.methods.get(&f.name) else { continue };
                let m = &f.name;
                if !sig.has_self {
                    errs.push(("M0722", format!("trait `{tr}` cannot be used as `dyn {tr}`: method `{m}` has no `self` receiver, so it cannot be called on a `dyn` value")));
                    continue;
                }
                if !sig.generics.is_empty() {
                    errs.push(("M0720", format!("trait `{tr}` cannot be used as `dyn {tr}`: method `{m}` is generic, and a `dyn` value has no instance of it for each type")));
                }
                let is_self = |t: &Ty| matches!(t, Ty::Param(p) if p == "Self");
                if sig.params[1..].iter().any(|p| p.ty.any(&is_self)) || sig.ret.any(&is_self) {
                    errs.push(("M0721", format!("trait `{tr}` cannot be used as `dyn {tr}`: method `{m}` uses `Self` outside its receiver, and the type behind a `dyn` value is not known")));
                }
            }
            for (code, msg) in errs {
                self.diags.push(Diagnostic::new(code, span, msg).with_note("docs/dyn.md lists the rules for traits used as `dyn`"));
            }
        }
    }

    /// A note for a mismatch where `dyn` is expected inside another type (`List[dyn Shape]` for a
    /// `List[Circle]`): only a value whose own expected type is `dyn` is converted.
    pub(super) fn dyn_hint(found: &Ty, expected: &Ty) -> Option<String> {
        let mut tr = None;
        expected.walk(&mut |t| {
            if let (Ty::Dyn(n), None) = (t, &tr) {
                tr = Some(n.clone());
            }
            None
        });
        let tr = tr?.to_string();
        if found.any(&|t| matches!(t, Ty::Dyn(_))) {
            return None;
        }
        Some(format!("a value becomes `dyn {tr}` only where `dyn {tr}` itself is expected; containers are not converted element by element, so build them from `dyn` values (for a list: `xs.map(fn(x) => x as dyn {tr})`)"))
    }

    /// Coerce an expression of type `t` to an expected `dyn Trait`. Returns `None` when this is
    /// not such a coercion (the expected type is not `dyn`, or `t` is already `dyn` or unknown),
    /// so the caller compares the types as usual.
    pub(super) fn dyn_coercion(&mut self, e: &Expr, t: &Ty, exp: &Ty) -> Option<Ty> {
        let Ty::Dyn(tr) = self.resolve(exp) else { return None };
        let t = self.resolve(t);
        if matches!(t, Ty::Dyn(_) | Ty::Var(_) | Ty::Error | Ty::Never) {
            return None;
        }
        let z = self.zonk(&t);
        if !self.satisfies(&z, &tr) {
            self.err("M0701", e.span, format!("type `{z}` does not implement trait `{tr}`, so it cannot be used as `dyn {tr}`"));
            return Some(Ty::Error);
        }
        if self.contains_cap(&z) {
            self.err("M0724", e.span, format!("a `dyn {tr}` value cannot hold `{z}`: it holds a capability, and `dyn` types do not show what authority they carry"));
            return Some(Ty::Error);
        }
        self.ann.dyn_coerce.insert(e.id, (tr.clone(), t));
        Some(Ty::Dyn(tr))
    }
}
