//! FFI rules checked on the syntax tree: `foreign` blocks and raw C types (`CInt`, `CLong`,
//! `CDouble`, `CSize`, `CStr`, `Ptr[T]`) exist only in `@trusted` modules and never in a public
//! function signature, and a call to a foreign function needs a `Foreign` capability parameter
//! in the calling function.
use crate::IntKind;
use mizan_syntax::ast::{visit, CParam, CShape, CSig, CSource, CStruct, Expr, ExprKind, FnDecl, ItemKind, Module, TypeExpr, TypeKind, UnOp};
use mizan_syntax::Diagnostic;
use std::collections::{HashMap, HashSet};

/// Types that exist only inside trusted modules.
pub const RAW_TYPES: &[&str] = &["CInt", "CUInt", "CLong", "CSize", "CChar", "CFloat", "CDouble", "CStr", "CBytes", "CText", "Ptr"];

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
        TypeKind::Dyn(tr) => tr.types().find_map(raw_type),
        TypeKind::Macro(_) => None,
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
    // The prototype of each C symbol and the function that declared it first.
    let mut symbols: HashMap<&str, (String, &str)> = HashMap::new();
    for m in modules {
        for it in &m.items {
            if let ItemKind::Fn(f) = &it.kind {
                if f.foreign.is_none() {
                    diags.extend(unsupported_const(f));
                    if f.cabi.is_some() && !m.trusted {
                        diags.push(Diagnostic::new("M0126", f.name_span, format!("constant `{}` is declared in a `foreign` block outside a trusted module", f.name)));
                    }
                }
                if f.foreign.is_some() {
                    // Memory operations are like `copy_bytes`: the pointer is the capability.
                    if f.cabi.as_ref().is_some_and(|s| s.memory.is_some()) {
                        if !m.trusted {
                            diags.push(Diagnostic::new("M0126", f.name_span, "a `struct` or `callback` of a `foreign` block is declared outside a trusted module"));
                        }
                        continue;
                    }
                    foreign.insert(&f.name);
                    // The function that passes structs by value calls C too.
                    if let Some(source) = f.name.strip_suffix(crate::cstruct::BY_VALUE) {
                        foreign.insert(source);
                    }
                    if let Some(sig) = f.cabi.as_deref().filter(|s| s.memory.is_none()) {
                        let proto = prototype(sig);
                        let (first, by) = symbols.entry(f.c_symbol()).or_insert_with(|| (proto.clone(), &f.name));
                        if *first != proto {
                            diags.push(
                                Diagnostic::new("M0129", f.name_span, format!("the C symbol `{}` is declared here as `{proto}` but by `{}` as `{first}`", f.c_symbol(), crate::names::plain(by)))
                                    .with_note("a C function has one signature; declare it once, or with the same types"),
                            );
                        }
                    }
                    let memory = f.cabi.as_ref().is_some_and(|s| s.memory.is_some());
                    if let Some(d) = unsupported_sig(f).filter(|_| !memory) {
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
                    // Inside the function that passes structs by value, which its callers answer for.
                    if n.strip_suffix(crate::cstruct::BY_VALUE) == Some(&f.name) {
                        continue;
                    }
                    let n = n.strip_suffix(crate::cstruct::BY_VALUE).map_or(n.clone(), str::to_string);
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

/// A type as C sees it in a foreign signature.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CType {
    Int,
    UInt,
    Long,
    Size,
    /// `char`: a byte, 0 .. 255 in Mizan.
    Char,
    Float,
    Double,
    /// `CStr`, and `Option[CStr]` when `nullable`.
    Str { nullable: bool },
    Ptr,
    /// `CBytes` (a `Bytes`) or `CText` (a `String` when `text`): the address of the contents,
    /// borrowed for the call. A NUL byte is an ordinary byte here.
    Buf { text: bool, nullable: bool },
    /// A fixed-width C integer (`int8_t` .. `uint64_t`) for a sized integer type.
    Sized(IntKind),
    Unit,
}

impl CType {
    pub fn of(t: Option<&TypeExpr>) -> Option<CType> {
        let Some(t) = t else { return Some(CType::Unit) };
        match &t.kind {
            TypeKind::Tuple(ts) if ts.is_empty() => Some(CType::Unit),
            TypeKind::Named(n, args) => match (n.as_str(), args.as_slice()) {
                ("CInt", []) => Some(CType::Int),
                ("CUInt", []) => Some(CType::UInt),
                ("CLong", []) => Some(CType::Long),
                ("CSize", []) => Some(CType::Size),
                ("CChar", []) => Some(CType::Char),
                ("CFloat", []) => Some(CType::Float),
                ("CDouble", []) => Some(CType::Double),
                ("CStr", []) => Some(CType::Str { nullable: false }),
                ("CBytes", []) => Some(CType::Buf { text: false, nullable: false }),
                ("CText", []) => Some(CType::Buf { text: true, nullable: false }),
                ("Ptr", _) => Some(CType::Ptr),
                ("Unit", []) => Some(CType::Unit),
                ("Option", [a]) => match CType::of(Some(a))? {
                    CType::Str { nullable: false } => Some(CType::Str { nullable: true }),
                    CType::Buf { text, nullable: false } => Some(CType::Buf { text, nullable: true }),
                    _ => None,
                },
                (s, []) => IntKind::from_name(s).map(CType::Sized),
                _ => None,
            },
            _ => None,
        }
    }

    /// The type in a C prototype.
    pub fn c_name(self) -> &'static str {
        match self {
            CType::Int => "int",
            CType::UInt => "unsigned int",
            CType::Long => "long",
            CType::Size => "size_t",
            CType::Char => "char",
            CType::Float => "float",
            CType::Double => "double",
            CType::Str { .. } => "const char *",
            CType::Ptr => "void *",
            CType::Buf { .. } => "const void *",
            CType::Sized(k) => k.c_type(),
            CType::Unit => "void",
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, CType::Float | CType::Double)
    }

    pub fn is_integer(self) -> bool {
        matches!(self, CType::Int | CType::UInt | CType::Long | CType::Size | CType::Char | CType::Sized(_))
    }

    /// A pointer or an address, which wasm imports cannot exchange.
    pub fn is_address(self) -> bool {
        matches!(self, CType::Str { .. } | CType::Ptr | CType::Buf { .. })
    }
}

/// The most integer and pointer parameters, and the most floating ones, of a foreign function.
pub const MAX_INT_PARAMS: usize = 12;
pub const MAX_FLOAT_PARAMS: usize = 8;
/// The most integer and pointer parameters before the `...` of a variadic function.
pub const MAX_VARIADIC_FIXED: usize = 6;

const TYPES: &str = "CInt, CUInt, CLong, CSize, CChar, CFloat, CDouble, CStr, Option[CStr], Ptr[T] or a sized integer (Int8 .. UInt64)";

/// The most integer and pointer parameters, and the most floating ones, of a callback.
pub const MAX_CALLBACK_INTS: usize = 6;
pub const MAX_CALLBACK_FLOATS: usize = 4;

/// Where the fields of a C struct are.
pub struct Layout {
    pub size: u64,
    pub align: u64,
    /// The offset of each field and the size of one element of it.
    pub fields: Vec<(u64, u64)>,
}

/// The layout of `s` by the rules of C, on a system whose `long` has `long` bytes and whose
/// pointers have `ptr`: each field at the next multiple of its alignment.
pub fn layout(s: &CStruct, long: u64, ptr: u64) -> Layout {
    let (mut end, mut align, mut fields) = (0u64, 1u64, Vec::with_capacity(s.fields.len()));
    for f in &s.fields {
        let (size, a) = match &f.nested {
            Some(n) => {
                let l = layout(n, long, ptr);
                (l.size, l.align)
            }
            None => {
                let n = CType::of(Some(&f.ty)).map_or(1, |t| scalar_size(t, long, ptr));
                (n, n)
            }
        };
        align = align.max(a);
        let at = end.next_multiple_of(a);
        fields.push((at, size));
        end = at.saturating_add(size.saturating_mul(f.len.unwrap_or(1)));
    }
    Layout { size: end.next_multiple_of(align), align, fields }
}

/// The size of a number or pointer in C.
pub fn scalar_size(t: CType, long: u64, ptr: u64) -> u64 {
    match t {
        CType::Char => 1,
        CType::Int | CType::UInt | CType::Float => 4,
        CType::Long => long,
        CType::Double => 8,
        CType::Sized(k) => u64::from(k.bits() / 8),
        _ => ptr,
    }
}

/// The C type of a foreign parameter: a callback or a struct by value is passed as an address.
pub fn param_type(p: &CParam) -> Option<CType> {
    match p.shape {
        CShape::Plain => CType::of(Some(&p.ty)),
        _ => Some(CType::Ptr),
    }
}

/// The C prototype of a foreign function, without its name: two declarations of one symbol must
/// agree on it.
fn prototype(sig: &CSig) -> String {
    // `int32_t` is `int` wherever Mizan builds; other fixed-width types differ between systems.
    let name = |t: CType| match t {
        CType::Sized(IntKind::I32) => "int",
        CType::Sized(IntKind::U32) => "unsigned int",
        t => t.c_name(),
    };
    // What follows `...` is up to each declaration.
    let fixed = sig.variadic.unwrap_or(sig.params.len()).min(sig.params.len());
    let mut ps: Vec<String> = sig.params[..fixed].iter().map(|p| {
        let t = match &p.shape {
            CShape::Plain => CType::of(Some(&p.ty)).map_or("?", name),
            CShape::ByValue(s) | CShape::Result(s) => &s.c_name,
            CShape::Callback(c) | CShape::Kept(c) => crate::names::plain(&c.name),
        };
        if p.source == CSource::Out { format!("{t} *") } else { t.to_string() }
    }).collect();
    if sig.variadic.is_some() {
        ps.push("...".into());
    }
    format!("{} ({})", CType::of(sig.ret.as_ref()).map_or("?", name), ps.join(", "))
}

/// M0129: a foreign signature the interpreter's trampolines and the C backend cannot call.
fn unsupported_sig(f: &FnDecl) -> Option<Diagnostic> {
    let sig = f.cabi.as_deref()?;
    if let Some(fixed) = sig.variadic {
        let bad = |what: &str| Some(Diagnostic::new("M0129", f.name_span, format!("variadic foreign function `{}` {what}", f.name)));
        let named = &sig.params[..fixed.min(sig.params.len())];
        let ints = named.iter().filter(|p| p.source == CSource::Out || !param_type(p).is_some_and(CType::is_float)).count();
        if ints == 0 || ints > MAX_VARIADIC_FIXED {
            return bad(&format!("needs 1 to {MAX_VARIADIC_FIXED} integer or pointer parameters before `...`"));
        }
        if sig.params.iter().skip(fixed).any(|p| p.source != CSource::Out && CType::of(Some(&p.ty)) == Some(CType::Float)) {
            return bad("cannot take `CFloat` after `...`: C passes it as a `double`, so write `CDouble`");
        }
        if CType::of(sig.ret.as_ref()).is_some_and(CType::is_float) {
            return bad("must return an integer, a pointer or nothing");
        }
    }
    let (mut ints, mut floats) = (0, 0);
    for p in &sig.params {
        let t = param_type(p);
        let bad = |what: String| Some(Diagnostic::new("M0129", p.span, format!("parameter `{}` of foreign function `{}` {what}", p.name, f.name)));
        if sig.blocking && matches!(p.shape, CShape::Callback(_)) {
            return bad("is a callback for the time of the call, which belongs to the thread that makes it; a `@blocking` function runs on another one and takes only `Kept[..]` callbacks".into());
        }
        match (p.source, t) {
            (_, None | Some(CType::Unit)) => return bad(format!("must have a C type: {TYPES}, CBytes or CText")),
            (CSource::Out, Some(CType::Buf { .. })) => return bad("is `out`, so it cannot be CBytes or CText: take a `Ptr` and copy from it with `copy_bytes`".into()),
            (CSource::Len(i), Some(t)) => {
                if !t.is_integer() {
                    return bad("is a length, so it must be a C integer type".into());
                }
                let of = sig.params.iter().find(|q| q.source == CSource::Arg(i));
                if !of.is_some_and(|q| matches!(CType::of(Some(&q.ty)), Some(CType::Buf { .. }))) {
                    return bad("can only be the length of a CBytes or CText parameter".into());
                }
            }
            _ => {}
        }
        if p.source != CSource::Out && t.is_some_and(CType::is_float) {
            floats += 1;
        } else {
            ints += 1;
        }
    }
    match CType::of(sig.ret.as_ref()) {
        None | Some(CType::Buf { .. }) => {
            let sp = sig.ret.as_ref().map_or(f.name_span, |t| t.span);
            return Some(Diagnostic::new("M0129", sp, format!("foreign function `{}` must return {TYPES} or Unit", f.name)));
        }
        _ => {}
    }
    if ints > MAX_INT_PARAMS || floats > MAX_FLOAT_PARAMS {
        return Some(Diagnostic::new("M0129", f.name_span, format!("foreign function `{}` takes {ints} integer/pointer and {floats} floating argument(s); at most {MAX_INT_PARAMS} and {MAX_FLOAT_PARAMS} are supported", f.name)));
    }
    None
}

/// M0129 for a constant of a `foreign` block whose value the header check cannot compare.
fn unsupported_const(f: &FnDecl) -> Option<Diagnostic> {
    let sig = f.cabi.as_deref()?;
    let integer = CType::of(sig.ret.as_ref()).is_some_and(CType::is_integer);
    if !integer || f.body.as_ref().and_then(const_value).is_none() {
        return Some(Diagnostic::new("M0129", f.name_span, format!("constant `{}` of a `foreign` block must have a C integer type and an integer literal as value", f.name)));
    }
    None
}

/// The value of an integer literal, possibly negated.
pub fn const_value(e: &Expr) -> Option<i128> {
    match &e.kind {
        ExprKind::Int(v) => Some(*v),
        ExprKind::Unary(UnOp::Neg, x) => const_value(x).and_then(i128::checked_neg),
        _ => None,
    }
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
