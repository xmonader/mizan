//! The code behind the `struct` and `callback` declarations of `foreign` blocks (docs/ffi.md):
//! after loading, each is rewritten into plain items. A struct becomes a resource record that
//! owns zeroed memory, with accessor methods over foreign functions that only read and write that
//! memory ([`MemOp`]); the backends implement those, and everything else is ordinary Mizan.
use crate::ffi::{CType, MAX_CALLBACK_FLOATS, MAX_CALLBACK_INTS};
use mizan_syntax::ast::*;
use mizan_syntax::lexer::{self, Tok};
use mizan_syntax::{Diagnostic, Span};
use std::collections::HashMap;
use std::sync::Arc;

/// Names of the functions that pass structs by value are this after the name in the source.
pub const BY_VALUE: &str = "__byvalue";

/// The largest struct that may be passed or returned by value.
const MAX_BY_VALUE: u64 = 16;

/// Replace every `struct` and `callback` declaration of `mods`, and rewrite the foreign functions
/// that use them.
pub(crate) fn expand(mods: &mut [Module], next_id: &mut u32, diags: &mut Vec<Diagnostic>) {
    let mut structs: HashMap<String, CStruct> = HashMap::new();
    let mut callbacks: HashMap<String, CCallback> = HashMap::new();
    // The C symbol of each foreign function, for `user_data f(x)`.
    let mut symbols: HashMap<String, (String, String)> = HashMap::new();
    for m in mods.iter() {
        for it in &m.items {
            match &it.kind {
                ItemKind::Record(r) => match r.c.as_deref() {
                    Some(CDecl::Struct(s)) => {
                        structs.insert(r.name.clone(), CStruct { name: r.name.clone(), ..s.clone() });
                    }
                    Some(CDecl::Callback(c)) => {
                        callbacks.insert(r.name.clone(), CCallback { name: r.name.clone(), ..c.clone() });
                    }
                    None => {}
                },
                ItemKind::Fn(f) => {
                    if let Some(lib) = &f.foreign {
                        symbols.insert(crate::names::plain(&f.name).to_string(), (lib.clone(), f.c_symbol().to_string()));
                    }
                }
                _ => {}
            }
        }
    }
    if structs.is_empty() && callbacks.is_empty() {
        return;
    }
    let mut done: HashMap<String, Arc<CStruct>> = HashMap::new();
    let mut names: Vec<&String> = structs.keys().collect();
    names.sort();
    for n in names {
        resolve(n, &structs, &mut done, &mut Vec::new(), diags);
    }
    let callbacks: HashMap<String, Arc<CCallback>> = callbacks
        .into_iter()
        .map(|(n, mut c)| {
            check_callback(&c, diags);
            if let Some((Some(f), x)) = c.user_data.clone() {
                match symbols.get(crate::names::plain(&f)) {
                    Some((lib, sym)) => {
                        c.user_data = Some((Some(sym.clone()), x));
                        c.getter_lib.clone_from(lib);
                    }
                    None => diags.push(error(c.span, format!("`user_data {f}(..)` of callback `{n}` names no foreign function"))),
                }
            }
            (n, Arc::new(c))
        })
        .collect();
    if !diags.is_empty() {
        return;
    }
    let mut g = Gen { structs: done, callbacks, next_id, diags };
    for m in mods.iter_mut() {
        let mut items = Vec::with_capacity(m.items.len());
        for mut it in std::mem::take(&mut m.items) {
            match &mut it.kind {
                ItemKind::Record(r) if r.c.is_some() => match r.c.as_deref() {
                    Some(CDecl::Struct(_)) => g.structure(&r.name.clone(), it.is_pub, &mut items),
                    _ => g.kept(&r.name.clone(), it.is_pub, &mut items),
                },
                ItemKind::Fn(f) if f.foreign.is_some() => {
                    if let Some(wrapper) = g.signature(f) {
                        items.push(Item { kind: ItemKind::Fn(wrapper), is_pub: it.is_pub, span: it.span });
                        it.is_pub = false;
                    }
                    items.push(it);
                }
                _ => items.push(it),
            }
        }
        m.items = items;
    }
}

fn error(span: Span, message: String) -> Diagnostic {
    Diagnostic::new("M0129", span, message)
}

/// Fill in the nested structs of `name`.
fn resolve(name: &str, structs: &HashMap<String, CStruct>, done: &mut HashMap<String, Arc<CStruct>>, open: &mut Vec<String>, diags: &mut Vec<Diagnostic>) -> Option<Arc<CStruct>> {
    if let Some(s) = done.get(name) {
        return Some(s.clone());
    }
    let mut s = structs.get(name)?.clone();
    if open.iter().any(|o| o == name) {
        diags.push(error(s.span, format!("struct `{}` contains itself; a field that points to it is a `Ptr[{}]`", crate::names::plain(name), crate::names::plain(name))));
        return None;
    }
    open.push(name.to_string());
    if s.fields.is_empty() {
        diags.push(error(s.span, format!("struct `{}` has no field; an opaque type is a `Ptr[Unit]`", crate::names::plain(name))));
    }
    for f in &mut s.fields {
        if let TypeKind::Named(n, args) = &f.ty.kind {
            if args.is_empty() && structs.contains_key(n) {
                f.nested = resolve(n, structs, done, open, diags);
                continue;
            }
        }
        if !matches!(CType::of(Some(&f.ty)), Some(t) if t.is_integer() || t.is_float() || t == CType::Ptr) {
            diags.push(error(f.ty.span, format!("field `{}` must have a C number type, `Ptr[T]`, a `struct` of a `foreign` block, or an array of these", f.name)));
        }
    }
    open.pop();
    let s = Arc::new(s);
    done.insert(name.to_string(), s.clone());
    Some(s)
}

fn check_callback(c: &CCallback, diags: &mut Vec<Diagnostic>) {
    let name = crate::names::plain(&c.name);
    let (mut ints, mut floats) = (0, 0);
    for p in &c.params {
        match CType::of(Some(&p.ty)) {
            Some(t) if t.is_float() && p.len.is_none() => floats += 1,
            Some(t) if (t.is_integer() || t == CType::Ptr || matches!(t, CType::Str { .. })) && p.len.is_none() => ints += 1,
            _ => diags.push(error(p.ty.span, format!("parameter `{}` of callback `{name}` must have a C number type, `Ptr[T]`, `CStr` or `Option[CStr]`", p.name))),
        }
    }
    if ints > MAX_CALLBACK_INTS || floats > MAX_CALLBACK_FLOATS {
        diags.push(error(c.span, format!("callback `{name}` takes too many parameters; at most {MAX_CALLBACK_INTS} integer or pointer and {MAX_CALLBACK_FLOATS} floating ones are supported")));
    }
    if let Some(r) = &c.ret {
        if !matches!(CType::of(Some(r)), Some(t) if t.is_integer() || t.is_float() || matches!(t, CType::Ptr | CType::Unit)) {
            diags.push(error(r.span, format!("callback `{name}` must return a C number type, `Ptr[T]` or nothing: C could keep a string or a buffer after it is freed")));
        }
    }
    if let Some((f, x)) = &c.user_data {
        match c.params.iter().find(|p| p.name == *x) {
            None => diags.push(error(c.span, format!("`user_data` of callback `{name}` names no parameter `{x}`"))),
            Some(p) if f.is_none() && CType::of(Some(&p.ty)) != Some(CType::Ptr) => diags.push(error(p.ty.span, format!("`user_data {x}`: the parameter is the `void *`, so it must be a `Ptr`"))),
            Some(_) => {}
        }
    }
}

fn named(name: &str, args: Vec<TypeExpr>, span: Span) -> TypeExpr {
    TypeExpr { kind: TypeKind::Named(name.to_string(), args), span }
}

/// The Mizan type of a value of the C type `t`.
fn mizan_type(t: &TypeExpr) -> TypeExpr {
    let span = t.span;
    match CType::of(Some(t)) {
        Some(CType::Int | CType::UInt | CType::Long | CType::Size | CType::Char) => named("Int", Vec::new(), span),
        Some(CType::Float | CType::Double) => named("Float64", Vec::new(), span),
        Some(CType::Str { nullable: false }) => named("String", Vec::new(), span),
        Some(CType::Str { nullable: true }) => named("Option", vec![named("String", Vec::new(), span)], span),
        Some(CType::Unit) => named("Unit", Vec::new(), span),
        _ => t.clone(),
    }
}

/// The Mizan type of the closure for callback `c`.
pub fn closure_type(c: &CCallback, span: Span) -> TypeExpr {
    let state = c.user_data.as_ref().filter(|u| u.0.is_none()).map(|u| u.1.as_str());
    let params = c.params.iter().filter(|p| Some(p.name.as_str()) != state).map(|p| mizan_type(&p.ty)).collect();
    let ret = c.ret.as_ref().map_or_else(|| TypeExpr { kind: TypeKind::Tuple(Vec::new()), span }, mizan_type);
    TypeExpr { kind: TypeKind::Fn(params, Box::new(ret)), span }
}

/// Source that is parsed into generated items. Identifiers that start with a key of `names` get
/// its value in its place, and the types written as a key of `types` become the type.
struct Template {
    text: String,
    names: Vec<(&'static str, String)>,
    types: Vec<TypeExpr>,
}

impl Template {
    fn new(names: Vec<(&'static str, String)>) -> Template {
        Template { text: String::new(), names, types: Vec::new() }
    }

    /// A placeholder for `t`.
    fn ty(&mut self, t: TypeExpr) -> String {
        self.types.push(t);
        format!("Zty{}", self.types.len() - 1)
    }

    fn parse(self, span: Span, next_id: &mut u32) -> Vec<Item> {
        let (mut toks, mut diags) = lexer::lex(span.file, &self.text);
        for t in &mut toks {
            t.span = span;
            if let Tok::Ident(n) = &mut t.tok {
                if let Some((k, v)) = self.names.iter().find(|(k, _)| n.starts_with(k)) {
                    *n = format!("{v}{}", &n[k.len()..]);
                }
            }
        }
        let mut p = mizan_syntax::parser::Parser::new(toks, *next_id);
        let m = p.parse_module();
        *next_id = p.next_id;
        diags.extend(p.diags);
        assert!(diags.is_empty(), "generated FFI code does not parse: {diags:?}\n{}", self.text);
        let mut items = m.items;
        for it in &mut items {
            match &mut it.kind {
                ItemKind::Fn(f) => self.function(f),
                ItemKind::Impl(im) => im.methods.iter_mut().for_each(|f| self.function(f)),
                ItemKind::Record(r) => r.fields.iter_mut().for_each(|f| self.replace(&mut f.ty)),
                _ => {}
            }
        }
        items
    }

    fn function(&self, f: &mut FnDecl) {
        f.params.iter_mut().filter_map(|p| p.ty.as_mut()).chain(f.ret.as_mut()).for_each(|t| self.replace(t));
        if let Some(sig) = &mut f.cabi {
            sig.params.iter_mut().map(|p| &mut p.ty).chain(sig.ret.as_mut()).for_each(|t| self.replace(t));
        }
    }

    fn replace(&self, t: &mut TypeExpr) {
        match &mut t.kind {
            TypeKind::Named(n, args) => match n.strip_prefix("Zty").and_then(|i| i.parse::<usize>().ok()) {
                Some(i) => *t = self.types[i].clone(),
                None => args.iter_mut().for_each(|t| self.replace(t)),
            },
            TypeKind::Tuple(ts) => ts.iter_mut().for_each(|t| self.replace(t)),
            TypeKind::Fn(ps, r) => ps.iter_mut().chain([&mut **r]).for_each(|t| self.replace(t)),
            TypeKind::Dyn(_) | TypeKind::Macro(_) => {}
        }
    }
}

struct Gen<'a> {
    structs: HashMap<String, Arc<CStruct>>,
    callbacks: HashMap<String, Arc<CCallback>>,
    next_id: &'a mut u32,
    diags: &'a mut Vec<Diagnostic>,
}

impl Gen<'_> {
    /// The record of struct `name`, its accessors and the foreign functions behind them.
    fn structure(&mut self, name: &str, is_pub: bool, out: &mut Vec<Item>) {
        let Some(s) = self.structs.get(name).cloned() else { return };
        let span = s.span;
        let mut t = Template::new(vec![("Zs", name.to_string())]);
        let ptr = t.ty(named("Ptr", vec![named(name, Vec::new(), span)], span));
        let raw = |n: &str| named(n, Vec::new(), span);
        let unit_ptr = t.ty(named("Ptr", vec![raw("Unit")], span));
        let mut ops = Vec::new();
        let mut decls = String::new();
        let mut methods = String::new();
        // A foreign function `Zs<suffix>` that does `kind`.
        let mut op = |suffix: &str, rest: &str, kind: MemKind| {
            decls += &format!("  fn Zs{suffix}{rest}\n");
            ops.push((suffix.to_string(), kind));
        };
        op("__new", &format!("() -> {ptr}"), MemKind::New);
        op("__free", &format!("(p: {ptr})"), MemKind::Free);
        op("__size", "() -> CSize", MemKind::Size);
        for (i, f) in s.fields.iter().enumerate() {
            let x = &f.name;
            let (index, at, pass) = match f.len {
                Some(_) => (", i: CSize", ", i: Int", ", i: i"),
                None => ("", "", ""),
            };
            if f.nested.is_none() {
                let c = t.ty(f.ty.clone());
                let m = t.ty(mizan_type(&f.ty));
                op(&format!("_{x}"), &format!("(p: {ptr}{index}) -> {c}"), MemKind::Get(i));
                op(&format!("_set_{x}"), &format!("(p: {ptr}{index}, v: {c})"), MemKind::Set(i));
                methods += &format!("  fn {x}(self{at}) -> {m} = Zs_{x}(self.c_mem{pass})\n");
                methods += &format!("  fn set_{x}(inout self{at}, v: {m}) -> Unit = Zs_set_{x}(self.c_mem{pass}, v: v)\n");
                // The same through a pointer that C gave.
                let at = if f.len.is_some() { ", i: Int" } else { "" };
                methods += &format!("  fn {x}_at(p: {ptr}{at}) -> {m} = Zs_{x}(p{pass})\n");
                methods += &format!("  fn set_{x}_at(p: {ptr}{at}, v: {m}) -> Unit = Zs_set_{x}(p{pass}, v: v)\n");
            }
            if f.nested.is_some() || f.len.is_some() {
                let target = match &f.nested {
                    Some(n) => t.ty(named("Ptr", vec![raw(&n.name)], span)),
                    None => unit_ptr.clone(),
                };
                op(&format!("_{x}_ptr"), &format!("(p: {ptr}{index}) -> {target}"), MemKind::Addr(i));
                let at = if f.len.is_some() { ", i: Int = 0" } else { "" };
                methods += &format!("  fn {x}_ptr(self{at}) -> {target} = Zs_{x}_ptr(self.c_mem{pass})\n");
                methods += &format!("  fn {x}_ptr_at(p: {ptr}{at}) -> {target} = Zs_{x}_ptr(p{pass})\n");
            }
            if f.len.is_none() && is_byte_pointer(&f.ty) {
                op(&format!("__set_bytes_{x}"), &format!("(p: {ptr}, data: CBytes, n: CSize = len(data))"), MemKind::SetBytes(i));
                op(&format!("__set_buffer_{x}"), &format!("(p: {ptr}, n: CSize)"), MemKind::SetBuffer(i));
                op(&format!("__buffer_{x}"), &format!("(p: {ptr}, n: CSize) -> {unit_ptr}"), MemKind::Buffer(i));
                methods += &format!("  fn set_{x}_bytes(inout self, data: Bytes) -> Unit = Zs__set_bytes_{x}(self.c_mem, data: data)\n");
                methods += &format!("  fn set_{x}_buffer(inout self, size: Int) -> Unit = Zs__set_buffer_{x}(self.c_mem, n: size)\n");
                methods += &format!("  fn {x}_bytes(self, n: Int) -> Bytes = Zs__buffer_{x}(self.c_mem, n: n).copy_bytes(n)\n");
            }
        }
        t.text = format!(
            "foreign \"C\" lib \"mizan\" {{\n{decls}}}\nresource record Zs {{\n  c_mem: {ptr}\n  drop {{\n    Zs__free(c_mem)\n  }}\n}}\nimpl Zs {{\n  fn new() -> Zs = Zs(c_mem: Zs__new())\n  fn size() -> Int = Zs__size()\n  fn ptr(self) -> {ptr} = self.c_mem\n{methods}}}\n"
        );
        let mut items = t.parse(span, self.next_id);
        for it in &mut items {
            match &mut it.kind {
                ItemKind::Fn(f) => {
                    let kind = ops.iter().find(|o| f.name == format!("{name}{}", o.0)).map(|o| o.1);
                    if let (Some(kind), Some(sig)) = (kind, &mut f.cabi) {
                        sig.memory = Some(Box::new(MemOp::Struct { of: s.clone(), kind }));
                    }
                }
                ItemKind::Record(r) => {
                    r.c = None;
                    it.is_pub = is_pub;
                }
                ItemKind::Impl(im) if is_pub => im.methods.iter_mut().for_each(publish),
                _ => {}
            }
        }
        out.append(&mut items);
    }

    /// The resource that keeps a closure for callback `name`, if C can hand it back.
    fn kept(&mut self, name: &str, is_pub: bool, out: &mut Vec<Item>) {
        let Some(c) = self.callbacks.get(name).cloned() else { return };
        if c.user_data.is_none() {
            return;
        }
        let span = c.span;
        let mut t = Template::new(vec![("Zs", name.to_string())]);
        let closure = t.ty(closure_type(&c, span));
        let state = t.ty(named("Ptr", vec![named("Unit", Vec::new(), span)], span));
        t.text = format!(
            "foreign \"C\" lib \"mizan\" {{\n  fn Zs__keep(f: {closure}) -> {state}\n  fn Zs__release(p: {state})\n}}\nresource record Zs {{\n  c_mem: {state}\n  drop {{\n    Zs__release(c_mem)\n  }}\n}}\nimpl Zs {{\n  fn keep(f: {closure}) -> Zs = Zs(c_mem: Zs__keep(f))\n  fn state(self) -> {state} = self.c_mem\n}}\n"
        );
        let mut items = t.parse(span, self.next_id);
        for it in &mut items {
            match &mut it.kind {
                ItemKind::Fn(f) => {
                    let keep = f.name.ends_with("__keep");
                    if let Some(sig) = &mut f.cabi {
                        sig.memory = Some(Box::new(if keep { MemOp::Keep(c.clone()) } else { MemOp::Release(c.clone()) }));
                        if keep {
                            sig.params[0].shape = CShape::Callback(c.clone());
                        }
                    }
                }
                ItemKind::Record(r) => {
                    r.c = None;
                    it.is_pub = is_pub;
                }
                ItemKind::Impl(im) if is_pub => im.methods.iter_mut().for_each(publish),
                _ => {}
            }
        }
        out.append(&mut items);
    }

    /// The struct that `t` names: a type that stands for a struct by value.
    fn by_value(&mut self, t: &TypeExpr) -> Option<Arc<CStruct>> {
        let TypeKind::Named(n, args) = &t.kind else { return None };
        let s = self.structs.get(n).filter(|_| args.is_empty())?.clone();
        let size = crate::ffi::layout(&s, 8, 8).size;
        if size > MAX_BY_VALUE {
            self.diags.push(
                error(t.span, format!("struct `{}` has {size} bytes; only structs of up to {MAX_BY_VALUE} bytes are passed by value", crate::names::plain(n)))
                    .with_note("when C takes a pointer to it, write `Ptr[..]` and pass `.ptr()`"),
            );
        }
        Some(s)
    }

    /// Give each parameter of the foreign function `f` that is a callback or a struct by value its
    /// shape. With structs by value, `f` is renamed to take pointers, and the function returned
    /// has its name and takes the structs.
    fn signature(&mut self, f: &mut FnDecl) -> Option<FnDecl> {
        let mut sig = f.cabi.take()?;
        let mut by_value = Vec::new();
        for p in &mut sig.params {
            let TypeKind::Named(n, args) = &p.ty.kind else { continue };
            let kept = match (n.as_str(), args.as_slice()) {
                ("Kept", [TypeExpr { kind: TypeKind::Named(c, _), .. }]) => Some(c.clone()),
                _ => None,
            };
            let mizan = if let Some(c) = self.callbacks.get(n).cloned() {
                p.shape = CShape::Callback(c.clone());
                Some(closure_type(&c, p.ty.span))
            } else if let Some(c) = kept {
                match self.callbacks.get(&c).cloned() {
                    Some(cb) if cb.user_data.is_some() => {
                        p.shape = CShape::Kept(cb);
                        Some(named(&c, Vec::new(), p.ty.span))
                    }
                    _ => {
                        self.diags.push(error(p.ty.span, format!("`Kept[{c}]` needs a `callback {c}(..)` with `user_data`, which says how it finds its closure")));
                        None
                    }
                }
            } else if let Some(s) = self.by_value(&p.ty) {
                p.shape = CShape::ByValue(s.clone());
                by_value.push(p.name.clone());
                Some(named("Ptr", vec![named(&s.name, Vec::new(), p.ty.span)], p.ty.span))
            } else {
                None
            };
            if let Some(t) = mizan {
                if p.source != CSource::Arg(0) && !matches!(p.source, CSource::Arg(_)) {
                    self.diags.push(error(p.span, format!("`{}` cannot be `out` or a length: a callback or a struct by value is an argument", p.name)));
                }
                if let CSource::Arg(i) = p.source {
                    if let Some(x) = f.params.get_mut(i) {
                        x.ty = Some(t.clone());
                    }
                }
                p.ty = t;
            }
        }
        let result = sig.ret.clone().and_then(|t| self.by_value(&t));
        if result.is_none() && by_value.is_empty() {
            f.cabi = Some(sig);
            return None;
        }
        Some(self.wrapper(f, sig, result, &by_value))
    }

    /// `name(a: S) -> R` over `name__byvalue(out: Ptr[R], a: Ptr[S])`.
    fn wrapper(&mut self, f: &mut FnDecl, mut sig: Box<CSig>, result: Option<Arc<CStruct>>, by_value: &[String]) -> FnDecl {
        let span = f.name_span;
        let name = f.name.clone();
        let mut t = Template::new(vec![("Zf", name.clone()), ("Zs", result.as_ref().map_or_else(String::new, |s| s.name.clone()))]);
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| {
                let ty = p.ty.clone().unwrap_or_else(|| named("Unit", Vec::new(), span));
                // The wrapper takes the struct, the foreign function its address.
                let ty = match (&ty.kind, by_value.contains(&p.name)) {
                    (TypeKind::Named(_, args), true) => args[0].clone(),
                    _ => ty,
                };
                format!("{}: {}", p.name, t.ty(ty))
            })
            .collect();
        // The arguments after the first are named, as in any call.
        let first_is_result = result.is_some();
        let args: Vec<String> = f
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let v = if by_value.contains(&p.name) { format!("{}.ptr()", p.name) } else { p.name.clone() };
                if i == 0 && !first_is_result { v } else { format!("{}: {v}", p.name) }
            })
            .collect();
        let outs = sig.params.iter().filter(|p| p.source == CSource::Out).count();
        let ret = f.ret.clone().unwrap_or_else(|| named("Unit", Vec::new(), span));
        let (ret, body) = match &result {
            None => (ret, format!("Zf{BY_VALUE}({})", args.join(", "))),
            Some(s) => {
                let own = named(&s.name, Vec::new(), span);
                let call = format!("Zf{BY_VALUE}({})", std::iter::once("zr__.ptr()".to_string()).chain(args).collect::<Vec<_>>().join(", "));
                let outs: Vec<String> = (0..outs).map(|i| format!("zo{i}__")).collect();
                let body = match outs.as_slice() {
                    [] => format!("  {call}\n  zr__"),
                    [o] => format!("  let {o} = {call}\n  (zr__, {o})"),
                    many => format!("  let ({}) = {call}\n  (zr__, {})", many.join(", "), many.join(", ")),
                };
                // The result of the C function comes first, then what it writes through `out`.
                let ret = if outs.is_empty() {
                    own
                } else {
                    let written = sig.params.iter().filter(|p| p.source == CSource::Out).map(|p| p.ty.clone());
                    TypeExpr { kind: TypeKind::Tuple(std::iter::once(own).chain(written).collect()), span }
                };
                (ret, format!("  let zr__ = Zs.new()\n{body}"))
            }
        };
        let ret = t.ty(ret);
        t.text = format!("fn Zf({}) -> {ret} {{\n{body}\n}}\n", params.join(", "));
        let mut items = t.parse(span, self.next_id);
        let Some(Item { kind: ItemKind::Fn(mut wrapper), .. }) = items.pop() else { unreachable!("one function") };
        wrapper.is_pub = f.is_pub;
        wrapper.requires = std::mem::take(&mut f.requires);
        wrapper.ensures = std::mem::take(&mut f.ensures);

        // The foreign function: its C symbol, pointers for structs, the result first.
        f.symbol = Some(f.c_symbol().to_string());
        f.name = format!("{name}{BY_VALUE}");
        f.is_pub = false;
        if let Some(s) = result {
            let ptr = named("Ptr", vec![named(&s.name, Vec::new(), span)], span);
            for p in &mut sig.params {
                if let CSource::Arg(i) | CSource::Len(i) = &mut p.source {
                    *i += 1;
                }
            }
            let out = CParam { name: "result".into(), span, ty: ptr.clone(), source: CSource::Arg(0), shape: CShape::Result(s) };
            sig.params.insert(0, out);
            if let Some(v) = &mut sig.variadic {
                *v += 1;
            }
            f.params.insert(0, Param { name: "zr__".into(), ty: Some(ptr), inout: false, sink: false, default: None, span });
            // What is left of the result are the `out` values.
            let written: Vec<TypeExpr> = sig.params.iter().filter(|p| p.source == CSource::Out).map(|p| p.ty.clone()).collect();
            f.ret = match written.len() {
                1 => written.into_iter().next(),
                _ => Some(TypeExpr { kind: TypeKind::Tuple(written), span }),
            };
            sig.ret = None;
        }
        f.cabi = Some(sig);
        wrapper
    }
}

/// The methods of a `pub` struct are `pub`, but for those with a pointer in their signature:
/// those never leave their module.
fn publish(f: &mut FnDecl) {
    let raw = |t: &TypeExpr| matches!(&t.kind, TypeKind::Named(n, _) if n == "Ptr");
    f.is_pub = !f.params.iter().filter_map(|p| p.ty.as_ref()).chain(f.ret.as_ref()).any(raw);
}

/// `Ptr[CChar]`, `Ptr[UInt8]`, `Ptr[Int8]` or `Ptr[Unit]`: a field that may point to bytes.
fn is_byte_pointer(t: &TypeExpr) -> bool {
    matches!(&t.kind, TypeKind::Named(n, a) if n == "Ptr"
        && matches!(a.as_slice(), [TypeExpr { kind: TypeKind::Named(e, _), .. }] if matches!(e.as_str(), "CChar" | "UInt8" | "Int8" | "Unit")))
}
