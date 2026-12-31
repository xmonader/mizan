// Lowering reports its errors as diagnostics; `Err(())` only stops the current function.
#![allow(clippy::result_unit_err)]
//! Mizan static verifier.
//!
//! `@total` and `@proved` code (annotated on the `module` line or on single functions) is
//! lowered to a verification IR ([`lower`]), turned into verification conditions
//! ([`vcgen`]) and discharged by an SMT solver run as a subprocess ([`smt`]). Every
//! obligation is one query; proved queries are cached by an FNV-1a hash of their text.
//!
//! Encoding choices:
//! - `Int` is SMT `Int` with explicit i64 range obligations on `+ - *`, unary `-`, `/` and `%`;
//!   contracts are read over mathematical integers. `/` and `%` truncate toward zero.
//! - Records and enums are SMT datatypes, `List[T]` is `(Seq T)`, `Option`/`Result` are
//!   parametric datatypes, `String` is the SMT string sort, `Map[K, V]` an array to `Option V`
//!   with a ghost size, type parameters uninterpreted sorts. Floats, tuples and function values
//!   other than lambdas passed to list methods are rejected
//!   with M0910 naming the construct.
//! - A call uses the callee's contract only: its `requires` becomes an obligation and its
//!   `ensures` an assumption about the result (an application of the callee's SMT function).
//!   A non-recursive pure function whose body is an expression is additionally defined with
//!   `define-fun`, so contracts can unfold it. A recursive function stays uninterpreted; when it
//!   is `@proved` its contract becomes a quantified axiom (with the call as trigger) for every
//!   other function. A function never assumes the axiom of its own recursion group: recursive
//!   calls use the call-site contract, guarded by the termination obligation.
pub mod elide;
pub mod lower;
pub mod prog;
pub mod smt;
pub mod vcgen;

use lower::{Kind, Lw};
use mizan_check::CheckOutput;
use mizan_syntax::ast::{Level, Module};
use mizan_syntax::{Diagnostic, SourceMap, Span};
use prog::{q, Prog};
use smt::{parse_sx, Solver, Status, Sx, T};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

pub const DEFAULT_RLIMIT: u64 = 20_000_000;

pub struct Options {
    pub rlimit: u64,
    /// Directory for proved-query files; `None` disables the cache.
    pub cache_dir: Option<PathBuf>,
    /// Only read the proof cache: obligations that are not cached are reported unknown and
    /// the solver is not run (used by `--trust-proofs` and `--elide-proved-checks`).
    pub cache_only: bool,
    /// Count a cache entry only if it also records the SHA-256 of the exact query text (written
    /// by every `mizan prove` since v0.8), not only its FNV-1a file name.
    pub strict_cache: bool,
}

impl Options {
    pub fn new(rlimit: u64, cache_dir: Option<PathBuf>) -> Self {
        Options { rlimit, cache_dir, cache_only: false, strict_cache: false }
    }
}

/// What `mizan prove` established about one function (or law), for `--elide-proved-checks`.
pub struct FnProof {
    pub key: String,
    /// Every obligation proved or found in the cache.
    pub proved: bool,
    pub sites: Vec<lower::Site>,
    pub relies: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Proved,
    Cached,
    Failed,
    Unknown,
    Error,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Proved => "proved",
            Verdict::Cached => "cached",
            Verdict::Failed => "failed",
            Verdict::Unknown => "unknown",
            Verdict::Error => "error",
        }
    }
}

pub struct ObResult {
    pub function: String,
    pub kind: &'static str,
    pub span: Span,
    pub verdict: Verdict,
    pub counterexample: Option<String>,
}

#[derive(Default)]
pub struct Outcome {
    pub diags: Vec<Diagnostic>,
    pub results: Vec<ObResult>,
    pub functions: usize,
    pub solver: Option<String>,
    /// Functions of a verified module that take a capability (`main(sys: System)`): they
    /// perform effects, are not proved, and keep every run-time check.
    pub skipped: Vec<String>,
    /// Trait-impl methods in verified modules, which are not verified.
    pub trait_methods: Vec<String>,
    /// Name spans of the functions whose every obligation was proved (or found in the cache).
    pub proved_fns: Vec<Span>,
    /// Every function and law that was lowered, with its check sites.
    pub fn_proofs: Vec<FnProof>,
}

impl Outcome {
    pub fn count(&self, v: Verdict) -> usize {
        self.results.iter().filter(|r| r.verdict == v).count()
    }
    pub fn summary(&self) -> String {
        format!(
            "{} obligations, {} proved, {} cached, {} failed, {} unknown",
            self.results.len(),
            self.count(Verdict::Proved),
            self.count(Verdict::Cached),
            self.count(Verdict::Failed),
            self.count(Verdict::Unknown) + self.count(Verdict::Error)
        )
    }
    pub fn ok(&self) -> bool {
        self.diags.is_empty() && self.results.iter().all(|r| matches!(r.verdict, Verdict::Proved | Verdict::Cached))
    }
}

/// Definitions for `Float64` (`(_ FloatingPoint 11 53)`), sent only with queries that mention
/// floats. Comparisons follow the run-time semantics (false with a NaN operand, otherwise the
/// total order of the bits); `min`/`max` return the other operand for a NaN and either zero for
/// two zeros of opposite sign (the backends differ there); `%`, `powf`, formatting and the
/// decimal text of a float are uninterpreted; `to_int` truncates toward zero and `Int.to_float` rounds to nearest-even (both through
/// 64-bit vectors).
pub const FLOAT_PRELUDE: &str = "\
(define-fun |fp!lt| ((a (_ FloatingPoint 11 53)) (b (_ FloatingPoint 11 53))) Bool (and (not (fp.isNaN a)) (not (fp.isNaN b)) (or (fp.lt a b) (and (fp.isZero a) (fp.isZero b) (fp.isNegative a) (fp.isPositive b)))))
(define-fun |fp!le| ((a (_ FloatingPoint 11 53)) (b (_ FloatingPoint 11 53))) Bool (and (not (fp.isNaN a)) (not (fp.isNaN b)) (or (fp.lt a b) (= a b) (and (fp.isZero a) (fp.isZero b) (fp.isNegative a)))))
(declare-fun |fp!minz| ((_ FloatingPoint 11 53) (_ FloatingPoint 11 53)) Bool)
(declare-fun |fp!maxz| ((_ FloatingPoint 11 53) (_ FloatingPoint 11 53)) Bool)
(define-fun |fp!min| ((a (_ FloatingPoint 11 53)) (b (_ FloatingPoint 11 53))) (_ FloatingPoint 11 53) (ite (fp.isNaN a) b (ite (fp.isNaN b) a (ite (and (fp.isZero a) (fp.isZero b)) (ite (|fp!minz| a b) a b) (ite (fp.lt a b) a b)))))
(define-fun |fp!max| ((a (_ FloatingPoint 11 53)) (b (_ FloatingPoint 11 53))) (_ FloatingPoint 11 53) (ite (fp.isNaN a) b (ite (fp.isNaN b) a (ite (and (fp.isZero a) (fp.isZero b)) (ite (|fp!maxz| a b) a b) (ite (fp.gt a b) a b)))))
(declare-fun |fp!rem| ((_ FloatingPoint 11 53) (_ FloatingPoint 11 53)) (_ FloatingPoint 11 53))
(declare-fun |fp!pow| ((_ FloatingPoint 11 53) (_ FloatingPoint 11 53)) (_ FloatingPoint 11 53))
(declare-fun |fp!str| ((_ FloatingPoint 11 53)) String)
(declare-fun |fp!format| ((_ FloatingPoint 11 53) Int) String)
(define-fun |fp!to_int| ((x (_ FloatingPoint 11 53))) Int (let ((b ((_ fp.to_sbv 64) RTZ x))) (ite (bvslt b #x0000000000000000) (- (bv2nat b) 18446744073709551616) (bv2nat b))))
(define-fun |fp!of_int| ((n Int)) (_ FloatingPoint 11 53) ((_ to_fp 11 53) RNE ((_ int2bv 64) n)))
";

fn mentions_float(text: &str) -> bool {
    text.contains("FloatingPoint") || text.contains("(fp ") || text.contains("fp!")
}

/// Common preamble (datatypes, helper functions, function symbols) and per-function axioms.
struct Preamble {
    /// Sorts and datatypes; the float definitions go between this and `common`.
    head: String,
    common: String,
    axioms: Vec<(String, String)>,
    /// SMT symbol and text of every `define-fun`d user function.
    defs: Vec<(String, String)>,
}

fn preamble(p: &Prog) -> Preamble {
    let mut s = String::new();
    // Function values and `dyn` values are opaque.
    s.push_str("(declare-sort FnVal 0)\n(declare-sort DynVal 0)\n");
    s.push_str("(declare-datatypes ((Unit 0) (Option 1) (Result 2)) (((unit)) (par (T) ((None) (Some (Some.value T)))) (par (T E) ((Ok (Ok.value T)) (Err (Err.error E))))))\n");
    let mut tps: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for f in p.fns.values() {
        for g in &f.decl.generics {
            tps.insert(g.name.clone());
        }
    }
    for t in &tps {
        s.push_str(&format!("(declare-sort {} 0)\n", q(&format!("tp.{t}"))));
    }
    s.push_str("(declare-datatypes ((Map 2)) ((par (K V) ((Map.mk (Map.arr (Array K (Option V))) (Map.size Int))))))\n");
    if !p.dts.is_empty() {
        let mut heads = Vec::new();
        let mut bodies = Vec::new();
        // Z3 4.x refuses `(Seq String)` in a plain datatype that follows a parametric one.
        let mut dts: Vec<_> = p.dts.iter().collect();
        dts.sort_by_key(|n| !p.generics_of(n).is_empty());
        for n in dts {
            let gens = p.generics_of(n);
            heads.push(format!("({} {})", q(n), gens.len()));
            let field = |pre: &str, f: &mizan_syntax::ast::Field| format!("({} {})", q(&format!("{pre}.{}", f.name)), p.sort(&p.field_ty(n, &f.ty, &[])).unwrap());
            if let Some(r) = p.records.get(n) {
                let fs: Vec<String> = r.fields.iter().map(|f| field(n, f)).collect();
                bodies.push(format!("(({} {}))", q(&format!("{n}.new")), fs.join(" ")));
            } else if let Some(e) = p.enums.get(n) {
                let vs: Vec<String> = e
                    .variants
                    .iter()
                    .map(|v| {
                        let fs: Vec<String> = v.fields.iter().map(|f| field(&v.name, f)).collect();
                        format!("({} {})", q(&v.name), fs.join(" ")).replace(" )", ")")
                    })
                    .collect();
                bodies.push(format!("({})", vs.join(" ")));
            }
            if !gens.is_empty() {
                if let Some(mut b) = bodies.pop() {
                    for g in &gens {
                        b = b.replace(&q(&format!("tp.{g}")), &q(&format!("pv.{g}")));
                    }
                    let ps: Vec<String> = gens.iter().map(|g| q(&format!("pv.{g}"))).collect();
                    bodies.push(format!("(par ({}) {b})", ps.join(" ")));
                }
            }
        }
        s.push_str(&format!("(declare-datatypes ({}) ({}))\n", heads.join(" "), bodies.join(" ")));
    }
    let head = std::mem::take(&mut s);
    s.push_str("(define-fun tdiv ((a Int) (b Int)) Int (ite (>= a 0) (div a b) (- (div (- a) b))))\n");
    s.push_str("(define-fun trem ((a Int) (b Int)) Int (- a (* b (tdiv a b))))\n");
    s.push_str("(define-fun wrap64 ((x Int)) Int (- (mod (+ x 9223372036854775808) 18446744073709551616) 9223372036854775808))\n");
    s.push_str("(define-fun istr ((x Int)) String (ite (>= x 0) (str.from_int x) (str.++ \"-\" (str.from_int (- x)))))\n");
    // Function symbols: define-fun for non-recursive expression functions, else declare-fun.
    let mut defs: HashMap<String, String> = HashMap::new();
    let mut declared: Vec<String> = Vec::new();
    for (k, fi) in &p.fns {
        if !p.appable(fi) {
            continue;
        }
        let sorts: Vec<String> = fi.params.iter().map(|(_, t, _)| p.sort(t).unwrap()).collect();
        let ret = p.sort(&fi.ret).unwrap();
        let mut def = None;
        if !p.same_group(k, k) {
            if let Some(b) = &fi.decl.body {
                let mut lw = Lw::new(p);
                for (n, _, _) in &fi.params {
                    lw.bind(n, T::atom(q(&format!("a!{n}"))));
                }
                if let Ok(t) = lw.pure(b) {
                    let ps: Vec<String> = fi.params.iter().zip(&sorts).map(|((n, _, _), s)| format!("({} {s})", q(&format!("a!{n}")))).collect();
                    def = Some(format!("(define-fun {} ({}) {ret} {})\n", fi.sym, ps.join(" "), t.render(&|_| None)));
                }
            }
        }
        match def {
            Some(d) => {
                defs.insert(k.clone(), d);
            }
            None => {
                s.push_str(&format!("(declare-fun {} ({}) {ret})\n", fi.sym, sorts.join(" ")));
                declared.push(k.clone());
            }
        }
    }
    // define-funs in dependency order
    let mut done: HashSet<String> = HashSet::new();
    fn emit(k: &str, p: &Prog, defs: &HashMap<String, String>, done: &mut HashSet<String>, s: &mut String) {
        if !done.insert(k.to_string()) {
            return;
        }
        if let Some(b) = p.fns.get(k).and_then(|f| f.decl.body.as_ref()) {
            let mut calls = Vec::new();
            p.calls_in(b, &mut calls);
            for (c, _) in calls {
                if defs.contains_key(&c) {
                    emit(&c, p, defs, done, s);
                }
            }
        }
        s.push_str(&defs[k]);
    }
    let mut keys: Vec<&String> = defs.keys().collect();
    keys.sort();
    for k in keys {
        emit(k, p, &defs, &mut done, &mut s);
    }
    let mut axioms = Vec::new();
    for k in declared {
        let fi = &p.fns[&k];
        if fi.level != Some(Level::Proved) {
            continue;
        }
        let mut lw = Lw::new(p);
        let args: Vec<T> = fi.params.iter().map(|(n, _, _)| T::atom(q(&format!("a!{n}")))).collect();
        for ((n, _, _), a) in fi.params.iter().zip(&args) {
            lw.bind(n, a.clone());
        }
        let app = T::app(fi.sym.clone(), args.clone());
        lw.bind("result", app.clone());
        let ax = (|| -> Result<Option<String>, ()> {
            let mut hyp = Vec::new();
            for (_, t, _) in &fi.params {
                let a = &args[hyp.len()];
                hyp.push(lw.facts(t, a, fi.decl.name_span)?);
            }
            for r in &fi.decl.requires {
                hyp.push(lw.pure(r)?);
            }
            let mut concl = vec![lw.facts(&fi.ret, &app, fi.decl.name_span)?];
            for en in &fi.decl.ensures {
                concl.push(lw.pure(en)?);
            }
            let body = T::imp(T::and(hyp), T::and(concl));
            if body.is_true() {
                return Ok(None);
            }
            let b = body.render(&|_| None);
            if fi.params.is_empty() {
                return Ok(Some(format!("(assert {b})\n")));
            }
            let vs: Vec<String> = fi.params.iter().map(|(n, t, _)| format!("({} {})", q(&format!("a!{n}")), p.sort(t).unwrap())).collect();
            Ok(Some(format!("(assert (forall ({}) (! {b} :pattern ({}))))\n", vs.join(" "), app.render(&|_| None))))
        })();
        if let Ok(Some(a)) = ax {
            axioms.push((k, a));
        }
    }
    let mut defs_out: Vec<(String, String)> = defs.iter().map(|(k, d)| (p.fns[k].sym.clone(), d.clone())).collect();
    defs_out.sort();
    Preamble { head, common: s, axioms, defs: defs_out }
}

/// Structural rules checked before any solving: recursion needs `decreases`, and a contract may
/// not call back into its own recursion group (which would make its axiom circular).
fn structure(p: &Prog, keys: &[String], diags: &mut Vec<Diagnostic>) {
    for k in keys {
        let f = &p.fns[k];
        if p.same_group(k, k) && f.decl.decreases.is_none() {
            diags.push(
                Diagnostic::new("M0930", f.decl.name_span, format!("recursive function `{}` in @total/@proved code needs a `decreases` measure", f.decl.name))
                    .with_note("add `decreases <Int expression>` after the contract; every recursive call must make it smaller while it stays non-negative"),
            );
        }
        let mut calls = Vec::new();
        for c in f.decl.requires.iter().chain(&f.decl.ensures).chain(&f.decl.decreases) {
            p.calls_in(c, &mut calls);
        }
        for (c, sp) in calls {
            if c == *k || p.reach.get(&c).is_some_and(|r| r.contains(k)) {
                let how = if c == *k { "itself".to_string() } else { format!("`{}`, which calls it back", p.fns[&c].decl.name) };
                diags.push(Diagnostic::new("M0932", sp, format!("the contract of `{}` calls {how}; a contract cannot depend on its own recursion", f.decl.name)));
            }
        }
    }
}

fn fmt_items(sx: &Sx, p: &Prog, out: &mut Vec<String>) -> bool {
    match sx {
        Sx::L(v) if v.first() == Some(&Sx::A("seq.unit".into())) && v.len() == 2 => {
            out.push(fmt_val(&v[1], p));
            true
        }
        Sx::L(v) if v.first() == Some(&Sx::A("seq.++".into())) => v[1..].iter().all(|x| fmt_items(x, p, out)),
        Sx::L(v) if v.len() == 3 && v[0] == Sx::A("as".into()) && v[1] == Sx::A("seq.empty".into()) => true,
        _ => false,
    }
}

/// Entries of a model array built from `store`s over a constant `None` (a Map's contents).
fn map_items(sx: &Sx, p: &Prog, out: &mut Vec<String>) -> bool {
    match sx {
        Sx::L(v) if v.len() == 4 && v[0] == Sx::A("store".into()) => {
            if !map_items(&v[1], p, out) {
                return false;
            }
            let k = fmt_val(&v[2], p);
            let val = fmt_val(&v[3], p);
            let pre = format!("{k}: ");
            out.retain(|e| !e.starts_with(&pre));
            if let Some(x) = val.strip_prefix("Some(").and_then(|x| x.strip_suffix(')')) {
                out.push(format!("{k}: {x}"));
            }
            true
        }
        Sx::L(v) if v.len() == 2 && matches!(&v[0], Sx::L(h) if h.len() == 3 && h[0] == Sx::A("as".into()) && h[1] == Sx::A("const".into())) => true,
        _ => false,
    }
}

/// A binary64 model value (`(fp #b0 #b.. #x..)` or `(_ +zero 11 53)`, ...), as Mizan prints it
/// (with an exponent for very large and very small magnitudes).
fn fmt_fp(v: &[Sx]) -> Option<String> {
    let bits = |a: &Sx| -> Option<(u64, u32)> {
        let Sx::A(t) = a else { return None };
        if let Some(b) = t.strip_prefix("#b") {
            return Some((u64::from_str_radix(b, 2).ok()?, b.len() as u32));
        }
        let h = t.strip_prefix("#x")?;
        Some((u64::from_str_radix(h, 16).ok()?, 4 * h.len() as u32))
    };
    let f = match v {
        [Sx::A(h), s, e, m] if h == "fp" => {
            let ((s, _), (e, _), (m, _)) = (bits(s)?, bits(e)?, bits(m)?);
            f64::from_bits((s << 63) | (e << 52) | m)
        }
        [Sx::A(u), Sx::A(k), ..] if u == "_" => match k.as_str() {
            "+zero" => 0.0,
            "-zero" => -0.0,
            "+oo" => f64::INFINITY,
            "-oo" => f64::NEG_INFINITY,
            "NaN" => f64::NAN,
            _ => return None,
        },
        _ => return None,
    };
    Some(if f.is_nan() {
        "NaN".into()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.into()
    } else if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{f:.1}")
    } else if f.abs() >= 1e-4 && f.abs() < 1e15 {
        format!("{f}")
    } else {
        format!("{f:e}")
    })
}

/// A model value in Mizan syntax.
fn fmt_val(sx: &Sx, p: &Prog) -> String {
    if let Sx::L(v) = sx {
        if let Some(f) = fmt_fp(v) {
            return f;
        }
        if v.len() == 3 && v[0] == Sx::A("Map.mk".into()) {
            let mut items = Vec::new();
            if map_items(&v[1], p, &mut items) {
                return format!("{{{}}}", items.join(", "));
            }
        }
    }
    let ctor = |c: &str, args: &[Sx]| -> String {
        let vals: Vec<String> = args.iter().map(|a| fmt_val(a, p)).collect();
        if let Some(r) = c.strip_suffix(".new").and_then(|r| p.records.get(r)) {
            let fs: Vec<String> = r.fields.iter().zip(&vals).map(|(f, v)| format!("{}: {v}", f.name)).collect();
            return format!("{}({})", r.name, fs.join(", "));
        }
        if matches!(c, "Some" | "Ok" | "Err") {
            return format!("{c}({})", vals.join(", "));
        }
        if let Some(v) = p.variants.get(c).and_then(|e| p.enums.get(e)).and_then(|e| e.variants.iter().find(|v| v.name == c)) {
            if vals.is_empty() {
                return c.to_string();
            }
            let fs: Vec<String> = v.fields.iter().zip(&vals).map(|(f, v)| format!("{}: {v}", f.name)).collect();
            return format!("{c}({})", fs.join(", "));
        }
        if vals.is_empty() {
            c.to_string()
        } else {
            format!("{c}({})", vals.join(", "))
        }
    };
    match sx {
        Sx::A(a) if a == "unit" => "()".into(),
        Sx::A(a) if a.starts_with("FnVal!") => "<fn>".into(),
        Sx::A(a) if a.starts_with("DynVal!") => "<dyn>".into(),
        Sx::A(a) => ctor(a, &[]),
        Sx::L(v) => {
            let mut items = Vec::new();
            if fmt_items(sx, p, &mut items) {
                return format!("[{}]", items.join(", "));
            }
            match v.as_slice() {
                [Sx::A(m), Sx::A(n)] if m == "-" => format!("-{n}"),
                [Sx::A(a), Sx::A(c), _] if a == "as" => ctor(c, &[]),
                [Sx::L(h), args @ ..] if h.len() == 3 && h[0] == Sx::A("as".into()) => match &h[1] {
                    Sx::A(c) => ctor(c, args),
                    _ => sx.to_string(),
                },
                [Sx::A(c), args @ ..] => ctor(c, args),
                _ => sx.to_string(),
            }
        }
    }
}

fn counterexample(model: &str, show: &[(String, String)], p: &Prog) -> Option<String> {
    let parsed = parse_sx(model);
    let mut vals: HashMap<String, String> = HashMap::new();
    for top in &parsed {
        if let Sx::L(pairs) = top {
            for pr in pairs {
                if let Sx::L(kv) = pr {
                    if let [Sx::A(k), v] = kv.as_slice() {
                        vals.insert(k.clone(), fmt_val(v, p));
                    }
                }
            }
        }
    }
    let parts: Vec<String> = show
        .iter()
        .filter(|(label, _)| !mizan_check::fuse::is_hidden(label.trim_end_matches(" (now)")))
        .filter_map(|(label, sym)| vals.get(sym.trim_matches('|')).map(|v| format!("{label} = {v}")))
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Prove every `@total`/`@proved` function, ghost function and lemma of the user's file.
pub fn prove(mods: &[Module], info: &CheckOutput, sm: &SourceMap, opts: &Options) -> Outcome {
    let mut out = prove_all(mods, info, sm, opts);
    mizan_check::names::show_all(&mut out.diags);
    let names = out.skipped.iter_mut().chain(&mut out.trait_methods).chain(out.results.iter_mut().map(|r| &mut r.function));
    names.for_each(|n| *n = mizan_check::names::shown(n));
    for x in out.results.iter_mut().filter_map(|r| r.counterexample.as_mut()) {
        *x = mizan_check::names::shown(x);
    }
    out
}

fn prove_all(mods: &[Module], info: &CheckOutput, sm: &SourceMap, opts: &Options) -> Outcome {
    let p = Prog::new(mods, info, sm);
    let mut out = Outcome::default();
    const CAPS: &[&str] = &["System", "Out", "In", "Fs", "FsRead", "Args"];
    let mut keys = Vec::new();
    for f in p.fns.values().filter(|f| f.user && f.level.is_some()) {
        let cap = f.params.iter().any(|(_, t, _)| matches!(t, mizan_check::Ty::Named(n, _) if CAPS.contains(&n.as_str())));
        if cap && f.decl.level.is_none() {
            out.skipped.push(f.decl.name.clone());
        } else {
            keys.push(f.key.clone());
        }
    }
    out.trait_methods = p.trait_methods.clone();
    out.functions = keys.len();
    structure(&p, &keys, &mut out.diags);
    if !out.diags.is_empty() {
        return out;
    }
    let mut irs = Vec::new();
    for k in &keys {
        let mut lw = Lw::new(&p);
        match lw.lower_fn(&p.fns[k]) {
            Ok(ir) => irs.push(ir),
            Err(()) if lw.diags.is_empty() => {
                let f = p.fns[k].decl;
                lw.diags.push(Diagnostic::new("M0910", f.name_span, format!("`{}` could not be translated for verification", f.name)));
            }
            Err(()) => {}
        }
        out.diags.extend(lw.diags);
    }
    for (tn, target) in &p.law_impls {
        let Some(t) = p.traits.get(&tn.name) else { continue };
        for law in &t.laws {
            out.functions += 1;
            let mut lw = Lw::new(&p);
            match lw.lower_law(tn, target, law) {
                Ok(ir) => irs.push(ir),
                Err(()) if lw.diags.is_empty() => {
                    lw.diags.push(Diagnostic::new("M0910", law.span, format!("law `{tn}.{}` could not be translated for verification", law.name)));
                }
                Err(()) => {}
            }
            out.diags.extend(lw.diags);
        }
    }
    for (sp, what) in &p.law_unsupported {
        out.diags.push(Diagnostic::new("M0910", *sp, format!("{what} is not supported")).with_note("only impls for a type without type parameters can prove their laws"));
    }
    if !out.diags.is_empty() && !opts.cache_only {
        return out;
    }
    let pre = preamble(&p);
    // Generate queries.
    struct Job {
        function: String,
        key: String,
        q: vcgen::Query,
        decls: Vec<(String, String)>,
    }
    let mut jobs = Vec::new();
    for ir in &irs {
        let mut g = vcgen::Gen::new(ir);
        g.run();
        let decls = g.decls.clone();
        for qy in g.queries {
            jobs.push(Job { function: ir.name.clone(), key: ir.key.clone(), decls: decls[..qy.decls].to_vec(), q: qy });
        }
    }
    if jobs.is_empty() {
        out.proved_fns = irs.iter().filter_map(|ir| p.fns.get(&ir.key)).map(|f| f.decl.name_span).collect();
        out.fn_proofs = irs.iter().map(|ir| FnProof { key: ir.key.clone(), proved: true, sites: ir.sites.clone(), relies: ir.relies.clone() }).collect();
        return out;
    }
    let Some(solver) = Solver::find() else {
        let span = irs.first().map(|i| i.span).unwrap_or_default();
        out.diags.push(
            Diagnostic::new("M0900", span, "no SMT solver found: `mizan prove` needs Z3 or cvc5")
                .with_note("install z3 (or cvc5) on PATH, or set MIZAN_Z3 to the solver's path"),
        );
        return out;
    };
    out.solver = Some(solver.name().to_string());
    let header = solver.header(opts.rlimit);
    let texts: Vec<String> = jobs
        .iter()
        .map(|j| {
            let mut s = header.clone();
            s.push_str(&pre.head);
            let fp_at = s.len();
            s.push_str(&pre.common);
            // Only axioms of functions the query mentions (directly, through a definition
            // or through another included axiom): unrelated quantifiers make answers unknown.
            let mut seen: String = j.q.pc.join(" ");
            seen.push_str(&j.q.goal);
            let mut included = vec![false; pre.axioms.len()];
            let mut defs_in: HashSet<&str> = HashSet::new();
            loop {
                let mut grew = false;
                for (sym, d) in &pre.defs {
                    if !defs_in.contains(sym.as_str()) && seen.contains(sym.as_str()) {
                        defs_in.insert(sym);
                        seen.push_str(d);
                        grew = true;
                    }
                }
                for (i, (owner, ax)) in pre.axioms.iter().enumerate() {
                    if !included[i] && !p.same_group(&j.key, owner) && seen.contains(p.fns[owner].sym.as_str()) {
                        included[i] = true;
                        seen.push_str(ax);
                        grew = true;
                    }
                }
                if !grew {
                    break;
                }
            }
            for (i, (_, ax)) in pre.axioms.iter().enumerate() {
                if included[i] {
                    s.push_str(ax);
                }
            }
            for (sym, sort) in &j.decls {
                s.push_str(&format!("(declare-const {sym} {sort})\n"));
            }
            for a in &j.q.pc {
                s.push_str(&format!("(assert {a})\n"));
            }
            s.push_str(&format!("(assert (not {}))\n(check-sat)\n", j.q.goal));
            if mentions_float(&s[fp_at..]) {
                s.insert_str(fp_at, FLOAT_PRELUDE);
            }
            if !j.q.show.is_empty() {
                let syms: Vec<&str> = j.q.show.iter().map(|(_, s)| s.as_str()).collect();
                s.push_str(&format!("(get-value ({}))\n", syms.join(" ")));
            }
            s
        })
        .collect();
    // Solve distinct queries in parallel; identical queries are asked once.
    let mut uniq: Vec<usize> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut slot = Vec::new();
    for (i, t) in texts.iter().enumerate() {
        let u = *index.entry(t.as_str()).or_insert_with(|| {
            uniq.push(i);
            uniq.len() - 1
        });
        slot.push(u);
    }
    let tag = format!("{}\n{}\n", solver.name(), opts.rlimit);
    let hashes: Vec<u64> = uniq.iter().map(|&i| smt::fnv1a(format!("{tag}{}", texts[i]).as_bytes())).collect();
    type Slot = std::sync::Mutex<Option<(Verdict, Option<String>)>>;
    let results: Vec<Slot> = uniq.iter().map(|_| std::sync::Mutex::new(None)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).min(uniq.len()).max(1);
    if let Some(d) = &opts.cache_dir {
        let _ = std::fs::create_dir_all(d);
    }
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| loop {
                let u = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if u >= uniq.len() {
                    break;
                }
                let file = opts.cache_dir.as_ref().map(|d| d.join(format!("{:016x}", hashes[u])));
                let sha = || mizan_check::sha256::hex(&mizan_check::sha256::digest(format!("{tag}{}", texts[uniq[u]]).as_bytes()));
                let cached = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|c| {
                    let mut ls = c.lines();
                    ls.next().map(str::trim) == Some("unsat") && (!opts.strict_cache || ls.next().map(str::trim) == Some(sha().as_str()))
                });
                let r = if cached {
                    (Verdict::Cached, None)
                } else if opts.cache_only {
                    (Verdict::Unknown, None)
                } else {
                    match solver.run(&texts[uniq[u]], opts.rlimit) {
                        Ok(Status::Unsat) => {
                            if let Some(f) = &file {
                                let _ = std::fs::write(f, format!("unsat\n{}\n", sha()));
                            }
                            (Verdict::Proved, None)
                        }
                        Ok(Status::Sat(m)) => (Verdict::Failed, Some(m)),
                        Ok(Status::Unknown) => (Verdict::Unknown, None),
                        Err(e) => (Verdict::Error, Some(e)),
                    }
                };
                *results[u].lock().unwrap() = Some(r);
            });
        }
    });
    let results: Vec<(Verdict, Option<String>)> = results.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect();
    let mut open: HashSet<&str> = HashSet::new();
    for (i, j) in jobs.iter().enumerate() {
        if !matches!(results[slot[i]].0, Verdict::Proved | Verdict::Cached) {
            open.insert(j.key.as_str());
        }
    }
    out.proved_fns = irs.iter().filter(|ir| !open.contains(ir.key.as_str())).filter_map(|ir| p.fns.get(&ir.key)).map(|f| f.decl.name_span).collect();
    out.fn_proofs = irs.iter().map(|ir| FnProof { key: ir.key.clone(), proved: !open.contains(ir.key.as_str()), sites: ir.sites.clone(), relies: ir.relies.clone() }).collect();
    // Identical queries are solved once but reported for every function and location
    // that needs them; exact repeats at one location (two checks of one value) count once.
    let mut reported: HashSet<(usize, &str, Span)> = HashSet::new();
    for (i, j) in jobs.iter().enumerate() {
        let u = slot[i];
        let (v, extra) = &results[u];
        if !reported.insert((u, j.function.as_str(), j.q.ob.span)) {
            continue;
        }
        let cex = match (v, extra) {
            (Verdict::Failed, Some(m)) => counterexample(m, &j.q.show, &p),
            _ => None,
        };
        let ob = &j.q.ob;
        match v {
            Verdict::Failed => {
                let mut d = Diagnostic::new(ob.kind.code(), ob.span, ob.msg.clone());
                if let Some(r) = j.q.ret {
                    if ob.kind == Kind::Postcondition {
                        d = d.with_note(format!("on the path that returns at {}", sm.location(r)));
                    }
                }
                d = d.with_note(match &cex {
                    Some(c) => format!("counterexample: {c}"),
                    None => "the solver found a counterexample but reported no values".to_string(),
                });
                out.diags.push(d.with_note(format!("in `{}`", j.function)));
            }
            Verdict::Unknown => {
                let mut d = Diagnostic::new("M0912", ob.span, format!("could not decide: {}", ob.msg))
                    .with_note(format!("the solver gave up within the resource limit ({}); raise it with `--rlimit`, or add an `assert`, invariant or lemma", opts.rlimit));
                if mentions_float(&texts[i]) {
                    d = d.with_note("floating-point obligations are decided bit by bit and can need a much higher limit (try `--rlimit 400000000`)");
                }
                out.diags.push(d.with_note(format!("in `{}`", j.function)));
            }
            Verdict::Error => out.diags.push(
                Diagnostic::new("M0913", ob.span, format!("solver error on: {}", ob.msg)).with_note(extra.clone().unwrap_or_default()),
            ),
            _ => {}
        }
        out.results.push(ObResult { function: j.function.clone(), kind: ob.kind.name(), span: ob.span, verdict: *v, counterexample: cex });
    }
    out
}
