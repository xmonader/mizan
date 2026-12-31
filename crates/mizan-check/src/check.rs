//! The checker proper.
use crate::exhaust::{self, Lit, SPat};
use crate::iterate;
use crate::types::{IntKind, TraitTy, Ty};
use crate::{Annotations, CheckOutput, ConvMode, LawCase, Res};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, Span};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug)]
struct PSig {
    name: String,
    ty: Ty,
    inout: bool,
    sink: bool,
    default: Option<DefaultValue>,
}

/// The hidden function of a default value, and its type arguments.
#[derive(Clone, Debug)]
struct DefaultValue {
    name: String,
    targs: Vec<Ty>,
}

#[derive(Clone, Debug)]
struct Sig {
    generics: Vec<(String, Vec<TraitTy>)>,
    params: Vec<PSig>,
    ret: Ty,
    has_self: bool,
    pure_: bool,
    /// Associated-type equalities from bounds: (generic, trait, assoc, type).
    assoc_eq: Vec<(String, TraitTy, String, Ty)>,
}

#[derive(Clone)]
enum TDef<'a> {
    Record { generics: Vec<String>, fields: Vec<(String, Ty)> },
    Enum { generics: Vec<String>, variants: Vec<(String, Vec<(String, Ty)>)> },
    Refined { generics: Vec<String>, base: Ty, lo: Option<i64>, hi: Option<i64>, pred: Option<&'a Expr> },
    Distinct { base: Ty },
    Actor { fields: Vec<(String, Ty)>, handlers: BTreeMap<String, Sig> },
}

struct TraitInfo<'a> {
    generics: Generics,
    methods: BTreeMap<String, Sig>,
    decl: &'a TraitDecl,
}

/// The type of an `impl` block, and its generic parameters with their bounds.
type Block = (Ty, Generics);

struct ImplInfo<'a> {
    self_ty: Ty,
    /// The trait's name, empty outside traits, and the types given for its parameters.
    trait_name: String,
    args: Vec<Ty>,
    /// Generic parameters of a generic impl (`impl[T: Show] Show for List[T]`) with their bounds.
    generics: Generics,
    decl: &'a ImplDecl,
    /// Associated types bound by the impl.
    assoc: Vec<(String, Ty)>,
    methods: BTreeMap<String, (Sig, &'a FnDecl)>,
    /// For methods outside traits, which several `impl` blocks of a type can declare: the target
    /// and the generic parameters of the method's own block.
    blocks: BTreeMap<String, Block>,
}

mod boxing;
mod dynobj;
mod order;
mod stdm;
mod traits;

use traits::Generics;

const BUILTIN_TYPES: &[&str] = &[
    "Set", "Clock", "Rng", "SecureRandom", "Env", "Process", "Signals",
    "Int", "Float64", "Bool", "String", "Unit", "Duration", "Range", "List", "Map", "Option", "Result", "Task", "Bytes",
    "Int8", "Int16", "Int32", "Int64", "UInt8", "UInt16", "UInt32", "UInt64",
    "System", "Out", "In", "Fs", "FsRead", "Args", "Scope", "Sender", "Receiver", "Foreign", "Ptr",
    "Net", "TcpListener", "TcpStream", "UdpSocket", "TlsStream", "TlsListener", "FileHandle", "ProcHandle", "PipeStream",
];
const OPAQUE: &[&str] = &["Signals", "Clock", "Rng", "SecureRandom", "Env", "Process", "System", "Out", "In", "Fs", "FsRead", "Args", "Scope", "Foreign", "Net", "TcpListener", "TcpStream", "UdpSocket", "TlsStream", "TlsListener", "FileHandle", "ProcHandle", "PipeStream"];
const CAPS: &[&str] = &["Signals", "Clock", "Rng", "SecureRandom", "Env", "Process", "System", "Out", "In", "Fs", "FsRead", "Scope", "Sender", "Receiver", "Foreign", "Net", "TcpListener", "TcpStream", "UdpSocket", "TlsStream", "TlsListener", "FileHandle", "ProcHandle", "PipeStream"];
const RESERVED_VARIANTS: &[&str] = &["Some", "None", "Ok", "Err"];

struct Local {
    name: String,
    ty: Ty,
    mutable: bool,
    init: bool,
    frame: usize,
}

struct LoopCx {
    is_loop: bool,
    brk: Ty,
    broke: bool,
}

struct Frame {
    ret: Ty,
    loops: Vec<LoopCx>,
}

#[derive(Default)]
struct Cx {
    locals: Vec<Local>,
    frames: Vec<Frame>,
    generics: Vec<(String, Vec<TraitTy>)>,
    self_ty: Option<Ty>,
    in_contract: bool,
    contract_start: usize,
    in_handler: bool,
    trait_ctx: Option<String>,
    /// Checking an `@total`/`@proved` function: implicit narrowing becomes a proof obligation.
    proved: bool,
    /// Inside a ghost function or lemma body, where ghost functions may be called.
    ghost_ok: bool,
}

pub(crate) struct Ck<'a> {
    diags: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    subst: Vec<Option<Ty>>,
    /// The variables bound so far, in order, so that a unification that fails can be taken back.
    trail: Vec<u32>,
    decls: HashMap<String, &'a Item>,
    trait_names: HashSet<String>,
    trait_decls: HashMap<String, &'a TraitDecl>,
    types: HashMap<String, TDef<'a>>,
    variants: HashMap<String, String>,
    fns: HashMap<String, (Sig, &'a FnDecl)>,
    traits: HashMap<String, TraitInfo<'a>>,
    impls: BTreeMap<(String, String), ImplInfo<'a>>,
    /// The source file of `std.crypto`, the one place its primitive methods can be named.
    crypto_file: Option<u16>,
    /// The file of std.file, the only one that can name the built-ins behind `File`.
    file_file: Option<u16>,
    process_file: Option<u16>,
    /// The source file of the built-ins written in Mizan.
    core_file: Option<u16>,
    /// `std.binary`, which stops with a message as the core does.
    binary_file: Option<u16>,
    /// The files of `@trusted` modules, the only ones that may copy from a raw pointer.
    trusted_files: HashSet<u16>,
    ann: Annotations,
    pending: Vec<(Ty, TraitTy, Span)>,
    /// Uses of an operator, method or map key that need a built-in trait: (type, trait, use, span).
    pending_need: Vec<(Ty, &'static str, String, Span)>,
    /// Dropped statement values: type, "the call changed something in place", place.
    pending_drop: Vec<(Ty, bool, NodeId, Span)>,
    law_params: HashMap<(String, String), Vec<(String, Ty)>>,
    alias_depth: u32,
    cx: Cx,
    tys: Vec<(NodeId, Ty)>,
    narrow_at: Option<NodeId>,
    mod_level: Option<Level>,
    user_modules: HashSet<String>,
    /// Names declared by loaded `std.*` modules written in Mizan.
    std_items: HashMap<String, Vec<String>>,
    /// Explicit type arguments of the call being checked (`f[Int](x)`).
    explicit_targs: Option<(Vec<Ty>, Span)>,
    /// The type parameter each fresh variable stands for, for the error when nothing fixes it.
    var_params: HashMap<u32, String>,
    /// Associated types in scope (`Self.Item`, `T.Item` under `T: Iter[Item = Int]`).
    assoc_scope: Vec<(String, Ty)>,
    /// Associated-type equalities to check once inference is done: (type, trait, assoc, wanted, span).
    pending_assoc: Vec<(Ty, TraitTy, String, Ty, Span)>,
    /// The type parameters of records, enums and aliases with their bounds.
    decl_generics: HashMap<String, Generics>,
    /// The bounds of traits' own parameters, to check for the types that impls give them.
    impl_bounds: Vec<(Ty, TraitTy, Vec<Generic>, Span)>,
    /// Names of all associated types declared by traits.
    assoc_names: HashSet<String>,
    /// Bounds with associated types, for the backends ([`crate::Traits::bounds`]).
    assoc_bounds: HashMap<Span, Vec<crate::Bound>>,
    /// Every `dyn Trait` written in a type, for the object-safety check.
    dyn_uses: Vec<(String, Span)>,
    /// The default values of record fields.
    field_defaults: HashMap<String, Vec<(String, DefaultValue)>>,
    /// Arguments left to default values, by the node of the call.
    defaults: HashMap<NodeId, Vec<Arg>>,
    /// Calls of built-ins that name arguments.
    unnamed: HashSet<NodeId>,
    /// The last node id given to such an argument; they count down from the largest.
    default_ids: NodeId,
    /// Is `Iter` of `std.iter` part of the program?
    iter_trait: bool,
}

/// Bind the parameters of an impl's target pattern (`List[T]`) against a type (`List[Int]`).
pub(crate) fn bind_params(pat: &Ty, t: &Ty, out: &mut Vec<(String, Ty)>) {
    match (pat, t) {
        (Ty::Param(p), _) => {
            if !out.iter().any(|(n, _)| n == p) {
                out.push((p.clone(), t.clone()));
            }
        }
        (Ty::List(a), Ty::List(b)) | (Ty::Option(a), Ty::Option(b)) | (Ty::Task(a), Ty::Task(b)) => bind_params(a, b, out),
        (Ty::Map(a, b), Ty::Map(c, d)) | (Ty::Result(a, b), Ty::Result(c, d)) => {
            bind_params(a, c, out);
            bind_params(b, d, out);
        }
        (Ty::Named(n, xs), Ty::Named(m, ys)) if n == m => xs.iter().zip(ys).for_each(|(x, y)| bind_params(x, y, out)),
        (Ty::Tuple(xs), Ty::Tuple(ys)) => xs.iter().zip(ys).for_each(|(x, y)| bind_params(x, y, out)),
        (Ty::Dyn(a), Ty::Dyn(b)) if a.name == b.name => a.args.iter().zip(&b.args).for_each(|(x, y)| bind_params(x, y, out)),
        (Ty::Fn(ps, r), Ty::Fn(qs, s)) => ps.iter().chain([&**r]).zip(qs.iter().chain([&**s])).for_each(|(x, y)| bind_params(x, y, out)),
        _ => {}
    }
}

fn is_std_module(m: &Module) -> bool {
    m.name.as_ref().and_then(|n| n.first()).is_some_and(|f| f == "std" || f == "prelude")
}

pub(crate) fn run(modules: &[Module], user_modules: HashSet<String>) -> (CheckOutput, Vec<Diagnostic>) {
    let ffi_diags = crate::ffi::check(modules);
    let mut ck = Ck {
        diags: Vec::new(),
        warnings: Vec::new(),
        subst: Vec::new(),
        trail: Vec::new(),
        decls: HashMap::new(),
        trait_names: order::BUILTIN_TRAITS.iter().map(|t| t.to_string()).collect(),
        types: HashMap::new(),
        variants: HashMap::new(),
        fns: HashMap::new(),
        traits: HashMap::new(),
        impls: BTreeMap::new(),
        file_file: modules
            .iter()
            .find(|m| m.name.as_ref().is_some_and(|n| n[..] == ["std", "file"]))
            .and_then(|m| m.items.first())
            .map(|it| it.span.file),
        process_file: modules
            .iter()
            .find(|m| m.name.as_ref().is_some_and(|n| n[..] == ["std", "process"]))
            .and_then(|m| m.items.first())
            .map(|it| it.span.file),
        crypto_file: modules
            .iter()
            .find(|m| m.name.as_ref().is_some_and(|n| n[..] == ["std", "crypto"]))
            .and_then(|m| m.items.first())
            .map(|it| it.span.file),
        trusted_files: modules.iter().filter(|m| m.trusted).flat_map(|m| m.items.iter().map(|it| it.span.file)).collect(),
        binary_file: modules
            .iter()
            .find(|m| m.name.as_ref().is_some_and(|n| n[..] == ["std", "binary"]))
            .and_then(|m| m.items.first())
            .map(|it| it.span.file),
        core_file: modules
            .iter()
            .find(|m| m.name.as_ref().is_some_and(|n| n[..] == ["prelude", "core"]))
            .and_then(|m| m.items.first())
            .map(|it| it.span.file),
        ann: Annotations::default(),
        pending: Vec::new(),
        pending_need: Vec::new(),
        pending_drop: Vec::new(),
        law_params: HashMap::new(),
        alias_depth: 0,
        cx: Cx::default(),
        tys: Vec::new(),
        narrow_at: None,
        mod_level: None,
        user_modules,
        std_items: stdm::std_item_names(modules),
        explicit_targs: None,
        var_params: HashMap::new(),
        assoc_scope: Vec::new(),
        decl_generics: HashMap::new(),
        impl_bounds: Vec::new(),
        assoc_bounds: HashMap::new(),
        trait_decls: HashMap::new(),
        pending_assoc: Vec::new(),
        assoc_names: modules.iter().flat_map(|m| m.items.iter()).filter_map(|it| if let ItemKind::Trait(t) = &it.kind { Some(t.assoc.iter().map(|a| a.0.clone())) } else { None }).flatten().collect(),
        dyn_uses: Vec::new(),
        field_defaults: HashMap::new(),
        defaults: HashMap::new(),
        unnamed: Default::default(),
        default_ids: NodeId::MAX,
        iter_trait: modules.iter().any(|m| m.name.as_ref().is_some_and(|n| n.join(".") == "std.iter")),
    };
    for m in modules {
        ck.imports(m);
    }
    ck.diags.extend(ffi_diags);
    ck.collect_decls(modules);
    ck.collect_types(modules);
    ck.collect_fns(modules);
    ck.collect_traits_impls(modules);
    ck.check_impl_bounds();
    ck.check_builtin_impls(modules);
    ck.check_callable_fields();
    ck.collect_actors(modules);
    ck.check_bodies(modules);
    ck.check_main();
    ck.check_dyn_uses();
    let mut out = ck.finish();
    if ck.diags.is_empty() {
        ck.check_boxed_params(modules, &out);
    }
    let lowered = (ck.diags.is_empty() && !out.ann.iter_loops.is_empty()).then(|| {
        let mut ms = modules.to_vec();
        crate::lower_loops(&mut ms, &out.ann.iter_loops);
        ms
    });
    let modules = lowered.as_deref().unwrap_or(modules);
    if ck.diags.is_empty() {
        crate::affine::run(modules, &mut out, &mut ck.diags);
    }
    if ck.diags.is_empty() {
        crate::exclusive::run(modules, &out, &mut ck.diags);
    }
    crate::names::show_all(&mut ck.diags);
    // The copies of a library trait's default methods in an impl fail with it: the impl is to blame.
    let library: HashSet<_> = modules.iter().filter(|m| is_std_module(m)).map(|m| m.name_span.file).collect();
    if ck.diags.iter().any(|d| !library.contains(&d.span.file)) {
        ck.diags.retain(|d| !library.contains(&d.span.file));
    }
    (out, ck.diags)
}

fn place_root(e: &Expr) -> Option<(&str, Span)> {
    match &e.kind {
        ExprKind::Ident(n) => Some((n, e.span)),
        ExprKind::Field { recv, .. } | ExprKind::Index { recv, .. } => place_root(recv),
        _ => None,
    }
}

impl exhaust::Ctors for Ck<'_> {
    fn ctors(&self, fam: &str) -> Vec<(String, usize)> {
        match fam {
            "Bool" => vec![("true".into(), 0), ("false".into(), 0)],
            "Option" => vec![("Some".into(), 1), ("None".into(), 0)],
            "Result" => vec![("Ok".into(), 1), ("Err".into(), 1)],
            f if f.starts_with('#') => vec![(String::new(), f[1..].parse().unwrap_or(0))],
            e => match self.types.get(e) {
                Some(TDef::Enum { variants, .. }) => variants.iter().map(|(n, fs)| (n.clone(), fs.len())).collect(),
                _ => Vec::new(),
            },
        }
    }
}

impl<'a> Ck<'a> {
    fn err(&mut self, code: &'static str, span: Span, msg: impl Into<String>) {
        self.diags.push(Diagnostic::new(code, span, msg));
    }

    /// `err` with a note, if there is one.
    fn err_note(&mut self, code: &'static str, span: Span, msg: impl Into<String>, note: Option<String>) {
        let d = Diagnostic::new(code, span, msg);
        self.diags.push(match note {
            Some(n) => d.with_note(n),
            None => d,
        });
    }

    // ===== type variables =====
    fn fresh(&mut self) -> Ty {
        self.subst.push(None);
        Ty::Var(self.subst.len() as u32 - 1)
    }

    fn resolve(&self, t: &Ty) -> Ty {
        let mut t = t.clone();
        while let Ty::Var(v) = t {
            match &self.subst[v as usize] {
                Some(n) => t = n.clone(),
                None => break,
            }
        }
        t
    }

    fn zonk(&self, t: &Ty) -> Ty {
        t.walk(&mut |x| match x {
            Ty::Var(v) => self.subst[*v as usize].as_ref().map(|n| self.zonk(n)),
            _ => None,
        })
    }

    fn occurs(&self, v: u32, t: &Ty) -> bool {
        self.zonk(t).any(&|x| *x == Ty::Var(v))
    }

    fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let a = self.resolve(a);
        let b = self.resolve(b);
        match (&a, &b) {
            (Ty::Error, _) | (_, Ty::Error) | (Ty::Never, _) | (_, Ty::Never) => true,
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), t) | (t, Ty::Var(x)) => {
                if self.occurs(*x, t) {
                    return false;
                }
                self.subst[*x as usize] = Some(t.clone());
                self.trail.push(*x);
                true
            }
            (Ty::List(x), Ty::List(y)) | (Ty::Option(x), Ty::Option(y)) | (Ty::Task(x), Ty::Task(y)) => self.unify(x, y),
            (Ty::Map(a1, b1), Ty::Map(a2, b2)) | (Ty::Result(a1, b1), Ty::Result(a2, b2)) => {
                self.unify(a1, a2) && self.unify(b1, b2)
            }
            (Ty::Tuple(xs), Ty::Tuple(ys)) => xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.unify(x, y)),
            (Ty::Fn(p1, r1), Ty::Fn(p2, r2)) => {
                p1.len() == p2.len() && p1.iter().zip(p2).all(|(x, y)| self.unify(x, y)) && self.unify(r1, r2)
            }
            (Ty::Named(n1, a1), Ty::Named(n2, a2)) => {
                n1 == n2 && a1.len() == a2.len() && a1.iter().zip(a2).all(|(x, y)| self.unify(x, y))
            }
            (Ty::Dyn(x), Ty::Dyn(y)) => x.name == y.name && x.args.len() == y.args.len() && x.args.iter().zip(&y.args).all(|(x, y)| self.unify(x, y)),
            _ => a == b,
        }
    }

    /// Can a value of type `a` be used where `e` is expected? Allows refinement widening and
    /// structural covariance of value containers (sound under value semantics).
    fn coerce(&mut self, a: &Ty, e: &Ty) -> bool {
        let a = self.resolve(a);
        let e = self.resolve(e);
        match (&a, &e) {
            (Ty::Error, _) | (_, Ty::Error) | (Ty::Never, _) => return true,
            (Ty::Var(_), _) | (_, Ty::Var(_)) => return self.unify(&a, &e),
            (Ty::List(x), Ty::List(y)) | (Ty::Option(x), Ty::Option(y)) | (Ty::Task(x), Ty::Task(y)) => {
                return self.coerce(x, y)
            }
            (Ty::Map(k1, v1), Ty::Map(k2, v2)) | (Ty::Result(k1, v1), Ty::Result(k2, v2)) => {
                return self.coerce(k1, k2) && self.coerce(v1, v2)
            }
            (Ty::Tuple(xs), Ty::Tuple(ys)) if xs.len() == ys.len() => {
                return xs.iter().zip(ys).all(|(x, y)| self.coerce(x, y))
            }
            (Ty::Fn(p1, r1), Ty::Fn(p2, r2)) if p1.len() == p2.len() => {
                return p1.iter().zip(p2).all(|(x, y)| self.coerce(y, x)) && self.coerce(r1, r2)
            }
            (Ty::Named(n1, _), Ty::Named(n2, _)) if n1 == n2 => return self.unify(&a, &e),
            (Ty::Dyn(_), Ty::Dyn(_)) => return self.unify(&a, &e),
            _ => {}
        }
        if a == e {
            return true;
        }
        if let Some(base) = self.refined_base(&a) {
            let mark = self.mark();
            if self.coerce(&base, &e) {
                return true;
            }
            self.undo(mark);
        }
        false
    }

    /// The state of the type variables, for `undo`.
    fn mark(&self) -> (usize, usize) {
        (self.trail.len(), self.subst.len())
    }

    /// Take back what was bound and created since `mark`.
    fn undo(&mut self, (bound, made): (usize, usize)) {
        for v in self.trail.drain(bound..) {
            self.subst[v as usize] = None;
        }
        self.subst.truncate(made);
    }

    fn trial(&mut self, f: impl FnOnce(&mut Self) -> bool) -> bool {
        let mark = self.mark();
        let ok = f(self);
        if !ok {
            self.undo(mark);
        }
        ok
    }

    /// Coerce or report a diagnostic. Returns whether it succeeded.
    fn expect(&mut self, a: &Ty, e: &Ty, span: Span) -> bool {
        if self.coerce(a, e) {
            return true;
        }
        let (a, e) = (self.zonk(a), self.zonk(e));
        let (ra, re) = (self.root(&a), self.root(&e));
        if let Some(m) = Self::int_mix(&ra, &re) {
            self.err("M0304", span, format!("no implicit conversion from `{a}` to `{e}`; {m}"));
        } else if matches!((&ra, &re), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int)) {
            let hint = if ra == Ty::Int { "`.to_float()`" } else { "`.to_int()`" };
            self.err("M0304", span, format!("no implicit conversion from `{a}` to `{e}`; convert explicitly with {hint}"));
        } else if self.is_refined(&e) && self.trial(|s| s.coerce(&a, &re)) {
            if self.cx.proved {
                if let Some(id) = self.narrow_at {
                    if let Ty::Named(n, args) = &e {
                        self.need_bounds(n, args, span);
                    }
                    self.ann.narrow.insert(id, e.clone());
                    return true;
                }
            }
            let n = self.head(&e);
            self.err(
                "M0302",
                span,
                format!("cannot narrow `{a}` to refinement type `{e}` implicitly; use `{n}.check(value)`, which returns a Result"),
            );
        } else if let Some(b) = self.distinct_base(&e).filter(|b| self.clone_trial_coerce(&a, b)) {
            let n = self.head(&e);
            self.err("M0303", span, format!("`{a}` is not `{e}` (a distinct type over `{b}`); use `{n}.from(value)`"));
        } else if let Some(b) = self.distinct_base(&a).filter(|b| self.clone_trial_coerce(b, &e)) {
            self.err("M0303", span, format!("`{a}` is a distinct type and does not mix with `{e}`; use `.value` to get the `{b}`"));
        } else {
            let d = Diagnostic::new("M0300", span, format!("type mismatch: expected `{e}`, found `{a}`"));
            self.diags.push(match Self::dyn_hint(&a, &e) {
                Some(n) => d.with_note(n),
                None => d,
            });
        }
        false
    }

    fn clone_trial_coerce(&mut self, a: &Ty, b: &Ty) -> bool {
        let mark = self.mark();
        let ok = self.coerce(a, b);
        self.undo(mark);
        ok
    }

    fn head(&self, t: &Ty) -> String {
        match t {
            Ty::Named(n, _) => n.clone(),
            t => t.to_string(),
        }
    }

    // ===== type definitions =====
    fn refined_base(&self, t: &Ty) -> Option<Ty> {
        if let Ty::Named(n, args) = self.resolve(t) {
            if let Some(TDef::Refined { generics, base, .. }) = self.types.get(&n) {
                let map: Vec<(String, Ty)> = generics.iter().cloned().zip(args).collect();
                return Some(base.subst(&map));
            }
        }
        None
    }

    fn is_refined(&self, t: &Ty) -> bool {
        self.refined_base(t).is_some()
    }

    /// Strip all refinements: `TopN` -> `Nat` -> `Int`.
    fn root(&self, t: &Ty) -> Ty {
        let mut t = self.resolve(t);
        let mut n = 0;
        while let Some(b) = self.refined_base(&t) {
            t = self.resolve(&b);
            n += 1;
            if n > 64 {
                break;
            }
        }
        t
    }

    fn distinct_base(&self, t: &Ty) -> Option<Ty> {
        if let Ty::Named(n, _) = self.resolve(t) {
            if let Some(TDef::Distinct { base }) = self.types.get(&n) {
                return Some(base.clone());
            }
        }
        None
    }

    /// Range bounds of a refinement chain made only of `range` refinements over Int.
    fn literal_range(&self, t: &Ty) -> Option<(Option<i64>, Option<i64>)> {
        let mut t = self.resolve(t);
        let (mut lo, mut hi): (Option<i64>, Option<i64>) = (None, None);
        let mut any = false;
        loop {
            match &t {
                Ty::Int => return if any { Some((lo, hi)) } else { None },
                Ty::Named(n, _) => match self.types.get(n) {
                    Some(TDef::Refined { pred: None, lo: l, hi: h, .. }) => {
                        any = true;
                        if let Some(l) = l {
                            lo = Some(lo.map_or(*l, |x| x.max(*l)));
                        }
                        if let Some(h) = h {
                            hi = Some(hi.map_or(*h, |x| x.min(*h)));
                        }
                        t = self.refined_base(&t)?;
                    }
                    _ => return None,
                },
                _ => return None,
            }
        }
    }

    fn type_key(&self, t: &Ty) -> Option<String> {
        self.resolve(t).outer()
    }

    fn is_actor(&self, n: &str) -> bool {
        matches!(self.types.get(n), Some(TDef::Actor { .. }))
    }

    /// Does a value of this type hold authority (a capability, scope, task or actor)?
    fn contains_cap(&self, t: &Ty) -> bool {
        let mut seen = HashSet::new();
        self.contains_cap_in(&self.zonk(t), &mut seen)
    }

    fn contains_cap_in(&self, t: &Ty, seen: &mut HashSet<String>) -> bool {
        match t {
            Ty::Named(n, args) => {
                if CAPS.contains(&n.as_str()) || self.is_actor(n) {
                    return true;
                }
                if args.iter().any(|a| self.contains_cap_in(a, seen)) {
                    return true;
                }
                if !seen.insert(n.clone()) {
                    return false;
                }
                match self.types.get(n) {
                    Some(TDef::Record { fields, .. }) => fields.iter().any(|(_, f)| self.contains_cap_in(f, seen)),
                    Some(TDef::Enum { variants, .. }) => {
                        variants.iter().any(|(_, fs)| fs.iter().any(|(_, f)| self.contains_cap_in(f, seen)))
                    }
                    Some(TDef::Refined { base, .. }) | Some(TDef::Distinct { base }) => self.contains_cap_in(base, seen),
                    _ => false,
                }
            }
            Ty::Task(_) | Ty::ActorInit(_) => true,
            Ty::List(x) | Ty::Option(x) => self.contains_cap_in(x, seen),
            Ty::Map(a, b) | Ty::Result(a, b) => self.contains_cap_in(a, seen) || self.contains_cap_in(b, seen),
            Ty::Tuple(ts) => ts.iter().any(|x| self.contains_cap_in(x, seen)),
            _ => false,
        }
    }

    // ===== collection =====
    fn imports(&mut self, m: &'a Module) {
        for imp in &m.imports {
            let path = imp.path.join(".");
            let table: &[&str] = match path.as_str() {
                "std.fs" => &["Fs", "FsRead", "Path"],
                "std.path" => &["Path"],
                "std.cli" => &["Args"],
                "std.io" => &["Out", "In", "IoError", "System"],
                "std.concurrent" => &["Scope", "Task", "AskError", "TaskPanic", "Duration"],
                "std.time" => &["Clock", "Duration"],
                "std.rand" => &["Rng", "SecureRandom"],
                "std.env" => &["Env"],
                "std.process" => &["Process", "Signals"],
                "std.net" => &["Net", "TcpListener", "TcpStream", "UdpSocket"],
                "std.tls" => &["TlsStream", "TlsListener"],
                "std.collections" => &["Set", "Map", "List"],
                "std.math" => &[],
                "std.test" => &["Fs", "Clock", "Rng", "SecureRandom", "Env"],
                _ if self.user_modules.contains(&path) => continue,
                _ if self.std_items.contains_key(&path) => &[],
                _ => {
                    let msg = if path.starts_with("std.") {
                        format!("unknown standard module `{path}`")
                    } else {
                        format!("module `{path}` not found: a single file can import only `std` modules; use a project (`mizan new`) for multi-file programs")
                    };
                    self.err("M0103", imp.span, msg);
                    continue;
                }
            };
            for ImportName { name: n, span: sp, .. } in &imp.names {
                if !table.contains(&n.as_str()) && !self.std_items.get(&path).is_some_and(|v| v.contains(n)) {
                    self.err("M0103", *sp, format!("module `{path}` has no item `{n}`"));
                }
            }
        }
    }

    fn collect_decls(&mut self, modules: &'a [Module]) {
        for m in modules {
            for it in &m.items {
                let name = match &it.kind {
                    ItemKind::Record(r) => &r.name,
                    ItemKind::Enum(e) => &e.name,
                    ItemKind::Alias(a) => &a.name,
                    ItemKind::Actor(a) => &a.name,
                    ItemKind::Trait(t) => {
                        if !self.trait_names.insert(t.name.clone()) {
                            let why = if order::is_builtin_trait(&t.name) { " (it is built in)" } else { "" };
                            self.err("M0104", it.span, format!("trait `{}` is already defined{why}", t.name));
                        }
                        self.trait_decls.entry(t.name.clone()).or_insert(t);
                        continue;
                    }
                    _ => continue,
                };
                if BUILTIN_TYPES.contains(&name.as_str()) || self.decls.contains_key(name) || self.trait_names.contains(name) {
                    self.err("M0104", it.span, format!("type `{name}` is already defined"));
                    continue;
                }
                self.decls.insert(name.clone(), it);
            }
        }
    }

    fn decl_generics(&self, n: &str) -> Vec<String> {
        let gs = match self.decls.get(n).map(|i| &i.kind) {
            Some(ItemKind::Record(r)) => &r.generics,
            Some(ItemKind::Enum(e)) => &e.generics,
            Some(ItemKind::Alias(a)) => &a.generics,
            _ => return Vec::new(),
        };
        gs.iter().map(|g| g.name.clone()).collect()
    }

    /// The type parameters of a record, enum or alias with their bounds.
    fn decl_bounds(&self, n: &str) -> Vec<(String, Vec<TraitTy>)> {
        self.decl_generics.get(n).map(|g| g.params.clone()).unwrap_or_default()
    }

    /// Building a value of `n[args]` needs the bounds that `n` declares on its parameters.
    fn need_bounds(&mut self, n: &str, args: &[Ty], span: Span) {
        let Some(gs) = self.decl_generics.get(n).filter(|g| g.params.iter().any(|(_, bs)| !bs.is_empty())).cloned() else { return };
        let map: Vec<(String, Ty)> = gs.params.iter().map(|g| g.0.clone()).zip(args.iter().cloned()).collect();
        for ((_, bs), t) in gs.params.iter().zip(args) {
            for b in bs {
                self.pending.push((t.clone(), b.subst(&map), span));
            }
        }
        for (g, tr, an, t) in &gs.assoc_eq {
            self.pending_assoc.push((Ty::Param(g.clone()).subst(&map), tr.subst(&map), an.clone(), t.subst(&map), span));
        }
    }

    fn resolve_te(&mut self, te: &TypeExpr, gn: &[String], self_ty: Option<&Ty>) -> Ty {
        match &te.kind {
            TypeKind::Tuple(ts) if ts.is_empty() => Ty::Unit,
            TypeKind::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.resolve_te(t, gn, self_ty)).collect()),
            TypeKind::Fn(ps, r) => {
                let ps = ps.iter().map(|t| self.resolve_te(t, gn, self_ty)).collect();
                Ty::Fn(ps, Box::new(self.resolve_te(r, gn, self_ty)))
            }
            TypeKind::Named(n, a) if n == crate::types::INOUT => Ty::inout(self.resolve_te(&a[0], gn, self_ty)),
            TypeKind::Dyn(tr) => self.resolve_dyn(tr, te.span, gn, self_ty),
            TypeKind::Macro(_) => {
                self.err("M1108", te.span, "macro use was not expanded (macro expansion is not available here)");
                Ty::Error
            }
            TypeKind::Named(n, args) => {
                let a: Vec<Ty> = args.iter().map(|t| self.resolve_te(t, gn, self_ty)).collect();
                let want = |s: &mut Self, k: usize| {
                    if a.len() != k {
                        s.err("M0108", te.span, format!("`{n}` takes {k} type argument(s), found {}", a.len()));
                        false
                    } else {
                        true
                    }
                };
                if n.contains("::") {
                    // A parameter of the trait, in the copy of a default method.
                    if let Some((_, t)) = self.assoc_scope.iter().rev().find(|(k, _)| k == n) {
                        return t.clone();
                    }
                }
                if gn.contains(n) {
                    return if want(self, 0) { Ty::Param(n.clone()) } else { Ty::Error };
                }
                if let Some((base, an)) = n.split_once('.') {
                    if let Some((_, t)) = self.assoc_scope.iter().rev().find(|(k, _)| k == n) {
                        return t.clone();
                    }
                    let generic_base = gn.iter().any(|g| g == base) || (base == "Self" && matches!(self_ty, Some(Ty::Param(p)) if p == "Self"));
                    let known = self.assoc_names.contains(an);
                    if generic_base && known {
                        return Ty::Param(n.clone());
                    }
                    self.err("M0709", te.span, format!("unknown associated type `{n}`"));
                    return Ty::Error;
                }
                if n == "Self" {
                    return match self_ty {
                        Some(t) => t.clone(),
                        None => {
                            self.err("M0102", te.span, "`Self` is only valid inside traits and impls");
                            Ty::Error
                        }
                    };
                }
                if n == "Ptr" {
                    return if want(self, 1) { Ty::Named("Ptr".into(), a) } else { Ty::Error };
                }
                let simple = match n.as_str() {
                    "Int" | "CInt" | "CUInt" | "CLong" | "CSize" | "CChar" => Some(Ty::Int),
                    "CFloat" | "CDouble" => Some(Ty::Float),
                    "CStr" | "CText" => Some(Ty::Str),
                    "CBytes" => Some(Ty::named("Bytes")),
                    "Float64" => Some(Ty::Float),
                    "Bool" => Some(Ty::Bool),
                    "String" => Some(Ty::Str),
                    "Unit" => Some(Ty::Unit),
                    "Duration" => Some(Ty::Duration),
                    "Range" => Some(Ty::Range),
                    "Bytes" => Some(Ty::named("Bytes")),
                    s if IntKind::from_name(s).is_some() => IntKind::from_name(s).map(Ty::Sized),
                    s if OPAQUE.contains(&s) => Some(Ty::named(s)),
                    _ => None,
                };
                if let Some(t) = simple {
                    return if want(self, 0) { t } else { Ty::Error };
                }
                let one = |s: &mut Self, f: fn(Box<Ty>) -> Ty| if want(s, 1) { f(Box::new(a[0].clone())) } else { Ty::Error };
                match n.as_str() {
                    "List" => return one(self, Ty::List),
                    "Option" => return one(self, Ty::Option),
                    "Task" => return one(self, Ty::Task),
                    "Sender" | "Receiver" | "Set" => {
                        return if want(self, 1) { Ty::Named(n.clone(), vec![a[0].clone()]) } else { Ty::Error };
                    }
                    "Map" => return if want(self, 2) { Ty::Map(Box::new(a[0].clone()), Box::new(a[1].clone())) } else { Ty::Error },
                    "Result" => {
                        return if want(self, 2) { Ty::Result(Box::new(a[0].clone()), Box::new(a[1].clone())) } else { Ty::Error }
                    }
                    _ => {}
                }
                if let Some(item) = self.decls.get(n).copied() {
                    let gs = self.decl_generics(n);
                    if !want(self, gs.len()) {
                        return Ty::Error;
                    }
                    if let ItemKind::Alias(AliasDecl { kind: AliasKind::Plain(target), .. }) = &item.kind {
                        self.alias_depth += 1;
                        if self.alias_depth > 32 {
                            self.alias_depth -= 1;
                            self.err("M0102", te.span, format!("type alias `{n}` refers to itself"));
                            return Ty::Error;
                        }
                        let t = self.resolve_te(target, &gs, self_ty);
                        self.alias_depth -= 1;
                        let map: Vec<(String, Ty)> = gs.into_iter().zip(a).collect();
                        return t.subst(&map);
                    }
                    return Ty::Named(n.clone(), a);
                }
                self.err_note("M0102", te.span, format!("unknown type `{n}`"), crate::hints::ty(n));
                Ty::Error
            }
        }
    }

    fn collect_types(&mut self, modules: &'a [Module]) {
        for m in modules {
            for it in &m.items {
                let gs: &[Generic] = match &it.kind {
                    ItemKind::Record(r) => &r.generics,
                    ItemKind::Enum(e) => &e.generics,
                    ItemKind::Alias(a) => &a.generics,
                    _ => &[],
                };
                if let ItemKind::Record(RecordDecl { name, .. }) | ItemKind::Enum(EnumDecl { name, .. }) | ItemKind::Alias(AliasDecl { name, .. }) = &it.kind {
                    let scope_len = self.assoc_scope.len();
                    let gs = self.generics(gs, &[], None);
                    self.assoc_scope.truncate(scope_len);
                    self.decl_generics.insert(name.clone(), gs);
                }
                match &it.kind {
                    ItemKind::Record(r) => {
                        let gs: Vec<String> = r.generics.iter().map(|g| g.name.clone()).collect();
                        let mut fields: Vec<(String, Ty)> = Vec::new();
                        for f in &r.fields {
                            if fields.iter().any(|(n, _)| n == &f.name) {
                                self.err("M0104", f.span, format!("field `{}` is declared twice", f.name));
                            }
                            let t = self.resolve_te(&f.ty, &gs, None);
                            fields.push((f.name.clone(), t));
                        }
                        let defaults = r.fields.iter().filter_map(|f| Some((f.name.clone(), Self::default_value(&f.default)?))).collect();
                        self.field_defaults.insert(r.name.clone(), defaults);
                        self.types.insert(r.name.clone(), TDef::Record { generics: gs, fields });
                    }
                    ItemKind::Enum(e) => {
                        let gs: Vec<String> = e.generics.iter().map(|g| g.name.clone()).collect();
                        let mut variants = Vec::new();
                        for v in &e.variants {
                            if RESERVED_VARIANTS.contains(&v.name.as_str()) || self.variants.contains_key(&v.name) {
                                self.err("M0104", v.span, format!("variant name `{}` is already used; variant names must be unique", v.name));
                                continue;
                            }
                            self.variants.insert(v.name.clone(), e.name.clone());
                            let fs = v.fields.iter().map(|f| (f.name.clone(), self.resolve_te(&f.ty, &gs, None))).collect();
                            variants.push((v.name.clone(), fs));
                        }
                        self.types.insert(e.name.clone(), TDef::Enum { generics: gs, variants });
                    }
                    ItemKind::Alias(a) => {
                        let gs: Vec<String> = a.generics.iter().map(|g| g.name.clone()).collect();
                        match &a.kind {
                            AliasKind::Plain(_) => {}
                            AliasKind::Distinct(b) => {
                                let base = self.resolve_te(b, &gs, None);
                                self.types.insert(a.name.clone(), TDef::Distinct { base });
                            }
                            AliasKind::Refined { base, lo, hi, pred } => {
                                let base = self.resolve_te(base, &gs, None);
                                self.types.insert(
                                    a.name.clone(),
                                    TDef::Refined { generics: gs, base, lo: *lo, hi: *hi, pred: pred.as_ref() },
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn sig_of(&mut self, f: &FnDecl, self_ty: Option<&Ty>, outer: &[String]) -> Sig {
        let mut gn: Vec<String> = outer.to_vec();
        for g in &f.generics {
            if gn.contains(&g.name) {
                self.err("M0104", g.span, format!("the type parameter `{}` is declared twice", g.name));
            }
            gn.push(g.name.clone());
        }
        let scope_len = self.assoc_scope.len();
        let Generics { params: generics, assoc_eq } = self.generics(&f.generics, outer, self_ty);
        let mut params = Vec::new();
        let mut has_self = false;
        for (i, p) in f.params.iter().enumerate() {
            let ty = match (&p.ty, p.name.as_str()) {
                (None, "self") => {
                    if i != 0 {
                        self.err("M0202", p.span, "`self` must be the first parameter");
                    }
                    has_self = true;
                    match self_ty {
                        Some(t) => t.clone(),
                        None => {
                            self.err("M0102", p.span, "`self` is only valid in impl and trait methods");
                            Ty::Error
                        }
                    }
                }
                (None, _) => {
                    self.err("M0107", p.span, format!("parameter `{}` needs a type annotation", p.name));
                    Ty::Error
                }
                (Some(te), _) => self.resolve_te(te, &gn, self_ty),
            };
            if params.iter().any(|q: &PSig| q.name == p.name) {
                self.err("M0104", p.span, format!("parameter `{}` is declared twice", p.name));
            }
            let default = Self::default_value(&p.default);
            params.push(PSig { name: p.name.clone(), ty, inout: p.inout, sink: p.sink, default });
        }
        if f.is_pub && f.ret.is_none() {
            self.err("M0106", f.name_span, format!("public function `{}` must declare its return type (write `-> Unit` if it returns nothing)", f.name));
        }
        let ret = match &f.ret {
            Some(te) => self.resolve_te(te, &gn, self_ty),
            None => Ty::Unit,
        };
        let pure_ = !params.iter().any(|p| self.contains_cap(&p.ty));
        self.assoc_scope.truncate(scope_len);
        Sig { generics, params, ret, has_self, pure_, assoc_eq }
    }

    fn collect_fns(&mut self, modules: &'a [Module]) {
        for m in modules {
            for it in &m.items {
                if let ItemKind::Fn(f) = &it.kind {
                    let reported = self.diags.len();
                    let sig = self.sig_of(f, None, &[]);
                    if crate::is_default(&f.name) {
                        // Its types are those of the parameter or field, which is checked too.
                        self.diags.truncate(reported);
                        self.fns.insert(f.name.clone(), (sig, f));
                        continue;
                    }
                    if self.fns.contains_key(&f.name) || self.decls.contains_key(&f.name) || self.variants.contains_key(&f.name) {
                        self.err("M0104", f.name_span, format!("`{}` is already defined", f.name));
                        continue;
                    }
                    self.fns.insert(f.name.clone(), (sig, f));
                }
            }
        }
    }

    fn collect_traits_impls(&mut self, modules: &'a [Module]) {
        let self_p = Ty::Param("Self".into());
        for m in modules {
            for it in &m.items {
                if let ItemKind::Trait(t) = &it.kind {
                    let mut methods = BTreeMap::new();
                    let mut outer = vec!["Self".to_string()];
                    for g in &t.generics {
                        if outer.contains(&g.name) {
                            self.err("M0104", g.span, format!("the type parameter `{}` is declared twice", g.name));
                        }
                        outer.push(g.name.clone());
                    }
                    let scope_len = self.assoc_scope.len();
                    let generics = self.generics(&t.generics, &outer[..1], Some(&self_p));
                    for f in &t.methods {
                        let s = self.sig_of(f, Some(&self_p), &outer);
                        if methods.insert(f.name.clone(), s).is_some() {
                            self.err("M0104", f.name_span, format!("method `{}` is declared twice", f.name));
                        }
                    }
                    self.assoc_scope.truncate(scope_len);
                    self.traits.insert(t.name.clone(), TraitInfo { generics, methods, decl: t });
                }
            }
        }
        // Where each trait and type is declared: in std (prelude and `std.*`) or in the program.
        let mut std_decl: HashMap<String, bool> = HashMap::new();
        for m in modules {
            for it in &m.items {
                let n = match &it.kind {
                    ItemKind::Trait(t) => &t.name,
                    ItemKind::Record(r) => &r.name,
                    ItemKind::Enum(e) => &e.name,
                    ItemKind::Alias(a) => &a.name,
                    ItemKind::Actor(a) => &a.name,
                    _ => continue,
                };
                std_decl.insert(n.clone(), is_std_module(m));
            }
        }
        let foreign = |n: &str| std_decl.get(n).copied().unwrap_or(true);
        for m in modules {
            for it in &m.items {
                let ItemKind::Impl(im) = &it.kind else { continue };
                let outer_scope = self.assoc_scope.len();
                self.collect_impl(im, is_std_module(m), &foreign);
                self.assoc_scope.truncate(outer_scope);
            }
        }
    }

    /// One `impl` block: its type and trait, the coherence rules, and its methods.
    fn collect_impl(&mut self, im: &'a ImplDecl, in_std: bool, foreign: &dyn Fn(&str) -> bool) {
        let gn: Vec<String> = im.generics.iter().map(|g| g.name.clone()).collect();
        let generics = self.generics(&im.generics, &[], None);
        let target = self.resolve_te(&im.target, &gn, None);
        if target == Ty::Error {
            return;
        }
        let key = match self.type_key(&target) {
            Some(k) if in_std || !OPAQUE.contains(&k.as_str()) => k,
            _ => {
                self.err("M0704", im.target.span, format!("cannot implement methods for `{target}` (only named types, Int, the sized integers, Float64, Bool, String, Range, List, Map, Option and Result)"));
                return;
            }
        };
        let args: Vec<Ty> = im.trait_args.iter().map(|t| self.resolve_te(t, &gn, Some(&target))).collect();
        if args.contains(&Ty::Error) {
            return;
        }
        let tkey = crate::impl_trait_key(im);
        if let Some((tn, sp)) = &im.trait_name {
            if !self.trait_names.contains(tn) {
                self.err("M0102", *sp, format!("unknown trait `{tn}`"));
                return;
            }
            if self.trait_arity(tn, args.len(), *sp).is_none() {
                return;
            }
        }
        let trait_name = im.trait_name.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        let tr = TraitTy { name: trait_name.clone(), args: args.clone() };
        if !in_std {
            let own = |t: &Ty| match t {
                Ty::Named(n, _) => !foreign(n),
                Ty::Dyn(d) => !foreign(&d.name),
                _ => false,
            };
            let trait_foreign = im.trait_name.as_ref().is_none_or(|(n, _)| foreign(n)) && !args.iter().any(own);
            if foreign(&key) && trait_foreign {
                let (what, rule) = match (&im.trait_name, args.is_empty()) {
                    (Some(_), true) => (format!("trait `{tr}`"), "the trait or the type"),
                    (Some(_), false) => (format!("trait `{tr}`"), "the trait, the type or one of the trait's type arguments"),
                    (None, _) => ("inherent methods".to_string(), "the trait or the type"),
                };
                self.err("M0707", im.target.span, format!("orphan impl: {what} for `{target}`; an impl must be in the program that declares {rule}"));
                return;
            }
        }
        if im.trait_name.is_some() && order::is_builtin_trait(&trait_name) {
            self.builtin_trait_impl(im, &trait_name, target, key, generics, &gn);
            return;
        }
        if im.trait_name.is_some() {
            // `impl[T] Convert[Int] for Meters`: no use of the impl could say what `T` is.
            let mut fixed: Vec<Ty> = args.iter().chain([&target]).cloned().collect();
            for (g, _, _, t) in &generics.assoc_eq {
                if fixed.iter().any(|f| f.any(&|x| matches!(x, Ty::Param(p) if p == g))) {
                    fixed.push(t.clone());
                }
            }
            for g in &im.generics {
                if !fixed.iter().any(|f| f.any(&|x| matches!(x, Ty::Param(p) if *p == g.name))) {
                    self.err("M0711", g.span, format!("nothing says what `{}` is where this impl is used: it occurs neither in `{tr}` nor in `{target}`", g.name));
                    return;
                }
            }
            let olds: Vec<(Ty, Vec<Ty>, Generics)> = self.impls_of(&trait_name, &key).iter().map(|i| (i.self_ty.clone(), i.args.clone(), i.generics.clone())).collect();
            for (o, oargs, ogs) in olds {
                if !self.overlap((&args, &generics), (&oargs, &ogs)) {
                    continue;
                }
                if generics.params.is_empty() && ogs.params.is_empty() && o == target {
                    self.err("M0702", im.span, format!("`{target}` already implements `{tr}`"));
                } else if args.is_empty() {
                    self.err("M0706", im.span, format!("overlapping impls of `{tr}`: `{target}` and `{o}` (impls are chosen by the outer type, so at most one impl per trait and type constructor)"));
                } else {
                    let otr = TraitTy { name: trait_name.clone(), args: oargs };
                    self.err("M0706", im.span, format!("overlapping impls: `{tr}` for `{target}` and `{otr}` for `{o}` could both be meant (impls are chosen by the trait's type arguments and the outer type)"));
                }
                return;
            }
        }
        // Associated types.
        let declared = self.assoc_of_trait(&trait_name);
        let mut assoc: Vec<(String, Ty)> = Vec::new();
        for (an, te, sp) in &im.assoc {
            if !declared.contains(an) {
                self.err("M0708", *sp, format!("`{an}` is not an associated type of {}", if trait_name.is_empty() { "an inherent impl".into() } else { format!("trait `{trait_name}`") }));
                continue;
            }
            let t = self.resolve_te(te, &gn, Some(&target));
            assoc.push((an.clone(), t));
        }
        let mut assoc_missing = false;
        for a in declared.iter().filter(|a| !assoc.iter().any(|(b, _)| b == *a)) {
            assoc_missing = true;
            self.err("M0708", im.span, format!("impl of `{tr}` for `{target}` is missing associated type `type {a} = ...`"));
        }
        self.enter_impl(&trait_name, &args, &assoc);
        let (mut methods, mut blocks) = self.impls.remove(&(tkey.clone(), key.clone())).map(|i| (i.methods, i.blocks)).unwrap_or_default();
        for f in &im.methods {
            let s = self.sig_of(f, Some(&target), &gn);
            if methods.contains_key(&f.name) {
                self.err("M0104", f.name_span, format!("method `{}` is already defined for `{target}`", f.name));
                continue;
            }
            methods.insert(f.name.clone(), (s, f));
            if tkey.is_empty() {
                blocks.insert(f.name.clone(), (target.clone(), generics.clone()));
            }
        }
        if im.trait_name.is_some() {
            self.impl_methods(im, &tr, &target, &assoc, assoc_missing, &mut methods);
        }
        self.impls.insert((tkey, key), ImplInfo { self_ty: target, trait_name, args, generics, decl: im, assoc, methods, blocks });
    }

    /// Bring what an impl fixes into scope: `Self.Item`, and in the copies of default methods the
    /// parameters of the trait, which `desugar` named `Trait::T`. The caller truncates
    /// `assoc_scope`.
    fn enter_impl(&mut self, trait_name: &str, args: &[Ty], assoc: &[(String, Ty)]) {
        for (an, t) in assoc {
            self.assoc_scope.push((format!("Self.{an}"), t.clone()));
        }
        if let Some(d) = self.trait_decls.get(trait_name) {
            self.assoc_scope.extend(d.generics.iter().zip(args).map(|(g, t)| (crate::desugar::copied_param(trait_name, &g.name), t.clone())));
        }
    }

    /// The methods of an impl are those of its trait, with the same signatures.
    fn impl_methods(&mut self, im: &ImplDecl, tr: &TraitTy, target: &Ty, assoc: &[(String, Ty)], assoc_missing: bool, methods: &mut BTreeMap<String, (Sig, &'a FnDecl)>) {
        let info = &self.traits[&tr.name];
        let tm: Vec<(String, Sig)> = info.methods.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut map = vec![("Self".to_string(), target.clone())];
        map.extend(info.generics.params.iter().map(|g| g.0.clone()).zip(tr.args.iter().cloned()));
        for (an, t) in assoc {
            map.push((format!("Self.{an}"), t.clone()));
        }
        let tbounds: Vec<(Ty, TraitTy)> = info.generics.params.iter().zip(&tr.args).flat_map(|((_, bs), t)| bs.iter().map(|b| (t.clone(), b.subst(&map)))).collect();
        self.impl_bounds.extend(tbounds.into_iter().map(|(t, b)| (t, b, im.generics.clone(), im.span)));
        let tn = &tr.name;
        for (mn, ts) in &tm {
            // A call on the concrete type has the trait's default values.
            if let Some((is, _)) = methods.get_mut(mn) {
                is.params.iter_mut().zip(&ts.params).for_each(|(p, t)| p.default.clone_from(&t.default));
            }
            let Some((is, f)) = methods.get(mn) else {
                self.err("M0701", im.span, format!("impl of `{tr}` for `{target}` is missing method `{mn}`"));
                continue;
            };
            if assoc_missing {
                continue;
            }
            // The type parameters of the method itself may have other names.
            let mut map = map.clone();
            map.extend(ts.generics.iter().zip(&is.generics).map(|((a, _), (b, _))| (a.clone(), Ty::Param(b.clone()))));
            let want: Vec<Ty> = ts.params.iter().map(|p| p.ty.subst(&map)).collect();
            let got: Vec<Ty> = is.params.iter().map(|p| p.ty.clone()).collect();
            let inout_differs = ts.params.iter().zip(&is.params).any(|(a, b)| a.inout != b.inout);
            let bounds = |s: &Sig, map: &[(String, Ty)]| -> Vec<Vec<TraitTy>> { s.generics.iter().map(|(_, bs)| bs.iter().map(|b| b.subst(map)).collect()).collect() };
            let f = *f;
            if want != got || inout_differs || ts.ret.subst(&map) != is.ret || ts.has_self != is.has_self || bounds(ts, &map) != bounds(is, &[]) {
                let ws = Ty::func(want, ts.ret.subst(&map));
                let own = if ts.generics.is_empty() { String::new() } else { format!(" with the type parameters of the trait's `{mn}`") };
                let which = ts.params.iter().zip(&is.params).find(|(a, b)| a.inout != b.inout).map(|(a, _)| {
                    format!(", where `{}` is {}`inout`", a.name, if a.inout { "" } else { "not " })
                });
                self.err("M0701", f.name_span, format!("method `{mn}` does not match trait `{tn}`: expected `{ws}`{own}{}", which.unwrap_or_default()));
                continue;
            }
            // A call can name its arguments, and does not know which impl it reaches. A single
            // argument needs no name.
            let named = |s: &Sig| s.params.iter().filter(|p| p.name != "self").map(|p| p.name.clone()).collect::<Vec<_>>();
            let (a, b) = (named(ts), named(is));
            if let Some((x, y)) = a.iter().zip(&b).find(|(x, y)| x != y && a.len() > 1) {
                self.err("M0701", f.name_span, format!("method `{mn}` does not match trait `{tn}`: the parameter `{y}` is `{x}` there, and calls may name it"));
            }
        }
        for (mn, (_, f)) in methods.iter() {
            if !tm.iter().any(|(n, _)| n == mn) {
                let sp = f.name_span;
                self.diags.push(Diagnostic::new("M0701", sp, format!("`{mn}` is not a method of trait `{tn}`")));
            }
        }
    }

    /// `trait Convert[T: Show]`: the arguments that an impl gives have the bounds. Checked once
    /// all impls are known.
    fn check_impl_bounds(&mut self) {
        for (t, b, gs, span) in std::mem::take(&mut self.impl_bounds) {
            let scope_len = self.assoc_scope.len();
            let gs = self.generics(&gs, &[], None);
            self.new_cx(gs.params, None, Ty::Unit);
            if !self.satisfies(&t, &b) {
                self.err("M0701", span, format!("type `{t}` does not implement trait `{b}`, which the trait asks of its type argument"));
            }
            self.assoc_scope.truncate(scope_len);
        }
    }

    fn collect_actors(&mut self, modules: &'a [Module]) {
        for m in modules {
            for it in &m.items {
                let ItemKind::Actor(a) = &it.kind else { continue };
                self.cx = Cx::default();
                self.cx.frames.push(Frame { ret: Ty::Unit, loops: Vec::new() });
                let mut fields = Vec::new();
                for f in &a.fields {
                    let t = match &f.ty {
                        Some(te) => {
                            let t = self.resolve_te(te, &[], None);
                            self.check(&f.init, Some(&t));
                            t
                        }
                        None => {
                            let t = self.infer(&f.init, None);
                            self.root(&t)
                        }
                    };
                    fields.push((f.name.clone(), self.zonk(&t)));
                }
                self.flush_pending();
                let mut handlers = BTreeMap::new();
                for h in &a.handlers {
                    let s = self.sig_of(h, None, &[]);
                    for p in h.params.iter().filter(|p| p.inout) {
                        self.err("M0208", p.span, format!("parameter `{}` of an actor handler cannot be `inout`: a message carries a copy, so the sender would never see the change; return the new value and `ask` for it", p.name));
                    }
                    if handlers.insert(h.name.clone(), s).is_some() {
                        self.err("M0104", h.name_span, format!("handler `{}` is declared twice", h.name));
                    }
                }
                self.types.insert(a.name.clone(), TDef::Actor { fields, handlers });
            }
        }
    }

    // ===== bodies =====
    fn new_cx(&mut self, generics: Vec<(String, Vec<TraitTy>)>, self_ty: Option<Ty>, ret: Ty) {
        self.cx = Cx { generics, self_ty, ..Cx::default() };
        self.cx.frames.push(Frame { ret, loops: Vec::new() });
    }

    fn push_local(&mut self, name: &str, ty: Ty, mutable: bool, init: bool) {
        let frame = self.cx.frames.len().saturating_sub(1);
        self.cx.locals.push(Local { name: name.to_string(), ty, mutable, init, frame });
    }

    fn contract<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let prev = (self.cx.in_contract, self.cx.contract_start);
        if !self.cx.in_contract {
            self.cx.in_contract = true;
            self.cx.contract_start = self.cx.locals.len();
        }
        let r = f(self);
        self.cx.in_contract = prev.0;
        self.cx.contract_start = prev.1;
        r
    }

    fn check_bodies(&mut self, modules: &'a [Module]) {
        for m in modules {
            self.mod_level = m.level;
            for it in &m.items {
                match &it.kind {
                    ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {
                        self.err("M1108", it.span, "macro was not expanded (macro expansion is not available here)");
                    }
                    ItemKind::Fn(f) => {
                        if let Some((sig, d)) = self.fns.get(&f.name).cloned() {
                            if std::ptr::eq(d, f) {
                                self.check_fn(f, &sig, None, None);
                            }
                        }
                    }
                    ItemKind::Record(r) => {
                        if let Some(TDef::Record { generics, fields, .. }) = self.types.get(&r.name).cloned() {
                            if let Some(body) = &r.drop {
                                let gs = self.decl_bounds(&r.name);
                                let self_ty = Ty::Named(r.name.clone(), generics.iter().map(|g| Ty::Param(g.clone())).collect());
                                self.new_cx(gs, Some(self_ty.clone()), Ty::Unit);
                                self.push_local("self", self_ty, false, true);
                                for (n, t) in &fields {
                                    self.push_local(n, t.clone(), false, true);
                                }
                                self.check(body, Some(&Ty::Unit));
                                self.flush_pending();
                            }
                            if r.invariants.is_empty() {
                                continue;
                            }
                            self.new_cx(self.decl_bounds(&r.name), None, Ty::Unit);
                            for (n, t) in &fields {
                                self.push_local(n, t.clone(), false, true);
                            }
                            for inv in &r.invariants {
                                self.contract(|s| s.check(inv, Some(&Ty::Bool)));
                            }
                            self.flush_pending();
                        }
                    }
                    ItemKind::Alias(a) => {
                        if let Some(TDef::Refined { base, lo, hi, pred, .. }) = self.types.get(&a.name).cloned() {
                            if (lo.is_some() || hi.is_some()) && self.root(&base) != Ty::Int {
                                self.err("M0300", a.span, format!("`range` refines `Int` (and its refinements) only, but the base of `{}` is `{base}`; range refinements of the sized integer types are not supported yet", a.name));
                            }
                            if let (Some(l), Some(h)) = (lo, hi) {
                                if l > h {
                                    self.err("M0301", a.span, format!("empty range {l}..={h}"));
                                }
                            }
                            if let Some(p) = pred {
                                self.new_cx(self.decl_bounds(&a.name), None, Ty::Unit);
                                self.push_local("it", base.clone(), false, true);
                                self.contract(|s| s.check(p, Some(&Ty::Bool)));
                                self.flush_pending();
                            }
                        }
                    }
                    ItemKind::Trait(t) => {
                        // Contracts on trait method signatures: `mizan prove` checks every impl
                        // against them and uses them at dynamic and generic calls.
                        for m in t.methods.iter().filter(|m| !m.requires.is_empty() || !m.ensures.is_empty()) {
                            let Some(sig) = self.traits.get(&t.name).and_then(|ti| ti.methods.get(&m.name)).cloned() else { continue };
                            let mut gens = self.trait_scope(t);
                            gens.extend(sig.generics.iter().cloned());
                            self.new_cx(gens, Some(Ty::Param("Self".into())), sig.ret.clone());
                            self.cx.trait_ctx = Some(t.name.clone());
                            for p in &sig.params {
                                self.push_local(&p.name, p.ty.clone(), false, true);
                            }
                            for r in &m.requires {
                                self.contract(|s| s.check(r, Some(&Ty::Bool)));
                            }
                            self.push_local("result", sig.ret.clone(), false, true);
                            for en in &m.ensures {
                                self.contract(|s| s.check(en, Some(&Ty::Bool)));
                            }
                            self.flush_pending();
                        }
                        for law in &t.laws {
                            // Laws run on plain data only, so `Self` can be compared there.
                            let gens = self.trait_scope(t);
                            let gn: Vec<String> = gens.iter().map(|g| g.0.clone()).collect();
                            self.new_cx(gens, Some(Ty::Param("Self".into())), Ty::Bool);
                            self.cx.trait_ctx = Some(t.name.clone());
                            let mut ps = Vec::new();
                            for p in &law.params {
                                let ty = match &p.ty {
                                    Some(te) => self.resolve_te(te, &gn, Some(&Ty::Param("Self".into()))),
                                    None => {
                                        self.err("M0107", p.span, "law parameters need types");
                                        Ty::Error
                                    }
                                };
                                self.push_local(&p.name, ty.clone(), false, true);
                                ps.push((p.name.clone(), ty));
                            }
                            self.contract(|s| s.check(&law.body, Some(&Ty::Bool)));
                            self.flush_pending();
                            self.law_params.insert((t.name.clone(), law.name.clone()), ps);
                        }
                    }
                    ItemKind::Impl(im) => {
                        let scope_len = self.assoc_scope.len();
                        let gn: Vec<String> = im.generics.iter().map(|g| g.name.clone()).collect();
                        let igen = self.generics(&im.generics, &[], None).params;
                        let target = self.resolve_te(&im.target, &gn, None);
                        let ikey = (crate::impl_trait_key(im), self.type_key(&target).unwrap_or_default());
                        let Some(info) = self.impls.get(&ikey) else {
                            self.assoc_scope.truncate(scope_len);
                            continue;
                        };
                        let (args, assoc) = (info.args.clone(), info.assoc.clone());
                        self.enter_impl(ikey.0.split('[').next().unwrap_or_default(), &args, &assoc);
                        for f in &im.methods {
                            let found = self.impls.get(&ikey).and_then(|i| i.methods.get(&f.name).cloned());
                            if let Some((mut sig, d)) = found {
                                if std::ptr::eq(d, f) {
                                    let mut g = igen.clone();
                                    g.extend(sig.generics);
                                    sig.generics = g;
                                    self.check_fn(f, &sig, Some(target.clone()), None);
                                }
                            }
                        }
                        self.assoc_scope.truncate(scope_len);
                    }
                    ItemKind::Enum(_) => {}
                    ItemKind::Test(t) => {
                        self.new_cx(Vec::new(), None, Ty::Unit);
                        self.check(&t.body, Some(&Ty::Unit));
                        self.flush_pending();
                    }
                    ItemKind::Actor(a) => {
                        let Some(TDef::Actor { fields, handlers, .. }) = self.types.get(&a.name).cloned() else { continue };
                        for inv in &a.invariants {
                            self.new_cx(Vec::new(), None, Ty::Unit);
                            for (n, t) in &fields {
                                self.push_local(n, t.clone(), false, true);
                            }
                            self.contract(|s| s.check(inv, Some(&Ty::Bool)));
                            self.flush_pending();
                        }
                        for h in &a.handlers {
                            if let Some(sig) = handlers.get(&h.name) {
                                self.check_fn(h, sig, None, Some(&fields));
                            }
                        }
                    }
                }
            }
        }
    }

    fn check_fn(&mut self, f: &'a FnDecl, sig: &Sig, self_ty: Option<Ty>, actor_fields: Option<&[(String, Ty)]>) {
        let scope_len = self.assoc_scope.len();
        for (g, _, an, t) in &sig.assoc_eq {
            self.assoc_scope.push((format!("{g}.{an}"), t.clone()));
        }
        self.check_fn_inner(f, sig, self_ty, actor_fields);
        self.assoc_scope.truncate(scope_len);
    }

    fn check_fn_inner(&mut self, f: &'a FnDecl, sig: &Sig, self_ty: Option<Ty>, actor_fields: Option<&[(String, Ty)]>) {
        self.new_cx(sig.generics.clone(), self_ty, sig.ret.clone());
        if crate::is_default(&f.name) && self.contains_cap(&sig.ret) {
            let name = crate::desugar::const_label(f);
            let d = Diagnostic::new("M0132", f.span, format!("{name} would be a capability (`{}`), which a function only gets from its caller", sig.ret));
            self.diags.push(d.with_note("without the default value, each call shows what it hands over"));
        } else if crate::desugar::is_const(f) && self.contains_cap(&sig.ret) {
            self.err("M0131", f.name_span, format!("constant `{}` has type `{}`, which is not plain data; every use shares one value", f.name, sig.ret));
        }
        if let Some(fields) = actor_fields {
            self.cx.in_handler = true;
            for (n, t) in fields {
                self.push_local(n, t.clone(), true, true);
            }
        }
        for p in &sig.params {
            self.push_local(&p.name, p.ty.clone(), p.inout, true);
        }
        self.cx.proved = actor_fields.is_none() && (f.level.is_some() || self.mod_level.is_some());
        self.cx.ghost_ok = f.kind != FnKind::Normal;
        for r in &f.requires {
            self.contract(|s| s.check(r, Some(&Ty::Bool)));
        }
        if let Some(d) = &f.decreases {
            self.contract(|s| s.check(d, Some(&Ty::Int)));
        }
        if let Some(b) = &f.body {
            self.check(b, Some(&sig.ret));
        }
        if !f.ensures.is_empty() {
            self.push_local("result", sig.ret.clone(), false, true);
            for en in &f.ensures {
                self.contract(|s| s.check(en, Some(&Ty::Bool)));
            }
        }
        self.flush_pending();
    }

    /// A method of trait `tr` that hands out a `Self` of its own making. The impl of a base type
    /// makes values that a refinement of it may not hold, so the refinement does not have the
    /// trait through its base.
    fn makes_self(&self, tr: &str) -> Option<&str> {
        let has_self = |t: &Ty| t.any(&|x| matches!(x, Ty::Param(p) if p == "Self"));
        let makes = |s: &Sig| has_self(&s.ret) || s.params.iter().any(|p| p.ty.any(&|t| matches!(t, Ty::Fn(ps, _) if ps.iter().any(has_self))));
        self.traits.get(tr)?.methods.iter().find(|(_, s)| makes(s)).map(|(n, _)| n.as_str())
    }

    /// Why the refinement `t` does not have the trait `tr` of its base type.
    fn why_not_refined(&self, t: &Ty, tr: &TraitTy) -> Option<String> {
        let base = self.refined_base(t).filter(|b| self.satisfies(b, tr))?;
        let m = self.makes_self(&tr.name)?;
        Some(format!("`{base}` implements it, but `{}.{m}` makes values that may not be a `{t}`; write an `impl {tr} for {t}` that checks them", tr.name))
    }

    fn flush_pending(&mut self) {
        self.settle_pending();
        self.flush_needs();
        self.flush_drops();
        for (t, tr, an, want, sp) in std::mem::take(&mut self.pending_assoc) {
            let z = self.zonk(&t);
            let got = self.assoc_of(&tr, &z, &an);
            if let Some(g) = got {
                if !self.trial(|s| s.unify(&g, &want)) {
                    let (g, w) = (self.zonk(&g), self.zonk(&want));
                    let bound = TraitTy { name: tr.name.clone(), args: tr.args.iter().map(|t| self.zonk(t)).chain([TraitTy::assoc(&an, w.clone())]).collect() };
                    self.err("M0710", sp, format!("`{z}.{an}` is `{g}`, but the bound `{bound}` requires `{w}`"));
                }
            }
        }
        for (t, tr, sp) in std::mem::take(&mut self.pending) {
            let z = self.zonk(&t);
            let tr = TraitTy { name: tr.name.clone(), args: tr.args.iter().map(|t| self.zonk(t)).collect() };
            if self.ambiguous(&z, &tr, sp) {
                continue;
            }
            // Nothing fixed the type parameter: it would be `Unit`, which the bound rules out.
            if let Ty::Var(v) = z {
                if !self.satisfies(&Ty::Unit, &tr) {
                    if let Some(name) = self.var_params.remove(&v) {
                        let d = Diagnostic::new("M0109", sp, format!("cannot infer the type parameter `{name}`, which must implement `{tr}`"));
                        self.diags.push(d.with_note("give the type: `f[Type](...)` for a function, `List[Type].f(...)` for a function of a type, or annotate the value that should fix it, as in `let x: Wrapper[Type] = ...`"));
                    }
                    continue;
                }
            }
            if !self.satisfies(&z, &tr) {
                let d = Diagnostic::new("M0701", sp, format!("type `{z}` does not implement trait `{tr}`"));
                let derive = (tr.name == "JsonData" && matches!(z, Ty::Named(..))).then(|| format!("put `@derive(Json)` on the declaration of `{z}`"));
                let why = self.why_not(&z, &tr.name).or(derive).or_else(|| self.why_not_refined(&z, &tr)).or_else(|| self.other_impls(&tr, &z));
                self.diags.push(match why {
                    Some(why) => d.with_note(why),
                    None => d,
                });
            }
        }
    }

    fn check_main(&mut self) {
        if let Some((sig, f)) = self.fns.get("main") {
            let params_ok = sig.params.is_empty() || (sig.params.len() == 1 && !sig.params[0].inout && sig.params[0].ty == Ty::named("System"));
            let ret_ok = match &sig.ret {
                Ty::Unit => true,
                Ty::Result(t, _) => **t == Ty::Unit,
                _ => false,
            };
            if !params_ok || !ret_ok {
                let sp = f.name_span;
                self.err("M0801", sp, "`main` must be `fn main(sys: System) -> Unit` or return `Result[Unit, E]` (the parameter may be omitted)");
            }
        }
    }

    fn finish(&mut self) -> CheckOutput {
        let mut ann = std::mem::take(&mut self.ann);
        let z = |s: &Self, t: &Ty| {
            s.zonk(t).walk(&mut |x| if matches!(x, Ty::Var(_)) { Some(Ty::Unit) } else { None })
        };
        for (id, t) in std::mem::take(&mut self.tys) {
            ann.types.insert(id, z(self, &t));
        }
        for t in ann.narrow.values_mut() {
            *t = z(self, t);
        }
        ann.recheck.retain(|_, parts| {
            parts.iter_mut().for_each(|(_, t)| *t = z(self, t));
            parts.retain(|(_, t)| matches!(t, Ty::Param(_)) || self.is_refined(t));
            !parts.is_empty()
        });
        for (tr, t) in ann.dyn_coerce.values_mut() {
            tr.args.iter_mut().chain([t]).for_each(|t| *t = z(self, t));
        }
        for r in ann.res.values_mut() {
            match r {
                Res::Fn { targs, .. } | Res::Check { targs, .. } => *targs = targs.iter().map(|t| z(self, t)).collect(),
                Res::Method { self_ty, trait_args, targs, .. } => {
                    *self_ty = z(self, self_ty);
                    *trait_args = trait_args.iter().map(|t| z(self, t)).collect();
                    *targs = targs.iter().map(|t| z(self, t)).collect();
                }
                _ => {}
            }
        }
        for (_, targs) in ann.core_calls.values_mut() {
            *targs = targs.iter().map(|t| z(self, t)).collect();
        }
        let mut out = CheckOutput { ann, defaults: std::mem::take(&mut self.defaults), unnamed: std::mem::take(&mut self.unnamed), ..CheckOutput::default() };
        out.order_keys = self.impls.iter().filter(|((t, _), i)| t == "Ord" && i.methods.contains_key("order_key")).map(|((_, k), _)| k.clone()).collect();
        for (n, d) in &self.types {
            match d {
                TDef::Refined { base, .. } => {
                    out.refined.insert(n.clone(), base.clone());
                }
                TDef::Record { generics, fields, .. } if generics.is_empty() => {
                    out.records.insert(n.clone(), fields.clone());
                }
                _ => {}
            }
        }
        let mut cases = Vec::new();
        for imp in self.impls.values() {
            let tn = &imp.trait_name;
            let Some(tr) = self.traits.get(tn) else { continue };
            for law in &tr.decl.laws {
                let Some(ps) = self.law_params.get(&(tn.clone(), law.name.clone())) else { continue };
                let mut map = vec![("Self".to_string(), imp.self_ty.clone())];
                map.extend(tr.generics.params.iter().map(|g| g.0.clone()).zip(imp.args.iter().cloned()));
                let params: Vec<(String, Ty)> = ps.iter().map(|(n, t)| (n.clone(), t.subst(&map))).collect();
                let generatable = params.iter().all(|(_, t)| self.generatable(t, 0));
                cases.push(LawCase { trait_name: tn.clone(), trait_args: imp.args.clone(), law_name: law.name.clone(), impl_ty: imp.self_ty.clone(), params, generatable });
            }
        }
        out.laws = cases;
        out.traits = self.trait_table();
        out.warnings = std::mem::take(&mut self.warnings);
        out
    }

    fn generatable(&self, t: &Ty, depth: u32) -> bool {
        if depth > 4 {
            return false;
        }
        match t {
            Ty::Int | Ty::Sized(_) | Ty::Str | Ty::Bool => true,
            Ty::Named(n, a) if a.is_empty() => match self.types.get(n) {
                Some(TDef::Record { generics, fields, .. }) if generics.is_empty() => {
                    fields.iter().all(|(_, f)| self.generatable(f, depth + 1))
                }
                _ => false,
            },
            _ => false,
        }
    }

    // ===== locals and flow =====
    /// `Err(type)` when values of `t` cannot cross to another thread: only plain data may (no
    /// capability, channel end, scope, task, actor or function value).
    fn par_check(&self, t: &Ty) -> Result<(), String> {
        let t = self.resolve(t);
        let bad = |t: &Ty| Err(format!("{}", self.zonk(t)));
        match &t {
            Ty::Fn(..) | Ty::Task(_) | Ty::ActorInit(_) => bad(&t),
            Ty::List(a) | Ty::Option(a) => self.par_check(a),
            Ty::Map(a, b) | Ty::Result(a, b) => {
                self.par_check(a)?;
                self.par_check(b)
            }
            Ty::Tuple(xs) => xs.iter().try_for_each(|x| self.par_check(x)),
            Ty::Named(n, targs) => {
                if CAPS.contains(&n.as_str()) || n == "Args" || matches!(self.types.get(n), Some(TDef::Actor { .. })) {
                    return bad(&t);
                }
                targs.iter().try_for_each(|x| self.par_check(x))
            }
            _ => Ok(()),
        }
    }

    /// `s.par_map(xs, f)` runs `f` on other threads, so the checker must see that `f` is pure:
    /// a `fn` literal whose captured names are plain data, or the name of a function (which can
    /// reach the world only through its arguments), over plain elements and results.
    fn par_pure(&mut self, f: &Expr, elem: &Ty, out: &Ty) {
        const WHY: &str = "`par_map` runs its function on other threads";
        for (what, t) in [("its elements", elem), ("its results", out)] {
            if let Err(bad) = self.par_check(t) {
                self.err("M0470", f.span, format!("{WHY}, so {what} must be plain data, not `{bad}`"));
                return;
            }
        }
        match &f.kind {
            ExprKind::Lambda { params, body, .. } => {
                let mut names: Vec<String> = Vec::new();
                mizan_syntax::ast::visit(body, &mut |x| {
                    if let ExprKind::Ident(n) = &x.kind {
                        if !params.iter().any(|p| &p.name == n) && !names.contains(n) {
                            names.push(n.clone());
                        }
                    }
                });
                for n in names {
                    let Some(i) = self.lookup(&n) else { continue };
                    let t = self.cx.locals[i].ty.clone();
                    if let Err(bad) = self.par_check(&t) {
                        self.err("M0470", f.span, format!("{WHY}, so it must be pure: it captures `{n}` of type `{bad}`"));
                        return;
                    }
                }
            }
            ExprKind::Ident(n) if self.lookup(n).is_none() => {}
            _ => self.err("M0470", f.span, format!("{WHY}: pass a `fn` literal or the name of a function, so the checker can see that it is pure")),
        }
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.cx.locals.iter().rposition(|l| l.name == name)
    }

    fn init_snapshot(&self) -> Vec<bool> {
        self.cx.locals.iter().map(|l| l.init).collect()
    }

    fn init_restore(&mut self, s: &[bool]) {
        for (l, v) in self.cx.locals.iter_mut().zip(s) {
            l.init = *v;
        }
    }

    /// Merge definite-initialization states of branches; diverging branches do not count.
    fn init_merge(&mut self, states: &[(Vec<bool>, bool)], base: &[bool]) {
        let live: Vec<&Vec<bool>> = states.iter().filter(|(_, d)| !d).map(|(s, _)| s).collect();
        let merged: Vec<bool> = if live.is_empty() {
            base.iter().map(|_| true).collect()
        } else {
            (0..base.len()).map(|i| live.iter().all(|s| s.get(i).copied().unwrap_or(false))).collect()
        };
        self.init_restore(&merged);
    }

    fn cur_frame(&self) -> usize {
        self.cx.frames.len() - 1
    }

    /// `method`: the name of the mutating method whose receiver `e` is.
    fn check_mutable_place(&mut self, e: &Expr, method: Option<&str>) {
        match place_root(e) {
            None => match method {
                Some(m) => {
                    let copy = match m {
                        "sort" => "sorted",
                        "sort_by" => "sorted_by",
                        "reverse" => "reversed",
                        "dedup" => "deduped",
                        "merge" => "merged",
                        "append" => "concat",
                        _ => "",
                    };
                    let or = if copy.is_empty() { String::new() } else { format!(", or use `{copy}`, which returns a new value") };
                    self.err("M0205", e.span, format!("`{m}` changes its receiver, and this value is a temporary, so the change would be lost; store it in a `var` first{or}"))
                }
                None => self.err("M0205", e.span, "this expression cannot be assigned to or mutated"),
            },
            Some((name, sp)) => match self.lookup(name) {
                None => self.err("M0101", sp, format!("unknown name `{name}`")),
                Some(i) => {
                    let l = &self.cx.locals[i];
                    if self.cx.in_contract && i < self.cx.contract_start {
                        self.err("M0501", sp, format!("contracts cannot change `{name}`: they only read the program's values"));
                    } else if l.frame < self.cur_frame() {
                        self.err("M0207", sp, format!("cannot mutate `{name}` from inside a closure: closures capture variables by value"));
                    } else if !l.mutable && name == "self" {
                        self.err("M0205", sp, "cannot mutate `self`: it is only read here; a method that changes its receiver declares it as `inout self`");
                    } else if !l.mutable {
                        self.err("M0205", sp, format!("cannot mutate `{name}`: it is immutable (bound with `let` or a parameter); declare it with `var`"));
                    }
                }
            },
        }
    }

    // ===== expressions =====
    fn check(&mut self, e: &'a Expr, exp: Option<&Ty>) -> Ty {
        let t = self.infer(e, exp);
        match exp {
            None => t,
            Some(x) => {
                if self.resolve(&t) == Ty::Never {
                    return Ty::Never;
                }
                if let Some(r) = self.dyn_coercion(e, &t, x) {
                    return r;
                }
                self.narrow_at = Some(e.id);
                let ok = self.expect(&t, x, e.span);
                self.narrow_at = None;
                if ok {
                    x.clone()
                } else {
                    Ty::Error
                }
            }
        }
    }

    fn join(&mut self, a: &Ty, b: &Ty, span: Span) -> Ty {
        let (ra, rb) = (self.resolve(a), self.resolve(b));
        if ra == Ty::Never {
            return rb;
        }
        if rb == Ty::Never {
            return ra;
        }
        if self.trial(|s| s.coerce(&rb, &ra)) {
            return ra;
        }
        if self.trial(|s| s.coerce(&ra, &rb)) {
            return rb;
        }
        let (xa, xb) = (self.root(&ra), self.root(&rb));
        if self.unify(&xa, &xb) {
            return xa;
        }
        self.expect(&rb, &ra, span);
        Ty::Error
    }

    fn infer(&mut self, e: &'a Expr, exp: Option<&Ty>) -> Ty {
        let t = self.infer_kind(e, exp);
        // Two `File`s must not share a handle: a task could close it while another uses it.
        if matches!(&t, Ty::Named(n, _) if n == "FileHandle") && Some(e.span.file) != self.file_file {
            self.err("M0105", e.span, "the handle of a `File` is private to `std.file`");
        }
        self.tys.push((e.id, t.clone()));
        t
    }

    fn infer_kind(&mut self, e: &'a Expr, exp: Option<&Ty>) -> Ty {
        match &e.kind {
            ExprKind::Int(n) => {
                if let Some(x) = exp {
                    let x = self.resolve(x);
                    if let Ty::Sized(k) = x {
                        if !k.contains(*n) {
                            self.err("M0301", e.span, format!("integer literal {n} is outside the range of `{}` ({}..={})", k.name(), k.min(), k.max()));
                        }
                        return x;
                    }
                    if let Some((lo, hi)) = self.literal_range(&x) {
                        let (lo, hi) = (lo.map(i128::from), hi.map(i128::from));
                        if lo.is_some_and(|l| *n < l) || hi.is_some_and(|h| *n > h) {
                            let r = match (lo, hi) {
                                (Some(l), Some(h)) => format!("{l}..={h}"),
                                (Some(l), None) => format!("{l}.."),
                                (None, Some(h)) => format!("..={h}"),
                                _ => String::new(),
                            };
                            self.err("M0301", e.span, format!("integer literal {n} is outside the range of `{x}` ({r})"));
                        }
                        return x;
                    }
                }
                if i64::try_from(*n).is_err() {
                    self.err("M0301", e.span, format!("integer literal {n} does not fit in `Int` (64-bit signed); give it a type such as `UInt64`"));
                }
                Ty::Int
            }
            ExprKind::Float(_) => Ty::Float,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Unit => Ty::Unit,
            ExprKind::Str(segs) => {
                for s in segs {
                    if let StrSeg::Expr(x) = s {
                        let t = self.infer(x, None);
                        if matches!(self.resolve(&t), Ty::Fn(..)) {
                            self.err("M0305", x.span, "a function cannot be interpolated into a string");
                        }
                    }
                }
                Ty::Str
            }
            ExprKind::Ident(name) => self.ident(e, name, exp),
            ExprKind::List(items) => {
                let elem = match exp.map(|x| self.root(x)) {
                    Some(Ty::List(t)) => *t,
                    _ => match items.first() {
                        Some(first) => {
                            let t = self.infer(first, None);
                            let el = self.root(&t);
                            for it in &items[1..] {
                                self.check(it, Some(&el));
                            }
                            return Ty::list(el);
                        }
                        None => self.fresh(),
                    },
                };
                for it in items {
                    self.check(it, Some(&elem));
                }
                Ty::list(elem)
            }
            ExprKind::Tuple(items) => {
                let exps: Option<Vec<Ty>> = match exp.map(|x| self.resolve(x)) {
                    Some(Ty::Tuple(ts)) if ts.len() == items.len() => Some(ts),
                    _ => None,
                };
                let ts = items
                    .iter()
                    .enumerate()
                    .map(|(i, it)| match &exps {
                        Some(x) => self.check(it, Some(&x[i])),
                        None => self.infer(it, None),
                    })
                    .collect();
                Ty::Tuple(ts)
            }
            ExprKind::Unary(op, x) => match op {
                UnOp::Not => {
                    self.check(x, Some(&Ty::Bool));
                    Ty::Bool
                }
                UnOp::Neg => {
                    let t = self.infer(x, exp);
                    let r = self.root(&t);
                    if let Ty::Sized(k) = r {
                        if !k.signed() {
                            self.err("M0305", e.span, format!("unary `-` is not defined for the unsigned type `{}`", k.name()));
                        }
                        r
                    } else if self.is_num(&r) {
                        r
                    } else {
                        if r != Ty::Error {
                            self.err("M0305", e.span, format!("unary `-` is not defined for `{}`", self.zonk(&r)));
                        }
                        Ty::Error
                    }
                }
            },
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, e.span, exp),
            ExprKind::Range { lo, hi, .. } => {
                self.check(lo, Some(&Ty::Int));
                self.check(hi, Some(&Ty::Int));
                Ty::Range
            }
            ExprKind::Call { callee, args, piped } => self.call(e, callee, args, *piped, exp),
            ExprKind::MethodCall { recv, name, args, .. } => {
                if let ExprKind::Ident(tn) = &recv.applied().kind {
                    if self.lookup(tn).is_none() && self.is_type_name(tn) {
                        let on = self.applied_type(tn, recv);
                        return self.static_call(e, tn, on, name, args, exp);
                    }
                }
                let rt = self.infer(recv, None);
                self.method(e, rt, recv, name, args)
            }
            ExprKind::Field { recv, name, .. } => {
                if let ExprKind::Ident(tn) = &recv.applied().kind {
                    if self.lookup(tn).is_none() && self.is_type_name(tn) {
                        let on = self.applied_type(tn, recv);
                        return self.static_ref(e, tn, on, name, exp);
                    }
                }
                let rt = self.infer(recv, None);
                self.field(e, rt, name)
            }
            ExprKind::Index { recv, index } => {
                let rt = self.infer(recv, None);
                match self.root(&rt) {
                    Ty::List(t) => {
                        self.check(index, Some(&Ty::Int));
                        *t
                    }
                    Ty::Map(k, v) => {
                        self.check(index, Some(&k));
                        *v
                    }
                    Ty::Named(n, _) if n == "Bytes" => {
                        self.check(index, Some(&Ty::Int));
                        Ty::Int
                    }
                    Ty::Error => Ty::Error,
                    Ty::Var(_) => {
                        self.err("M0107", recv.span, "cannot infer the type of this value; add a type annotation");
                        Ty::Error
                    }
                    t => {
                        let z = self.zonk(&t);
                        self.err("M0305", e.span, format!("`{z}` cannot be indexed"));
                        Ty::Error
                    }
                }
            }
            ExprKind::Try(inner) => self.try_op(e, inner),
            ExprKind::TypeArgs { callee, .. } => {
                self.err("M0108", e.span, "explicit type arguments go on a call: `f[Int](x)`");
                self.infer(callee, None);
                Ty::Error
            }
            ExprKind::With { recv, updates } => {
                let rt = self.infer(recv, None);
                let r = self.root(&rt);
                match &r {
                    Ty::Named(n, args) if matches!(self.types.get(n), Some(TDef::Record { .. })) => {
                        let Some(TDef::Record { generics, fields, .. }) = self.types.get(n).cloned() else { unreachable!() };
                        let map: Vec<(String, Ty)> = generics.into_iter().zip(args.iter().cloned()).collect();
                        for u in updates {
                            match u {
                                Update::Field(f, sp, v) => match fields.iter().find(|(fname, _)| fname == f) {
                                    Some((_, ft)) => {
                                        let ft = ft.subst(&map);
                                        self.check(v, Some(&ft));
                                    }
                                    None => {
                                        self.err("M0105", *sp, format!("record `{n}` has no field `{f}`"));
                                        self.infer(v, None);
                                    }
                                },
                                Update::Key(k, _) => self.err("M0305", k.span, "`[key]: value` updates apply to maps, not records"),
                            }
                        }
                    }
                    Ty::Map(k, v) => {
                        for u in updates {
                            match u {
                                Update::Key(kx, vx) => {
                                    self.check(kx, Some(k));
                                    self.check(vx, Some(v));
                                }
                                Update::Field(_, sp, _) => self.err("M0305", *sp, "map updates are written `[key]: value`"),
                            }
                        }
                    }
                    Ty::Error => {}
                    t => {
                        let z = self.zonk(t);
                        self.err("M0305", e.span, format!("`with` needs a record or a map, found `{z}`"));
                    }
                }
                r
            }
            ExprKind::If { cond, then, els } => {
                self.check(cond, Some(&Ty::Bool));
                match els {
                    None => {
                        let s0 = self.init_snapshot();
                        self.infer(then, Some(&Ty::Unit));
                        self.init_restore(&s0);
                        Ty::Unit
                    }
                    Some(els) => {
                        let s0 = self.init_snapshot();
                        let t1 = self.branch(then, exp);
                        let s1 = (self.init_snapshot(), self.resolve(&t1) == Ty::Never);
                        self.init_restore(&s0);
                        let t2 = self.branch(els, exp);
                        let s2 = (self.init_snapshot(), self.resolve(&t2) == Ty::Never);
                        self.init_merge(&[s1, s2], &s0);
                        match exp {
                            Some(x) => {
                                if self.resolve(&t1) == Ty::Never && self.resolve(&t2) == Ty::Never {
                                    Ty::Never
                                } else {
                                    x.clone()
                                }
                            }
                            None => self.join(&t1, &t2, els.span),
                        }
                    }
                }
            }
            ExprKind::Match { scrut, arms } => self.match_expr(e, scrut, arms, exp),
            ExprKind::Block(stmts) => self.block(stmts, exp),
            ExprKind::Lambda { params, ret, body } => {
                let (eps, er) = match exp.map(|x| self.resolve(x)) {
                    Some(Ty::Fn(ps, r)) if ps.len() == params.len() => (Some(ps), Some(*r)),
                    _ => (None, None),
                };
                let gn: Vec<String> = self.cx.generics.iter().map(|(n, _)| n.clone()).collect();
                let st = self.cx.self_ty.clone();
                let (mut pts, mut lent) = (Vec::new(), Vec::new());
                for (i, p) in params.iter().enumerate() {
                    // What the expected type says of this parameter, and whether it is `inout`.
                    let want = eps.as_ref().map(|ep| self.resolve(&ep[i]));
                    let expected = want.as_ref().filter(|w| !matches!(w, Ty::Var(_) | Ty::Error)).map(|w| w.lent().is_some());
                    if let Some(lends) = expected {
                        if lends != p.inout {
                            let not = if p.inout { "not " } else { "" };
                            let fix = if p.inout { format!("write `{}`", p.name) } else { format!("write `inout {}`", p.name) };
                            self.err("M0208", p.span, format!("this parameter is {not}`inout` in the expected function type; {fix}"));
                        }
                    }
                    let ep = want.map(|w| w.lent().cloned().unwrap_or(w));
                    let t = match &p.ty {
                        Some(te) => {
                            let t = self.resolve_te(te, &gn, st.as_ref());
                            if let Some(ep) = &ep {
                                self.expect(ep, &t, p.span);
                            }
                            t
                        }
                        None => ep.unwrap_or_else(|| self.fresh()),
                    };
                    // After an error the expected type wins, so that it is reported once.
                    lent.push(expected.unwrap_or(p.inout));
                    pts.push(t);
                }
                let rt = match ret {
                    Some(te) => self.resolve_te(te, &gn, st.as_ref()),
                    None => er.unwrap_or_else(|| self.fresh()),
                };
                let mark = self.cx.locals.len();
                self.cx.frames.push(Frame { ret: rt.clone(), loops: Vec::new() });
                for (p, t) in params.iter().zip(&pts) {
                    if p.name != "_" {
                        self.push_local(&p.name, t.clone(), p.inout, true);
                    }
                }
                self.check(body, Some(&rt));
                self.cx.frames.pop();
                self.cx.locals.truncate(mark);
                let pts = pts.into_iter().zip(lent).map(|(t, io)| if io { Ty::inout(t) } else { t }).collect();
                Ty::Fn(pts, Box::new(rt))
            }
            ExprKind::While { cond, invariants, decreases, body } => {
                self.check(cond, Some(&Ty::Bool));
                for inv in invariants {
                    self.contract(|s| s.check(inv, Some(&Ty::Bool)));
                }
                if let Some(d) = decreases {
                    self.contract(|s| s.check(d, Some(&Ty::Int)));
                }
                self.loop_body(body, false);
                Ty::Unit
            }
            ExprKind::For { pat, iter, body } => {
                let elem = self.iter_elem(iter, Some(e));
                let mark = self.cx.locals.len();
                self.bind_irrefutable(pat, &elem, false);
                self.loop_body(body, false);
                self.cx.locals.truncate(mark);
                Ty::Unit
            }
            ExprKind::Loop(body) => self.loop_body(body, true),
            ExprKind::Break(v) => {
                let f = self.cur_frame();
                match self.cx.frames[f].loops.len() {
                    0 => {
                        self.err("M0210", e.span, "`break` outside of a loop");
                        if let Some(v) = v {
                            self.infer(v, None);
                        }
                    }
                    n => {
                        let (is_loop, brk) = {
                            let l = &self.cx.frames[f].loops[n - 1];
                            (l.is_loop, l.brk.clone())
                        };
                        if is_loop {
                            match v {
                                Some(v) => {
                                    self.check(v, Some(&brk));
                                }
                                None => {
                                    self.expect(&Ty::Unit, &brk, e.span);
                                }
                            }
                            self.cx.frames[f].loops[n - 1].broke = true;
                        } else if let Some(v) = v {
                            self.err("M0210", v.span, "`break` with a value is only allowed in `loop`");
                        }
                    }
                }
                Ty::Never
            }
            ExprKind::Continue => {
                let f = self.cur_frame();
                if self.cx.frames[f].loops.is_empty() {
                    self.err("M0210", e.span, "`continue` outside of a loop");
                }
                Ty::Never
            }
            ExprKind::Return(v) => {
                if self.cx.in_contract {
                    self.err("M0210", e.span, "`return` is not allowed in a contract");
                }
                let ret = self.cx.frames[self.cur_frame()].ret.clone();
                match v {
                    Some(v) => {
                        self.check(v, Some(&ret));
                    }
                    None => {
                        self.expect(&Ty::Unit, &ret, e.span);
                    }
                }
                Ty::Never
            }
            ExprKind::Scope { deadline, param, body } => {
                if self.cx.in_contract {
                    self.err("M0501", e.span, "contracts cannot start scopes");
                }
                match deadline {
                    None => self.err("M0602", e.span, "every scope states a deadline: `scope(deadline: 10.seconds) { s => ... }` or `scope(deadline: none) { ... }`"),
                    Some(d) => {
                        if !matches!(&d.kind, ExprKind::Ident(n) if n == "none") {
                            self.check(d, Some(&Ty::Duration));
                        }
                    }
                }
                let r = self.fresh();
                let mark = self.cx.locals.len();
                self.cx.frames.push(Frame { ret: r.clone(), loops: Vec::new() });
                self.push_local(&param.0, Ty::named("Scope"), false, true);
                self.check(body, Some(&r));
                self.cx.frames.pop();
                self.cx.locals.truncate(mark);
                let z = self.zonk(&r);
                if self.contains_cap(&z) && z.any(&|t| matches!(t, Ty::Task(_)) || matches!(t, Ty::Named(n, _) if n == "Scope")) {
                    self.err("M0603", e.span, format!("a scope handle or task cannot escape its scope (the scope returns `{z}`)"));
                } else if z.any(&|t| matches!(t, Ty::Named(n, _) if self.is_actor(n))) {
                    self.err("M0603", e.span, format!("an actor cannot outlive the scope that started it (the scope returns `{z}`)"));
                }
                r
            }
            ExprKind::Channel { elem, capacity } => {
                if self.cx.in_contract {
                    self.err("M0501", e.span, "contracts cannot create channels");
                }
                let gn: Vec<String> = self.cx.generics.iter().map(|(n, _)| n.clone()).collect();
                let st = self.cx.self_ty.clone();
                let t = self.resolve_te(elem, &gn, st.as_ref());
                self.check(capacity, Some(&Ty::Int));
                if let ExprKind::Int(n) = capacity.kind {
                    if n < 1 {
                        self.err("M0605", capacity.span, format!("channel capacity must be at least 1, got {n}: channels are bounded and there is no unbuffered or unbounded variant"));
                    }
                }
                if t.any(&|x| matches!(x, Ty::Task(_)) || matches!(x, Ty::Named(n, _) if n == "Scope")) {
                    self.err("M0603", elem.span, format!("a scope handle or task cannot be sent over a channel (element type `{t}`)"));
                }
                Ty::Tuple(vec![Ty::Named("Sender".into(), vec![t.clone()]), Ty::Named("Receiver".into(), vec![t])])
            }
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => {
                self.err("M1108", e.span, "macro use was not expanded (macro expansion is not available here)");
                Ty::Error
            }
            ExprKind::Select { arms } => {
                if self.cx.in_contract {
                    self.err("M0501", e.span, "contracts cannot wait on channels");
                }
                let r = match exp {
                    Some(t) => t.clone(),
                    None => self.fresh(),
                };
                let (mut afters, mut closed) = (0, 0);
                for a in arms {
                    let mark = self.cx.locals.len();
                    match &a.kind {
                        SelectKind::Recv { pat, chan } => {
                            let t = self.fresh();
                            self.check(chan, Some(&Ty::Named("Receiver".into(), vec![t.clone()])));
                            self.bind_irrefutable(pat, &t, false);
                        }
                        SelectKind::After(d) => {
                            afters += 1;
                            self.check(d, Some(&Ty::Duration));
                        }
                        SelectKind::Closed => closed += 1,
                    }
                    self.check(&a.body, Some(&r));
                    self.cx.locals.truncate(mark);
                }
                if afters + closed == 0 {
                    self.err("M0604", e.span, "this `select` could wait forever: add an `after <duration> => ...` arm or a `closed => ...` arm (taken when every channel is closed and drained)");
                } else if afters > 1 || closed > 1 {
                    self.err("M0604", e.span, "a `select` has at most one `after` arm and one `closed` arm");
                }
                r
            }
            ExprKind::Quant { var, iter, body, .. } => {
                let elem = self.iter_elem(iter, None);
                let mark = self.cx.locals.len();
                self.push_local(&var.0, elem, false, true);
                self.check(body, Some(&Ty::Bool));
                self.cx.locals.truncate(mark);
                Ty::Bool
            }
        }
    }

    fn loop_body(&mut self, body: &'a Expr, is_loop: bool) -> Ty {
        let f = self.cur_frame();
        let brk = self.fresh();
        self.cx.frames[f].loops.push(LoopCx { is_loop, brk, broke: false });
        let s0 = self.init_snapshot();
        self.infer(body, Some(&Ty::Unit));
        self.init_restore(&s0);
        let l = self.cx.frames[f].loops.pop().unwrap();
        if !is_loop {
            Ty::Unit
        } else if l.broke {
            l.brk
        } else {
            Ty::Never
        }
    }

    /// The type of the values that `iter` gives, to the loop `of` or (`None`) to a quantifier.
    fn iter_elem(&mut self, iter: &'a Expr, of: Option<&Expr>) -> Ty {
        let t = self.infer(iter, None);
        if let Some(item) = of.and_then(|e| self.next_item(&t, e, iter.span)) {
            return item;
        }
        match self.root(&t) {
            Ty::List(t) => *t,
            Ty::Range => Ty::Int,
            Ty::Map(k, v) => Ty::Tuple(vec![*k, *v]),
            Ty::Named(n, _) if n == "Bytes" => Ty::Int,
            Ty::Error => Ty::Error,
            Ty::Var(_) => {
                self.err("M0107", iter.span, "cannot infer what is being iterated; add a type annotation");
                Ty::Error
            }
            t => {
                let z = self.zonk(&t);
                let mut d = Diagnostic::new("M0305", iter.span, format!("cannot iterate over `{z}` (lists, ranges and maps are iterable)"));
                if of.is_some() {
                    d = d.with_note("a type of your own is iterable with `impl Iter` of `std.iter` (docs/iteration.md)");
                } else if self.is_iterator(&z) {
                    d = d.with_note("`forall` and `exists` do not take an iterator: give them the list, `.to_list()`");
                }
                self.diags.push(d);
                Ty::Error
            }
        }
    }

    fn is_iterator(&self, t: &Ty) -> bool {
        self.iter_trait && self.satisfies(t, &TraitTy { name: iterate::ITER.into(), args: Vec::new() })
    }

    /// What the loop `e` over a value of type `t` gets in each turn, if `t` implements `Iter`.
    /// Everything that [`iterate::lower`] will need is recorded.
    fn next_item(&mut self, t: &Ty, e: &Expr, span: Span) -> Option<Ty> {
        let t = self.root(t);
        if matches!(t, Ty::List(_) | Ty::Range | Ty::Map(..) | Ty::Var(_) | Ty::Error) || !self.is_iterator(&t) {
            return None;
        }
        let tr = TraitTy { name: iterate::ITER.into(), args: Vec::new() };
        let key = format!("Self.{}", iterate::ITEM);
        let item = self.trait_bindings(&tr, &t, span).into_iter().find(|(n, _)| *n == key).map(|(_, t)| t)?;
        if self.cx.in_contract && self.contains_cap(&t) {
            self.err("M0501", span, "contracts may only call pure functions, but this iterator holds a capability");
        }
        self.default_ids -= iterate::Ids::COUNT;
        let ids = iterate::Ids(self.default_ids);
        self.ann.iter_loops.insert(e.id, ids);
        self.ann.inout_self.insert(ids.call());
        let next = Res::Method { self_ty: t.clone(), trait_name: Some(tr.name), trait_args: Vec::new(), name: iterate::NEXT.into(), targs: Vec::new() };
        self.ann.res.insert(ids.call(), next);
        let given = Ty::Option(Box::new(item.clone()));
        self.tys.extend(ids.iterator().map(|id| (id, t.clone())));
        self.tys.push((ids.call(), given.clone()));
        self.tys.extend(ids.patterns().map(|id| (id, given.clone())));
        self.tys.extend(ids.units().map(|id| (id, Ty::Unit)));
        self.tys.push((ids.stop(), Ty::Never));
        Some(item)
    }

    fn is_num(&self, t: &Ty) -> bool {
        match self.resolve(t) {
            Ty::Int | Ty::Sized(_) | Ty::Float => true,
            other => self.distinct_base(&other).is_some_and(|b| matches!(self.root(&b), Ty::Int | Ty::Sized(_) | Ty::Float)),
        }
    }

    fn binary(&mut self, op: BinOp, l: &'a Expr, r: &'a Expr, span: Span, exp: Option<&Ty>) -> Ty {
        use BinOp::*;
        if matches!(op, And | Or) {
            self.check(l, Some(&Ty::Bool));
            self.check(r, Some(&Ty::Bool));
            return Ty::Bool;
        }
        // An integer literal takes its type from the other operand (`1 + x` with `x: UInt8`),
        // or, in arithmetic, from the expected sized type (`let b: UInt8 = 200 + 50`).
        let hint = match exp.map(|x| self.root(x)) {
            Some(t @ Ty::Sized(_)) if !matches!(op, Eq | Ne | Lt | Le | Gt | Ge) => Some(t),
            _ => None,
        };
        if hint.is_none() && matches!(l.kind, ExprKind::Int(_)) && !matches!(r.kind, ExprKind::Int(_)) {
            let rt = self.infer(r, None);
            let rt = self.root(&rt);
            let lt = self.infer(l, Some(&rt));
            let lt = self.root(&lt);
            return self.arith(op, &lt, &rt, span);
        }
        let lt = self.infer(l, hint.as_ref());
        let lt = self.root(&lt);
        let rt = self.infer(r, Some(&lt));
        let rt = self.root(&rt);
        self.arith(op, &lt, &rt, span)
    }

    fn arith(&mut self, op: BinOp, lt: &Ty, rt: &Ty, span: Span) -> Ty {
        use BinOp::*;
        let (lt, rt) = (self.root(lt), self.root(rt));
        if matches!(lt, Ty::Var(_)) || matches!(rt, Ty::Var(_)) {
            self.unify(&lt, &rt);
        }
        let (l, r) = (self.root(&lt), self.root(&rt));
        if l == Ty::Error || r == Ty::Error {
            return if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) { Ty::Bool } else { Ty::Error };
        }
        if matches!(l, Ty::Var(_)) {
            self.err("M0107", span, format!("cannot infer the operand types of `{}`; add a type annotation", op.symbol()));
            return Ty::Error;
        }
        let sym = op.symbol();
        let same = self.trial(|s| s.unify(&l, &r));
        let (zl, zr) = (self.zonk(&l), self.zonk(&r));
        match op {
            Eq | Ne => {
                if !same {
                    self.mix_error(&zl, &zr, sym, span);
                } else {
                    self.need(&l, "Eq", &format!("`{sym}`"), span);
                }
                Ty::Bool
            }
            Lt | Le | Gt | Ge => {
                if !same {
                    self.mix_error(&zl, &zr, sym, span);
                } else {
                    self.need(&l, "Ord", &format!("`{sym}`"), span);
                }
                Ty::Bool
            }
            AddWrap | SubWrap | MulWrap | AddSat | SubSat | MulSat => {
                let what = if matches!(op, AddWrap | SubWrap | MulWrap) { "wrapping" } else { "saturating" };
                if !same {
                    if matches!((&l, &r), (Ty::Int | Ty::Sized(_), Ty::Int | Ty::Sized(_))) {
                        self.mix_error(&zl, &zr, sym, span);
                    } else {
                        self.err("M0305", span, format!("{what} operator `{sym}` needs integer operands of one type, found `{zl}` and `{zr}`"));
                    }
                    return Ty::Error;
                }
                if !matches!(l, Ty::Int | Ty::Sized(_)) {
                    self.err("M0305", span, format!("{what} operator `{sym}` needs integer operands, found `{zl}`"));
                    return Ty::Error;
                }
                l
            }
            _ => {
                if op == Add && l == Ty::Str && r == Ty::Str {
                    return Ty::Str;
                }
                if !same {
                    self.mix_error(&zl, &zr, sym, span);
                    return Ty::Error;
                }
                if !self.is_num(&l) {
                    self.err("M0305", span, format!("operator `{sym}` is not defined for `{zl}`"));
                    return Ty::Error;
                }
                l
            }
        }
    }

    /// The hint for mixing two different integer types (`Int`, `Int8` .. `UInt64`), which never
    /// convert implicitly (docs/integers.md).
    fn int_mix(a: &Ty, b: &Ty) -> Option<String> {
        let name = |t: &Ty| match t {
            Ty::Int => Some("Int"),
            Ty::Sized(k) => Some(k.name()),
            _ => None,
        };
        let range = |t: &Ty| match t {
            Ty::Sized(k) => (IntKind::min(*k), IntKind::max(*k)),
            _ => (i128::from(i64::MIN), i128::from(i64::MAX)),
        };
        match (name(a), name(b)) {
            (Some(x), Some(y)) if x != y => {
                let ((alo, ahi), (blo, bhi)) = (range(a), range(b));
                Some(if blo <= alo && ahi <= bhi {
                    format!("convert explicitly, for example with `{y}.from(value)` (every `{x}` fits in `{y}`)")
                } else {
                    format!("convert explicitly, for example with `{y}.narrow(value)` (panics if out of range), `{y}.try_from(value)` (a Result) or `{y}.wrapping_from(value)`")
                })
            }
            _ => None,
        }
    }

    fn mix_error(&mut self, l: &Ty, r: &Ty, sym: &str, span: Span) {
        if let Some(m) = Self::int_mix(l, r) {
            self.err("M0304", span, format!("no implicit conversion between `{l}` and `{r}` in `{sym}`; {m}"));
        } else if matches!((l, r), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int)) {
            self.err("M0304", span, format!("no implicit conversion between `{l}` and `{r}` in `{sym}`; convert one side with `.to_float()` or `.to_int()`"));
        } else if self.distinct_base(l).is_some() || self.distinct_base(r).is_some() {
            self.err("M0303", span, format!("`{l}` and `{r}` do not mix in `{sym}`: distinct types only combine with themselves"));
        } else {
            self.err("M0300", span, format!("operator `{sym}` needs operands of the same type, found `{l}` and `{r}`"));
        }
    }

    fn try_op(&mut self, e: &'a Expr, inner: &'a Expr) -> Ty {
        let t = self.infer(inner, None);
        let t = self.root(&t);
        let ret = self.cx.frames[self.cur_frame()].ret.clone();
        let rr = self.resolve(&ret);
        match t {
            Ty::Result(ok, er) => {
                match rr {
                    Ty::Result(_, e2) => {
                        let (za, zb) = (self.zonk(&er), self.zonk(&e2));
                        if let Some(from) = self.error_from(&za, &zb) {
                            self.ann.res.insert(e.id, Res::Method { self_ty: zb, trait_name: Some(from.name), trait_args: from.args, name: "from".into(), targs: Vec::new() });
                        } else if !self.coerce(&er, &e2) {
                            let (a, b) = (self.zonk(&er), self.zonk(&e2));
                            self.err("M0209", e.span, format!("`?` cannot convert error type `{a}` into `{b}` returned by the enclosing function; use `.map_err(...)`"));
                        }
                    }
                    Ty::Var(_) => {
                        let v = self.fresh();
                        self.unify(&rr, &Ty::Result(Box::new(v), er));
                    }
                    Ty::Error => {}
                    other => {
                        let z = self.zonk(&other);
                        self.err("M0209", e.span, format!("`?` on a Result needs the enclosing function to return a Result, but it returns `{z}`"));
                    }
                }
                *ok
            }
            Ty::Option(inner_t) => {
                match rr {
                    Ty::Option(_) | Ty::Error => {}
                    Ty::Var(_) => {
                        let v = self.fresh();
                        self.unify(&rr, &Ty::option(v));
                    }
                    other => {
                        let z = self.zonk(&other);
                        self.err("M0209", e.span, format!("`?` on an Option needs the enclosing function to return an Option, but it returns `{z}`"));
                    }
                }
                *inner_t
            }
            Ty::Error => Ty::Error,
            Ty::Var(_) => {
                self.err("M0107", inner.span, "cannot infer the type of this value; add a type annotation");
                Ty::Error
            }
            other => {
                let z = self.zonk(&other);
                self.err("M0209", e.span, format!("`?` applies to Result or Option, not `{z}`"));
                Ty::Error
            }
        }
    }

    fn block(&mut self, stmts: &'a [Stmt], exp: Option<&Ty>) -> Ty {
        let mark = self.cx.locals.len();
        let mut ty = Ty::Unit;
        let mut diverged = false;
        let unit_ctx = exp.is_some_and(|x| self.resolve(x) == Ty::Unit);
        for (i, s) in stmts.iter().enumerate() {
            let last = i + 1 == stmts.len();
            match &s.kind {
                StmtKind::Expr(x) if last => {
                    let t = if unit_ctx { self.statement(x) } else { self.infer(x, exp) };
                    ty = if self.resolve(&t) == Ty::Never {
                        Ty::Never
                    } else if unit_ctx {
                        Ty::Unit
                    } else {
                        t
                    };
                }
                StmtKind::Expr(x) => {
                    let t = self.statement(x);
                    if self.resolve(&t) == Ty::Never {
                        diverged = true;
                    }
                }
                StmtKind::Let { pat, ty: te, value, mutable } => self.let_stmt(s, pat, te.as_ref(), value.as_ref(), *mutable),
                StmtKind::Assign { target, op, value } => self.assign(target, *op, value),
                StmtKind::Assert(x) => {
                    self.contract(|s| s.check(x, Some(&Ty::Bool)));
                }
            }
        }
        self.cx.locals.truncate(mark);
        if diverged {
            Ty::Never
        } else {
            ty
        }
    }

    /// An expression whose value nobody wants. So are the last expression of a block, and the
    /// branches of an `if` or `match`, which need not agree on a type.
    fn statement(&mut self, x: &'a Expr) -> Ty {
        if matches!(x.kind, ExprKind::If { els: Some(_), .. } | ExprKind::Match { .. } | ExprKind::Block(_)) {
            return self.infer(x, Some(&Ty::Unit));
        }
        let t = self.infer(x, None);
        self.must_use(x, &t);
        t
    }

    /// A branch of an `if` or `match` of type `exp`; where that is `Unit`, a statement.
    fn branch(&mut self, x: &'a Expr, exp: Option<&Ty>) -> Ty {
        match exp {
            Some(t) if self.resolve(t) == Ty::Unit && !matches!(x.kind, ExprKind::Block(_)) => {
                let t = self.statement(x);
                if self.resolve(&t) == Ty::Never {
                    Ty::Never
                } else {
                    Ty::Unit
                }
            }
            Some(t) => self.check(x, Some(t)),
            None => self.infer(x, None),
        }
    }

    /// M0211: the value of a statement must be used, unless it is `Unit`. Dropping what a call
    /// returns is fine when the call changed something in place (`xs.pop()`), since it has done its
    /// work; a `Result` is never dropped silently. Decided by `flush_drops`, once types are known.
    fn must_use(&mut self, x: &Expr, t: &Ty) {
        let changes = self.changes_in_place(x);
        self.pending_drop.push((t.clone(), changes, x.id, x.span));
    }

    /// Is `x` a call of a mutating built-in or an `inout self` method, or with an `inout` argument?
    fn changes_in_place(&self, x: &Expr) -> bool {
        match &x.kind {
            ExprKind::Call { args, .. } => args.iter().any(|a| a.inout),
            ExprKind::MethodCall { args, .. } => args.iter().any(|a| a.inout) || self.ann.inout_self.contains(&x.id) || matches!(self.ann.res.get(&x.id), Some(Res::BuiltinMut(_))),
            _ => false,
        }
    }

    fn flush_drops(&mut self) {
        for (t, changes, id, span) in std::mem::take(&mut self.pending_drop) {
            let z = self.zonk(&t);
            if !matches!(z, Ty::Unit | Ty::Never | Ty::Error) {
                self.ann.unwanted.insert(id);
            }
            let hint = match &z {
                Ty::Unit | Ty::Never | Ty::Error | Ty::Var(_) => continue,
                // The scope waits for the task and reports its failure.
                Ty::Task(r) if matches!(**r, Ty::Unit | Ty::Never) => continue,
                Ty::Result(..) => "handle it with `?` or `match`, or write `let _ = ...` to ignore the error",
                _ if changes => continue,
                _ => "use it, or write `let _ = ...` to drop it on purpose",
            };
            self.err("M0211", span, format!("this `{z}` is not used; {hint}"));
        }
    }

    fn let_stmt(&mut self, s: &'a Stmt, pat: &'a Pattern, te: Option<&TypeExpr>, value: Option<&'a Expr>, mutable: bool) {
        let gn: Vec<String> = self.cx.generics.iter().map(|(n, _)| n.clone()).collect();
        let st = self.cx.self_ty.clone();
        let declared = te.map(|t| self.resolve_te(t, &gn, st.as_ref()));
        match value {
            Some(v) => {
                let t = match &declared {
                    Some(d) => {
                        self.check(v, Some(d));
                        d.clone()
                    }
                    None => {
                        let t = self.infer(v, None);
                        if mutable {
                            self.root(&t)
                        } else {
                            t
                        }
                    }
                };
                self.bind_irrefutable(pat, &t, mutable);
                self.bound_once(pat);
            }
            None => {
                if !mutable {
                    self.err("M0205", s.span, "`let` needs a value; use `var x: T` to declare a variable assigned later");
                }
                let Some(d) = declared else {
                    self.err("M0107", s.span, "a variable declared without a value needs a type annotation");
                    return;
                };
                match &pat.kind {
                    PatKind::Bind(n) => self.push_local(n, d, true, false),
                    _ => self.err("M0401", pat.span, "a variable declared without a value must be a single name"),
                }
            }
        }
    }

    fn bind_irrefutable(&mut self, pat: &'a Pattern, ty: &Ty, mutable: bool) {
        self.tys.push((pat.id, ty.clone()));
        match &pat.kind {
            PatKind::Bind(n) => self.push_local(n, ty.clone(), mutable, true),
            PatKind::Wild => {}
            PatKind::Tuple(ps) => {
                let t = self.root(ty);
                let ts = match t {
                    Ty::Tuple(ts) if ts.len() == ps.len() => ts,
                    Ty::Error => vec![Ty::Error; ps.len()],
                    Ty::Var(_) => {
                        let ts: Vec<Ty> = ps.iter().map(|_| self.fresh()).collect();
                        self.unify(&t, &Ty::Tuple(ts.clone()));
                        ts
                    }
                    other => {
                        let z = self.zonk(&other);
                        self.err("M0300", pat.span, format!("tuple pattern of {} elements does not match `{z}`", ps.len()));
                        vec![Ty::Error; ps.len()]
                    }
                };
                for (p, t) in ps.iter().zip(ts) {
                    self.bind_irrefutable(p, &t, mutable);
                }
            }
            _ => self.err("M0401", pat.span, "this pattern can fail to match; `let` and `for` need a name, `_` or a tuple pattern (use `match`)"),
        }
    }

    fn assign(&mut self, target: &'a Expr, op: Option<BinOp>, value: &'a Expr) {
        if let ExprKind::Ident(n) = &target.kind {
            let Some(i) = self.lookup(n) else {
                self.err("M0101", target.span, format!("unknown name `{n}`"));
                self.infer(value, None);
                return;
            };
            let (mutable, frame, ty, init) = {
                let l = &self.cx.locals[i];
                (l.mutable, l.frame, l.ty.clone(), l.init)
            };
            if self.cx.in_contract && i < self.cx.contract_start {
                self.err("M0501", target.span, format!("contracts cannot change `{n}`: they only read the program's values"));
            } else if frame < self.cur_frame() {
                self.err("M0207", target.span, format!("cannot assign to `{n}` from inside a closure: closures capture variables by value"));
            } else if !mutable && n == "self" {
                self.err("M0205", target.span, "cannot assign to `self`: it is only read here; a method that changes its receiver declares it as `inout self`");
            } else if !mutable {
                self.err("M0205", target.span, format!("cannot assign to `{n}`: it is immutable (bound with `let` or a parameter); declare it with `var`"));
            }
            match op {
                None => {
                    self.check(value, Some(&ty));
                }
                Some(op) => {
                    if !init {
                        self.err("M0204", target.span, format!("`{n}` is used before it is initialized"));
                    }
                    let rt = self.infer(value, Some(&self.root(&ty)));
                    let res = self.arith(op, &ty, &rt, value.span);
                    self.expect(&res, &ty, value.span);
                }
            }
            self.cx.locals[i].init = true;
            return;
        }
        if !matches!(target.kind, ExprKind::Field { .. } | ExprKind::Index { .. }) {
            self.err("M0205", target.span, "this expression cannot be assigned to");
            self.infer(value, None);
            return;
        }
        self.check_mutable_place(target, None);
        let tt = self.infer(target, None);
        self.recheck(target, false);
        match op {
            None => {
                self.check(value, Some(&tt));
            }
            Some(op) => {
                let rt = self.infer(value, Some(&self.root(&tt)));
                let res = self.arith(op, &tt, &rt, value.span);
                self.expect(&res, &tt, value.span);
            }
        }
    }

    fn is_type_name(&self, n: &str) -> bool {
        BUILTIN_TYPES.contains(&n)
            || self.types.contains_key(n)
            || self.cx.generics.iter().any(|(g, _)| g == n)
            || self.assoc_scope.iter().any(|(g, _)| g == n)
            || (n == "Self" && self.cx.self_ty.is_some())
    }

    fn ident(&mut self, e: &'a Expr, name: &str, exp: Option<&Ty>) -> Ty {
        if let Some(i) = self.lookup(name) {
            let (init, ty) = (self.cx.locals[i].init, self.cx.locals[i].ty.clone());
            if !init {
                self.err("M0204", e.span, format!("`{name}` is used before it is initialized"));
            }
            if self.cx.in_contract && i < self.cx.contract_start && self.zonk(&ty).any(&|t| matches!(t, Ty::Fn(..))) {
                self.err("M0501", e.span, format!("contracts cannot use the function value `{name}`: it may perform effects"));
            }
            self.ann.res.insert(e.id, Res::Local);
            return ty;
        }
        if let Some((sig, _)) = self.fns.get(name).cloned() {
            if self.cx.in_contract && !sig.pure_ {
                self.err("M0501", e.span, format!("contracts may only use pure functions, but `{name}` takes a capability"));
            }
            let (targs, map) = self.instantiate(&sig.generics, Vec::new(), e.span);
            let ps = Self::value_params(&sig, &map);
            self.ann.res.insert(e.id, Res::Fn { name: name.to_string(), targs });
            return Ty::Fn(ps, Box::new(sig.ret.subst(&map)));
        }
        if name == "None" {
            let t = Ty::option(self.fresh());
            if let Some(x) = exp {
                self.trial(|s| s.unify(&t, x));
            }
            self.ann.res.insert(e.id, Res::Variant { enum_name: "Option".into(), variant: "None".into() });
            return t;
        }
        if let Some(en) = self.variants.get(name).cloned() {
            let Some(TDef::Enum { generics, variants }) = self.types.get(&en).cloned() else { return Ty::Error };
            let fields = variants.iter().find(|(n, _)| n == name).map(|(_, f)| f.clone()).unwrap_or_default();
            if !fields.is_empty() {
                self.err("M0202", e.span, format!("variant `{name}` has fields; construct it as `{name}(field: value, ...)`"));
                return Ty::Error;
            }
            let vs: Vec<Ty> = generics.iter().map(|_| self.fresh()).collect();
            self.need_bounds(&en, &vs, e.span);
            let t = Ty::Named(en.clone(), vs);
            if let Some(x) = exp {
                self.trial(|s| s.unify(&t, x));
            }
            self.ann.res.insert(e.id, Res::Variant { enum_name: en, variant: name.to_string() });
            return t;
        }
        if self.is_type_name(name) {
            self.err("M0101", e.span, format!("`{name}` is a type, not a value"));
            return Ty::Error;
        }
        let hint = if name == "none" { " (`none` is only valid as `scope(deadline: none)`)" } else { "" };
        self.err_note("M0101", e.span, format!("unknown name `{name}`{hint}"), crate::hints::value(name));
        Ty::Error
    }

    /// The parameter types of the function value of `sig`.
    fn value_params(sig: &Sig, map: &[(String, Ty)]) -> Vec<Ty> {
        let one = |p: &PSig| {
            let t = p.ty.subst(map);
            if p.inout { Ty::inout(t) } else { t }
        };
        sig.params.iter().map(one).collect()
    }

    /// Fresh type variables for generics; bounds are checked when the function body is done.
    fn instantiate(&mut self, generics: &[(String, Vec<TraitTy>)], outer: Vec<(String, Ty)>, span: Span) -> (Vec<Ty>, Vec<(String, Ty)>) {
        let mut targs = Vec::new();
        let mut map = outer;
        for (g, _) in generics {
            let v = self.fresh();
            if let Ty::Var(n) = v {
                self.var_params.insert(n, g.clone());
            }
            targs.push(v.clone());
            map.push((g.clone(), v));
        }
        for ((_, bounds), v) in generics.iter().zip(&targs) {
            for b in bounds {
                self.pending.push((v.clone(), b.subst(&map), span));
            }
        }
        (targs, map)
    }

    /// `T: Trait[Item = U]` in a signature used with the types `map`: checked at the end of the
    /// function, when all types are known.
    fn expect_assoc(&mut self, sig: &Sig, map: &[(String, Ty)], span: Span) {
        for (g, tr, an, t) in &sig.assoc_eq {
            if let Some((_, v)) = map.iter().find(|(n, _)| n == g) {
                self.pending_assoc.push((v.clone(), tr.subst(map), an.clone(), t.subst(map), span));
            }
        }
    }

    /// The arguments of a call are checked: once `T` of `T: Trait[Item = U]` is known, its `Item`
    /// says what `U` is, and `T.Item` in the result has a meaning.
    fn know_assoc(&mut self, sig: &Sig, map: &mut Vec<(String, Ty)>) {
        for (g, tr, an, t) in &sig.assoc_eq {
            let Some((_, v)) = map.iter().find(|(n, _)| n == g).cloned() else { continue };
            let v = self.zonk(&v);
            if let Some(got) = self.assoc_of(&tr.subst(map), &v, an) {
                let want = t.subst(map);
                self.trial(|s| s.unify(&got, &want));
            }
        }
        for (g, bounds) in &sig.generics {
            let Some((_, v)) = map.iter().find(|(n, _)| n == g).cloned() else { continue };
            for b in bounds {
                let tr = b.subst(map);
                self.settle(&tr, &v);
                for an in self.assoc_of_trait(&b.name) {
                    if let Some(t) = self.assoc_of(&tr, &v, &an) {
                        map.push((format!("{g}.{an}"), t));
                    }
                }
            }
        }
    }

    /// An integer literal argument whose parameter type is still an unsolved type variable is
    /// checked after the other arguments, so that `xs.fold(0, fn(a: Int32, b: Int32) -> Int32 => a + b)`
    /// reads `0` as `Int32` (docs/integers.md).
    fn defer_literal(&self, a: &Expr, p: &Ty) -> bool {
        matches!(a.kind, ExprKind::Int(_)) && matches!(self.resolve(p), Ty::Var(_))
    }

    fn check_args(&mut self, params: &[PSig], args: &'a [Arg], fname: &str, method: bool, call: &Expr) {
        let mut filled = vec![false; params.len()];
        let mut later: Vec<(&'a Expr, Ty)> = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let pi = match &a.name {
                Some((n, nsp)) => match params.iter().position(|p| &p.name == n) {
                    Some(j) => j,
                    None => {
                        self.err("M0202", *nsp, format!("`{fname}` has no parameter named `{n}`"));
                        self.infer(&a.value, None);
                        continue;
                    }
                },
                None if i == 0 => 0,
                None => {
                    let hint = params.get(i).map(|p| format!(": write `{}: ...`", p.name)).unwrap_or_default();
                    self.err("M0201", a.value.span, format!("argument {} of `{fname}` must be named{hint}", i + 1));
                    if i >= params.len() || filled[i] {
                        self.infer(&a.value, None);
                        continue;
                    }
                    i
                }
            };
            if pi >= params.len() {
                self.err("M0202", a.value.span, format!("too many arguments to `{fname}` (it takes {})", params.len()));
                self.infer(&a.value, None);
                continue;
            }
            if filled[pi] {
                self.err("M0202", a.value.span, format!("parameter `{}` of `{fname}` is given twice", params[pi].name));
            }
            filled[pi] = true;
            let p = &params[pi];
            if p.inout {
                if !a.inout {
                    self.err("M0208", a.value.span, format!("parameter `{}` is `inout`; pass the variable as `inout {}`", p.name, p.name));
                }
                self.check_mutable_place(&a.value, None);
                self.infer(&a.value, None);
                self.inout_place(&a.value, &p.ty, method);
            } else {
                if a.inout {
                    self.err("M0208", a.value.span, format!("parameter `{}` of `{fname}` is not `inout`", p.name));
                }
                if p.sink {
                    self.ann.sink_args.insert(a.value.id);
                }
                let pt = p.ty.clone();
                if self.defer_literal(&a.value, &pt) {
                    later.push((&a.value, pt));
                } else {
                    self.check(&a.value, Some(&pt));
                }
            }
        }
        for (v, pt) in later {
            self.check(v, Some(&pt));
        }
        for (p, _) in params.iter().zip(filled).filter(|(_, f)| !f) {
            match &p.default {
                Some(d) => self.use_default(call, &p.name, &p.ty, d.clone()),
                None => self.err("M0202", call.span, format!("missing argument `{}` in call to `{fname}`", p.name)),
            }
        }
    }

    /// The default value that desugaring left in a parameter or field.
    fn default_value(d: &Option<Expr>) -> Option<DefaultValue> {
        match d.as_ref().map(|e| &e.kind) {
            Some(ExprKind::Ident(n)) if crate::is_default(n) => Some(DefaultValue { name: n.clone(), targs: Vec::new() }),
            _ => None,
        }
    }

    /// `d` for the type arguments `map` of the function or record it belongs to.
    fn default_at(&self, d: &DefaultValue, map: &[(String, Ty)]) -> DefaultValue {
        let generics = self.fns.get(&d.name).map(|(s, _)| &s.generics[..]).unwrap_or_default();
        DefaultValue { name: d.name.clone(), targs: generics.iter().map(|(g, _)| Ty::Param(g.clone()).subst(map)).collect() }
    }

    /// The parameters of `sig` for the type arguments `map`.
    fn params_at(&self, sig: &Sig, map: &[(String, Ty)]) -> Vec<PSig> {
        sig.params.iter().map(|p| PSig { ty: p.ty.subst(map), default: p.default.as_ref().map(|d| self.default_at(d, map)), ..p.clone() }).collect()
    }

    /// `call` leaves `name: ty` to its default value: the argument that [`crate::fill_defaults`] adds.
    fn use_default(&mut self, call: &Expr, name: &str, ty: &Ty, d: DefaultValue) {
        let mut mk = |kind| {
            self.default_ids -= 1;
            Expr { id: self.default_ids, kind, span: call.span }
        };
        let callee = Box::new(mk(ExprKind::Ident(d.name.clone())));
        let value = mk(ExprKind::Call { callee, args: Vec::new(), piped: false });
        self.ann.res.insert(value.id, Res::Fn { name: d.name, targs: d.targs });
        self.tys.push((value.id, ty.clone()));
        self.defaults.entry(call.id).or_default().push(Arg { name: Some((name.to_string(), call.span)), inout: false, value });
    }

    fn call(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [Arg], piped: bool, exp: Option<&Ty>) -> Ty {
        if let ExprKind::TypeArgs { callee: inner, targs } = &callee.kind {
            let gn: Vec<String> = self.cx.generics.iter().map(|(n, _)| n.clone()).collect();
            let st = self.cx.self_ty.clone();
            let ts: Vec<Ty> = targs.iter().map(|t| self.resolve_te(t, &gn, st.as_ref())).collect();
            self.explicit_targs = Some((ts, callee.span));
            let t = self.call(e, inner, args, piped, exp);
            if let Some((_, sp)) = self.explicit_targs.take() {
                self.err("M0108", sp, "explicit type arguments apply only to calls of generic functions: `f[Int](x)`");
            }
            return t;
        }
        let ExprKind::Ident(name) = &callee.kind else {
            let ft = self.infer(callee, None);
            return self.call_value(e, ft, args);
        };
        if self.lookup(name).is_some() {
            let ft = self.infer(callee, None);
            return self.call_value(e, ft, args);
        }
        if matches!(name.as_str(), "Some" | "Ok" | "Err") {
            if args.len() != 1 || args[0].name.is_some() {
                self.err("M0202", e.span, format!("`{name}` takes exactly one positional argument"));
                for a in args {
                    self.infer(&a.value, None);
                }
                return Ty::Error;
            }
            let (a, b) = (self.fresh(), self.fresh());
            let (t, inner) = match name.as_str() {
                "Some" => (Ty::option(a.clone()), a),
                "Ok" => (Ty::result(a.clone(), b), a),
                _ => (Ty::result(a, b.clone()), b),
            };
            if let Some(x) = exp {
                let x = self.root(x);
                self.trial(|s| s.unify(&t, &x));
            }
            self.check(&args[0].value, Some(&inner));
            let en = if name == "Some" { "Option" } else { "Result" };
            self.ann.res.insert(e.id, Res::Variant { enum_name: en.into(), variant: name.clone() });
            return t;
        }
        if let Some(tr) = self.cx.trait_ctx.clone() {
            if self.traits.get(&tr).is_some_and(|t| t.methods.contains_key(name)) {
                return self.static_call(e, "Self", None, name, args, exp);
            }
        }
        if name == "old" && self.cx.in_contract && !self.fns.contains_key("old") {
            if args.len() != 1 || args[0].name.is_some() || args[0].inout {
                self.err("M0202", e.span, "`old` takes one positional argument: `old(x)`");
                return Ty::Error;
            }
            self.ann.res.insert(e.id, Res::Builtin("old".into()));
            return self.infer(&args[0].value, exp);
        }
        if let Some((sig, d)) = self.fns.get(name).cloned() {
            if d.kind == FnKind::Ghost && !self.cx.ghost_ok {
                if !self.cx.in_contract {
                    self.err("M0920", e.span, format!("ghost function `{name}` exists only for proofs; call it from contracts, `assert`, ghost functions or lemmas"));
                } else if !self.cx.proved {
                    self.err("M0921", e.span, format!("ghost function `{name}` is erased at run time, so it may appear only in contracts of `@proved` code"));
                }
            }
            if d.kind == FnKind::Lemma && self.cx.in_contract {
                self.err("M0920", e.span, format!("lemma `{name}` is a proof step; call it as a statement, not inside a contract"));
            }
            if self.cx.in_contract && !sig.pure_ {
                self.err("M0501", e.span, format!("contracts may only call pure functions, but `{name}` takes a capability"));
            }
            let (targs, mut map) = self.instantiate(&sig.generics, Vec::new(), e.span);
            if let Some((ts, sp)) = self.explicit_targs.take() {
                if ts.len() != targs.len() {
                    self.err("M0108", sp, format!("`{name}` takes {} type argument(s), found {}", targs.len(), ts.len()));
                } else {
                    for (v, t) in targs.iter().zip(&ts) {
                        self.unify(v, t);
                    }
                }
            }
            self.expect_assoc(&sig, &map, e.span);
            let ps = self.params_at(&sig, &map);
            // `let x: Int8 = id(-5)`: a sized integer type expected of the result fixes the type
            // parameters before the arguments are checked, so literals take that type.
            if let Some(x) = exp.filter(|x| x.any(&|t| matches!(t, Ty::Sized(_)))) {
                let (r, x) = (sig.ret.subst(&map), self.root(x));
                self.trial(|s| s.unify(&r, &x));
            }
            self.check_args(&ps, args, name, false, e);
            self.know_assoc(&sig, &mut map);
            self.ann.res.insert(e.id, Res::Fn { name: name.clone(), targs });
            return sig.ret.subst(&map);
        }
        if let Some(en) = self.variants.get(name).cloned() {
            return self.construct_variant(e, &en, name, args, exp);
        }
        match self.types.get(name).cloned() {
            Some(TDef::Record { generics, fields, .. }) => {
                let vs: Vec<Ty> = generics.iter().map(|_| self.fresh()).collect();
                let t = Ty::Named(name.clone(), vs.clone());
                if let Some(x) = exp {
                    let x = self.root(x);
                    self.trial(|s| s.unify(&t, &x));
                }
                let map: Vec<(String, Ty)> = generics.into_iter().zip(vs).collect();
                let fs: Vec<(String, Ty)> = fields.iter().map(|(n, t)| (n.clone(), t.subst(&map))).collect();
                let ds: Vec<(String, DefaultValue)> = self.field_defaults.get(name).into_iter().flatten().map(|(f, d)| (f.clone(), self.default_at(d, &map))).collect();
                self.named_fields(name, &fs, &ds, args, e);
                if let Ty::Named(_, vs) = &t {
                    self.need_bounds(name, vs, e.span);
                }
                self.ann.res.insert(e.id, Res::Record(name.clone()));
                return t;
            }
            Some(TDef::Actor { .. }) => {
                if !args.is_empty() {
                    self.err("M0202", e.span, format!("actor `{name}` is created with `{name}()`; its fields start from their declared values"));
                }
                if self.cx.in_contract {
                    self.err("M0501", e.span, "contracts cannot create actors");
                }
                self.ann.res.insert(e.id, Res::ActorNew(name.clone()));
                return Ty::ActorInit(name.clone());
            }
            _ => {}
        }
        if piped {
            if args.is_empty() {
                self.err("M0202", e.span, format!("`{name}` needs a receiver argument"));
                return Ty::Error;
            }
            self.ann.piped_method.insert(e.id);
            let rt = self.infer(&args[0].value, None);
            return self.method(e, rt, &args[0].value, name, &args[1..]);
        }
        self.err_note("M0101", callee.span, format!("unknown function `{name}`"), crate::hints::function(name));
        for a in args {
            self.infer(&a.value, None);
        }
        Ty::Error
    }

    fn named_fields(&mut self, what: &str, fields: &[(String, Ty)], defaults: &[(String, DefaultValue)], args: &'a [Arg], call: &Expr) {
        let mut seen: Vec<String> = Vec::new();
        for a in args {
            let Some((n, nsp)) = &a.name else {
                let names: Vec<String> = fields.iter().map(|(n, _)| format!("{n}: ...")).collect();
                self.err("M0201", a.value.span, format!("fields of `{what}` must be named: `{what}({})`", names.join(", ")));
                self.infer(&a.value, None);
                continue;
            };
            match fields.iter().find(|(f, _)| f == n) {
                None => {
                    self.err("M0202", *nsp, format!("`{what}` has no field `{n}`"));
                    self.infer(&a.value, None);
                }
                Some((_, ft)) => {
                    if seen.contains(n) {
                        self.err("M0202", *nsp, format!("field `{n}` is given twice"));
                    }
                    seen.push(n.clone());
                    let ft = ft.clone();
                    self.check(&a.value, Some(&ft));
                }
            }
        }
        let mut missing: Vec<&str> = Vec::new();
        for (f, t) in fields.iter().filter(|(f, _)| !seen.contains(f)) {
            match defaults.iter().find(|(n, _)| n == f) {
                Some((_, d)) => self.use_default(call, f, t, d.clone()),
                None => missing.push(f),
            }
        }
        if !missing.is_empty() {
            self.err("M0202", call.span, format!("missing field(s) {} in `{what}`", missing.join(", ")));
        }
    }

    fn construct_variant(&mut self, e: &'a Expr, en: &str, vname: &str, args: &'a [Arg], exp: Option<&Ty>) -> Ty {
        let Some(TDef::Enum { generics, variants }) = self.types.get(en).cloned() else { return Ty::Error };
        let fields = variants.iter().find(|(n, _)| n == vname).map(|(_, f)| f.clone()).unwrap_or_default();
        let vs: Vec<Ty> = generics.iter().map(|_| self.fresh()).collect();
        let t = Ty::Named(en.to_string(), vs.clone());
        if let Some(x) = exp {
            let x = self.root(x);
            self.trial(|s| s.unify(&t, &x));
        }
        let map: Vec<(String, Ty)> = generics.into_iter().zip(vs).collect();
        let fs: Vec<(String, Ty)> = fields.iter().map(|(n, t)| (n.clone(), t.subst(&map))).collect();
        self.named_fields(vname, &fs, &[], args, e);
        if let Ty::Named(_, vs) = &t {
            self.need_bounds(en, vs, e.span);
        }
        self.ann.res.insert(e.id, Res::Variant { enum_name: en.to_string(), variant: vname.to_string() });
        t
    }

    fn call_value(&mut self, e: &'a Expr, ft: Ty, args: &'a [Arg]) -> Ty {
        if self.cx.in_contract {
            self.err("M0501", e.span, "contracts cannot call function values (they may perform effects)");
        }
        self.ann.res.insert(e.id, Res::Closure);
        let ft = self.resolve(&ft);
        let (ps, r) = match ft {
            Ty::Fn(ps, r) => (ps, *r),
            Ty::Var(_) => {
                let ps: Vec<Ty> = args.iter().map(|_| self.fresh()).collect();
                let r = self.fresh();
                self.unify(&ft, &Ty::Fn(ps.clone(), Box::new(r.clone())));
                (ps, r)
            }
            Ty::Error => {
                for a in args {
                    self.infer(&a.value, None);
                }
                return Ty::Error;
            }
            other => {
                let z = self.zonk(&other);
                self.err("M0203", e.span, format!("`{z}` is not a function"));
                for a in args {
                    self.infer(&a.value, None);
                }
                return Ty::Error;
            }
        };
        if ps.len() != args.len() {
            self.err("M0202", e.span, format!("this function takes {} argument(s), found {}", ps.len(), args.len()));
        }
        for (i, (a, p)) in args.iter().zip(ps.iter()).enumerate() {
            if a.name.is_some() {
                self.err("M0202", a.value.span, "function values take positional arguments");
            }
            let p = self.resolve(p);
            match p.lent() {
                Some(t) => {
                    if !a.inout {
                        self.err("M0208", a.value.span, format!("argument {} is `inout`; pass the variable as `inout ...`", i + 1));
                    }
                    let t = t.clone();
                    self.check_mutable_place(&a.value, None);
                    self.infer(&a.value, None);
                    self.inout_place(&a.value, &t, false);
                }
                None => {
                    if a.inout {
                        self.err("M0208", a.value.span, format!("argument {} of this function is not `inout`", i + 1));
                    }
                    self.check(&a.value, Some(&p));
                }
            }
        }
        r
    }

    /// The type of field `name` of the record type `t`.
    fn record_field(&self, t: &Ty, name: &str) -> Option<Ty> {
        let Ty::Named(n, args) = t else { return None };
        let Some(TDef::Record { generics, fields }) = self.types.get(n) else { return None };
        let (_, ft) = fields.iter().find(|(f, _)| f == name)?;
        let map: Vec<(String, Ty)> = generics.iter().cloned().zip(args.iter().cloned()).collect();
        Some(ft.subst(&map))
    }

    /// `r.f(x)` calls the function in field `f`, so no method may have that name too.
    fn check_callable_fields(&mut self) {
        let mut both = Vec::new();
        for ((_, key), i) in &self.impls {
            let Some(TDef::Record { fields, .. }) = self.types.get(key) else { continue };
            for (f, _) in fields.iter().filter(|(_, t)| matches!(t, Ty::Fn(..))) {
                if let Some((_, d)) = i.methods.get(f) {
                    both.push((d.name_span, format!("`{key}` has a method `{f}` and a field `{f}` that holds a function: `.{f}(...)` could mean either; rename one")));
                }
            }
        }
        both.sort_by_key(|(s, _)| (s.file, s.start));
        for (s, m) in both {
            self.err("M0104", s, m);
        }
    }

    fn method(&mut self, e: &'a Expr, rt: Ty, recv: &'a Expr, name: &str, args: &'a [Arg]) -> Ty {
        let rt = self.resolve(&rt);
        match &rt {
            Ty::Error => {
                for a in args {
                    self.infer(&a.value, None);
                }
                return Ty::Error;
            }
            Ty::Var(_) => {
                self.err("M0107", recv.span, format!("cannot infer the type of the receiver of `.{name}()`; add a type annotation"));
                for a in args {
                    self.infer(&a.value, None);
                }
                return Ty::Error;
            }
            Ty::Named(n, _) if self.is_actor(n) && (name == "send" || name == "ask") => {
                return self.actor_msg(e, n.clone(), name == "ask", args);
            }
            Ty::Param(p) => {
                if let Some((tr, sig)) = self.bound_method(p, name) {
                    return self.call_method(e, sig, Some(tr), rt.clone(), name, args, Some(recv));
                }
            }
            Ty::Dyn(tr) => {
                if let Some(sig) = self.traits.get(&tr.name).and_then(|t| t.methods.get(name)).cloned() {
                    let tr = TraitTy { name: tr.name.clone(), args: tr.params().to_vec() };
                    return self.call_method(e, sig, Some(tr), rt.clone(), name, args, Some(recv));
                }
            }
            _ => {}
        }
        // Inside the built-ins written in Mizan a method means the built-in one, so that no
        // trait of the program changes what they do.
        if let Some(key) = self.type_key(&rt).filter(|_| Some(e.span.file) != self.core_file) {
            if let Some((tr, sig)) = self.find_method(&key, name, e.span) {
                return self.call_method(e, sig, tr, rt.clone(), name, args, Some(recv));
            }
        }
        if let Some(t) = self.builtin_method(e, &rt, recv, name, args) {
            return t;
        }
        if let Some(t) = self.order_method(e, &rt, name, args) {
            return t;
        }
        if let Some(ft) = self.record_field(&rt, name).filter(|t| matches!(self.resolve(t), Ty::Fn(..))) {
            return self.call_value(e, ft, args);
        }
        if let Some(b) = self.refined_base(&rt) {
            return self.method(e, b, recv, name, args);
        }
        let z = self.zonk(&rt);
        let shown = z.to_string();
        let on = shown.split('[').next().unwrap_or("");
        self.err_note("M0105", e.span, format!("no method `{name}` on type `{z}`"), crate::hints::method(name, on));
        if matches!(name, "to_json" | "to_json_value") && matches!(z, Ty::Named(..)) {
            if let Some(d) = self.diags.pop() {
                self.diags.push(d.with_note(format!("put `@derive(Json)` on the declaration of `{z}`")));
            }
        }
        for a in args {
            self.infer(&a.value, None);
        }
        Ty::Error
    }

    #[allow(clippy::too_many_arguments)]
    fn call_method(&mut self, e: &'a Expr, sig: Sig, tr: Option<TraitTy>, self_ty: Ty, name: &str, args: &'a [Arg], recv: Option<&'a Expr>) -> Ty {
        let on_value = recv.is_some();
        if self.cx.in_contract && !sig.pure_ {
            self.err("M0501", e.span, format!("contracts may only call pure functions, but `{name}` takes a capability"));
        }
        if on_value && !sig.has_self {
            let z = self.zonk(&self_ty);
            self.err("M0105", e.span, format!("`{name}` is a static function of `{z}`; call it as `{}.{name}(...)`", self.head(&z)));
        }
        let outer = self.method_bindings(tr.as_ref(), name, &self_ty, e.span);
        let (targs, map) = self.instantiate(&sig.generics, outer, e.span);
        self.expect_assoc(&sig, &map, e.span);
        let ps = self.params_at(&sig, &map);
        if on_value && sig.has_self && sig.params[0].sink {
            self.ann.sink_recv.insert(e.id);
        }
        if let Some(r) = recv.filter(|_| sig.has_self && sig.params[0].inout) {
            self.ann.inout_self.insert(e.id);
            self.check_mutable_place(r, Some(name));
            self.inout_place(r, &self_ty, true);
        }
        let ps = if on_value && sig.has_self { &ps[1..] } else { &ps[..] };
        self.check_args(ps, args, name, true, e);
        if tr.is_some() && ps.len() == 1 && args.iter().any(|a| a.name.is_some()) {
            self.unnamed.insert(e.id);
        }
        let (tr, mut map) = self.settle_call(tr, &self_ty, map);
        self.know_assoc(&sig, &mut map);
        let (trait_name, trait_args) = tr.map(|t| (Some(t.name), t.args)).unwrap_or_default();
        self.ann.res.insert(e.id, Res::Method { self_ty, trait_name, trait_args, name: name.to_string(), targs });
        sig.ret.subst(&map)
    }

    /// The type inferred for `e`, which was checked before.
    fn known_ty(&self, e: &Expr) -> Ty {
        self.tys.iter().rev().find(|(id, _)| *id == e.id).map_or(Ty::Error, |(_, t)| t.clone())
    }

    /// A byte is stored in one byte, not as a value an `inout` parameter can alias.
    fn byte_place(&mut self, e: &Expr) {
        if let ExprKind::Index { recv, .. } = &e.kind {
            let rt = self.known_ty(recv);
            if matches!(self.root(&rt), Ty::Named(n, _) if n == "Bytes") {
                self.err("M0305", e.span, "a byte of `Bytes` cannot be passed `inout`; copy it to a `var` and store it back");
            }
        }
    }

    /// Lend the place `e`, whose type was inferred, to an `inout` parameter (or `inout self`) of
    /// type `want`. A place of a refinement type may go where a type it refines is expected: the
    /// callee knows nothing of the refinement, so it is checked again after the call. A callee
    /// that declares the refinement keeps it itself; a method found through a type parameter
    /// (`method`) may be one of the base type.
    fn inout_place(&mut self, e: &Expr, want: &Ty, method: bool) {
        self.byte_place(e);
        let t = self.known_ty(e);
        let mut part = t.clone();
        let mut widened = false;
        while !self.trial(|s| s.unify(&part, want)) {
            let Some(b) = self.refined_base(&part) else {
                let (zt, zw) = (self.zonk(&t), self.zonk(want));
                self.err("M0300", e.span, format!("inout argument must have type `{zw}` or a refinement of it, found `{zt}`"));
                return;
            };
            part = b;
            widened = true;
        }
        let whole = widened || method && matches!(self.resolve(&t), Ty::Param(_));
        self.recheck(e, whole);
    }

    /// Record the parts of the changed place `e` whose type can be a refinement, for the checks
    /// after the change: the parts around it and, with `whole`, the place itself (a value stored
    /// whole was checked against the place's type already). `finish` drops the other types.
    fn recheck(&mut self, e: &Expr, whole: bool) {
        let mut nodes = vec![e];
        while let ExprKind::Field { recv, .. } | ExprKind::Index { recv, .. } = &nodes[nodes.len() - 1].kind {
            nodes.push(recv);
        }
        let step = |s: &Self, x: &Expr| usize::from(!matches!(x.kind, ExprKind::Ident(_)) && s.ann.res.get(&x.id) != Some(&Res::Unwrap));
        let mut depth: usize = nodes.iter().map(|x| step(self, x)).sum();
        let mut parts = Vec::new();
        for (i, x) in nodes.iter().enumerate() {
            if i > 0 || whole {
                parts.push((depth, self.known_ty(x)));
            }
            depth -= step(self, x);
        }
        self.ann.recheck.insert(e.id, parts);
    }

    fn actor_msg(&mut self, e: &'a Expr, actor: String, is_ask: bool, args: &'a [Arg]) -> Ty {
        if is_ask && self.cx.in_handler {
            self.err("M0601", e.span, "an actor handler cannot `ask` (it would block the actor); use `send`, or ask from a task");
        }
        if self.cx.in_contract {
            self.err("M0501", e.span, "contracts cannot message actors");
        }
        let Some(TDef::Actor { handlers, .. }) = self.types.get(&actor).cloned() else { return Ty::Error };
        let msg = if args.len() == 1 && args[0].name.is_none() { Some(&args[0].value) } else { None };
        let Some(Expr { kind: ExprKind::Call { callee, args: margs, .. }, .. }) = msg else {
            self.err("M0202", e.span, "`send`/`ask` take one message written as a handler call, e.g. `a.send(restock(qty: 3))`");
            return Ty::Error;
        };
        let ExprKind::Ident(h) = &callee.kind else {
            self.err("M0202", callee.span, "the message must name a handler");
            return Ty::Error;
        };
        let Some(sig) = handlers.get(h).cloned() else {
            self.err("M0105", callee.span, format!("actor `{actor}` has no handler `{h}`"));
            return Ty::Error;
        };
        self.check_args(&sig.params, margs, h, false, e);
        if is_ask {
            self.ann.res.insert(e.id, Res::Ask(h.clone()));
            Ty::result(sig.ret.clone(), Ty::named("AskError"))
        } else {
            self.ann.res.insert(e.id, Res::Send(h.clone()));
            Ty::Unit
        }
    }

    fn type_from_name(&mut self, tn: &str) -> Ty {
        if tn == "Self" {
            return self.cx.self_ty.clone().unwrap_or(Ty::Error);
        }
        if self.cx.generics.iter().any(|(g, _)| g == tn) {
            return Ty::Param(tn.to_string());
        }
        if let Some((_, t)) = self.assoc_scope.iter().rev().find(|(k, _)| k == tn && tn.contains("::")) {
            return t.clone();
        }
        if let Some(k) = IntKind::from_name(tn) {
            return Ty::Sized(k);
        }
        match tn {
            "Int" => Ty::Int,
            "Float64" => Ty::Float,
            "Bool" => Ty::Bool,
            "String" => Ty::Str,
            "Unit" => Ty::Unit,
            "Duration" => Ty::Duration,
            "Range" => Ty::Range,
            "List" => Ty::list(self.fresh()),
            "Option" => Ty::option(self.fresh()),
            "Task" => Ty::Task(Box::new(self.fresh())),
            "Map" | "Result" => {
                let (a, b) = (self.fresh(), self.fresh());
                if tn == "Map" {
                    Ty::Map(Box::new(a), Box::new(b))
                } else {
                    Ty::result(a, b)
                }
            }
            _ => {
                let gs = self.decl_generics(tn);
                let vs = gs.iter().map(|_| self.fresh()).collect();
                Ty::Named(tn.to_string(), vs)
            }
        }
    }

    /// The type `tn` before `.f`, whose arguments are to be inferred.
    fn open_type(&mut self, tn: &str) -> Ty {
        let t = self.type_from_name(tn);
        let names = match tn {
            "Map" => vec!["K".to_string(), "V".to_string()],
            "Result" => vec!["T".to_string(), "E".to_string()],
            _ => self.decl_generics(tn),
        };
        let args = match &t {
            Ty::Named(_, args) => args.iter().collect(),
            Ty::List(a) | Ty::Option(a) | Ty::Task(a) => vec![&**a],
            Ty::Map(a, b) | Ty::Result(a, b) => vec![&**a, &**b],
            _ => Vec::new(),
        };
        for (i, a) in args.into_iter().enumerate() {
            if let Ty::Var(v) = a {
                self.var_params.insert(*v, names.get(i).map_or("T", String::as_str).to_string());
            }
        }
        t
    }

    /// The type `List[Int]` before `.f`, if its arguments are written.
    fn applied_type(&mut self, tn: &str, recv: &Expr) -> Option<Ty> {
        let ExprKind::TypeArgs { targs, .. } = &recv.kind else { return None };
        let gn: Vec<String> = self.cx.generics.iter().map(|(n, _)| n.clone()).collect();
        let st = self.cx.self_ty.clone();
        Some(self.resolve_te(&TypeExpr { kind: TypeKind::Named(tn.to_string(), targs.clone()), span: recv.span }, &gn, st.as_ref()))
    }

    /// `tn.name(args)`; `on` is the type with its arguments, if they are written.
    fn static_call(&mut self, e: &'a Expr, tn: &str, on: Option<Ty>, name: &str, args: &'a [Arg], exp: Option<&Ty>) -> Ty {
        let self_ty = on.clone().unwrap_or_else(|| self.open_type(tn));
        if on == Some(Ty::Error) {
            for a in args {
                self.infer(&a.value, None);
            }
            return Ty::Error;
        }
        // What makes a value of the type itself makes one with these arguments.
        let exp = on.as_ref().or(exp);
        if let Some(t) = self.int_static(e, tn, name, args) {
            return t;
        }
        if name == "from" && matches!(self.types.get(tn), Some(TDef::Refined { pred: None, .. })) && self.root(&self_ty) == Ty::Int {
            if args.len() != 1 || args[0].name.is_some() || args[0].inout {
                self.err("M0202", e.span, format!("`{tn}.from` takes one positional argument"));
                return self_ty;
            }
            let at = self.infer(&args[0].value, None);
            let at = self.zonk(&at);
            if self.root(&at) != Ty::Int && at != Ty::Error {
                self.err("M0300", args[0].value.span, format!("`{tn}.from` widens an integer, found `{at}`"));
            } else if at != Ty::Error {
                let ((alo, ahi), (tlo, thi)) = (self.literal_range(&at).unwrap_or((None, None)), self.literal_range(&self_ty).unwrap_or((None, None)));
                let fits = tlo.is_none_or(|t| alo.is_some_and(|a| a >= t)) && thi.is_none_or(|t| ahi.is_some_and(|a| a <= t));
                if !fits {
                    self.err("M0302", args[0].value.span, format!("`{tn}.from` only widens, but `{at}` may be outside the range of `{tn}`; use `{tn}.try_from(value)`, which returns a Result"));
                }
            }
            self.ann.res.insert(e.id, Res::From);
            return self_ty;
        }
        let plain = |s: &mut Self, ps: Vec<Ty>, ret: Ty, res: Res| -> Ty {
            s.builtin_names(e, tn, name, args);
            if args.len() != ps.len() || args.iter().any(|a| a.inout) {
                s.err("M0202", e.span, format!("`{tn}.{name}` takes {} positional argument(s)", ps.len()));
            }
            for (a, p) in args.iter().zip(ps.iter()) {
                s.check(&a.value, Some(p));
            }
            s.ann.res.insert(e.id, res);
            ret
        };
        match (tn, name) {
            ("Int", "parse") => return plain(self, vec![Ty::Str], Ty::result(Ty::Int, Ty::Str), Res::Parse { alias: None }),
            ("Map", "empty") | ("List", "empty") => {
                if let Some(x) = exp {
                    let x = self.root(x);
                    self.trial(|s| s.unify(&self_ty, &x));
                }
                if let Ty::Map(k, _) = &self_ty {
                    self.need(k, "Ord", "a `Map` key", e.span);
                }
                let res = if tn == "Map" { Res::MapEmpty } else { Res::ListEmpty };
                return plain(self, vec![], self_ty, res);
            }
            ("Args", "from") => return plain(self, vec![Ty::list(Ty::Str)], Ty::named("Args"), Res::ArgsFrom),
            _ => {
                if let Some(t) = self.std_static(e, tn, name, args, exp) {
                    return t;
                }
            }
        }
        if let Some((ps, ret, res)) = self.alias_static(tn, &self_ty, name) {
            if let Ty::Named(_, vs) = &self_ty {
                self.need_bounds(tn, vs, e.span);
            }
            return plain(self, ps, ret, res);
        }
        if let Some(Some(TDef::Enum { .. })) = Some(self.types.get(tn)) {
            if self.variants.get(name).is_some_and(|en| en == tn) {
                return self.construct_variant(e, tn, name, args, exp);
            }
        }
        let found = match &self_ty {
            Ty::Param(p) => self.bound_method(p, name).map(|(t, s)| (Some(t), s)),
            t => match self.type_key(t) {
                Some(k) => self.find_method(&k, name, e.span),
                None => None,
            },
        };
        if let Some((tr, sig)) = found {
            return self.call_method(e, sig, tr, self_ty, name, args, None);
        }
        self.err("M0105", e.span, format!("type `{tn}` has no function `{name}`"));
        for a in args {
            self.infer(&a.value, None);
        }
        Ty::Error
    }

    /// Integer conversions and `parse` on `Int` and the sized integer types (docs/integers.md).
    fn int_static(&mut self, e: &'a Expr, tn: &str, name: &str, args: &'a [Arg]) -> Option<Ty> {
        let to = match tn {
            "Int" => None,
            _ => Some(IntKind::from_name(tn)?),
        };
        if self.cx.generics.iter().any(|(g, _)| g == tn) || !crate::builtins::has_static(tn, name) {
            return None;
        }
        let target = to.map_or(Ty::Int, Ty::Sized);
        let mode = match name {
            "from" => ConvMode::From,
            "narrow" => ConvMode::Narrow,
            "try_from" => ConvMode::Try,
            "wrapping_from" => ConvMode::Wrapping,
            "saturating_from" => ConvMode::Saturating,
            "parse" => {
                let k = to?;
                if args.len() != 1 || args[0].name.is_some() || args[0].inout {
                    self.err("M0202", e.span, format!("`{tn}.parse` takes one positional argument"));
                }
                for a in args {
                    self.check(&a.value, Some(&Ty::Str));
                }
                self.ann.res.insert(e.id, Res::IntParse(k));
                return Some(Ty::result(target, Ty::Str));
            }
            _ => return None,
        };
        if args.len() != 1 || args[0].name.is_some() || args[0].inout {
            self.err("M0202", e.span, format!("`{tn}.{name}` takes one positional argument"));
            for a in args {
                self.infer(&a.value, None);
            }
            return Some(Ty::Error);
        }
        // `from` is the identity on a literal of the target type; the others read a literal as `Int`.
        let hint = if mode == ConvMode::From { Some(&target) } else { None };
        let at = self.infer(&args[0].value, hint);
        let at = self.zonk(&at);
        let ar = self.root(&at);
        let src = match ar {
            Ty::Int => {
                let (lo, hi) = self.literal_range(&at).unwrap_or((None, None));
                Some((lo.map_or(i64::MIN as i128, i128::from), hi.map_or(i64::MAX as i128, i128::from)))
            }
            Ty::Sized(k) => Some((k.min(), k.max())),
            Ty::Error => None,
            _ => {
                self.err("M0300", args[0].value.span, format!("`{tn}.{name}` converts an integer, found `{at}`"));
                None
            }
        };
        if let (Some((lo, hi)), ConvMode::From) = (src, mode) {
            let (tlo, thi) = to.map_or((i64::MIN as i128, i64::MAX as i128), |k| (k.min(), k.max()));
            if lo < tlo || hi > thi {
                self.err(
                    "M0302",
                    args[0].value.span,
                    format!("`{tn}.from` only converts when every value fits, but `{at}` may be outside the range of `{tn}`; use `{tn}.narrow(value)` (panics), `{tn}.try_from(value)` (a Result) or `{tn}.wrapping_from(value)`"),
                );
            }
        }
        self.ann.res.insert(e.id, Res::IntConv { to, mode });
        Some(if mode == ConvMode::Try { Ty::result(target, Ty::Str) } else { target })
    }

    /// `check`, `parse` and `from` on refinement and distinct types.
    fn alias_static(&mut self, tn: &str, self_ty: &Ty, name: &str) -> Option<(Vec<Ty>, Ty, Res)> {
        match (self.types.get(tn).cloned(), name) {
            // `Int8.from(x)` widens a narrower sized integer (total, checked statically through
            // refinement subtyping); `Int8.try_from(x)` narrows with a run-time range check.
            (Some(TDef::Refined { .. }), "check" | "try_from") => {
                let targs = match self_ty {
                    Ty::Named(_, a) => a.clone(),
                    _ => Vec::new(),
                };
                let base = self.root(self_ty);
                Some((vec![base], Ty::result(self_ty.clone(), Ty::Str), Res::Check { alias: tn.to_string(), targs }))
            }
            (Some(TDef::Refined { .. }), "parse") if self.root(self_ty) == Ty::Int => {
                Some((vec![Ty::Str], Ty::result(self_ty.clone(), Ty::Str), Res::Parse { alias: Some(tn.to_string()) }))
            }
            (Some(TDef::Distinct { base }), "from") => Some((vec![base], self_ty.clone(), Res::From)),
            _ => None,
        }
    }

    fn static_ref(&mut self, e: &'a Expr, tn: &str, on: Option<Ty>, name: &str, exp: Option<&Ty>) -> Ty {
        let self_ty = on.clone().unwrap_or_else(|| self.open_type(tn));
        if on == Some(Ty::Error) {
            return Ty::Error;
        }
        let exp = on.as_ref().or(exp);
        if (tn, name) == ("Float64", "pi") {
            self.ann.res.insert(e.id, Res::FloatPi);
            return Ty::Float;
        }
        if (tn, name) == ("Float64", "e") {
            self.ann.res.insert(e.id, Res::FloatE);
            return Ty::Float;
        }
        if matches!(name, "MIN" | "MAX") && (tn == "Int" || IntKind::from_name(tn).is_some()) && !self.cx.generics.iter().any(|(g, _)| g == tn) {
            let kind = IntKind::from_name(tn);
            self.ann.res.insert(e.id, Res::IntLimit { kind, max: name == "MAX" });
            return kind.map_or(Ty::Int, Ty::Sized);
        }
        if (tn, name) == ("Int", "parse") {
            self.ann.res.insert(e.id, Res::Parse { alias: None });
            return Ty::func(vec![Ty::Str], Ty::result(Ty::Int, Ty::Str));
        }
        if let Some((ps, ret, res)) = self.alias_static(tn, &self_ty, name) {
            if let Ty::Named(_, vs) = &self_ty {
                self.need_bounds(tn, vs, e.span);
            }
            self.ann.res.insert(e.id, res);
            return Ty::Fn(ps, Box::new(ret));
        }
        if self.variants.get(name).is_some_and(|en| en == tn) {
            return self.ident(e, name, exp);
        }
        let found = match &self_ty {
            Ty::Param(p) => self.bound_method(p, name).map(|(t, s)| (Some(t), s)),
            t => match self.type_key(t) {
                Some(k) => self.find_method(&k, name, e.span),
                None => None,
            },
        };
        if let Some((tr, sig)) = found {
            if self.cx.in_contract && !sig.pure_ {
                self.err("M0501", e.span, format!("contracts may only use pure functions, but `{name}` takes a capability"));
            }
            let outer = self.method_bindings(tr.as_ref(), name, &self_ty, e.span);
            let (targs, map) = self.instantiate(&sig.generics, outer, e.span);
            let ps = Self::value_params(&sig, &map);
            let (trait_name, trait_args) = tr.map(|t| (Some(t.name), t.args)).unwrap_or_default();
            self.ann.res.insert(e.id, Res::Method { self_ty, trait_name, trait_args, name: name.to_string(), targs });
            return Ty::Fn(ps, Box::new(sig.ret.subst(&map)));
        }
        self.err("M0105", e.span, format!("type `{tn}` has no member `{name}`"));
        Ty::Error
    }

    fn field(&mut self, e: &'a Expr, rt: Ty, name: &str) -> Ty {
        let rt = self.resolve(&rt);
        match &rt {
            Ty::Error => return Ty::Error,
            Ty::Var(_) => {
                self.err("M0107", e.span, format!("cannot infer the type of the value whose `.{name}` is read; add a type annotation"));
                return Ty::Error;
            }
            Ty::Named(n, _) if n == "System" => {
                let t = match Some(name).filter(|n| crate::builtins::has_field("System", n)).unwrap_or_default() {
                    "out" | "err" => Ty::named("Out"),
                    "fs" => Ty::named("Fs"),
                    "args" => Ty::named("Args"),
                    "stdin" => {
                        self.ann.res.insert(e.id, Res::Builtin("sys_stdin".into()));
                        Ty::named("In")
                    }
                    "foreign" => {
                        self.ann.res.insert(e.id, Res::Builtin("sys_foreign".into()));
                        Ty::named("Foreign")
                    }
                    "clock" | "rng" | "random" | "env" | "process" | "signals" | "net" => {
                        self.ann.res.insert(e.id, Res::Builtin(format!("sys_{name}")));
                        Ty::named(match name {
                            "clock" => "Clock",
                            "rng" => "Rng",
                            "random" => "SecureRandom",
                            "env" => "Env",
                            "net" => "Net",
                            "signals" => "Signals",
                            _ => "Process",
                        })
                    }
                    _ => {
                        self.err("M0105", e.span, format!("`System` has no field `{name}` (it has `out`, `err`, `stdin`, `fs`, `args`, `clock`, `rng`, `random`, `env`, `process`, `signals`, `net` and `foreign`)"));
                        return Ty::Error;
                    }
                };
                if self.cx.in_contract {
                    self.err("M0501", e.span, "contracts cannot use capabilities");
                }
                return t;
            }
            Ty::Named(n, _) => match self.types.get(n).cloned() {
                Some(TDef::Record { .. }) => {
                    if let Some(t) = self.record_field(&rt, name) {
                        return t;
                    }
                }
                Some(TDef::Distinct { base }) if name == "value" => {
                    self.ann.res.insert(e.id, Res::Unwrap);
                    return base;
                }
                _ => {}
            },
            Ty::Tuple(ts) => {
                if let Some(t) = name.parse::<usize>().ok().and_then(|i| ts.get(i)) {
                    return t.clone();
                }
            }
            Ty::List(_) if crate::builtins::has_field("List", name) => {
                self.ann.res.insert(e.id, Res::Builtin("indices".into()));
                return Ty::Range;
            }
            Ty::Int if crate::builtins::has_field("Int", name) => {
                self.ann.res.insert(e.id, Res::Builtin(name.to_string()));
                return Ty::Duration;
            }
            _ => {}
        }
        if let Some(b) = self.refined_base(&rt) {
            return self.field(e, b, name);
        }
        let z = self.zonk(&rt);
        let shown = z.to_string();
        let note = crate::hints::method(name, shown.split('[').next().unwrap_or(""));
        let hint = if note.is_none() && matches!(&rt, Ty::Named(..) | Ty::Str | Ty::List(_)) { format!(" (to call a method write `.{name}()`)") } else { String::new() };
        self.err_note("M0105", e.span, format!("type `{z}` has no field `{name}`{hint}"), note);
        Ty::Error
    }

    /// A built-in's arguments may be written with their names, each in its own place: the
    /// backends take them by position, so [`crate::fill_defaults`] removes the names.
    fn builtin_names(&mut self, call: &Expr, key: &str, name: &str, args: &[Arg]) {
        if args.iter().all(|a| a.name.is_none()) {
            return;
        }
        let params = crate::builtins::params(key, name);
        for (i, a) in args.iter().enumerate() {
            let Some((n, at)) = &a.name else { continue };
            if params.get(i) != Some(&n.as_str()) {
                let list = if params.is_empty() { "none".to_string() } else { format!("`{}`", params.join("`, `")) };
                self.err("M0202", *at, format!("argument {} of `{name}` is not `{n}`: the parameters, in order, are {list}", i + 1));
            }
        }
        self.unnamed.insert(call.id);
    }

    fn builtin_method(&mut self, e: &'a Expr, rt: &Ty, recv: &'a Expr, name: &str, args: &'a [Arg]) -> Option<Ty> {
        use Ty::*;
        // `builtins.txt` lists every method; the primitives of the library's own modules are
        // not part of it.
        let internal = [self.core_file, self.binary_file, self.crypto_file, self.file_file, self.process_file].contains(&Some(e.span.file));
        if !internal && !crate::builtins::has_method(rt, name) {
            return None;
        }
        let f = |ps: Vec<Ty>, r: Ty| Ty::Fn(ps, Box::new(r));
        let mut mutating = false;
        let mut res_name = name.to_string();
        let named = |n: &str| Ty::named(n);
        let (params, ret): (Vec<Ty>, Ty) = match (rt, name) {
            (Str, "len") => (vec![], Int),
            (Str, "is_empty") => (vec![], Bool),
            (Str, "split") => (vec![Str], Ty::list(Str)),
            (Str, "chars") => (vec![], Ty::list(Str)),
            (Str, "hash") => (vec![], Int),
            (Str, "words") | (Str, "lines") => (vec![], Ty::list(Str)),
            (Str, "trim" | "to_string") => (vec![], Str),
            (Str, "contains" | "starts_with" | "ends_with") => (vec![Str], Bool),
            (Int, "abs") => (vec![], Int),
            (Int, "min" | "max") => (vec![Int], Int),
            (Int, "to_float") => (vec![], Float),
            (Int | Float | Bool, "to_string") => (vec![], Str),
            (Float, "abs" | "sqrt" | "floor" | "ceil" | "round") => (vec![], Float),
            (Float, "min" | "max") => (vec![Float], Float),
            (Float, "to_int") => (vec![], Int),
            (List(_), "len") => (vec![], Int),
            (List(_), "is_empty") => (vec![], Bool),
            (List(t), "push") => {
                mutating = true;
                (vec![(**t).clone()], Unit)
            }
            (List(t), "pop") => {
                mutating = true;
                (vec![], Ty::Option(t.clone()))
            }
            (List(t), "get") => (vec![Int], Ty::Option(t.clone())),
            (List(t), "first" | "last") => (vec![], Ty::Option(t.clone())),
            (List(t), "contains") => {
                self.need(t, "Eq", "`.contains()`", e.span);
                (vec![(**t).clone()], Bool)
            }
            (List(t), "map") => {
                let u = self.fresh();
                (vec![f(vec![(**t).clone()], u.clone())], Ty::list(u))
            }
            (List(t), "filter") => (vec![f(vec![(**t).clone()], Bool)], List(t.clone())),
            (List(t), "any" | "all") => (vec![f(vec![(**t).clone()], Bool)], Bool),
            (List(t), "fold") => {
                let u = self.fresh();
                (vec![u.clone(), f(vec![u.clone(), (**t).clone()], u.clone())], u)
            }
            (List(t), "take" | "skip") => (vec![Int], List(t.clone())),
            (List(t), "concat") => (vec![List(t.clone())], List(t.clone())),
            (List(t), "join") => {
                if !self.unify(t, &Str) {
                    self.err("M0305", e.span, "`join` needs a List[String]");
                }
                (vec![Str], Str)
            }
            (Map(..), "len") => (vec![], Int),
            (Map(..), "is_empty") => (vec![], Bool),
            (Map(k, v), "get") => (vec![(**k).clone()], Ty::Option(v.clone())),
            (Map(k, _), "contains_key") => (vec![(**k).clone()], Bool),
            (Map(k, v), "entries") => (vec![], Ty::list(Tuple(vec![(**k).clone(), (**v).clone()]))),
            (Map(k, _), "keys") => (vec![], List(k.clone())),
            (Map(_, v), "values") => (vec![], List(v.clone())),
            (Map(k, v), "remove") => {
                mutating = true;
                (vec![(**k).clone()], Ty::Option(v.clone()))
            }
            (Map(k, v), "insert") => {
                mutating = true;
                (vec![(**k).clone(), (**v).clone()], Unit)
            }
            (Map(k, v), "fold") => {
                let u = self.fresh();
                (vec![u.clone(), f(vec![u.clone(), (**k).clone(), (**v).clone()], u.clone())], u)
            }
            (Option(_), "is_some" | "is_none") => (vec![], Bool),
            (Option(t), "map") => {
                let u = self.fresh();
                (vec![f(vec![(**t).clone()], u.clone())], Ty::option(u))
            }
            (Option(t), "and_then") => {
                let u = self.fresh();
                (vec![f(vec![(**t).clone()], Ty::option(u.clone()))], Ty::option(u))
            }
            (Option(t), "or") => (vec![(**t).clone()], (**t).clone()),
            (Option(t), "ok_or") => {
                let er = self.fresh();
                (vec![er.clone()], Ty::result((**t).clone(), er))
            }
            (Result(..), "is_ok" | "is_err") => (vec![], Bool),
            (Result(t, er), "map") => {
                let u = self.fresh();
                (vec![f(vec![(**t).clone()], u.clone())], Ty::result(u, (**er).clone()))
            }
            (Result(t, er), "map_err") => {
                let u = self.fresh();
                (vec![f(vec![(**er).clone()], u.clone())], Ty::result((**t).clone(), u))
            }
            (Result(t, er), "and_then") => {
                let u = self.fresh();
                let r = Ty::result(u, (**er).clone());
                (vec![f(vec![(**t).clone()], r.clone())], r)
            }
            (Result(t, _), "or") => (vec![(**t).clone()], (**t).clone()),
            (Result(t, _), "ok") => (vec![], Ty::Option(t.clone())),
            (Range, "len") => (vec![], Int),
            (Range, "contains") => (vec![Int], Bool),
            (Range, "to_list") => (vec![], Ty::list(Int)),
            (Task(t), "join") => (vec![], (**t).clone()),
            (Named(n, a), "send") if n == "Sender" => (vec![a.first().cloned().unwrap_or(Ty::Error)], Unit),
            (Named(n, a), "try_send") if n == "Sender" => (vec![a.first().cloned().unwrap_or(Ty::Error)], Ty::result(Unit, named("Full"))),
            (Named(n, _), "close") if n == "Sender" => (vec![], Unit),
            (Named(n, a), "recv") if n == "Receiver" => (vec![], Ty::option(a.first().cloned().unwrap_or(Ty::Error))),
            (Named(n, _), "print_line" | "print") if n == "Out" => (vec![Str], Unit),
            (Named(n, _), "flush") if n == "Out" => (vec![], Ty::result(Unit, named("IoError"))),
            (Named(n, _), "read_only") if n == "Fs" => (vec![], named("FsRead")),
            (Named(n, _), "read_text") if n == "FsRead" => (vec![named("Path")], Ty::result(Str, named("FsError"))),
            (Named(n, _), "flag") if n == "Args" => (vec![Str], Ty::option(Str)),
            (Named(n, _), "positional" | "all") if n == "Args" => (vec![], Ty::list(Str)),
            (Named(n, _), "len") if n == "Args" => (vec![], Int),
            (Named(n, _), "spawn") if n == "Scope" => {
                let t = self.fresh();
                (vec![f(vec![], t.clone())], Task(Box::new(t)))
            }
            // A task whose panic is a value for whoever joins it (docs/parallel.md).
            (Named(n, _), "spawn_isolated") if n == "Scope" => {
                let t = self.fresh();
                (vec![f(vec![], t.clone())], Task(Box::new(Ty::result(t, named("TaskPanic")))))
            }
            (Named(n, _), "cancel") if n == "Scope" => (vec![], Unit),
            (Named(n, _), "map") if n == "Scope" => {
                self.builtin_names(e, "Scope", name, args);
                if args.len() != 2 {
                    self.err("M0202", e.span, "`s.map` takes a list and a function");
                    return Some(Ty::Error);
                }
                let t = self.fresh();
                self.check(&args[0].value, Some(&Ty::list(t.clone())));
                let r = self.fresh();
                self.check(&args[1].value, Some(&f(vec![t], r.clone())));
                let out = match self.resolve(&r) {
                    Result(a, er) => {
                        res_name = "map_result".into();
                        Ty::result(Ty::List(a), *er)
                    }
                    _ => Ty::list(r),
                };
                self.ann.res.insert(e.id, Res::Builtin(res_name));
                return Some(out);
            }
            (Named(n, _), "par_map") if n == "Scope" => {
                self.builtin_names(e, "Scope", name, args);
                if args.len() != 2 {
                    self.err("M0202", e.span, "`s.par_map` takes a list and a function");
                    return Some(Ty::Error);
                }
                let t = self.fresh();
                self.check(&args[0].value, Some(&Ty::list(t.clone())));
                let r = self.fresh();
                self.check(&args[1].value, Some(&f(vec![t.clone()], r.clone())));
                self.par_pure(&args[1].value, &t, &r);
                self.ann.res.insert(e.id, Res::Builtin("par_map".into()));
                return Some(Ty::list(r));
            }
            (Named(n, _), "start") if n == "Scope" => {
                if args.len() != 1 {
                    self.err("M0202", e.span, "`s.start` takes one new actor, e.g. `s.start(Counter())`");
                    return Some(Ty::Error);
                }
                let t = self.infer(&args[0].value, None);
                self.ann.res.insert(e.id, Res::Builtin("start".into()));
                return Some(match self.resolve(&t) {
                    ActorInit(a) => Ty::named(&a),
                    Error => Error,
                    other => {
                        let z = self.zonk(&other);
                        self.err("M0300", args[0].value.span, format!("`start` needs a new actor such as `Counter()`, found `{z}`"));
                        Error
                    }
                });
            }
            _ => match self.std_method(e, rt, name) {
                Some((p, r, m, rn)) => {
                    mutating = m;
                    res_name = rn;
                    (p, r)
                }
                None => return None,
            },
        };
        if self.cx.in_contract && self.contains_cap(rt) {
            self.err("M0501", e.span, format!("contracts cannot call `.{name}()`: the receiver holds a capability"));
        }
        self.builtin_names(e, crate::builtins::key_of(rt).unwrap_or_default(), name, args);
        if args.iter().any(|a| a.inout) {
            self.err("M0202", e.span, format!("built-in method `.{name}()` takes no `inout` argument"));
        }
        if args.len() != params.len() {
            self.err("M0202", e.span, format!("`.{name}()` takes {} argument(s), found {}", params.len(), args.len()));
        }
        let mut later = Vec::new();
        for (a, p) in args.iter().zip(params.iter()) {
            if self.defer_literal(&a.value, p) {
                later.push((a, p));
            } else {
                self.check(&a.value, Some(p));
            }
        }
        for (a, p) in later {
            self.check(&a.value, Some(p));
        }
        let actual: Vec<Ty> = std::iter::once(rt.clone()).chain(params.iter().cloned()).collect();
        self.core_call(e, &res_name, &actual, &ret);
        if mutating {
            self.check_mutable_place(recv, Some(name));
            self.recheck(recv, true);
            self.ann.res.insert(e.id, Res::BuiltinMut(res_name));
        } else {
            self.ann.res.insert(e.id, Res::Builtin(res_name));
        }
        Some(ret)
    }

    /// If the built-in that `e` calls (resolved to `res`) is written in Mizan, record the
    /// function and the type arguments that give its parameters the types `actual` (the
    /// receiver's first) and its result `ret`.
    pub(super) fn core_call(&mut self, e: &'a Expr, res: &str, actual: &[Ty], ret: &Ty) {
        // `clamp` on a float has its own rules (NaN, the message).
        let float = matches!(actual.first().map(|t| self.resolve(t)), Some(Ty::Float));
        let name = if res == "clamp" && float { format!("{}float_clamp", crate::CORE_PREFIX) } else { format!("{}{res}", crate::CORE_PREFIX) };
        let Some((sig, _)) = self.fns.get(&name).cloned() else { return };
        let targs: Vec<Ty> = sig.generics.iter().map(|_| self.fresh()).collect();
        let map: Vec<(String, Ty)> = sig.generics.iter().zip(&targs).map(|((g, _), t)| (g.clone(), t.clone())).collect();
        for (p, a) in sig.params.iter().zip(actual) {
            self.unify(&p.ty.subst(&map), a);
        }
        self.unify(&sig.ret.subst(&map), ret);
        self.ann.core_calls.insert(e.id, (name, targs));
    }

    // ===== patterns =====
    fn match_expr(&mut self, e: &'a Expr, scrut: &'a Expr, arms: &'a [Arm], exp: Option<&Ty>) -> Ty {
        let st = self.infer(scrut, None);
        let st = self.resolve(&st);
        let s0 = self.init_snapshot();
        let mut states = Vec::new();
        let mut tys = Vec::new();
        for arm in arms {
            let mark = self.cx.locals.len();
            self.check_pat(&arm.pat, &st);
            self.bound_once(&arm.pat);
            if let Some(g) = &arm.guard {
                self.check(g, Some(&Ty::Bool));
            }
            let t = self.branch(&arm.body, exp);
            states.push((self.init_snapshot()[..s0.len()].to_vec(), self.resolve(&t) == Ty::Never));
            tys.push((t, arm.body.span));
            self.cx.locals.truncate(mark);
            self.init_restore(&s0);
        }
        self.init_merge(&states, &s0);
        self.exhaustive(e, &st, arms);
        if tys.iter().all(|(t, _)| self.resolve(t) == Ty::Never) && !tys.is_empty() {
            return Ty::Never;
        }
        match exp {
            Some(x) => x.clone(),
            None => {
                let mut acc = Ty::Never;
                for (t, sp) in tys {
                    acc = self.join(&acc, &t, sp);
                }
                acc
            }
        }
    }

    /// A pattern gives each name one value.
    fn bound_once(&mut self, p: &Pattern) {
        let bs = p.binders();
        for (i, b) in bs.iter().enumerate() {
            if let PatKind::Bind(n) = &b.kind {
                if bs[..i].iter().any(|c| matches!(&c.kind, PatKind::Bind(m) if m == n)) {
                    self.err("M0104", b.span, format!("`{n}` is bound twice in this pattern; use two names and compare them in a guard"));
                }
            }
        }
    }

    fn check_pat(&mut self, p: &'a Pattern, ty: &Ty) {
        self.tys.push((p.id, ty.clone()));
        let t = self.resolve(ty);
        let r = self.root(&t);
        let want = |s: &mut Self, w: Ty| {
            if !s.unify(&r, &w) {
                let z = s.zonk(&r);
                s.err("M0300", p.span, format!("pattern of type `{w}` cannot match a value of type `{z}`"));
            }
        };
        match &p.kind {
            PatKind::Wild => {}
            PatKind::Or(alts) => self.check_alternatives(alts, ty),
            PatKind::Macro(_) => self.err("M1108", p.span, "macro use was not expanded (macro expansion is not available here)"),
            PatKind::Bind(n) => self.push_local(n, t.clone(), false, true),
            PatKind::Int(_) | PatKind::Range(..) => match r {
                Ty::Sized(k) => {
                    let (a, b) = match &p.kind {
                        PatKind::Int(n) => (*n, *n),
                        PatKind::Range(a, b) => (*a, *b),
                        _ => unreachable!(),
                    };
                    if !k.contains(a.into()) || !k.contains(b.into()) {
                        self.err("M0301", p.span, format!("pattern is outside the range of `{}` ({}..={})", k.name(), k.min(), k.max()));
                    }
                }
                _ => want(self, Ty::Int),
            },
            PatKind::Str(_) => want(self, Ty::Str),
            PatKind::Bool(_) => want(self, Ty::Bool),
            PatKind::Tuple(ps) => {
                let ts: Vec<Ty> = match &r {
                    Ty::Tuple(ts) if ts.len() == ps.len() => ts.clone(),
                    _ => {
                        let ts: Vec<Ty> = ps.iter().map(|_| self.fresh()).collect();
                        want(self, Ty::Tuple(ts.clone()));
                        ts
                    }
                };
                for (sp, st) in ps.iter().zip(ts) {
                    self.check_pat(sp, &st);
                }
            }
            PatKind::Variant { qual, name, fields, positional, rest } => {
                let builtin = match name.as_str() {
                    "Some" | "None" => Some("Option"),
                    "Ok" | "Err" => Some("Result"),
                    _ => None,
                };
                let field_tys: Vec<(String, Ty)> = if let Some(fam) = builtin {
                    let (a, b) = (self.fresh(), self.fresh());
                    let whole = if fam == "Option" { Ty::option(a.clone()) } else { Ty::result(a.clone(), b.clone()) };
                    want(self, whole);
                    match name.as_str() {
                        "Some" => vec![("value".into(), a)],
                        "Ok" => vec![("value".into(), a)],
                        "Err" => vec![("error".into(), b)],
                        _ => vec![],
                    }
                } else {
                    let Some(en) = self.variants.get(name).cloned() else {
                        self.err("M0101", p.span, format!("unknown variant `{name}`"));
                        return;
                    };
                    if let Some(q) = qual {
                        if *q != en {
                            self.err("M0101", p.span, format!("`{name}` is a variant of `{en}`, not `{q}`"));
                        }
                    }
                    let Some(TDef::Enum { generics, variants }) = self.types.get(&en).cloned() else { return };
                    let vs: Vec<Ty> = generics.iter().map(|_| self.fresh()).collect();
                    want(self, Ty::Named(en.clone(), vs.clone()));
                    let map: Vec<(String, Ty)> = generics.into_iter().zip(vs).collect();
                    variants
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, fs)| fs.iter().map(|(n, t)| (n.clone(), t.subst(&map))).collect())
                        .unwrap_or_default()
                };
                if builtin.is_some() {
                    if positional.len() + fields.len() != field_tys.len() && !*rest {
                        self.err("M0202", p.span, format!("`{name}` has {} field(s)", field_tys.len()));
                    }
                    if let (Some(sp), Some((_, ft))) = (positional.first(), field_tys.first()) {
                        self.check_pat(sp, ft);
                    }
                } else if !positional.is_empty() {
                    self.err("M0202", p.span, format!("name the fields in this pattern, e.g. `{name}({}: x, ..)`", field_tys.first().map(|f| f.0.as_str()).unwrap_or("field")));
                }
                let mut mentioned = 0;
                for pf in fields {
                    match field_tys.iter().find(|(n, _)| *n == pf.name) {
                        Some((_, ft)) => {
                            mentioned += 1;
                            self.check_pat(&pf.pat, ft);
                        }
                        None => self.err("M0105", pf.span, format!("`{name}` has no field `{}`", pf.name)),
                    }
                }
                if builtin.is_none() && !*rest && mentioned < field_tys.len() {
                    let missing: Vec<&str> = field_tys.iter().filter(|(n, _)| !fields.iter().any(|f| f.name == *n)).map(|(n, _)| n.as_str()).collect();
                    self.err("M0202", p.span, format!("pattern does not mention field(s) {}; add `..` to ignore them", missing.join(", ")));
                }
            }
        }
    }

    /// The alternatives of an or-pattern bind the same names with the same types; the first
    /// alternative's bindings stay in scope.
    fn check_alternatives(&mut self, alts: &'a [Pattern], ty: &Ty) {
        let mark = self.cx.locals.len();
        self.check_pat(&alts[0], ty);
        let first: Vec<(String, Ty)> = self.cx.locals[mark..].iter().map(|l| (l.name.clone(), l.ty.clone())).collect();
        for a in &alts[1..] {
            let mark = self.cx.locals.len();
            self.check_pat(a, ty);
            let here: Vec<(String, Ty)> = self.cx.locals.drain(mark..).map(|l| (l.name, l.ty)).collect();
            for (n, t) in &first {
                match here.iter().find(|(m, _)| m == n) {
                    None => self.other_names(a, format!("this alternative does not bind `{n}`, which the first one binds")),
                    Some((_, u)) => {
                        if !self.unify(t, u) {
                            let (t, u) = (self.zonk(t), self.zonk(u));
                            self.err("M0403", a.span, format!("`{n}` has type `{u}` in this alternative and `{t}` in the first one"));
                        }
                    }
                }
            }
            for (n, _) in here.iter().filter(|(n, _)| !first.iter().any(|(m, _)| m == n)) {
                self.other_names(a, format!("this alternative binds `{n}`, which the first one does not"));
            }
        }
    }

    fn other_names(&mut self, alt: &Pattern, msg: String) {
        let note = "every alternative of `|` binds the same names, so that the arm can use them whichever one matched";
        self.diags.push(Diagnostic::new("M0403", alt.span, msg).with_note(note));
    }

    fn lower_pat(&self, p: &Pattern) -> SPat {
        match &p.kind {
            PatKind::Or(alts) => SPat::Or(alts.iter().map(|q| self.lower_pat(q)).collect()),
            PatKind::Wild | PatKind::Bind(_) | PatKind::Macro(_) => SPat::Wild,
            PatKind::Int(n) => SPat::Lit(Lit::Int(*n)),
            PatKind::Range(a, b) => SPat::Lit(Lit::Range(*a, *b)),
            PatKind::Str(s) => SPat::Lit(Lit::Str(s.clone())),
            PatKind::Bool(b) => SPat::Ctor("Bool".into(), b.to_string(), vec![]),
            PatKind::Tuple(ps) => SPat::Ctor(format!("#{}", ps.len()), String::new(), ps.iter().map(|q| self.lower_pat(q)).collect()),
            PatKind::Variant { name, fields, positional, .. } => {
                let sub = |s: &Self| {
                    positional.first().map(|q| s.lower_pat(q)).or_else(|| fields.first().map(|f| s.lower_pat(&f.pat))).unwrap_or(SPat::Wild)
                };
                match name.as_str() {
                    "Some" => SPat::Ctor("Option".into(), "Some".into(), vec![sub(self)]),
                    "None" => SPat::Ctor("Option".into(), "None".into(), vec![]),
                    "Ok" | "Err" => SPat::Ctor("Result".into(), name.clone(), vec![sub(self)]),
                    _ => {
                        let Some(en) = self.variants.get(name) else { return SPat::Wild };
                        let Some(TDef::Enum { variants, .. }) = self.types.get(en) else { return SPat::Wild };
                        let Some((_, fs)) = variants.iter().find(|(n, _)| n == name) else { return SPat::Wild };
                        let args = fs
                            .iter()
                            .map(|(fname, _)| fields.iter().find(|f| f.name == *fname).map(|f| self.lower_pat(&f.pat)).unwrap_or(SPat::Wild))
                            .collect();
                        SPat::Ctor(en.clone(), name.clone(), args)
                    }
                }
            }
        }
    }

    fn exhaustive(&mut self, e: &Expr, st: &Ty, arms: &[Arm]) {
        let mut rows: Vec<Vec<SPat>> = Vec::new();
        for arm in arms {
            let p = self.lower_pat(&arm.pat);
            if !exhaust::useful(&rows, std::slice::from_ref(&p), self) {
                self.err("M0402", arm.pat.span, "this match arm is unreachable: earlier arms already cover it");
            } else {
                // Each alternative must match something that neither the earlier arms nor the
                // alternatives before it match.
                let mut ors = Vec::new();
                or_patterns(&arm.pat, &mut ors);
                for o in ors {
                    for (i, alt) in o.alternatives().iter().enumerate() {
                        let mut before = rows.clone();
                        before.extend(o.alternatives()[..i].iter().map(|b| vec![self.lower_pat(&with_alternative(&arm.pat, o.id, b))]));
                        let q = self.lower_pat(&with_alternative(&arm.pat, o.id, alt));
                        if !exhaust::useful(&before, &[q], self) {
                            self.err("M0402", alt.span, "this alternative is unreachable: earlier alternatives or arms already cover it");
                        }
                    }
                }
            }
            if arm.guard.is_none() {
                rows.push(vec![p]);
            }
        }
        if !exhaust::useful(&rows, &[SPat::Wild], self) {
            return;
        }
        let fam = match self.root(st) {
            Ty::Bool => Some("Bool".to_string()),
            Ty::Option(_) => Some("Option".to_string()),
            Ty::Result(..) => Some("Result".to_string()),
            Ty::Named(n, _) if matches!(self.types.get(&n), Some(TDef::Enum { .. })) => Some(n),
            _ => None,
        };
        let missing: Vec<String> = match fam {
            Some(f) => exhaust::Ctors::ctors(self, &f)
                .into_iter()
                .filter(|(n, ar)| exhaust::useful(&rows, &[SPat::Ctor(f.clone(), n.clone(), vec![SPat::Wild; *ar])], self))
                .map(|(n, ar)| if ar > 0 { format!("`{n}(..)`") } else { format!("`{n}`") })
                .collect(),
            None => Vec::new(),
        };
        let what = if missing.is_empty() { "add a `_` arm".to_string() } else { format!("missing {}", missing.join(", ")) };
        self.err("M0401", e.span, format!("match is not exhaustive: {what}"));
    }
}

/// The or-patterns inside `p`, outer ones first.
fn or_patterns<'p>(p: &'p Pattern, out: &mut Vec<&'p Pattern>) {
    match &p.kind {
        PatKind::Or(ps) => {
            out.push(p);
            ps.iter().for_each(|x| or_patterns(x, out));
        }
        PatKind::Tuple(ps) => ps.iter().for_each(|x| or_patterns(x, out)),
        PatKind::Variant { fields, positional, .. } => positional.iter().chain(fields.iter().map(|f| &f.pat)).for_each(|x| or_patterns(x, out)),
        _ => {}
    }
}

/// `p` with `alt` in place of the or-pattern `id`. An or-pattern around it keeps only the
/// alternative that holds it.
fn with_alternative(p: &Pattern, id: NodeId, alt: &Pattern) -> Pattern {
    fn holds(p: &Pattern, id: NodeId) -> bool {
        let mut ors = Vec::new();
        or_patterns(p, &mut ors);
        ors.iter().any(|o| o.id == id)
    }
    if p.id == id {
        return alt.clone();
    }
    let mut out = p.clone();
    match &mut out.kind {
        PatKind::Or(ps) => {
            if let Some(q) = ps.iter().find(|q| holds(q, id)) {
                return with_alternative(q, id, alt);
            }
        }
        PatKind::Tuple(ps) => ps.iter_mut().for_each(|q| *q = with_alternative(q, id, alt)),
        PatKind::Variant { fields, positional, .. } => {
            positional.iter_mut().for_each(|q| *q = with_alternative(q, id, alt));
            fields.iter_mut().for_each(|f| f.pat = with_alternative(&f.pat, id, alt));
        }
        _ => {}
    }
    out
}
