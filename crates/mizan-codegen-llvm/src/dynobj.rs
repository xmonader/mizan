//! `dyn Trait` values in the LLVM backend (docs/dyn.md). The value is the runtime's `T_DYN` box
//! (`mz_dyn`), so display, equality and freeing are the C backend's. The vtable is an IR constant
//! laid out as the runtime's `MzVt` (type name, entry array); each entry is an IR function
//! `void (ptr out, ptr argv, ptr site)` that calls one method instance with its own (possibly
//! unboxed) signature. Those entries are only ever called from IR, so no C ABI is involved.
use super::*;
use mizan_check::TraitTy;

impl<'a> Gen<'a> {
    fn dyn_shims(&mut self) {
        self.shim("mzl_dyn", "void mzl_dyn(V *o, const MzVt *vt, V *x) { *o = mz_dyn(vt, *x); }".into(), "declare void @mzl_dyn(ptr, ptr, ptr)".into());
        self.shim("mzl_dyn_get", "void mzl_dyn_get(V *o, V *d) { *o = mz_dup(DYN(*d)->v); }".into(), "declare void @mzl_dyn_get(ptr, ptr)".into());
        self.shim("mzl_undyn", "void mzl_undyn(V *o, V *d) { *o = mz_undyn(*d); }".into(), "declare void @mzl_undyn(ptr, ptr)".into());
        self.shim("mzl_mut_dyn", "V *mzl_mut_dyn(V *p) { return mz_mut_dyn(p); }".into(), "declare ptr @mzl_mut_dyn(ptr)".into());
        self.shim("mzl_dyn_fn", "void *mzl_dyn_fn(V *d, int i) { return (void *)DYN(*d)->vt->m[i]; }".into(), "declare ptr @mzl_dyn_fn(ptr, i32)".into());
    }

    /// The vtable entry for method instance `cname` (declaration `d`): `argv[j]` points to the
    /// j-th argument, an owned `%V` (or the caller's `%V` for an `inout` parameter); the boxed
    /// result is stored at `%out`.
    fn dyn_entry(&mut self, d: &FnDecl, cname: &str) -> String {
        let name = format!("dv_{cname}");
        if !self.dyn_entries.insert(name.clone()) {
            return name;
        }
        let sig = self.sigs[cname].clone();
        let saved = std::mem::take(&mut self.fx);
        let mut args = Vec::new();
        if sig.ret == Rep::P {
            args.push("ptr %out".to_string());
        }
        for (j, p) in d.params.iter().enumerate() {
            let pp = self.ins(&format!("getelementptr inbounds ptr, ptr %argv, i64 {j}"));
            let aj = self.ins(&format!("load ptr, ptr {pp}"));
            if p.inout || sig.params[j] == Rep::P {
                args.push(format!("ptr {aj}"));
            } else {
                let a = self.arg(&Val::P(aj, K::Imm), sig.params[j]);
                args.push(a);
            }
        }
        args.push("ptr %site".into());
        if sig.ret == Rep::P {
            self.emit(&format!("call void @{cname}({})", args.join(", ")));
        } else {
            let r = self.ins(&format!("call {} @{cname}({})", sig.ret.ll(), args.join(", ")));
            let v = val_of(sig.ret, r);
            self.store_boxed("%out", &v);
        }
        for (j, p) in d.params.iter().enumerate() {
            if mizan_codegen_c::borrows_param(d, p) {
                let pp = self.ins(&format!("getelementptr inbounds ptr, ptr %argv, i64 {j}"));
                let aj = self.ins(&format!("load ptr, ptr {pp}"));
                self.emit(&format!("call void @mzl_drop(ptr {aj})"));
            }
        }
        self.term("ret void");
        self.func_text(&format!("define internal void @{name}(ptr %out, ptr %argv, ptr %site)"));
        self.fx = saved;
        name
    }

    /// The vtable of the impl of trait `tr` for the concrete type `t`.
    fn vtable(&mut self, tr: &TraitTy, t: &Ty, span: Span) -> String {
        let key = format!("{tr}|{t:?}");
        if let Some(v) = self.vtables.get(&key) {
            return v.clone();
        }
        let Some(td) = self.traits.get(tr.name.as_str()).copied() else {
            self.unsup("M1300", span, &format!("the trait `{tr}` as `dyn`"));
            return "@UNIT".into();
        };
        let mut entries = Vec::new();
        for m in &td.methods {
            let Some(d) = self.find_impl(t, &Some(tr.name.clone()), tr.params(), &m.name) else {
                self.unsup("M1300", span, &format!("the method `{}` for `{t}`", m.name));
                return "@UNIT".into();
            };
            let env = self.generic_env(d, &[], Some(t), tr.params());
            let c = self.inst(d, env);
            let ent = self.dyn_entry(d, &c);
            entries.push(format!("ptr @{ent}"));
        }
        let name = format!("@VT{}", self.next());
        let tname = self.cs(&t.to_string());
        let arr = if entries.is_empty() { "zeroinitializer".to_string() } else { format!("[{}]", entries.join(", ")) };
        let _ = writeln!(self.globals, "{name}_m = internal constant [{} x ptr] {arr}", entries.len());
        let _ = writeln!(self.globals, "{name} = internal constant {{ ptr, ptr }} {{ ptr {tname}, ptr {name}_m }}");
        self.vtables.insert(key, name.clone());
        name
    }

    /// Box `v` (of the concrete type `t`) as `dyn tr`.
    pub(crate) fn box_dyn(&mut self, e: &Expr, v: Val, tr: &TraitTy, t: &Ty) -> Val {
        let tr = TraitTy { name: tr.name.clone(), args: tr.args.iter().map(|t| self.ty_now(t)).collect() };
        self.dyn_shims();
        let t = self.ty_now(t);
        let vt = self.vtable(&tr, &t, e.span);
        let x = self.take(&v);
        let o = self.tmpv();
        self.emit(&format!("call void @mzl_dyn(ptr {o}, ptr {vt}, ptr {x})"));
        Val::P(o, K::Own)
    }

    /// The dispatch thunk of method `name` of trait `tr`, with the trait method's declaration
    /// (whose parameter names the checker placed the arguments by). Every parameter and the
    /// result are boxed.
    fn dyn_thunk(&mut self, tr: &str, name: &str) -> Option<(&'a FnDecl, String)> {
        let td = self.traits.get(tr).copied()?;
        let (idx, m) = td.methods.iter().enumerate().find(|(_, m)| m.name == name)?;
        let key = format!("{tr}.{name}");
        if let Some(c) = self.thunks.get(&key) {
            return Some((m, c.clone()));
        }
        self.dyn_shims();
        let c = format!("dt{}_{}_{}", self.next(), ident(tr), ident(name));
        let n = m.params.len();
        self.sigs.insert(c.clone(), Sig { params: vec![Rep::P; n], ret: Rep::P });
        let saved = std::mem::take(&mut self.fx);
        let fp = self.ins(&format!("call ptr @mzl_dyn_fn(ptr %a0, i32 {idx})"));
        // An `inout self` receiver is the value inside the caller's box, changed in place.
        let recv = if m.params[0].inout {
            self.ins("call ptr @mzl_mut_dyn(ptr %a0)")
        } else {
            let r = self.tmpv();
            let take = if mizan_codegen_c::borrows_param(m, &m.params[0]) { "mzl_dyn_get" } else { "mzl_undyn" };
            self.emit(&format!("call void @{take}(ptr {r}, ptr %a0)"));
            r
        };
        // A vtable entry takes over what it is given, so what the thunk only borrows is counted
        // again here.
        let argv = format!("%argv{}", self.next());
        let _ = writeln!(self.fx.decls, "  {argv} = alloca [{n} x ptr], align 8");
        for j in 0..n {
            let pp = self.ins(&format!("getelementptr inbounds [{n} x ptr], ptr {argv}, i64 0, i64 {j}"));
            let a = if j == 0 {
                recv.clone()
            } else if mizan_codegen_c::borrows_param(m, &m.params[j]) {
                let t = self.tmpv();
                self.copy(&format!("%a{j}"), &t);
                self.emit(&format!("call void @mzl_dup(ptr {t})"));
                t
            } else {
                format!("%a{j}")
            };
            self.emit(&format!("store ptr {a}, ptr {pp}"));
        }
        self.emit(&format!("call void {fp}(ptr %out, ptr {argv}, ptr %site)"));
        self.term("ret void");
        let ps: Vec<String> = (0..n).map(|j| format!("ptr %a{j}")).collect();
        self.func_text(&format!("define internal void @{c}(ptr %out, {}, ptr %site)", ps.join(", ")));
        self.fx = saved;
        self.thunks.insert(key, c.clone());
        Some((m, c))
    }

    /// A call of method `name` on a `dyn tr` receiver (also `T.m(x)` with `T` a `dyn` type).
    pub(crate) fn dyn_call(&mut self, e: &'a Expr, tr: &str, name: &str, recv: &'a Expr, args: &'a [Arg], is_static: bool) -> Val {
        let Some((d, c)) = self.dyn_thunk(tr, name) else {
            return self.unsup("M1300", e.span, &format!("the method `{name}` of `dyn {tr}`"));
        };
        self.call_decl(e, d, &c, if is_static { None } else { Some(recv) }, args)
    }

    /// `T.m` as a function value, with `T` a `dyn` type.
    pub(crate) fn dyn_fn_value(&mut self, e: &Expr, tr: &str, name: &str) -> Val {
        match self.dyn_thunk(tr, name) {
            Some((d, c)) => self.fn_value(d, &c),
            None => self.unsup("M1300", e.span, &format!("the method `{name}` of `dyn {tr}`")),
        }
    }
}
