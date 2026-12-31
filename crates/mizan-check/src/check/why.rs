//! Why a type lacks a trait: the note of an error, down to the innermost type that fails.
use super::order::is_builtin_trait;
use super::*;

/// One impl on the way: `List[T]` has the trait only when `T` has the bound.
struct Step {
    of: String,
    tr: TraitTy,
    part: String,
    bound: TraitTy,
}

impl<'a> Ck<'a> {
    /// `d`, which says that `t` lacks `tr`, with the notes that say why.
    pub(super) fn with_why(&mut self, mut d: Diagnostic, t: &Ty, tr: &TraitTy) -> Diagnostic {
        let mut steps: Vec<Step> = Vec::new();
        let (mut leaf, mut last) = (self.zonk(t), tr.clone());
        while let Some((step, part)) = self.failing_part(&leaf, &last) {
            leaf = self.zonk(&part);
            last = step.bound.clone();
            steps.push(step);
        }
        if !steps.is_empty() {
            let mut says: Vec<String> = Vec::new();
            let mut known: Option<TraitTy> = None;
            let mut seen: Vec<(&str, &TraitTy, &TraitTy)> = Vec::new();
            for s in &steps {
                // `List[List[X]]` meets the impl for lists twice.
                if seen.contains(&(&s.of, &s.tr, &s.bound)) {
                    continue;
                }
                seen.push((&s.of, &s.tr, &s.bound));
                let has = if known.as_ref() == Some(&s.tr) { String::new() } else { format!(" implements `{}`", s.tr) };
                let needs = if s.bound == s.tr { "does".to_string() } else { format!("implements `{}`", s.bound) };
                says.push(format!("{}{has} only when `{}` {needs}", s.of, s.part));
                known = Some(s.tr.clone());
            }
            d = d.with_note(format!("{}, and `{leaf}` does not", says.join(", ")));
        }
        let derive = match last.name.as_str() {
            "JsonData" => Some("Json"),
            "BinaryData" => Some("Binary"),
            _ => None,
        };
        let derive = derive.filter(|_| matches!(&leaf, Ty::Named(n, _) if matches!(self.types.get(n), Some(TDef::Record { .. } | TDef::Enum { .. })))).map(|m| format!("put `@derive({m})` on the declaration of `{leaf}`"));
        match self.why_not(&leaf, &last.name).or(derive).or_else(|| self.why_not_refined(&leaf, &last)).or_else(|| self.other_impls(&last, &leaf)) {
            Some(why) => d.with_note(why),
            None => d,
        }
    }

    /// The part of `t` that keeps it from having `tr`, where an impl fits but for its bounds.
    fn failing_part(&self, t: &Ty, tr: &TraitTy) -> Option<(Step, Ty)> {
        if !is_builtin_trait(&tr.name) {
            return self.failing_bound(tr, t).map(|(of, part, bound, x)| (Step { of: format!("`{of}`"), tr: tr.clone(), part, bound }, x));
        }
        let (of, parts): (&str, Vec<(String, &Ty)>) = match t {
            Ty::List(a) => ("`List[T]`", vec![("T".into(), a)]),
            Ty::Option(a) => ("`Option[T]`", vec![("T".into(), a)]),
            Ty::Map(a, b) => ("`Map[K, V]`", vec![("K".into(), a), ("V".into(), b)]),
            Ty::Result(a, b) => ("`Result[T, E]`", vec![("T".into(), a), ("E".into(), b)]),
            Ty::Tuple(ts) => ("a tuple", ts.iter().enumerate().map(|(i, x)| (format!(".{i}"), x)).collect()),
            Ty::Named(n, args) if n == "Set" => ("`Set[T]`", args.iter().map(|a| ("T".into(), a)).collect()),
            // The other types say themselves which field fails, or have an impl with bounds.
            Ty::Named(n, _) if tr.name != "Eq" => {
                let info = self.impls.get(&(tr.name.clone(), n.clone()))?;
                let mut map = Vec::new();
                bind_params(&info.self_ty, t, &mut map);
                let (g, x) = map.iter().find(|(g, x)| info.generics.params.iter().any(|(p, bs)| p == g && bs.iter().any(|b| b.name == tr.name)) && self.why_not(x, &tr.name).is_some())?;
                return Some((Step { of: format!("`{}`", info.self_ty), tr: tr.clone(), part: g.clone(), bound: tr.clone() }, x.clone()));
            }
            _ => return None,
        };
        let (part, x) = parts.into_iter().find(|(_, x)| self.why_not(x, &tr.name).is_some())?;
        Some((Step { of: of.into(), tr: tr.clone(), part, bound: tr.clone() }, x.clone()))
    }
}
