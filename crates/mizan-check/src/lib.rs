//! Mizan static checker: name resolution, type inference and checking, exhaustiveness,
//! refinement literal checks, purity of contracts, and actor rules. It runs before any code
//! executes and attaches resolution information (`Annotations`) for the interpreter.
mod check;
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
    check::run(modules)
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
