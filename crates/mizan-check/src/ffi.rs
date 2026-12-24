//! FFI rules checked on the syntax tree: `foreign` blocks and raw C types (`CInt`, `CLong`,
//! `CDouble`, `CSize`, `CStr`, `Ptr[T]`) exist only in `@trusted` modules and never in a public
//! function signature, and a call to a foreign function needs a `Foreign` capability parameter
//! in the calling function.
use mizan_syntax::ast::{visit, Expr, ExprKind, FnDecl, ItemKind, Module, TypeExpr, TypeKind};
use mizan_syntax::Diagnostic;
use std::collections::HashSet;

/// Types that exist only inside trusted modules.
pub const RAW_TYPES: &[&str] = &["CInt", "CLong", "CDouble", "CSize", "CStr", "Ptr"];

/// The first raw C type mentioned in `t`.
pub fn raw_type(t: &TypeExpr) -> Option<&str> {
    match &t.kind {
        TypeKind::Named(n, args) => {
            if RAW_TYPES.contains(&n.as_str()) {
                Some(n)
            } else {
                args.iter().find_map(raw_type)
            }
        }
        TypeKind::Tuple(ts) => ts.iter().find_map(raw_type),
        TypeKind::Fn(ps, r) => ps.iter().find_map(raw_type).or_else(|| raw_type(r)),
        TypeKind::Dyn(_) | TypeKind::Macro(_) => None,
    }
}

fn sig_types(f: &FnDecl) -> impl Iterator<Item = &TypeExpr> {
    f.params.iter().filter_map(|p| p.ty.as_ref()).chain(f.ret.as_ref())
}

fn has_foreign_cap(f: &FnDecl) -> bool {
    f.params.iter().any(|p| matches!(&p.ty, Some(TypeExpr { kind: TypeKind::Named(n, _), .. }) if n == "Foreign"))
}

/// Diagnostics M0126 (raw type or foreign block outside a trusted module), M0127 (raw type in a
/// public signature) and M0128 (foreign call without a `Foreign` capability).
pub fn check(modules: &[Module]) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let mut foreign: HashSet<&str> = HashSet::new();
    for m in modules {
        for it in &m.items {
            if let ItemKind::Fn(f) = &it.kind {
                if f.foreign.is_some() {
                    foreign.insert(&f.name);
                    if let Some(d) = unsupported_sig(f) {
                        diags.push(d);
                    }
                    if !m.trusted {
                        diags.push(
                            Diagnostic::new("M0126", f.name_span, format!("foreign function `{}` is declared outside a trusted module", f.name))
                                .with_note("foreign code lives in a module marked `@trusted module ...`, in a package with `trusted = true` in `[package]` of its mizan.toml"),
                        );
                    }
                }
            }
        }
    }
    for m in modules {
        let mut fns: Vec<(&FnDecl, bool)> = Vec::new();
        let mut others: Vec<&TypeExpr> = Vec::new();
        for it in &m.items {
            match &it.kind {
                ItemKind::Fn(f) => fns.push((f, it.is_pub)),
                ItemKind::Impl(im) => fns.extend(im.methods.iter().map(|f| (f, f.is_pub))),
                ItemKind::Actor(a) => {
                    fns.extend(a.handlers.iter().map(|f| (f, it.is_pub)));
                    others.extend(a.fields.iter().filter_map(|f| f.ty.as_ref()));
                }
                ItemKind::Record(r) => others.extend(r.fields.iter().map(|f| &f.ty)),
                ItemKind::Enum(e) => others.extend(e.variants.iter().flat_map(|v| &v.fields).map(|f| &f.ty)),
                _ => {}
            }
        }
        for (f, public) in &fns {
            for t in sig_types(f) {
                let Some(r) = raw_type(t) else { continue };
                if !m.trusted {
                    diags.push(raw_outside(r, t));
                } else if *public {
                    diags.push(
                        Diagnostic::new("M0127", t.span, format!("the raw C type `{r}` appears in the signature of public function `{}`", f.name))
                            .with_note("raw types never cross a module boundary: wrap the foreign call in a function over Mizan types (Int, Float64, String, records)"),
                    );
                }
            }
            let mut called: Vec<(String, mizan_syntax::Span)> = Vec::new();
            let mut look = |e: &Expr| {
                if let ExprKind::Call { callee, .. } = &e.kind {
                    if let ExprKind::Ident(n) = &callee.kind {
                        if foreign.contains(n.as_str()) {
                            called.push((n.clone(), e.span));
                        }
                    }
                }
            };
            for e in f.body.iter().chain(&f.requires).chain(&f.ensures) {
                visit(e, &mut look);
            }
            if f.foreign.is_none() && !has_foreign_cap(f) {
                for (n, sp) in called {
                    diags.push(
                        Diagnostic::new("M0128", sp, format!("calling foreign function `{n}` needs the `Foreign` capability, but `{}` has no `Foreign` parameter", f.name))
                            .with_note(format!("add a parameter `ffi: Foreign` to `{}`; `main` obtains one as `sys.foreign`", f.name)),
                    );
                }
            }
        }
        if !m.trusted {
            for t in others {
                if let Some(r) = raw_type(t) {
                    diags.push(raw_outside(r, t));
                }
            }
        }
    }
    diags
}

fn c_kind(t: Option<&TypeExpr>) -> Option<&'static str> {
    let Some(t) = t else { return Some("Unit") };
    match &t.kind {
        TypeKind::Tuple(ts) if ts.is_empty() => Some("Unit"),
        TypeKind::Named(n, _) => ["CInt", "CLong", "CSize", "CDouble", "CStr", "Ptr", "Unit", "Int8", "Int16", "Int32", "Int64", "UInt8", "UInt16", "UInt32", "UInt64"].into_iter().find(|k| k == n),
        _ => None,
    }
}

/// M0129: a foreign signature the interpreter's trampolines and the C backend cannot call.
fn unsupported_sig(f: &FnDecl) -> Option<Diagnostic> {
    let (mut ints, mut dbls) = (0, 0);
    for p in &f.params {
        match c_kind(p.ty.as_ref()) {
            Some("CDouble") => dbls += 1,
            Some("Unit") | None => {
                return Some(Diagnostic::new("M0129", p.span, format!("parameter `{}` of foreign function `{}` must have a C type: CInt, CLong, CSize, CDouble, CStr, Ptr[T] or a sized integer (Int8 .. UInt64)", p.name, f.name)));
            }
            Some(_) => ints += 1,
        }
        if p.inout && !matches!(c_kind(p.ty.as_ref()), Some("Ptr" | "CLong")) {
            return Some(Diagnostic::new("M0129", p.span, format!("parameter `{}` of foreign function `{}` cannot be `inout`: only `Ptr[T]` and `CLong` out-arguments (C `void **` and `long *`) are supported", p.name, f.name)));
        }
    }
    if c_kind(f.ret.as_ref()).is_none() {
        let sp = f.ret.as_ref().map(|t| t.span).unwrap_or(f.name_span);
        return Some(Diagnostic::new("M0129", sp, format!("foreign function `{}` must return CInt, CLong, CSize, CDouble, CStr, Ptr[T], a sized integer (Int8 .. UInt64) or Unit", f.name)));
    }
    if ints > 6 || dbls > 8 {
        return Some(
            Diagnostic::new("M0129", f.name_span, format!("foreign function `{}` takes {ints} integer/pointer and {dbls} CDouble argument(s); at most 6 and 8 are supported", f.name))
                .with_note("arguments are passed in registers only (SysV x86-64 / AArch64); stack-passed arguments are not supported yet"),
        );
    }
    None
}

fn raw_outside(r: &str, t: &TypeExpr) -> Diagnostic {
    Diagnostic::new("M0126", t.span, format!("the raw C type `{r}` is only allowed inside a trusted module"))
        .with_note("mark the module `@trusted module ...` (its package needs `trusted = true` in mizan.toml), or use Mizan types")
}

/// M0125 for trusted modules of a program that is not a trusted package.
pub fn untrusted_package(m: &Module, why: &str) -> Diagnostic {
    let name = m.name.as_ref().map(|n| n.join(".")).unwrap_or_default();
    Diagnostic::new("M0125", m.name_span, format!("module `{name}` is `@trusted`, but {why}"))
        .with_note("trusted modules need a package whose mizan.toml sets `trusted = true` in `[package]`; depending packages approve it with `allow = [\"Foreign\"]`")
}
