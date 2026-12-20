//! Mizan static checker: name resolution, type inference and checking, exhaustiveness,
//! refinement literal checks, purity of contracts, and actor rules. It runs before any code
//! executes and attaches resolution information (`Annotations`) for the interpreter.
mod check;
pub mod api;
pub mod pkg;
pub mod project;
mod rename;
pub mod sha256;
pub mod exhaust;
pub mod types;

use mizan_syntax::ast::{Module, NodeId};
use mizan_syntax::{Diagnostic, SourceMap};
use std::collections::{HashMap, HashSet};
pub use types::Ty;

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

record Full {
  capacity: Int
}

fn abs(x: Int) -> Int = if x < 0 { -x } else { x }
"#;

/// What a name, call or member access resolved to. Types may mention type parameters of
/// the enclosing generic function; the interpreter substitutes them at run time.
#[derive(Clone, Debug, PartialEq)]
pub enum Res {
    Local,
    Fn { name: String, targs: Vec<Ty> },
    /// A method of an impl (inherent when `trait_name` is `None`), instance or static.
    Method { self_ty: Ty, trait_name: Option<String>, name: String, targs: Vec<Ty> },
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
    Record(String),
    Variant { enum_name: String, variant: String },
    Closure,
    Send(String),
    Ask(String),
    ActorNew(String),
}

#[derive(Default, Debug, Clone)]
pub struct Annotations {
    pub res: HashMap<NodeId, Res>,
    /// Call nodes whose first argument is the receiver of a method (from `|>` or a std
    /// function such as `words(text)`).
    pub piped_method: HashSet<NodeId>,
    /// Type of every checked expression and binding pattern (after inference).
    pub types: HashMap<NodeId, Ty>,
    /// Expressions in `@proved` code narrowed implicitly to a refinement type. The verifier
    /// proves the refinement; the interpreter still checks it at run time.
    pub narrow: HashMap<NodeId, Ty>,
}

/// One trait law to property-test against one impl.
#[derive(Debug, Clone)]
pub struct LawCase {
    pub trait_name: String,
    pub law_name: String,
    pub impl_ty: Ty,
    pub params: Vec<(String, Ty)>,
    /// False when values of some parameter type cannot be generated yet.
    pub generatable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CheckOutput {
    pub ann: Annotations,
    /// Base type of every refinement alias (`Percent` -> `Int`).
    pub refined: HashMap<String, Ty>,
    /// Field types of non-generic records, for value generation.
    pub records: HashMap<String, Vec<(String, Ty)>>,
    pub laws: Vec<LawCase>,
}

/// Check a program made of the prelude followed by user modules.
pub fn check(modules: &[Module]) -> (CheckOutput, Vec<Diagnostic>) {
    check::run(modules, HashSet::new())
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

/// Parse the prelude (file 0) and one user file (file 1).
pub fn parse_program(sm: &mut SourceMap, name: &str, src: &str) -> (Vec<Module>, Vec<Diagnostic>) {
    let mut next_id = 0;
    let p = sm.add("<prelude>", PRELUDE);
    let (pm, mut diags) = mizan_syntax::parse_file(p, PRELUDE, &mut next_id);
    let f = sm.add(name, src);
    let (um, d2) = mizan_syntax::parse_file(f, src, &mut next_id);
    diags.extend(d2);
    (vec![pm, um], diags)
}

/// Parse and check `src`; returns modules, results and all diagnostics.
pub fn analyze(sm: &mut SourceMap, name: &str, src: &str) -> (Vec<Module>, CheckOutput, Vec<Diagnostic>) {
    let (mods, mut diags) = parse_program(sm, name, src);
    if !diags.is_empty() {
        return (mods, CheckOutput::default(), diags);
    }
    let (out, d) = check(&mods);
    diags.extend(d);
    (mods, out, diags)
}
