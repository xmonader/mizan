//! `mizan test` on a compiled backend: a program whose `main` runs the one `test` block or law
//! that its first argument numbers. Test blocks become functions, a law becomes a function
//! generic over `Self` and a function that calls it on each generated case; both are checked like
//! any other code, so every backend compiles them.

use crate::types::{TraitTy, Ty};
use crate::CheckOutput;
use mizan_syntax::ast::{visit_mut, Expr, ExprKind, FnDecl, Generic, ItemKind, Law, Module, TraitRef, TypeExpr, TypeKind};
use mizan_syntax::{Diagnostic, SourceMap};
use std::collections::HashSet;
use std::fmt::Write as _;

/// A generated argument of a law.
#[derive(Debug, Clone)]
pub enum Value {
    Int(i128),
    Bool(bool),
    /// Printable ASCII without `"`, `\` or `$`.
    Str(String),
    Record(String, Vec<(String, Value)>),
}

/// The arguments of one law of one implementation, case by case.
pub struct LawCases {
    pub trait_name: String,
    pub trait_args: Vec<Ty>,
    pub law_name: String,
    pub impl_ty: Ty,
    pub cases: Vec<Vec<Value>>,
}

/// What the harness program writes on standard error for a case where the law is false; before
/// each case it writes the case's number.
pub const FALSE_MARK: &str = "mz-law false";
pub const CASE_MARK: &str = "mz-law case ";

/// The names of the program's own types that the harness source cannot spell, behind stand-ins.
#[derive(Default)]
struct Names {
    real: Vec<String>,
}

impl Names {
    fn stand_in(&mut self, name: &str) -> String {
        if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return name.to_string();
        }
        let i = self.real.iter().position(|n| n == name).unwrap_or_else(|| {
            self.real.push(name.to_string());
            self.real.len() - 1
        });
        format!("MzName{i}")
    }

    fn real(&self, name: &mut String) {
        if let Some(n) = name.strip_prefix("MzName").and_then(|i| i.parse::<usize>().ok()).and_then(|i| self.real.get(i)) {
            name.clone_from(n);
        }
    }

    fn value(&mut self, v: &Value, out: &mut String) {
        match v {
            Value::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Value::Bool(b) => {
                let _ = write!(out, "{b}");
            }
            Value::Str(s) => {
                let _ = write!(out, "\"{s}\"");
            }
            Value::Record(name, fields) => {
                let _ = write!(out, "{}(", self.stand_in(name));
                for (i, (f, v)) in fields.iter().enumerate() {
                    let _ = write!(out, "{}{f}: ", if i > 0 { ", " } else { "" });
                    self.value(v, out);
                }
                out.push(')');
            }
        }
    }
}

/// The type as written, for the types that the implementations of laws and their arguments have.
fn type_expr(t: &Ty) -> TypeExpr {
    let (name, args) = match t {
        Ty::Named(n, args) => (n.clone(), args.iter().map(type_expr).collect()),
        Ty::List(t) => ("List".to_string(), vec![type_expr(t)]),
        t => (t.to_string(), Vec::new()),
    };
    TypeExpr { kind: TypeKind::Named(name, args), span: Default::default() }
}

fn rename_type(t: &mut TypeExpr, f: &dyn Fn(&mut String)) {
    match &mut t.kind {
        TypeKind::Named(n, args) => {
            f(n);
            args.iter_mut().for_each(|a| rename_type(a, f));
        }
        TypeKind::Tuple(ts) => ts.iter_mut().for_each(|a| rename_type(a, f)),
        TypeKind::Fn(params, result) => {
            params.iter_mut().for_each(|a| rename_type(a, f));
            rename_type(result, f);
        }
        TypeKind::Dyn(tr) => tr.types_mut().for_each(|a| rename_type(a, f)),
        TypeKind::Macro(_) => {}
    }
}

/// The number of tests of `mods` and their names, in the order `mizan test` runs them.
pub fn test_names(mods: &[Module]) -> Vec<String> {
    mods.iter()
        .flat_map(|m| &m.items)
        .filter_map(|it| match &it.kind {
            ItemKind::Test(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect()
}

/// Turn a program that has been checked without errors, as loaded (before [`crate::check`] filled
/// anything in), into its test harness: argument `k` runs test `k`, or for `k` past the tests
/// law case list `k - tests`. Returns the checked modules.
pub fn build(sm: &mut SourceMap, mut mods: Vec<Module>, laws: &[LawCases]) -> Result<(Vec<Module>, CheckOutput), Vec<Diagnostic>> {
    let mut names = Names::default();
    let mut tests = Vec::new();
    let mut declared: Vec<(String, Law)> = Vec::new();
    let mut trait_generics = Vec::new();
    // The module of each test and of each law, whose names its code means.
    let mut test_modules = Vec::new();
    let mut law_modules = Vec::new();
    for (m, item) in mods.iter_mut().enumerate().flat_map(|(m, md)| md.items.iter_mut().map(move |it| (m, it))) {
        match &mut item.kind {
            ItemKind::Test(t) => {
                tests.push(t.clone());
                test_modules.push(m);
            }
            ItemKind::Trait(t) => {
                for law in t.laws.drain(..) {
                    declared.push((t.name.clone(), law));
                    law_modules.push(m);
                    trait_generics.push(t.generics.clone());
                }
            }
            ItemKind::Fn(f) if f.name == "main" => f.name = "mz_user_main".into(),
            _ => {}
        }
    }
    // Their bodies are in the harness now.
    for m in &mut mods {
        m.items.retain(|it| !matches!(it.kind, ItemKind::Test(_)));
    }

    // The laws that have cases, each once however many types implement its trait.
    let mut bodies: Vec<usize> = Vec::new();
    for l in laws {
        let at = declared.iter().position(|(t, law)| *t == l.trait_name && law.name == l.law_name).expect("a law of a checked program");
        if !bodies.contains(&at) {
            bodies.push(at);
        }
    }

    let mut src = String::new();
    let mut main = String::from(
        "fn main(sys: System) -> Unit {\n  let mz_args = sys.args.positional()\n  let mz_k = if mz_args.len() > 0 { Int.parse(mz_args[0]).or(-1) } else { -1 }\n",
    );
    for (i, _) in tests.iter().enumerate() {
        let _ = writeln!(src, "fn mz_test_{i}() -> Unit {{\n}}");
        let _ = writeln!(main, "  if mz_k == {i} {{ mz_test_{i}() }}");
    }
    for &b in &bodies {
        let _ = writeln!(src, "fn mz_body_{b}() -> Bool = true");
    }
    for (i, l) in laws.iter().enumerate() {
        let b = declared.iter().position(|(t, law)| *t == l.trait_name && law.name == l.law_name).expect("found above");
        let _ = writeln!(src, "fn mz_law_{i}(sys: System) -> Unit {{");
        for (k, case) in l.cases.iter().enumerate() {
            let mut args = String::new();
            for (j, v) in case.iter().enumerate() {
                if j > 0 {
                    args.push_str(", ");
                }
                if j > 0 {
                    let _ = write!(args, "{}: ", declared[b].1.params[j].name);
                }
                names.value(v, &mut args);
            }
            let _ = writeln!(src, "  sys.err.print_line(\"{CASE_MARK}{k}\")\n  if not mz_body_{b}[MzTypes{i}]({args}) {{\n    sys.err.print_line(\"{FALSE_MARK}\")\n    return\n  }}");
        }
        src.push_str("}\n");
        let _ = writeln!(main, "  if mz_k == {} {{ mz_law_{i}(sys) }}", tests.len() + i);
    }
    src.push_str(&main);
    src.push_str("}\n");

    let file = sm.add("<test harness>", &src);
    // Ids above any that the program's own parse gave out.
    let mut next_id = 1 << 30;
    let (harness, diags) = mizan_syntax::parse_file(file, &src, &mut next_id);
    if !diags.is_empty() {
        return Err(diags);
    }
    for mut item in harness.items {
        let ItemKind::Fn(f) = &mut item.kind else { continue };
        let mut home = 1;
        if let Some(i) = f.name.strip_prefix("mz_test_").and_then(|i| i.parse::<usize>().ok()) {
            f.body = Some(tests[i].body.clone());
            home = test_modules[i];
        } else if let Some(b) = f.name.strip_prefix("mz_body_").and_then(|b| b.parse::<usize>().ok()) {
            let (trait_name, law) = &declared[b];
            law_function(f, trait_name, &trait_generics[b], law);
            home = law_modules[b];
        } else if f.name.starts_with("mz_law_") {
            if let Some(body) = &mut f.body {
                visit_mut(body, &mut |e: &mut Expr| match &mut e.kind {
                    ExprKind::Ident(n) => names.real(n),
                    // The parser reads one type argument only: the list is written here.
                    ExprKind::TypeArgs { targs, .. } => {
                        let of = |t: &TypeExpr| match &t.kind {
                            TypeKind::Named(n, _) => n.strip_prefix("MzTypes").and_then(|i| i.parse::<usize>().ok()),
                            _ => None,
                        };
                        if let Some(l) = targs.first().and_then(of).and_then(|i| laws.get(i)) {
                            *targs = std::iter::once(&l.impl_ty).chain(&l.trait_args).map(type_expr).collect();
                        }
                    }
                    _ => {}
                });
            }
        }
        mods[home].items.push(item);
    }

    let users: HashSet<String> = mods.iter().skip(1).filter_map(|m| m.name.as_ref().map(|n| n.join("."))).collect();
    let (mut out, diags) = crate::check::run(&mods, users);
    if !diags.is_empty() {
        return Err(diags);
    }
    crate::fill_defaults(&mut mods, &mut out);
    Ok((mods, out))
}

/// Make `f` the function `law[Self: Trait[A], A](params) -> Bool`.
fn law_function(f: &mut FnDecl, trait_name: &str, declared: &[Generic], law: &Law) {
    // `Self` cannot name a type parameter.
    let renamed = |n: &mut String| {
        if n == "Self" {
            *n = "MzSelf".into();
        }
    };
    let span = law.span;
    let named = |n: &str| TypeExpr { kind: TypeKind::Named(n.to_string(), Vec::new()), span };
    let bound = |name: &str, args: Vec<TypeExpr>| TraitRef { name: name.to_string(), span, args, assoc: Vec::new() };
    // As the checker has them in a law: its values can be compared.
    let own = bound(trait_name, declared.iter().map(|g| named(&g.name)).collect());
    f.generics = std::iter::once(Generic { name: "MzSelf".into(), bounds: vec![own], span }).chain(declared.iter().cloned()).collect();
    for g in &mut f.generics {
        g.bounds.push(bound("Eq", Vec::new()));
    }
    f.params = law.params.clone();
    for p in &mut f.params {
        if let Some(t) = &mut p.ty {
            rename_type(t, &renamed);
        }
    }
    let mut body = law.body.clone();
    visit_mut(&mut body, &mut |e: &mut Expr| match &mut e.kind {
        ExprKind::Ident(n) => renamed(n),
        ExprKind::TypeArgs { targs, .. } => targs.iter_mut().for_each(|t| rename_type(t, &renamed)),
        _ => {}
    });
    f.body = Some(body);
}

/// The trait and its arguments, as `mizan test` names a law.
pub fn law_title(l: &LawCases) -> String {
    let tr = TraitTy { name: l.trait_name.clone(), args: l.trait_args.clone() };
    crate::names::shown(&format!("{tr}.{} for {}", l.law_name, l.impl_ty))
}
