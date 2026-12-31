//! M0724 behind type parameters: `fn wrap[T](x: T) -> dyn Show = W(x: x)` is fine for an `Int` and
//! hides the authority of an `Out`. Whether it does shows only at the calls, so the instances that a
//! program uses are followed from the functions without type parameters.
use super::*;

/// A function, the types its type parameters stand for, and where concrete code first led to it.
type Instance<'a> = (&'a FnDecl, Vec<(String, Ty)>, Option<Span>);

#[derive(Default)]
struct Program<'a> {
    fns: HashMap<&'a str, &'a FnDecl>,
    /// By outer type, trait with its arguments, and name.
    methods: HashMap<(String, String, &'a str), (&'a ImplDecl, &'a FnDecl)>,
}

impl Ck<'_> {
    pub(super) fn check_boxed_params(&mut self, modules: &[Module], out: &CheckOutput) {
        let open = |t: &Ty| t.any(&|x| matches!(x, Ty::Param(_)));
        if !out.ann.dyn_coerce.values().any(|(_, t)| open(t)) {
            return;
        }
        let mut p = Program::default();
        let mut todo: Vec<Instance> = Vec::new();
        for it in modules.iter().flat_map(|m| &m.items) {
            match &it.kind {
                ItemKind::Fn(f) => {
                    p.fns.insert(&f.name, f);
                }
                ItemKind::Impl(im) => {
                    let TypeKind::Named(tn, _) = &im.target.kind else { continue };
                    let key = crate::impl_trait_key(im);
                    p.methods.extend(im.methods.iter().map(|f| ((tn.clone(), key.clone(), f.name.as_str()), (im, f))));
                }
                _ => {}
            }
        }
        for it in modules.iter().flat_map(|m| &m.items) {
            let own: &[FnDecl] = match &it.kind {
                ItemKind::Fn(f) => std::slice::from_ref(f),
                ItemKind::Impl(im) if im.generics.is_empty() => &im.methods,
                ItemKind::Actor(a) => &a.handlers,
                ItemKind::Test(t) => {
                    self.boxed_in(&t.body, &[], None, out, &p, &mut todo);
                    &[]
                }
                _ => &[],
            };
            todo.extend(own.iter().filter(|f| f.generics.is_empty()).map(|f| (f, Vec::new(), None)));
        }
        let mut seen = HashSet::new();
        while let Some((f, env, from)) = todo.pop() {
            let key = env.iter().map(|(n, t)| format!("{n}={t};")).collect::<String>();
            // Types that grow with every call never end; the back ends refuse such programs.
            let Some(body) = f.body.as_ref().filter(|_| key.len() < 4000) else { continue };
            if seen.insert((f as *const FnDecl, key)) {
                self.boxed_in(body, &env, from, out, &p, &mut todo);
            }
        }
    }

    /// The coercions and calls in `body`, a part of a function whose type parameters are `env`.
    fn boxed_in<'p>(&mut self, body: &Expr, env: &[(String, Ty)], from: Option<Span>, out: &CheckOutput, p: &Program<'p>, todo: &mut Vec<Instance<'p>>) {
        let mut go = |t: Ty, tr: Option<&String>, args: &[Ty], name: &str, targs: &[Ty], at: Span| {
            let Some(key) = t.outer() else { return };
            let trk = tr.map(|n| out.traits.key(n, args, &t)).unwrap_or_default();
            if let Some((im, d)) = p.methods.get(&(key, trk, name)) {
                todo.push((d, out.type_env(Some(im), Some(&t), args, d, targs), Some(at)));
            }
        };
        let sub = |ts: &[Ty]| ts.iter().map(|t| t.subst(env)).collect::<Vec<_>>();
        let mut calls = Vec::new();
        let mut errors = Vec::new();
        visit(body, &mut |x| {
            let at = from.unwrap_or(x.span);
            if let Some((tr, t)) = out.ann.dyn_coerce.get(&x.id) {
                let t = t.subst(env);
                if from.is_some() && self.contains_cap(&t) {
                    errors.push((at, format!("this call makes a `dyn {}` value of `{t}`, which holds a capability, and `dyn` types do not show what authority they carry", tr.subst(env))));
                }
                let args: Vec<Ty> = sub(tr.params());
                for m in self.traits.get(&tr.name).map(|i| &i.decl.methods).into_iter().flatten() {
                    go(t.clone(), Some(&tr.name), &args, &m.name, &[], at);
                }
            }
            match out.ann.res.get(&x.id) {
                Some(Res::Fn { name, targs }) if !targs.is_empty() => calls.push((name, sub(targs), at)),
                Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => go(self_ty.subst(env), trait_name.as_ref(), &sub(trait_args), name, &sub(targs), at),
                _ => {}
            }
        });
        for (name, targs, at) in calls {
            if let Some(d) = p.fns.get(name.as_str()) {
                todo.push((d, out.type_env(None, None, &[], d, &targs), Some(at)));
            }
        }
        for (at, msg) in errors {
            if !self.diags.iter().any(|d| d.span == at && d.code == "M0724") {
                self.err("M0724", at, msg);
            }
        }
    }
}
