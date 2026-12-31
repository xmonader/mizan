//! `dyn Trait` values in the C backend (docs/dyn.md). A coercion boxes the value with the vtable
//! of its type's impl (`mz_dyn`); a method call on a `dyn` value goes through a dispatch thunk
//! with the trait method's C signature, which unboxes the receiver and calls the vtable entry.
use super::*;
use mizan_check::TraitTy;

impl<'a> Gen<'a> {
    /// The vtable of the impl of trait `tr` for the concrete type `t`.
    fn vtable(&mut self, tr: &TraitTy, t: &Ty, span: Span) -> String {
        let key = format!("{tr}|{t:?}");
        if let Some(v) = self.vtables.get(&key) {
            return v.clone();
        }
        let Some(td) = self.traits.get(tr.name.as_str()).copied() else {
            self.unsup("M1009", span, &format!("the trait `{tr}` as `dyn`"));
            return "MZ_NO_VTABLE".into();
        };
        let mut entries = Vec::new();
        for m in &td.methods {
            let Some(d) = self.find_impl(t, &Some(tr.name.clone()), tr.params(), &m.name) else {
                self.unsup("M1009", span, &format!("the method `{}` for `{t}`", m.name));
                return "MZ_NO_VTABLE".into();
            };
            let env = self.generic_env(d, &[], Some(t), tr.params());
            let c = self.inst(d, env);
            entries.push(format!("(MzAnyFn){}", self.boxed_entry(m, d, &c)));
        }
        if entries.is_empty() {
            entries.push("(MzAnyFn)0".into());
        }
        // Not a number from `next`, which counts within one C function.
        let name = names::unique(&mut self.symbols, format!("mz_vt_{}", ident(&format!("{tr}__{t}"))));
        let _ = writeln!(self.globals, "static const MzAnyFn {name}_m[] = {{{}}};", entries.join(", "));
        let _ = writeln!(self.globals, "static const MzVt {name} = {{{}, {name}_m}};", cstr(&t.to_string()));
        self.vtables.insert(key, name.clone());
        name
    }

    /// The function a vtable holds for the instance `c` of trait method `m`: one that takes and
    /// gives `V`s, as the dispatch thunk expects, whatever crosses unboxed in `c`; the thunk hands
    /// over its arguments, so those `c` (declared by `d`) borrows are released here.
    fn boxed_entry(&mut self, m: &FnDecl, d: &FnDecl, c: &str) -> String {
        let lent: Vec<usize> = (0..d.params.len()).filter(|&i| borrows_param(d, &d.params[i])).collect();
        if lent.is_empty() && !self.sigs.get(c).is_some_and(|s| s.ret.is_some() || s.params.iter().any(Option::is_some)) {
            return c.to_string();
        }
        let w = format!("vb_{c}");
        if self.fvs.contains_key(&w) {
            return w;
        }
        let args: Vec<String> = (0..m.params.len()).map(|i| format!("a{i}")).collect();
        let sig = Self::sig(m, &w, &Sig::default(), None);
        let _ = writeln!(self.protos, "{sig};");
        let drops: String = lent.iter().map(|i| format!("mz_drop(a{i}); ")).collect();
        let _ = writeln!(self.bodies, "{sig} {{ V r = {}; {drops}return r; }}", self.call_expr(c, &args, "site"));
        self.fvs.insert(w.clone(), String::new());
        w
    }

    /// Box the value of `e` (its concrete type is in the checker's `dyn_coerce`) as `dyn Trait`.
    pub(crate) fn box_dyn(&mut self, e: &Expr, v: CV, tr: &TraitTy, t: &Ty) -> CV {
        let t = self.ty_now(t);
        let tr = TraitTy { name: tr.name.clone(), args: tr.args.iter().map(|t| self.ty_now(t)).collect() };
        let vt = self.vtable(&tr, &t, e.span);
        let tv = self.take(&v);
        let r = self.tmp();
        self.emit(&format!("{r} = mz_dyn(&{vt}, {tv});"));
        CV { c: r, k: K::Own }
    }

    /// The dispatch thunk of method `name` of trait `tr`, with the trait method's declaration
    /// (whose parameter names the checker placed the arguments by).
    pub(crate) fn dyn_thunk(&mut self, tr: &str, name: &str) -> Option<(&'a FnDecl, String)> {
        let td = self.traits.get(tr).copied()?;
        let (idx, m) = td.methods.iter().enumerate().find(|(_, m)| m.name == name)?;
        let key = format!("{tr}.{name}");
        if let Some(c) = self.thunks.get(&key) {
            return Some((m, c.clone()));
        }
        let c = names::unique(&mut self.symbols, format!("dt_{}_{}", ident(tr), ident(name)));
        let sig = Self::sig(m, &c, &Sig::default(), None);
        let mut ps: Vec<&str> = m.params.iter().map(|p| if p.inout { "V *" } else { "V" }).collect();
        ps.push("const char *");
        // An `inout self` receiver is the value inside the caller's box, changed in place.
        let lent = m.params[0].inout;
        let a0 = if lent { "*a0" } else { "a0" };
        // A vtable entry takes over what it is given, so what the thunk only borrows is counted
        // again here.
        let mut args: Vec<String> = (m.params.iter().enumerate())
            .map(|(i, p)| match (i, borrows_param(m, p)) {
                (0, _) if lent => "mz_mut_dyn(a0)".into(),
                (0, true) => "mz_dup(DYN(a0)->v)".into(),
                (0, false) => "mz_undyn(a0)".into(),
                (_, true) => format!("mz_dup(a{i})"),
                (_, false) => format!("a{i}"),
            })
            .collect();
        args.push("site".into());
        let _ = writeln!(self.protos, "{sig};");
        let _ = writeln!(
            self.bodies,
            "{sig} {{\n    MzAnyFn fp = DYN({a0})->vt->m[{idx}];\n    return ((V (*)({}))fp)({});\n}}",
            ps.join(", "),
            args.join(", ")
        );
        self.thunks.insert(key, c.clone());
        Some((m, c))
    }

    /// A call of method `name` on a `dyn tr` receiver (also `T.m(x)` with `T` a `dyn` type).
    pub(crate) fn dyn_call(&mut self, e: &'a Expr, tr: &str, name: &str, recv: &'a Expr, args: &'a [Arg], is_static: bool) -> CV {
        let Some((d, c)) = self.dyn_thunk(tr, name) else {
            return self.unsup("M1009", e.span, &format!("the method `{name}` of `dyn {tr}`"));
        };
        self.call_decl(e, d, &c, if is_static { None } else { Some(recv) }, args)
    }

    /// `T.m` as a function value, with `T` a `dyn` type.
    pub(crate) fn dyn_fn_value(&mut self, e: &Expr, tr: &str, name: &str) -> CV {
        match self.dyn_thunk(tr, name) {
            Some((d, c)) => self.fn_value(d, &c),
            None => self.unsup("M1009", e.span, &format!("the method `{name}` of `dyn {tr}`")),
        }
    }
}
