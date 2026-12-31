//! Mizan static checker: name resolution, type inference and checking, exhaustiveness,
//! refinement literal checks, purity of contracts, and actor rules. It runs before any code
//! executes and attaches resolution information (`Annotations`) for the interpreter.
mod check;
#[cfg(test)]
#[path = "../../mizan-cli/tests/support/tmp.rs"]
mod testdir;
pub mod builtins;
mod affine;
mod exclusive;
mod hints;
pub mod iterate;
mod cstruct;
pub mod desugar;
pub mod api;
pub mod ffi;
pub mod pkg;
pub mod project;
mod rename;
pub mod sha256;
pub mod sha512;
pub mod ed25519;
pub mod merkle;
pub mod semver;
pub mod names;
pub mod registry;
pub mod exhaust;
pub mod fuse;
pub mod harness;
pub mod embed;
pub mod core_ir;
pub mod types;

use mizan_syntax::ast::{each_child, item_exprs_mut, visit, visit_mut, Arg, BinOp, Expr, ExprKind, FnDecl, Module, NodeId, StmtKind};
use mizan_syntax::{Diagnostic, SourceMap};
use std::collections::{HashMap, HashSet};
pub use desugar::{is_const, is_default, is_literal_const};
pub use types::{IntKind, TraitTy, Ty};

/// Items every program sees. Written in Mizan itself.
pub const PRELUDE: &str = r#"module prelude

type Nat = Int range 0..
type Positive = Int range 1..
type NonEmpty[T] = List[T] where it.len() > 0
type Path = distinct String

record IoError {
  message: String
}

enum AskError {
  Failed(message: String)
}

// Makes a value of the type from a `T`. `?` uses it to turn one error type into another.
trait From[T] {
  fn from(value: T) -> Self
}

record Full {
  capacity: Int
}

record TaskPanic {
  message: String
  location: String
  notes: List[String]
}
"#;

/// Built-in methods and static functions written in Mizan. Every program includes this module
/// after the modules it imports; no import names it. Its functions are renamed `core::name`,
/// which no program can write.
pub const CORE: &str = include_str!("core.mz");

/// The prefix of the names of the functions of [`CORE`].
pub const CORE_PREFIX: &str = "core::";

/// Parse [`CORE`] as the source file `file`.
pub fn core_module(file: u16, next_id: &mut u32) -> (Module, Vec<Diagnostic>) {
    let (mut m, diags) = mizan_syntax::parse_file(file, CORE, next_id);
    for it in &mut m.items {
        if let mizan_syntax::ast::ItemKind::Fn(f) = &mut it.kind {
            f.name = format!("{CORE_PREFIX}{}", f.name);
            // Calls of the helpers, which are renamed with the rest.
            if let Some(body) = &mut f.body {
                mizan_syntax::ast::visit_mut(body, &mut |x| {
                    if let ExprKind::Ident(n) = &mut x.kind {
                        if n.starts_with("h_") {
                            *n = format!("{CORE_PREFIX}{n}");
                        }
                    }
                });
            }
        }
    }
    (m, diags)
}

/// What a name, call or member access resolved to. Types may mention type parameters of
/// the enclosing generic function; the interpreter substitutes them at run time.
#[derive(Clone, Debug, PartialEq)]
pub enum Res {
    Local,
    Fn { name: String, targs: Vec<Ty> },
    /// A method of an impl (inherent when `trait_name` is `None`), instance or static. The types
    /// given for the parameters of the trait say which impl it is ([`Traits::key`]).
    Method { self_ty: Ty, trait_name: Option<String>, trait_args: Vec<Ty>, name: String, targs: Vec<Ty> },
    Builtin(String),
    /// Built-in method that mutates its receiver in place (`push`, `pop`, ...).
    BuiltinMut(String),
    Check { alias: String, targs: Vec<Ty> },
    Parse { alias: Option<String> },
    From,
    Unwrap,
    MapEmpty,
    ListEmpty,
    ArgsFrom,
    FloatPi,
    /// `Float64.e`.
    FloatE,
    Record(String),
    Variant { enum_name: String, variant: String },
    Closure,
    Send(String),
    Ask(String),
    ActorNew(String),
    /// Static function of a built-in type (`Float64.parse`, `Set.empty`, `Clock.fake`).
    StaticBuiltin(String),
    /// An integer conversion `T.from(x)`, `T.narrow(x)`, `T.try_from(x)`, `T.wrapping_from(x)` or
    /// `T.saturating_from(x)` (docs/integers.md). `to` is the target (`None` is `Int`); the
    /// source is whatever integer the argument holds.
    IntConv { to: Option<IntKind>, mode: ConvMode },
    /// `Int8.MIN`, `UInt64.MAX`, `Int.MIN`, ... (`kind` `None` is `Int`).
    IntLimit { kind: Option<IntKind>, max: bool },
    /// `T.parse(text)` for a sized integer type: `Result[T, String]`.
    IntParse(IntKind),
}

/// How an integer conversion treats a value outside the target's range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvMode {
    /// `from`: checked statically to always fit; no run-time check.
    From,
    /// `narrow`: a run-time range check that panics.
    Narrow,
    /// `try_from`: `Ok(value)` or `Err(message)`.
    Try,
    /// `wrapping_from`: the value modulo 2^bits (two's complement truncation).
    Wrapping,
    /// `saturating_from`: clamped to the target's range.
    Saturating,
}

impl ConvMode {
    pub fn name(self) -> &'static str {
        match self {
            ConvMode::From => "from",
            ConvMode::Narrow => "narrow",
            ConvMode::Try => "try_from",
            ConvMode::Wrapping => "wrapping_from",
            ConvMode::Saturating => "saturating_from",
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct Annotations {
    pub res: HashMap<NodeId, Res>,
    /// Calls of built-ins that are written in Mizan ([`CORE`]): the function and its type
    /// arguments. `res` still names the built-in, which is what the verifier models; the
    /// interpreter and the backends call the function instead.
    pub core_calls: HashMap<NodeId, (String, Vec<Ty>)>,
    /// Call nodes whose first argument is the receiver of a method (from `|>` or a std
    /// function such as `words(text)`).
    pub piped_method: HashSet<NodeId>,
    /// Type of every checked expression and binding pattern (after inference).
    pub types: HashMap<NodeId, Ty>,
    /// Expressions in `@proved` code narrowed implicitly to a refinement type. The verifier
    /// proves the refinement; the interpreter still checks it at run time.
    pub narrow: HashMap<NodeId, Ty>,
    /// Expressions coerced to `dyn Trait` (docs/dyn.md): the trait and the expression's own
    /// (concrete) type. The backends box the value with that type's implementation of the trait.
    pub dyn_coerce: HashMap<NodeId, (TraitTy, Ty)>,
    /// Loops over a value that implements `Iter`; [`fill_defaults`] writes them as core forms.
    pub iter_loops: HashMap<NodeId, iterate::Ids>,
    /// Method calls `place.m(...)` whose `m` takes `inout self`, so the call changes `place`
    /// (keyed by the call node). Like the built-in `Res::BuiltinMut` methods.
    pub inout_self: HashSet<NodeId>,
    /// Statements, and last expressions of a block or an arm that is `Unit`, that give another
    /// value, such as `m.remove(k)`. The value is released, and the block or arm gives `()`.
    pub unwanted: HashSet<NodeId>,
    /// Places changed in place whose change can break a refinement (docs/DESIGN.md, "Changing a
    /// refined value in place"), keyed by the place expression: an assignment target, an
    /// `inout` argument or the receiver of a mutating method. Each entry is a part of the place,
    /// innermost first, as the number of field and index steps from its variable, with its type,
    /// which is a refinement or a type parameter that may stand for one. Every backend checks
    /// these again after the change, together with the invariants of the records on the way.
    pub recheck: HashMap<NodeId, Vec<(usize, Ty)>>,
    /// Arguments passed to a `sink` parameter.
    pub sink_args: HashSet<NodeId>,
    /// Method calls whose `self` is `sink`, keyed by the call node. Apart from `sink_args`: the
    /// call can itself be an argument of a `sink` parameter.
    pub sink_recv: HashSet<NodeId>,
    /// Affine resources (docs/resources.md), filled by the ownership pass.
    pub own: Ownership,
}

impl Annotations {
    /// The receiver of a call that changes it in place: a mutating built-in (`xs.push(1)`) or an
    /// `inout self` method. In the `|>` form the receiver is the first argument. A call written
    /// `T.m(inout x)` has no receiver: `x` is an ordinary `inout` argument.
    pub fn mut_recv<'e>(&self, e: &'e Expr) -> Option<&'e Expr> {
        if !self.inout_self.contains(&e.id) && !matches!(self.res.get(&e.id), Some(Res::BuiltinMut(_))) {
            return None;
        }
        match &e.kind {
            ExprKind::MethodCall { recv, .. } => Some(recv),
            ExprKind::Call { args, .. } => args.first().map(|a| &a.value),
            _ => None,
        }
    }

    /// Does evaluating `e` change a variable in place (an assignment, a mutating method or an
    /// `inout` argument)?
    pub fn has_mut(&self, e: &Expr) -> bool {
        let mut found = false;
        visit(e, &mut |x| match &x.kind {
            ExprKind::Block(ss) if ss.iter().any(|s| matches!(s.kind, StmtKind::Assign { .. })) => found = true,
            ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } if self.mut_recv(x).is_some() || args.iter().any(|a| a.inout) => found = true,
            _ => {}
        });
        found
    }
}

/// Where resource values move and drop. Empty for programs without resource types.
#[derive(Default, Debug, Clone)]
pub struct Ownership {
    /// `Ident` nodes that move the local out (the backends clear its slot).
    pub moves: HashSet<NodeId>,
    /// Binding patterns (`PatKind::Bind`) that own a resource: dropped when their scope ends.
    pub owners: HashSet<NodeId>,
    /// `sink` parameters of resource type (by the parameter's span): dropped when the call ends.
    pub owner_params: HashSet<mizan_syntax::Span>,
    /// Expressions whose resource value is discarded and dropped right away (`f()` as a
    /// statement, `let _ = f()`).
    pub drop_now: HashSet<NodeId>,
    /// Assignment targets (whole locals) whose old resource value is dropped before the store.
    pub drop_old: HashSet<NodeId>,
    /// Bodies of lambdas given to `spawn` that move resources in: the captured names.
    pub move_caps: HashMap<NodeId, Vec<String>>,
    /// Calls that change places and return a resource: it drops when a check after the call
    /// panics, before anyone owns it.
    pub results: HashSet<NodeId>,
    /// Resource record names with a `drop` block.
    pub droppers: HashSet<String>,
}

/// One trait law to property-test against one impl.
#[derive(Debug, Clone)]
pub struct LawCase {
    pub trait_name: String,
    pub trait_args: Vec<Ty>,
    pub law_name: String,
    pub impl_ty: Ty,
    pub params: Vec<(String, Ty)>,
    /// False when values of some parameter type cannot be generated yet.
    pub generatable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CheckOutput {
    pub ann: Annotations,
    /// The arguments that calls and record constructions leave to their default values, by the
    /// node of the call; [`fill_defaults`] writes them into the program.
    pub defaults: HashMap<NodeId, Vec<Arg>>,
    /// Calls of built-ins that name arguments, and of trait methods whose only argument is named (an
    /// impl may name it differently); [`fill_defaults`] removes the names.
    pub unnamed: std::collections::HashSet<NodeId>,
    /// Base type of every refinement alias (`Percent` -> `Int`).
    pub refined: HashMap<String, Ty>,
    /// Field types of non-generic records, for value generation.
    pub records: HashMap<String, Vec<(String, Ty)>>,
    pub laws: Vec<LawCase>,
    /// The impls of traits, to find the one that a method call means.
    pub traits: Traits,
    /// Types whose `impl Ord` gives an `order_key`.
    pub order_keys: HashSet<String>,
    /// Warnings (`W` codes): reported, but the program still checks.
    pub warnings: Vec<Diagnostic>,
    /// List reads `xs[i]` whose bounds check `mizan prove` discharged and that
    /// `--elide-proved-checks` asked the native backends to omit. Empty otherwise.
    pub elided_bounds: HashSet<NodeId>,
    /// Nodes made after the check get ids below this one.
    pub next_id: NodeId,
}

/// One impl of a trait: `impl[T] Convert[List[T]] for Box[T]`. The names of its parameters are
/// [`Ty::Param`]s in its types.
#[derive(Debug, Clone)]
pub struct ImplHead {
    /// The trait part of its key, as [`impl_trait_key`] writes it.
    pub key: String,
    pub self_ty: Ty,
    pub args: Vec<Ty>,
    pub assoc: Vec<(String, Ty)>,
    pub generics: Vec<mizan_syntax::ast::Generic>,
}

/// A trait bound whose trait has associated types.
#[derive(Debug, Clone)]
pub struct Bound {
    pub tr: TraitTy,
    pub names: Vec<String>,
    pub assoc: Vec<(String, Ty)>,
}

/// The traits of a checked program for the backends.
#[derive(Debug, Clone, Default)]
pub struct Traits {
    /// By the trait's name and the outer type.
    pub impls: HashMap<(String, String), Vec<ImplHead>>,
    /// The bounds of type parameters that have associated types, by the span of the parameter,
    /// each with what it says of them: `T: Iter[Item = A]`.
    pub bounds: HashMap<mizan_syntax::Span, Vec<Bound>>,
    /// The type parameters of the traits that have some.
    pub params: HashMap<String, Vec<String>>,
    /// The associated types of the traits that have some.
    pub assoc: HashMap<String, Vec<String>>,
}

impl Traits {
    /// The impl of `tr[args]` for `t`, whose outer type is `key`. The types are known, so at most
    /// one impl fits (the checker rejects impls that overlap).
    fn head(&self, tr: &str, args: &[Ty], key: &str, t: &Ty) -> Option<(&ImplHead, Vec<(String, Ty)>)> {
        self.impls.get(&(tr.to_string(), key.to_string()))?.iter().find_map(|i| {
            let mut env = Vec::new();
            check::bind_params(&i.self_ty, t, &mut env);
            i.args.iter().zip(args).for_each(|(p, a)| check::bind_params(p, a, &mut env));
            i.args.iter().zip(args).all(|(p, a)| p.subst(&env) == *a).then_some((i, env))
        })
    }

    /// The trait part of the key of the impl of `tr[args]` for `t`: `Convert[Celsius]`.
    pub fn key(&self, tr: &str, args: &[Ty], t: &Ty) -> String {
        match args {
            [] => tr.to_string(),
            _ => t.outer().and_then(|k| self.head(tr, args, &k, t)).map_or_else(|| "?".into(), |(i, _)| i.key.clone()),
        }
    }
}

/// What a function keeps from its entry for the `old(...)`s of its contracts and body.
#[derive(Default)]
pub struct OldPlan<'a> {
    /// The `inout` parameters of which a copy is kept, to evaluate `old(...)` later.
    pub copies: HashSet<&'a str>,
    /// `old(...)` calls whose value is computed at entry instead: scalars that cannot panic, so
    /// that computing them early changes nothing and no copy is needed. A copy of a list or
    /// record would make the next change to it copy it whole.
    pub values: Vec<&'a Expr>,
}

impl CheckOutput {
    /// The types of the type parameters of `d`, a method of `im` called on the type `t`:
    /// `trait_args` are the types given for the parameters of the trait, `targs` those of `d`
    /// itself. The associated types of parameters are there too (`T.Item`).
    pub fn type_env(&self, im: Option<&mizan_syntax::ast::ImplDecl>, t: Option<&Ty>, trait_args: &[Ty], d: &FnDecl, targs: &[Ty]) -> Vec<(String, Ty)> {
        let mut env = Vec::new();
        if let Some(t) = t {
            env.push(("Self".to_string(), t.clone()));
        }
        if let (Some(im), Some(t)) = (im, t) {
            if let Some((tn, _)) = im.trait_name.as_ref().filter(|_| !im.trait_args.is_empty()) {
                if let Some((_, own)) = t.outer().and_then(|k| self.traits.head(tn, trait_args, &k, t)) {
                    env.extend(own);
                }
                if let Some(ps) = self.traits.params.get(tn) {
                    env.extend(ps.iter().map(|p| desugar::copied_param(tn, p)).zip(trait_args.iter().cloned()));
                }
            } else if !im.generics.is_empty() {
                let gn: Vec<String> = im.generics.iter().map(|g| g.name.clone()).collect();
                bind_type_expr(&im.target, t, &gn, &mut env);
            }
            self.assoc_env(&im.generics, &mut env);
        }
        env.extend(d.generics.iter().map(|g| g.name.clone()).zip(targs.iter().cloned()));
        self.assoc_env(&d.generics, &mut env);
        env
    }

    /// What the names of the trait `tr` stand for in its impl for `t`: `Self`, its type parameters
    /// (also in the copies of default methods) and the associated types.
    pub fn trait_env(&self, tr: &TraitTy, t: &Ty) -> Vec<(String, Ty)> {
        let mut env = vec![("Self".to_string(), t.clone())];
        for (p, a) in self.traits.params.get(&tr.name).into_iter().flatten().zip(&tr.args) {
            env.push((p.clone(), a.clone()));
            env.push((desugar::copied_param(&tr.name, p), a.clone()));
        }
        for an in self.traits.assoc.get(&tr.name).into_iter().flatten() {
            if let Some(at) = self.assoc_type(tr, t, an) {
                env.push((format!("Self.{an}"), at));
            }
        }
        env
    }

    /// Add to `env` what follows from the bounds of the type parameters `gs`: the parameters that
    /// only occur in `T: Iter[Item = A]`, and the associated types.
    fn assoc_env(&self, gs: &[mizan_syntax::ast::Generic], env: &mut Vec<(String, Ty)>) {
        if self.traits.bounds.is_empty() {
            return;
        }
        for g in gs {
            for b in self.traits.bounds.get(&g.span).into_iter().flatten() {
                let Some((_, t)) = env.iter().find(|(n, _)| *n == g.name).cloned() else { continue };
                for an in &b.names {
                    let Some(at) = self.assoc_type(&b.tr.subst(env), &t, an) else { continue };
                    if let Some((_, want)) = b.assoc.iter().find(|(n, _)| n == an) {
                        check::bind_params(want, &at, env);
                    }
                    env.push((format!("{}.{an}", g.name), at));
                }
            }
        }
    }

    /// The associated type `an` of the trait `tr` for the known type `t`.
    fn assoc_type(&self, tr: &TraitTy, t: &Ty, an: &str) -> Option<Ty> {
        if let Ty::Dyn(d) = t {
            return d.assoc_type(an).cloned();
        }
        let mut t = t.clone();
        loop {
            let key = t.outer()?;
            if let Some((i, mut env)) = self.traits.head(&tr.name, &tr.args, &key, &t) {
                self.assoc_env(&i.generics, &mut env);
                return i.assoc.iter().find(|(n, _)| n == an).map(|(_, a)| a.subst(&env));
            }
            t = self.refined.get(&key)?.clone();
        }
    }

    /// `is_record` tells the names of record types.
    pub fn old_plan<'a>(&self, f: &'a FnDecl, is_record: &dyn Fn(&str) -> bool) -> OldPlan<'a> {
        let mut plan = OldPlan::default();
        let inout: HashSet<&str> = f.params.iter().filter(|p| p.inout).map(|p| p.name.as_str()).collect();
        if !inout.is_empty() {
            for e in f.ensures.iter().chain(&f.body) {
                self.old_uses(e, false, &inout, is_record, &mut plan);
            }
        }
        plan
    }

    fn old_uses<'a>(&self, e: &'a Expr, in_lambda: bool, inout: &HashSet<&'a str>, is_record: &dyn Fn(&str) -> bool, plan: &mut OldPlan<'a>) {
        if matches!(self.ann.res.get(&e.id), Some(Res::Builtin(b)) if b == "old") {
            if let ExprKind::Call { args, .. } = &e.kind {
                let arg = &args[0].value;
                // A closure does not see the values of the function around it.
                if !in_lambda && self.scalar(arg) && self.cannot_panic(arg, inout, is_record) {
                    plan.values.push(e);
                } else {
                    visit(arg, &mut |x| {
                        if let ExprKind::Ident(n) = &x.kind {
                            if let Some(&p) = inout.get(n.as_str()) {
                                plan.copies.insert(p);
                            }
                        }
                    });
                }
                return;
            }
        }
        let in_lambda = in_lambda || matches!(e.kind, ExprKind::Lambda { .. });
        each_child(e, &mut |x| self.old_uses(x, in_lambda, inout, is_record, plan));
    }

    /// The type of `e`, with a refinement alias read as its base type.
    fn base_type(&self, e: &Expr) -> Option<&Ty> {
        match self.ann.types.get(&e.id)? {
            Ty::Named(n, _) if self.refined.contains_key(n) => self.refined.get(n),
            t => Some(t),
        }
    }

    fn scalar(&self, e: &Expr) -> bool {
        matches!(self.base_type(e), Some(Ty::Int | Ty::Sized(_) | Ty::Float | Ty::Bool | Ty::Duration))
    }

    /// Is evaluating `e` sure to succeed, without any effect? Reading parameters, fields and
    /// lengths, and comparing them: not arithmetic (overflow), indexing or calls.
    fn cannot_panic(&self, e: &Expr, inout: &HashSet<&str>, is_record: &dyn Fn(&str) -> bool) -> bool {
        // A narrowed or coerced value is checked where it is read.
        if self.ann.narrow.contains_key(&e.id) || self.ann.dyn_coerce.contains_key(&e.id) {
            return false;
        }
        let ok = |x: &Expr| self.cannot_panic(x, inout, is_record);
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) => true,
            ExprKind::Ident(n) => inout.contains(n.as_str()),
            ExprKind::Field { recv, .. } => {
                // A field of an enum value is there only in some variants.
                let has_it = match self.base_type(recv) {
                    Some(Ty::Named(n, _)) => is_record(n),
                    Some(Ty::Tuple(_)) => true,
                    _ => false,
                };
                has_it && self.ann.res.get(&e.id) != Some(&Res::Unwrap) && ok(recv)
            }
            ExprKind::MethodCall { recv, args, .. } => {
                let length = matches!(self.ann.res.get(&e.id), Some(Res::Builtin(m)) if matches!(m.as_str(), "len" | "is_empty" | "set_len" | "set_is_empty"));
                length && args.is_empty() && ok(recv)
            }
            ExprKind::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or, l, r) => ok(l) && ok(r),
            _ => false,
        }
    }
}

/// Written form of a type expression, used in impl keys.
pub fn type_expr_text(te: &mizan_syntax::ast::TypeExpr) -> String {
    use mizan_syntax::ast::TypeKind;
    let list = |ts: &[mizan_syntax::ast::TypeExpr]| ts.iter().map(type_expr_text).collect::<Vec<_>>().join(", ");
    match &te.kind {
        TypeKind::Named(n, a) if n == "inout" => format!("inout {}", list(a)),
        TypeKind::Named(n, a) if a.is_empty() => n.clone(),
        TypeKind::Named(n, a) => format!("{n}[{}]", list(a)),
        TypeKind::Tuple(ts) => format!("({})", list(ts)),
        TypeKind::Fn(ps, r) => format!("fn({}) -> {}", list(ps), type_expr_text(r)),
        TypeKind::Dyn(tr) => format!("dyn {}", trait_ref_text(tr)),
        #[allow(unreachable_patterns)]
        _ => "?".into(),
    }
}

/// Written form of a trait in a bound or after `dyn`.
pub fn trait_ref_text(tr: &mizan_syntax::ast::TraitRef) -> String {
    let args: Vec<String> = tr.args.iter().map(type_expr_text).chain(tr.assoc.iter().map(|(n, t)| format!("{n} = {}", type_expr_text(t)))).collect();
    if args.is_empty() { tr.name.clone() } else { format!("{}[{}]", tr.name, args.join(", ")) }
}

/// The trait part of an impl's key: the trait name, with its type arguments for `From[E]`.
pub fn impl_trait_key(im: &mizan_syntax::ast::ImplDecl) -> String {
    match &im.trait_name {
        None => String::new(),
        Some((n, _)) if im.trait_args.is_empty() => n.clone(),
        Some((n, _)) => format!("{n}[{}]", im.trait_args.iter().map(type_expr_text).collect::<Vec<_>>().join(", ")),
    }
}

/// Bind the generic parameters `gn` of an impl's target type expression (`List[T]`) against the
/// concrete receiver type (`List[Int]`). Used by the backends to instantiate generic impls.
pub fn bind_type_expr(te: &mizan_syntax::ast::TypeExpr, t: &Ty, gn: &[String], env: &mut Vec<(String, Ty)>) {
    use mizan_syntax::ast::TypeKind;
    let TypeKind::Named(n, args) = &te.kind else {
        if let (TypeKind::Tuple(xs), Ty::Tuple(ys)) = (&te.kind, t) {
            xs.iter().zip(ys).for_each(|(x, y)| bind_type_expr(x, y, gn, env));
        }
        return;
    };
    if gn.contains(n) {
        if !env.iter().any(|(k, _)| k == n) {
            env.push((n.clone(), t.clone()));
        }
        return;
    }
    let inner: Vec<&Ty> = match t {
        Ty::List(a) | Ty::Option(a) | Ty::Task(a) => vec![a],
        Ty::Map(a, b) | Ty::Result(a, b) => vec![a, b],
        Ty::Named(_, ys) => ys.iter().collect(),
        _ => Vec::new(),
    };
    for (x, y) in args.iter().zip(inner) {
        bind_type_expr(x, y, gn, env);
    }
}

/// Check a program made of the prelude followed by user modules.
pub fn check(modules: &[Module]) -> (CheckOutput, Vec<Diagnostic>) {
    let (out, mut diags) = check::run(modules, HashSet::new());
    let name = |(i, m): (usize, &Module)| if i == 1 { "main".to_string() } else { m.name.as_ref().map(|n| n.join(".")).unwrap_or_default() };
    let names: Vec<String> = modules.iter().enumerate().map(name).collect();
    diags.extend(project::visibility(&project::Mods { modules, names: &names, packages: &vec![String::new(); modules.len()] }, &out));
    names::show_all(&mut diags);
    for d in &mut diags {
        expansion_note(d);
    }
    (out, diags)
}

/// A `macro fn` declared in a module of a project, as another module that imports it sees it.
#[derive(Debug, Clone)]
pub struct MacroDef {
    /// The defining module (its key in the project, as `import` paths name it).
    pub module: String,
    pub decl: mizan_syntax::ast::FnDecl,
    pub is_pub: bool,
    /// The defining file and its text (quotes in the body refer to it).
    pub file: u16,
    pub src: std::rc::Rc<str>,
}

/// The macros a module declares, before expansion removes them.
pub fn macro_defs(module: &str, file: u16, src: &str, m: &Module) -> Vec<MacroDef> {
    let src: std::rc::Rc<str> = src.into();
    m.items
        .iter()
        .filter_map(|it| match &it.kind {
            mizan_syntax::ast::ItemKind::Macro(f) => Some(MacroDef { module: module.to_string(), decl: f.clone(), is_pub: it.is_pub, file, src: src.clone() }),
            _ => None,
        })
        .collect()
}

/// Expands the macros of one parsed module in place: `(file, source, module, next node id,
/// macros imported from other modules of the project, the directory that `embed_text!` and
/// `embed_bytes!` read from)`. Installed by the `mizan-macro` crate,
/// which needs the interpreter and so cannot be a dependency of the checker.
pub type Expander = fn(u16, &str, &mut Module, &mut u32, &[MacroDef], Option<&std::path::Path>) -> Vec<Diagnostic>;

static EXPANDER: std::sync::OnceLock<Expander> = std::sync::OnceLock::new();

thread_local! {
    static EXPANSIONS: std::cell::RefCell<Vec<(mizan_syntax::Span, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    static EXPANDED: std::cell::RefCell<Vec<Expansion>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One macro use and what it expanded to, for tools (the language server's hover and
/// go-to-definition).
#[derive(Debug, Clone)]
pub struct Expansion {
    /// The whole use and its name.
    pub span: mizan_syntax::Span,
    pub name_span: mizan_syntax::Span,
    /// `name!` or `@name`.
    pub what: String,
    /// The name in the `macro fn` declaration (`None` for built-in macros).
    pub def: Option<mizan_syntax::Span>,
    /// The expanded code, as text.
    pub text: String,
}

pub fn record_expanded(e: Expansion) {
    EXPANDED.with(|x| x.borrow_mut().push(e));
}

/// The expansions recorded since the last [`clear_expansions`].
pub fn expansions() -> Vec<Expansion> {
    EXPANDED.with(|x| x.borrow().clone())
}

/// Install the macro expander used by [`parse_program`] and project loading.
pub fn set_expander(f: Expander) {
    let _ = EXPANDER.set(f);
}

/// Remember that the code at `span` is the expansion of `what` (`assert_eq!`, `@derive`), so
/// diagnostics inside it get an `in expansion of` note.
pub fn record_expansion(span: mizan_syntax::Span, what: &str) {
    EXPANSIONS.with(|e| e.borrow_mut().push((span, what.to_string())));
}

pub fn clear_expansions() {
    EXPANSIONS.with(|e| e.borrow_mut().clear());
    EXPANDED.with(|e| e.borrow_mut().clear());
}

fn expansion_note(d: &mut Diagnostic) {
    let s = d.span;
    let best = EXPANSIONS.with(|e| {
        e.borrow()
            .iter()
            .filter(|(x, _)| x.file == s.file && x.start <= s.start && s.end <= x.end && x.end > x.start)
            .min_by_key(|(x, _)| x.end - x.start)
            .map(|(_, n)| n.clone())
    });
    if let Some(n) = best {
        if !d.notes.iter().any(|x| x.starts_with("in expansion of")) {
            d.notes.push(format!("in expansion of `{n}`"));
        }
    }
}

/// Expand the macros of `m` if it has any. Without an installed expander a module that uses
/// macros gets one diagnostic.
pub fn expand(file: u16, src: &str, m: &mut Module, next_id: &mut u32, imported: &[MacroDef], root: Option<&std::path::Path>) -> Vec<Diagnostic> {
    if !mizan_syntax::ast::has_macros(m) {
        return Vec::new();
    }
    match EXPANDER.get() {
        Some(f) => f(file, src, m, next_id, imported, root),
        None => vec![Diagnostic::new("M1108", m.items.first().map(|i| i.span).unwrap_or_default(), "macro expansion is not available in this tool")],
    }
}

/// Remove proof-only code before execution: `ghost fn` and `lemma` items, lemma calls used
/// as statements, and contract clauses (`requires`, `ensures`, loop `invariant`, `assert`) that
/// mention a ghost function. The checker allows ghost functions only in `@proved` code, where
/// those clauses are discharged by `mizan prove`.
pub fn erase_ghost(modules: &[Module]) -> Vec<Module> {
    use mizan_syntax::ast::{Expr, ExprKind, FnKind, ItemKind, StmtKind};
    let mut ghost = HashSet::new();
    let mut lemmas = HashSet::new();
    for m in modules {
        for it in &m.items {
            if let ItemKind::Fn(f) = &it.kind {
                match f.kind {
                    FnKind::Ghost => {
                        ghost.insert(f.name.clone());
                    }
                    FnKind::Lemma => {
                        lemmas.insert(f.name.clone());
                    }
                    FnKind::Normal => {}
                }
            }
        }
    }
    if ghost.is_empty() && lemmas.is_empty() {
        return modules.to_vec();
    }
    fn mentions(e: &Expr, g: &HashSet<String>) -> bool {
        let mut found = false;
        mizan_syntax::ast::visit(e, &mut |x| {
            if let ExprKind::Call { callee, .. } = &x.kind {
                if matches!(&callee.kind, ExprKind::Ident(n) if g.contains(n)) {
                    found = true;
                }
            }
        });
        found
    }
    fn strip(e: &mut Expr, g: &HashSet<String>, l: &HashSet<String>) {
        mizan_syntax::ast::visit_mut(e, &mut |x| match &mut x.kind {
            ExprKind::While { invariants, .. } => invariants.retain(|i| !mentions(i, g)),
            ExprKind::Block(stmts) => {
                for s in stmts.iter_mut() {
                    let erase = match &s.kind {
                        StmtKind::Assert(a) => mentions(a, g),
                        StmtKind::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. }) => {
                            matches!(&callee.kind, ExprKind::Ident(n) if l.contains(n))
                        }
                        _ => false,
                    };
                    if erase {
                        let span = s.span;
                        s.kind = StmtKind::Expr(Expr { id: 0, kind: ExprKind::Unit, span });
                    }
                }
            }
            _ => {}
        });
    }
    let mut out = modules.to_vec();
    for m in &mut out {
        m.items.retain(|it| !matches!(&it.kind, ItemKind::Fn(f) if f.kind != FnKind::Normal));
        for it in &mut m.items {
            let fns: Vec<&mut mizan_syntax::ast::FnDecl> = match &mut it.kind {
                ItemKind::Fn(f) => vec![f],
                ItemKind::Impl(im) => im.methods.iter_mut().collect(),
                _ => vec![],
            };
            for f in fns {
                f.requires.retain(|r| !mentions(r, &ghost));
                f.ensures.retain(|r| !mentions(r, &ghost));
                if let Some(b) = &mut f.body {
                    strip(b, &ghost, &lemmas);
                }
            }
        }
    }
    out
}

/// Standard modules written in Mizan, loaded when a program imports them (docs/stdlib.md).
pub const STD_SOURCES: &[(&str, &str)] = &[
    ("std.time", include_str!("std/time.mz")),
    ("std.iter", include_str!("std/iter.mz")),
    ("std.fs", include_str!("std/fs.mz")),
    ("std.file", include_str!("std/file.mz")),
    ("std.process", include_str!("std/process.mz")),
    ("std.cli", include_str!("std/cli.mz")),
    ("std.json", include_str!("std/json.mz")),
    ("std.toml", include_str!("std/toml.mz")),
    ("std.regex", include_str!("std/regex.mz")),
    ("std.log", include_str!("std/log.mz")),
    ("std.bigint", include_str!("std/bigint.mz")),
    ("std.decimal", include_str!("std/decimal.mz")),
    ("std.net", include_str!("std/net.mz")),
    ("std.tls", include_str!("std/tls.mz")),
    ("std.http", include_str!("std/http.mz")),
    ("std.multipart", include_str!("std/multipart.mz")),
    ("std.csv", include_str!("std/csv.mz")),
    ("std.path", include_str!("std/path.mz")),
    ("std.heap", include_str!("std/heap.mz")),
    ("std.deque", include_str!("std/deque.mz")),
    ("std.compress", include_str!("std/compress.mz")),
    ("std.encoding", include_str!("std/encoding.mz")),
    ("std.crypto", include_str!("std/crypto.mz")),
    ("std.secret", include_str!("std/secret.mz")),
    ("std.password", include_str!("std/password.mz")),
    ("std.url", include_str!("std/url.mz")),
    ("std.uuid", include_str!("std/uuid.mz")),
    ("std.text", include_str!("std/text.mz")),
    ("std.template", include_str!("std/template.mz")),
    ("std.timezone", include_str!("std/timezone.mz")),
    ("std.glob", include_str!("std/glob.mz")),
    ("std.stats", include_str!("std/stats.mz")),
    ("std.ini", include_str!("std/ini.mz")),
    ("std.unicode", include_str!("std/unicode.mz")),
    ("std.binary", include_str!("std/binary.mz")),
    ("std.watch", include_str!("std/watch.mz")),
    ("std.semver", include_str!("std/semver.mz")),
    ("std.random", include_str!("std/random.mz")),
];

/// Parse the Mizan-written std modules that `mods` import, directly or through each other.
pub fn std_modules(sm: &mut SourceMap, mods: &[Module], next_id: &mut u32) -> (Vec<Module>, Vec<Diagnostic>) {
    let mut want: Vec<String> = mods.iter().flat_map(|m| m.imports.iter().map(|i| i.path.join("."))).collect();
    // The network is there without an import (`sys.net`), and so are its errors, which compiled
    // programs build from the declarations of these modules.
    let uses = |w: &str| sm.files.iter().any(|f| !f.name.starts_with('<') && f.text.contains(w));
    if uses(".net") || uses("Net.") {
        want.push("std.net".into());
    }
    if uses(".tls_") {
        want.push("std.tls".into());
    }
    let mut done = HashSet::new();
    let (mut out, mut diags) = (Vec::new(), Vec::new());
    while let Some(p) = want.pop() {
        if !done.insert(p.clone()) {
            continue;
        }
        let Some((_, src)) = STD_SOURCES.iter().find(|(n, _)| *n == p) else { continue };
        let f = sm.add(&format!("<{p}>"), src);
        let (mut m, d) = mizan_syntax::parse_file(f, src, next_id);
        diags.extend(d);
        diags.extend(expand(f, src, &mut m, next_id, &[], None));
        want.extend(m.imports.iter().map(|i| i.path.join(".")));
        out.push(m);
    }
    let f = sm.add("<std.core>", CORE);
    let (m, d) = core_module(f, next_id);
    diags.extend(d);
    out.push(m);
    (out, diags)
}

/// Parse the prelude (file 0) and one user file (file 1); imported std modules follow.
pub fn parse_program(sm: &mut SourceMap, name: &str, src: &str) -> (Vec<Module>, Vec<Diagnostic>) {
    let mut next_id = 0;
    let (mut mods, mut diags) = expanded(sm, name, src, &mut next_id);
    let (extra, d3) = std_modules(sm, &mods[1..], &mut next_id);
    diags.extend(d3);
    mods.extend(extra);
    diags.extend(names::separate(&mut mods, 1..2));
    if diags.is_empty() {
        diags.extend(desugar::desugar(&mut mods, &mut next_id));
    }
    names::show_all(&mut diags);
    (mods, diags)
}

/// The prelude and the module of one file, with its macros expanded and everything else as written.
pub fn expanded(sm: &mut SourceMap, name: &str, src: &str, next_id: &mut u32) -> (Vec<Module>, Vec<Diagnostic>) {
    let p = sm.add("<prelude>", PRELUDE);
    let (pm, mut diags) = mizan_syntax::parse_file(p, PRELUDE, next_id);
    let f = sm.add(name, src);
    clear_expansions();
    let (mut um, mut d2) = mizan_syntax::parse_file(f, src, next_id);
    if d2.is_empty() && diags.is_empty() {
        // A file on its own is a project of one: it embeds what is beside it.
        let path = std::path::Path::new(name);
        d2 = expand(f, src, &mut um, next_id, &[], path.is_file().then(|| path.parent()).flatten());
    }
    diags.extend(d2);
    (vec![pm, um], diags)
}

/// Write the loops over iterators as core forms ([`iterate`]).
pub(crate) fn lower_loops(mods: &mut [Module], loops: &HashMap<NodeId, iterate::Ids>) {
    for it in mods.iter_mut().flat_map(|m| &mut m.items) {
        item_exprs_mut(it, &mut |e| visit_mut(e, &mut |x| iterate::lower(x, loops)));
    }
}

/// Write the arguments left to default values into the calls of a checked program, after the
/// written ones, so that the backends and the prover see calls with every argument.
pub(crate) fn fill_defaults(mods: &mut [Module], out: &mut CheckOutput) {
    fuse::run(mods, out);
    let mut defaults = std::mem::take(&mut out.defaults);
    let unnamed = std::mem::take(&mut out.unnamed);
    let loops = std::mem::take(&mut out.ann.iter_loops);
    if !loops.is_empty() {
        lower_loops(mods, &loops);
    }
    if defaults.is_empty() && unnamed.is_empty() {
        return;
    }
    for it in mods.iter_mut().flat_map(|m| &mut m.items) {
        item_exprs_mut(it, &mut |e| {
            visit_mut(e, &mut |x| {
                if let ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } = &mut x.kind {
                    if unnamed.contains(&x.id) {
                        args.iter_mut().for_each(|a| a.name = None);
                    }
                    args.extend(defaults.remove(&x.id).unwrap_or_default());
                }
            })
        });
    }
}

/// Parse and check `src`; returns modules, results and all diagnostics.
pub fn analyze(sm: &mut SourceMap, name: &str, src: &str) -> (Vec<Module>, CheckOutput, Vec<Diagnostic>) {
    let (mut mods, mut diags) = parse_program(sm, name, src);
    if !diags.is_empty() {
        return (mods, CheckOutput::default(), diags);
    }
    for m in mods.iter().filter(|m| m.trusted) {
        diags.push(ffi::untrusted_package(m, "a single file has no mizan.toml to mark it trusted"));
    }
    let (mut out, d) = check(&mods);
    diags.extend(d);
    fill_defaults(&mut mods, &mut out);
    (mods, out, diags)
}
