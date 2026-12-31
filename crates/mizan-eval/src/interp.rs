//! Tree-walking reference interpreter. It trusts the checker's annotations and re-checks at
//! run time everything the language promises to check in Checked mode: overflow, bounds,
//! contracts, invariants, refinements and loop measures.
use mizan_check::names::{self, plain};
use crate::coverage::{expr_key, no_else, stmt_key, Coverage};
use crate::profile::{function_name, place, Lane, Profile};
use crate::value::*;
use mizan_check::{CheckOutput, ConvMode, IntKind, Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{SourceMap, Span};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};
use crate::sched::{is_cancel, Sched, Wait, CANCELLED, STOPPED, TASK_KEY};
use std::sync::Arc;

/// Lets values move to the thread of a task. Sound because only the thread holding the
/// scheduler's baton touches interpreter values (see `sched`).
struct AssertSend<T>(T);
// SAFETY: see the type's documentation and the module documentation of `sched`.
unsafe impl<T> Send for AssertSend<T> {}
impl<T> AssertSend<T> {
    fn into_inner(self) -> T {
        self.0
    }
}

/// The type that a function is a method of, and the module it is in.
type Owner = (Option<String>, Option<String>);

/// The output of a program, shared by its tasks so their lines interleave in order. Printing is
/// buffered and never fails itself: the first failed write is kept until `sys.out.flush()` returns
/// it. If the program never asks, `Interp::end_output` reports it.
#[derive(Clone)]
pub(crate) struct SharedOut(Rc<RefCell<Sink>>);

struct Sink {
    to: Box<dyn Write>,
    failed: Option<String>,
    /// Has `flush` returned a failure to the program?
    told: bool,
}

impl SharedOut {
    fn new(to: Box<dyn Write>) -> Self {
        SharedOut(Rc::new(RefCell::new(Sink { to, failed: None, told: false })))
    }

    fn note(s: &mut Sink, r: std::io::Result<()>) {
        if let Err(e) = r {
            // As a native program, which SIGPIPE ends: nobody reads the output any more.
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                std::process::exit(141);
            }
            s.failed.get_or_insert(e.to_string());
        }
    }

    fn print(&self, text: &str, newline: bool) {
        let s = &mut *self.0.borrow_mut();
        let r = s.to.write_all(text.as_bytes()).and_then(|()| if newline { s.to.write_all(b"\n") } else { Ok(()) });
        Self::note(s, r);
    }

    fn write(&self, data: &[u8]) {
        let s = &mut *self.0.borrow_mut();
        let r = s.to.write_all(data);
        Self::note(s, r);
    }

    /// Write what is buffered; the failure of this or an earlier write.
    pub(crate) fn flush(&self) -> Option<String> {
        let s = &mut *self.0.borrow_mut();
        let r = s.to.flush();
        Self::note(s, r);
        s.failed.clone()
    }
}

/// The stack of a task's thread. Unoptimized builds have much larger frames, so they get the main
/// thread's 1 GiB, enough for the 10 000-call depth limit (conformance 241); the memory is only
/// reserved, not committed.
const TASK_STACK: usize = if cfg!(debug_assertions) { 1 << 30 } else { 256 << 20 };

const MAX_DEPTH: usize = 10_000;

#[derive(Debug, Clone)]
pub struct Panic {
    pub message: String,
    pub span: Span,
    pub notes: Vec<String>,
}

/// The note a panic gets when a `drop` block panics while it unwinds (docs/resources.md).
fn unwind_note(q: &Panic, sm: &SourceMap) -> String {
    format!("while unwinding, a `drop` block panicked: {} (at {})", q.message, sm.location(q.span))
}

impl Panic {
    pub fn render(&self, sm: &SourceMap) -> String {
        let mut s = format!("panic: {}\n", self.message);
        s += &mizan_syntax::diag::render_location(sm, self.span);
        for n in &self.notes {
            s += &format!("  = {n}\n");
        }
        s
    }
}

pub enum Ctrl<'a> {
    Break(Value<'a>),
    Continue,
    Return(Value<'a>),
    Panic(Box<Panic>),
}

pub type R<'a, T> = Result<T, Ctrl<'a>>;

#[derive(Clone)]
enum Seg<'a> {
    Field(Rc<str>),
    /// An index or map key; `norm_place` adds the key's order form before the place is used.
    Index(Key<'a>),
}

struct Place<'a> {
    /// The place expression (the key of `Annotations::recheck`).
    id: NodeId,
    slot: usize,
    path: Vec<Seg<'a>>,
}

/// The caller's side of one `inout` argument (or of an `inout self` receiver).
struct InOut<'a> {
    /// Index of the parameter it is passed to.
    param: usize,
    place: Place<'a>,
}

pub struct TestReport {
    pub name: String,
    pub result: Result<(), String>,
}

pub enum LawOutcome {
    Passed(usize),
    Failed(String),
    Skipped(String),
}

pub struct LawReport {
    pub name: String,
    pub outcome: LawOutcome,
}

/// `OldPlan`, with the parameters by position.
#[derive(Default)]
struct OldKept<'a> {
    copies: Vec<usize>,
    values: Vec<&'a Expr>,
}

pub struct Interp<'a> {
    fns: HashMap<&'a str, &'a FnDecl>,
    impls: HashMap<(String, String), HashMap<&'a str, &'a FnDecl>>,
    /// The impl each impl method belongs to (keyed by the method's address), for generic impls.
    impl_of: HashMap<usize, &'a ImplDecl>,
    records: HashMap<&'a str, &'a RecordDecl>,
    aliases: HashMap<&'a str, &'a AliasDecl>,
    actors: HashMap<&'a str, &'a ActorDecl>,
    /// Enum, position and field names of each variant.
    variants: HashMap<&'a str, (&'a str, usize, Vec<Rc<str>>)>,
    /// Values of the constants used so far, shared by the tasks of the program.
    consts: Rc<RefCell<HashMap<&'a str, Value<'a>>>>,
    /// Does any type define its order with an `order_key`?
    order_keys: bool,
    laws: HashMap<(String, String), &'a Law>,
    /// Trait declarations, for the parameter names of methods called on `dyn` values.
    traits: HashMap<&'a str, &'a TraitDecl>,
    tests: Vec<&'a TestDecl>,
    info: &'a CheckOutput,
    sm: &'a SourceMap,
    env: Env<'a>,
    tyenv: Vec<(String, Ty)>,
    depth: usize,
    handler_depth: usize,
    /// The enclosing scope deadline that waits for I/O end at (`ScopeState::io_until`).
    pub(crate) io_until: Option<(Instant, std::time::Duration)>,
    /// Evaluating the argument of `old(...)` in a postcondition.
    in_old: bool,
    /// Memo of `old_params`, by the declaration's address.
    old_uses: HashMap<usize, Rc<OldKept<'a>>>,
    out: SharedOut,
    /// `sys.err`: written through at once, after what `out` has buffered.
    errout: SharedOut,
    args: Vec<String>,
    sched: Arc<Sched>,
    /// This interpreter's task (0 is `main`).
    me: usize,
    /// Rotating first arm of each `select`, for fairness.
    select_turn: HashMap<NodeId, usize>,
    /// Fake and seeded capabilities, shared by the tasks of the program (one runs at a time).
    std: Rc<RefCell<stdlib::StdState>>,
    /// Slots of `env` that own a resource, innermost last (docs/resources.md).
    owned: Vec<usize>,
    /// Counts what runs, for `mizan test --coverage`.
    coverage: Option<Arc<Coverage>>,
    /// The call stack with its times, for `mizan profile`.
    lane: Option<Box<Lane>>,
    /// The names of methods' types and modules, by declaration, for the profile.
    owners: Arc<HashMap<usize, Owner>>,
}

#[path = "stdlib.rs"]
mod stdlib;

#[path = "bytes.rs"]
mod bytes;
#[path = "crypto.rs"]
mod crypto;
#[path = "password.rs"]
mod password;

#[path = "netcall.rs"]
mod netcall;
#[path = "stdin.rs"]
mod stdin;
#[path = "tlscall.rs"]
mod tlscall;

#[path = "ints.rs"]
mod ints;

fn type_key(t: &Ty) -> Option<String> {
    Some(match t {
        Ty::Int => "Int".into(),
        Ty::Sized(k) => k.name().into(),
        Ty::Float => "Float64".into(),
        Ty::Bool => "Bool".into(),
        Ty::Str => "String".into(),
        Ty::Unit => "Unit".into(),
        Ty::Duration => "Duration".into(),
        Ty::List(_) => "List".into(),
        Ty::Map(..) => "Map".into(),
        Ty::Option(_) => "Option".into(),
        Ty::Result(..) => "Result".into(),
        Ty::Named(n, _) => n.clone(),
        _ => return None,
    })
}

fn free_idents(e: &Expr, out: &mut Vec<String>) {
    let push = |n: &str, out: &mut Vec<String>| {
        if !out.iter().any(|x| x == n) {
            out.push(n.to_string())
        }
    };
    match &e.kind {
        ExprKind::Ident(n) => push(n, out),
        ExprKind::Unary(_, x) | ExprKind::Try(x) => free_idents(x, out),
        ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } | ExprKind::Index { recv: a, index: b } => {
            free_idents(a, out);
            free_idents(b, out);
        }
        ExprKind::Call { callee, args, .. } => {
            free_idents(callee, out);
            args.iter().for_each(|a| free_idents(&a.value, out));
        }
        ExprKind::MethodCall { recv, args, .. } => {
            free_idents(recv, out);
            args.iter().for_each(|a| free_idents(&a.value, out));
        }
        ExprKind::Field { recv, .. } => free_idents(recv, out),
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().for_each(|x| free_idents(x, out)),
        ExprKind::If { cond, then, els } => {
            free_idents(cond, out);
            free_idents(then, out);
            if let Some(e) = els {
                free_idents(e, out);
            }
        }
        ExprKind::Quant { iter, .. } => free_idents(iter, out),
        ExprKind::Block(ss) => {
            for s in ss {
                if let StmtKind::Expr(x) = &s.kind {
                    free_idents(x, out)
                }
            }
        }
        _ => {}
    }
}

fn int<'a>(v: &Value<'a>) -> i64 {
    match v {
        Value::Int(n) => *n,
        _ => 0,
    }
}

/// Threads for `par_map`: `MIZAN_THREADS`, else the available cores.
fn par_threads() -> usize {
    std::env::var("MIZAN_THREADS")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1))
}

/// A copy of `v` that shares no `Rc` with anything else (for `par_map` workers). The checker
/// keeps scopes, tasks, channel ends, actors and sockets out of what a `par_map` function uses
/// (M0470), but a closure's environment also holds the names it does not use, such as the
/// scope `s` itself: those become `Unit` in the copy, so no worker can touch their `Rc`.
fn deep<'a>(v: &Value<'a>) -> Value<'a> {
    fn fields<'a>(fs: &[(Rc<str>, Value<'a>)]) -> Vec<(Rc<str>, Value<'a>)> {
        fs.iter().map(|(n, x)| (Rc::from(&**n), deep(x))).collect()
    }
    match v {
        Value::Str(s) => string(&**s),
        Value::Bytes(b) => Value::Bytes(Rc::new((**b).clone())),
        Value::List(l) => Value::List(Rc::new(l.iter().map(deep).collect())),
        Value::Tuple(l) => Value::Tuple(Rc::new(l.iter().map(deep).collect())),
        Value::Map(m) => Value::Map(Rc::new(m.iter().map(|(k, x)| (Key(deep(&k.0), k.1.as_ref().map(|f| Box::new(deep(f)))), deep(x))).collect())),
        Value::Record(r) => Value::Record(Rc::new(Rec { name: Rc::from(&*r.name), fields: fields(&r.fields) })),
        Value::Variant(x) => Value::Variant(Rc::new(Var { idx: x.idx, enum_name: Rc::from(&*x.enum_name), name: Rc::from(&*x.name), fields: fields(&x.fields) })),
        Value::Args(a) => Value::Args(Rc::new((**a).clone())),
        Value::ActorInit(n) => Value::ActorInit(Rc::from(&**n)),
        Value::Dyn(d) => Value::Dyn(Rc::new(DynVal { ty: d.ty.clone(), val: deep(&d.val) })),
        Value::Func(f) => Value::Func(Rc::new(match &**f {
            Func::User { name, targs } => Func::User { name: name.clone(), targs: targs.clone() },
            Func::Method { self_ty, trait_name, name, targs } => {
                Func::Method { self_ty: self_ty.clone(), trait_name: trait_name.clone(), name: name.clone(), targs: targs.clone() }
            }
            Func::Closure { params, body, env, tyenv } => Func::Closure { params, body, env: fields(env), tyenv: tyenv.clone() },
            Func::Static(r) => Func::Static(r.clone()),
        })),
        Value::Scope(_) | Value::Task(_) | Value::Sender(_) | Value::Receiver(_) | Value::Actor(_) | Value::Net(_) => Value::Unit,
        other => other.clone(),
    }
}

fn list_of<'a>(v: &Value<'a>) -> Rc<Vec<Value<'a>>> {
    match v {
        Value::List(l) => l.clone(),
        _ => Rc::new(Vec::new()),
    }
}

fn str_of<'a>(v: &Value<'a>) -> Text {
    match v {
        Value::Str(s) => s.clone(),
        _ => Text::from(""),
    }
}

fn child<'v, 'a>(cur: &'v Value<'a>, seg: &Seg<'a>) -> Result<&'v Value<'a>, String> {
    match (cur, seg) {
        (Value::Record(r), Seg::Field(f)) => r.fields.iter().find(|(n, _)| n == f).map(|(_, v)| v).ok_or_else(|| format!("no field `{f}`")),
        (Value::Tuple(t), Seg::Field(f)) => f.parse::<usize>().ok().and_then(|i| t.get(i)).ok_or_else(|| format!("no tuple field `{f}`")),
        (Value::List(l), Seg::Index(k)) => {
            let i = int(&k.0);
            if i < 0 || i as usize >= l.len() {
                return Err(format!("index {i} is out of bounds for a list of length {}", l.len()));
            }
            Ok(&l[i as usize])
        }
        (Value::Map(m), Seg::Index(k)) => m.get(k).ok_or_else(|| format!("key {} not found in map", show(&k.0, false))),
        _ => Err("invalid place".into()),
    }
}

fn child_mut<'v, 'a>(cur: &'v mut Value<'a>, seg: &Seg<'a>) -> Result<&'v mut Value<'a>, String> {
    match (cur, seg) {
        (Value::Record(r), Seg::Field(f)) => {
            Rc::make_mut(r).fields.iter_mut().find(|(n, _)| n == f).map(|(_, v)| v).ok_or_else(|| format!("no field `{f}`"))
        }
        (Value::Tuple(t), Seg::Field(f)) => {
            let i = f.parse::<usize>().map_err(|_| format!("no tuple field `{f}`"))?;
            Rc::make_mut(t).get_mut(i).ok_or_else(|| format!("no tuple field `{f}`"))
        }
        (Value::List(l), Seg::Index(k)) => {
            let (i, len) = (int(&k.0), l.len());
            if i < 0 || i as usize >= len {
                return Err(format!("index {i} is out of bounds for a list of length {len}"));
            }
            Ok(&mut Rc::make_mut(l)[i as usize])
        }
        (Value::Map(m), Seg::Index(k)) => {
            let shown = show(&k.0, false);
            Rc::make_mut(m).get_mut(k).ok_or_else(|| format!("key {shown} not found in map"))
        }
        _ => Err("invalid place".into()),
    }
}

fn nav<'v, 'a>(mut cur: &'v Value<'a>, path: &[Seg<'a>]) -> Result<&'v Value<'a>, String> {
    for s in path {
        cur = child(cur, s)?;
    }
    Ok(cur)
}

fn nav_mut<'v, 'a>(mut cur: &'v mut Value<'a>, path: &[Seg<'a>]) -> Result<&'v mut Value<'a>, String> {
    for s in path {
        cur = child_mut(cur, s)?;
    }
    Ok(cur)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i64
    }
}

impl<'a> Interp<'a> {
    pub fn new(modules: &'a [Module], info: &'a CheckOutput, sm: &'a SourceMap, out: Box<dyn Write>, args: Vec<String>) -> Self {
        let mut it = Interp {
            fns: HashMap::new(),
            impls: HashMap::new(),
            impl_of: HashMap::new(),
            records: HashMap::new(),
            aliases: HashMap::new(),
            actors: HashMap::new(),
            variants: HashMap::new(),
            consts: Default::default(),
            order_keys: false,
            laws: HashMap::new(),
            traits: HashMap::new(),
            tests: Vec::new(),
            info,
            sm,
            env: Vec::new(),
            tyenv: Vec::new(),
            depth: 0,
            handler_depth: 0,
            io_until: None,
            in_old: false,
            old_uses: HashMap::new(),
            out: SharedOut::new(out),
            errout: SharedOut::new(Box::new(std::io::stderr())),
            args,
            sched: Sched::new(),
            me: 0,
            select_turn: HashMap::new(),
            owned: Vec::new(),
            coverage: None,
            lane: None,
            owners: Default::default(),
            std: Default::default(),
        };
        for m in modules {
            for item in &m.items {
                match &item.kind {
                    ItemKind::Fn(f) => {
                        it.fns.insert(&f.name, f);
                    }
                    ItemKind::Record(r) => {
                        it.records.insert(&r.name, r);
                    }
                    ItemKind::Alias(a) => {
                        it.aliases.insert(&a.name, a);
                    }
                    ItemKind::Actor(a) => {
                        it.actors.insert(&a.name, a);
                    }
                    ItemKind::Enum(e) => {
                        for (i, v) in e.variants.iter().enumerate() {
                            it.variants.insert(&v.name, (&e.name, i, v.fields.iter().map(|f| Rc::from(f.name.as_str())).collect()));
                        }
                    }
                    ItemKind::Trait(t) => {
                        it.traits.insert(&t.name, t);
                        for l in &t.laws {
                            it.laws.insert((t.name.clone(), l.name.clone()), l);
                        }
                    }
                    ItemKind::Test(t) => it.tests.push(t),
                    ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
                    ItemKind::Impl(im) => {
                        let key = match &im.target.kind {
                            TypeKind::Named(n, _) => match n.as_str() {
                                "Float64" => "Float64".to_string(),
                                other => other.to_string(),
                            },
                            _ => continue,
                        };
                        let tn = mizan_check::impl_trait_key(im);
                        it.order_keys |= tn == "Ord" && !im.methods.is_empty();
                        let e = it.impls.entry((tn, key)).or_default();
                        for f in &im.methods {
                            e.insert(&f.name, f);
                        }
                        for f in &im.methods {
                            it.impl_of.insert(f as *const FnDecl as usize, im);
                        }
                    }
                }
            }
        }
        it
    }

    pub fn flush(&mut self) {
        let _ = self.out.flush();
    }

    /// Write to standard error, after everything printed to standard output before.
    pub(crate) fn write_err(&self, data: &[u8]) {
        let _ = self.out.flush();
        self.errout.write(data);
        let _ = self.errout.flush();
    }

    /// Flush the output when the program ends; the failure it was never told about.
    pub fn end_output(&mut self) -> Option<String> {
        let failed = self.out.flush();
        failed.filter(|_| !self.out.0.borrow().told)
    }

    // ===== helpers =====
    fn panic<T>(&self, span: Span, msg: impl Into<String>) -> R<'a, T> {
        Err(Ctrl::Panic(Box::new(Panic { message: msg.into(), span, notes: Vec::new() })))
    }

    fn res(&self, id: NodeId) -> Option<&'a Res> {
        self.info.ann.res.get(&id)
    }

    fn lookup(&self, n: &str) -> Option<usize> {
        self.env.iter().rposition(|(k, _)| &**k == n)
    }

    fn ty_now(&self, t: &Ty) -> Ty {
        t.subst(&self.tyenv)
    }

    fn with_env<T>(&mut self, env: Env<'a>, f: impl FnOnce(&mut Self) -> R<'a, T>) -> R<'a, T> {
        let saved = std::mem::replace(&mut self.env, env);
        let saved_owned = std::mem::take(&mut self.owned);
        let r = f(self);
        self.env = saved;
        self.owned = saved_owned;
        r
    }

    /// Leave a scope that started at `mark`: drop the resources its bindings still own, last
    /// declared first, then forget the bindings. This runs on every exit, a panic included (a
    /// panic unwinds through the scope). A drop that panics while the scope is left normally
    /// starts that unwinding: the remaining drops still run. A drop that panics while a panic
    /// already unwinds is stopped and recorded as a note on the first panic, which goes on.
    fn leave<T>(&mut self, mark: usize, r: R<'a, T>) -> R<'a, T> {
        let mut out = r;
        while let Some(&i) = self.owned.last() {
            if i < mark {
                break;
            }
            self.owned.pop();
            if i >= self.env.len() {
                continue;
            }
            let v = std::mem::replace(&mut self.env[i].1, Value::Unit);
            if let Err(c) = self.drop_value(v) {
                match (&mut out, c) {
                    (Err(Ctrl::Panic(p)), Ctrl::Panic(q)) => p.notes.push(unwind_note(&q, self.sm)),
                    (_, c) => out = Err(c),
                }
            }
        }
        self.env.truncate(mark);
        out
    }

    /// Run the `drop` blocks of the resources inside `v`: a resource record's own block first,
    /// then its fields in reverse declaration order; list elements first to last.
    fn drop_value(&mut self, v: Value<'a>) -> R<'a, ()> {
        match &v {
            Value::Record(r) => {
                if let Some(body) = self.records.get(&*r.name).and_then(|d| d.drop.as_ref()) {
                    let mut env: Env<'a> = vec![("self".into(), v.clone())];
                    env.extend(r.fields.iter().cloned());
                    let saved_ty = std::mem::take(&mut self.tyenv);
                    let res = self.with_env(env, |s| match s.eval(body) {
                        Ok(_) | Err(Ctrl::Return(_)) => Ok(()),
                        Err(c) => Err(c),
                    });
                    self.tyenv = saved_ty;
                    res?;
                }
                for (_, f) in r.fields.iter().rev() {
                    self.drop_value(f.clone())?;
                }
            }
            Value::Variant(x) => {
                for (_, f) in x.fields.iter().rev() {
                    self.drop_value(f.clone())?;
                }
            }
            Value::Tuple(xs) => {
                for x in xs.iter().rev() {
                    self.drop_value(x.clone())?;
                }
            }
            Value::List(xs) => {
                for x in xs.iter() {
                    self.drop_value(x.clone())?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Mark the slot just pushed for binding `p` as an owner when the checker says it owns a
    /// resource.
    fn own_pat(&mut self, p: &Pattern) {
        if self.info.ann.own.owners.contains(&p.id) {
            self.owned.push(self.env.len() - 1);
        }
    }

    /// A failed contract: the expression text and the values of its free variables.
    fn contract_failure(&self, what: &str, e: &Expr, span: Span) -> Ctrl<'a> {
        let text = self.sm.snippet(e.span);
        let mut names = Vec::new();
        free_idents(e, &mut names);
        let vals: Vec<String> =
            names.iter().filter_map(|n| self.lookup(n).map(|i| format!("{n} = {}", show(&self.env[i].1, false)))).collect();
        let mut notes = Vec::new();
        if !vals.is_empty() {
            notes.push(format!("where {}", vals.join(", ")));
        }
        Ctrl::Panic(Box::new(Panic { message: format!("{what} `{text}`"), span, notes }))
    }

    fn eval_bool(&mut self, e: &'a Expr) -> R<'a, bool> {
        Ok(matches!(self.eval(e)?, Value::Bool(true)))
    }

    fn deadline_check(&self, st: &Rc<RefCell<ScopeState<'a>>>, span: Span) -> R<'a, ()> {
        let s = st.borrow();
        if s.closed {
            return self.panic(span, "this scope has already ended");
        }
        if let Some(d) = s.deadline {
            if s.start.elapsed() > d {
                return self.panic(span, format!("scope deadline of {} exceeded", show(&Value::Duration(d.as_millis() as i64), true)));
            }
        }
        Ok(())
    }

    // ===== calls =====
    fn find_impl(&self, self_ty: &Ty, trait_name: &Option<String>, name: &str) -> Option<&'a FnDecl> {
        let tn = trait_name.clone().unwrap_or_default();
        let mut t = self_ty.clone();
        for _ in 0..32 {
            let key = type_key(&t)?;
            if let Some(f) = self.impls.get(&(tn.clone(), key.clone())).and_then(|m| m.get(name)) {
                return Some(f);
            }
            t = self.info.refined.get(&key)?.clone();
        }
        None
    }

    /// Call `d`. `finals` receives, also when the call panics, the values left in the variables
    /// of `prefix` (actor state) and then in the `inout` parameters, in order.
    fn call_decl(
        &mut self,
        d: &'a FnDecl,
        tyenv: Vec<(String, Ty)>,
        prefix: Env<'a>,
        vals: Vec<Value<'a>>,
        call_span: Span,
        finals: &mut Vec<Value<'a>>,
    ) -> R<'a, Value<'a>> {
        if self.depth >= MAX_DEPTH {
            finals.extend(prefix.into_iter().map(|(_, v)| v));
            finals.extend(d.params.iter().zip(vals).filter(|(p, _)| p.inout).map(|(_, v)| v));
            return self.panic(call_span, format!("call depth limit of {MAX_DEPTH} exceeded (unbounded recursion?)"));
        }
        let mut env = prefix;
        let np = env.len();
        for (p, v) in d.params.iter().zip(vals) {
            env.push((Rc::from(p.name.as_str()), v));
        }
        let n = env.len();
        let old = self.old_kept(d);
        let saved_ty = std::mem::replace(&mut self.tyenv, tyenv);
        let saved_old = std::mem::replace(&mut self.in_old, false);
        // A built-in written in Mizan does not count towards the call depth.
        let core = d.name.starts_with(mizan_check::CORE_PREFIX);
        self.depth += usize::from(!core);
        if let Some(l) = self.lane.as_mut().filter(|_| !core) {
            let key = d as *const FnDecl as usize;
            let (owner, module) = self.owners.get(&key).map_or((None, None), |(o, m)| (o.as_deref(), m.as_deref()));
            l.enter(key, || function_name(d, owner, module, self.sm));
        }
        let r = self.with_env(env, |s| {
            for (i, p) in d.params.iter().enumerate() {
                if p.sink && s.info.ann.own.owner_params.contains(&p.span) {
                    s.owned.push(n - d.params.len() + i);
                }
            }
            // Owned `sink` parameters drop when the call ends, also when it panics.
            let r = (|| -> R<'a, Value<'a>> {
            for req in &d.requires {
                if !s.eval_bool(req)? {
                    let mut c = s.contract_failure("precondition failed:", req, call_span);
                    if let Ctrl::Panic(p) = &mut c {
                        p.notes.push(format!("the caller of `{}` must ensure it (declared at {})", plain(&d.name), s.sm.location(req.span)));
                    }
                    return Err(c);
                }
            }
            for &i in &old.copies {
                let v = s.env[np + i].1.clone();
                s.env.push((Rc::from(format!("old${}", d.params[i].name).as_str()), v));
            }
            for &call in &old.values {
                if let ExprKind::Call { args, .. } = &call.kind {
                    let v = s.eval(&args[0].value)?;
                    s.env.push((Rc::from(format!("old@{:?}", call.id).as_str()), v));
                }
            }
            // `std.password`'s memory loop runs as compiled code (password.rs).
            let v = if d.name.ends_with("pw_fill") && s.sm.location(d.span).starts_with("<std.password>") {
                let count = |v: &Value<'a>| match v {
                    Value::Int(n) => *n,
                    _ => 0,
                };
                let (passes, lanes) = (count(&s.env[n - 2].1), count(&s.env[n - 1].1));
                let done = match &mut s.env[n - 3].1 {
                    Value::List(words) => password::fill_list(Rc::make_mut(words).as_mut_slice(), passes, lanes),
                    _ => false,
                };
                if !done {
                    return s.panic(call_span, "internal error: bad call of `pw_fill`".to_string());
                }
                Value::Unit
            } else if d.foreign.is_some() {
                let args: Vec<Value<'a>> = s.env[n - d.params.len()..n].iter().map(|(_, v)| v.clone()).collect();
                match crate::ffi::call(d, &args) {
                    Ok(v) => v,
                    Err(m) => return s.panic(call_span, m),
                }
            } else {
                let body = d.body.as_ref().expect("function body");
                match s.eval(body) {
                    Ok(v) | Err(Ctrl::Return(v)) => v,
                    Err(e) => return Err(e),
                }
            };
            if !d.ensures.is_empty() {
                s.env.push(("result".into(), v.clone()));
                for en in &d.ensures {
                    if !s.eval_bool(en)? {
                        let mut c = s.contract_failure("postcondition failed:", en, en.span);
                        if let Ctrl::Panic(p) = &mut c {
                            p.notes.push(format!("`{}` broke its own guarantee", plain(&d.name)));
                        }
                        return Err(c);
                    }
                }
                s.env.pop();
            }
            Ok(v)
            })();
            for i in (0..n).filter(|&i| i < np || d.params[i - np].inout) {
                finals.push(std::mem::replace(&mut s.env[i].1, Value::Unit));
            }
            s.leave(0, r)
        });
        self.depth -= usize::from(!core);
        if let Some(l) = self.lane.as_mut().filter(|_| !core) {
            l.leave();
        }
        self.in_old = saved_old;
        self.tyenv = saved_ty;
        match r {
            // A panic inside a built-in written in Mizan is the caller's.
            Err(Ctrl::Panic(mut p)) if core && d.body.as_ref().is_some_and(|b| b.span.file == p.span.file) => {
                p.span = call_span;
                Err(Ctrl::Panic(p))
            }
            r => r,
        }
    }

    fn generic_env(&self, d: &FnDecl, targs: &[Ty], self_ty: Option<&Ty>) -> Vec<(String, Ty)> {
        let mut env: Vec<(String, Ty)> = Vec::new();
        if let Some(t) = self_ty {
            env.push(("Self".into(), self.ty_now(t)));
            if let Some(im) = self.impl_of.get(&(d as *const FnDecl as usize)).filter(|im| !im.generics.is_empty()) {
                let gn: Vec<String> = im.generics.iter().map(|g| g.name.clone()).collect();
                mizan_check::bind_type_expr(&im.target, &self.ty_now(t), &gn, &mut env);
            }
        }
        for (g, t) in d.generics.iter().zip(targs) {
            env.push((g.name.clone(), self.ty_now(t)));
        }
        env
    }

    /// What the `old(...)`s of `d` need from its entry.
    fn old_kept(&mut self, d: &'a FnDecl) -> Rc<OldKept<'a>> {
        if !d.params.iter().any(|p| p.inout) {
            return Rc::default();
        }
        let (info, records) = (self.info, &self.records);
        let e = self.old_uses.entry(d as *const FnDecl as usize).or_insert_with(|| {
            let plan = info.old_plan(d, &|n| records.contains_key(n));
            let copies = (0..d.params.len()).filter(|&i| plan.copies.contains(d.params[i].name.as_str())).collect();
            Rc::new(OldKept { copies, values: plan.values })
        });
        e.clone()
    }

    /// Evaluate arguments in written order and arrange them in parameter order. The value of an
    /// `inout` argument is only read by `call_inout`, when all of them have been evaluated; until
    /// then its slot holds `Unit`.
    fn eval_args(&mut self, params: &'a [Param], args: &'a [Arg]) -> R<'a, (Vec<Value<'a>>, Vec<InOut<'a>>)> {
        let mut slots: Vec<Option<Value<'a>>> = vec![None; params.len().max(args.len())];
        let mut places = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let pi = match &a.name {
                Some((n, _)) => params.iter().position(|p| p.name == *n).unwrap_or(i),
                None => i,
            };
            if a.inout {
                places.push(InOut { param: pi, place: self.eval_place(&a.value)? });
            } else {
                slots[pi] = Some(self.eval(&a.value)?);
            }
        }
        places.sort_by_key(|p| p.param);
        Ok((slots.into_iter().map(|s| s.unwrap_or(Value::Unit)).collect(), places))
    }

    /// Call `d` with `places` lent to its `inout` parameters (`vals` holds the other arguments).
    /// Each value is moved out of its place for the call, so that the callee holds the only
    /// reference to it and changes it in place, and moved back when the call returns or panics:
    /// whoever owns a resource then drops the value the callee left. Nothing reads the places in
    /// between: the callee has its own environment, and the checker keeps the places of one call
    /// apart (different variables, or different fields of one). `dyn_recv`: the receiver's place holds a `dyn` value, and the
    /// callee takes the value inside.
    fn call_inout(&mut self, d: &'a FnDecl, tyenv: Vec<(String, Ty)>, vals: Vec<Value<'a>>, places: Vec<InOut<'a>>, dyn_recv: bool, e: &'a Expr) -> R<'a, Value<'a>> {
        self.lend(places, vals, dyn_recv, e, |s, vals, finals| s.call_decl(d, tyenv, Vec::new(), vals, e.span, finals))
    }

    /// Lend `places` to a call, which leaves in its last argument what each holds at the end.
    fn lend(
        &mut self,
        mut places: Vec<InOut<'a>>,
        mut vals: Vec<Value<'a>>,
        dyn_recv: bool,
        e: &'a Expr,
        call: impl FnOnce(&mut Self, Vec<Value<'a>>, &mut Vec<Value<'a>>) -> R<'a, Value<'a>>,
    ) -> R<'a, Value<'a>> {
        let span = e.span;
        for io in &mut places {
            self.norm_place(&mut io.place, span)?;
        }
        for io in &places {
            if let Err(m) = nav(&self.env[io.place.slot].1, &io.place.path) {
                return self.panic(span, m);
            }
        }
        let mut dyn_ty = None;
        for io in &places {
            let Ok(at) = nav_mut(&mut self.env[io.place.slot].1, &io.place.path) else { continue };
            let mut v = std::mem::replace(at, Value::Unit);
            if let (true, 0, Value::Dyn(b)) = (dyn_recv, io.param, &v) {
                let b = b.clone();
                drop(v);
                let b = Rc::try_unwrap(b).unwrap_or_else(|b| DynVal { ty: b.ty.clone(), val: b.val.clone() });
                dyn_ty = Some(b.ty);
                v = b.val;
            }
            vals[io.param] = v;
        }
        let mut finals = Vec::new();
        let r = call(self, vals, &mut finals);
        for (io, v) in places.iter().zip(finals) {
            let v = match dyn_ty.take() {
                Some(ty) if io.param == 0 => Value::Dyn(Rc::new(DynVal { ty, val: v })),
                _ => v,
            };
            if let Ok(at) = nav_mut(&mut self.env[io.place.slot].1, &io.place.path) {
                *at = v;
            }
        }
        let places: Vec<&Place<'a>> = places.iter().map(|io| &io.place).collect();
        self.recheck_call(e.id, &places, r?, span)
    }

    fn call_user(&mut self, name: &str, targs: &[Ty], args: &'a [Arg], e: &'a Expr) -> R<'a, Value<'a>> {
        let d = self.fns[name];
        if mizan_check::is_const(d) {
            if let Some(v) = self.consts.borrow().get(name) {
                return Ok(v.clone());
            }
            let v = self.call_decl(d, Vec::new(), Vec::new(), Vec::new(), e.span, &mut Vec::new())?;
            self.consts.borrow_mut().insert(d.name.as_str(), v.clone());
            return Ok(v);
        }
        let tyenv = self.generic_env(d, targs, None);
        let (vals, places) = self.eval_args(&d.params, args)?;
        self.call_inout(d, tyenv, vals, places, false, e)
    }

    /// Call method `name` of trait `tr` on the `dyn` value that is argument 0: the impl of the
    /// concrete type behind it. The arguments were placed by the trait's parameter names, which
    /// the checker used.
    fn call_dyn(&mut self, tr: &str, name: &str, targs: &[Ty], mut vals: Vec<Value<'a>>, mut places: Vec<InOut<'a>>, e: &'a Expr) -> R<'a, Value<'a>> {
        let span = e.span;
        let lent = places.first().is_some_and(|p| p.param == 0);
        let st = if lent {
            self.norm_place(&mut places[0].place, span)?;
            match nav(&self.env[places[0].place.slot].1, &places[0].place.path) {
                Ok(Value::Dyn(b)) => b.ty.clone(),
                Ok(_) => return self.panic(span, "internal error: not a dyn value"),
                Err(m) => return self.panic(span, m),
            }
        } else {
            let (st, inner) = self.undyn(std::mem::replace(&mut vals[0], Value::Unit), span)?;
            vals[0] = inner;
            st
        };
        let d = self.method_decl(&st, &Some(tr.to_string()), name, span)?;
        let tyenv = self.generic_env(d, targs, Some(&st));
        self.call_inout(d, tyenv, vals, places, lent, e)
    }

    /// Evaluate the receiver and the arguments of a method call and arrange them in parameter
    /// order, the receiver first.
    fn eval_method_args(&mut self, e: &'a Expr, params: &'a [Param], recv: &'a Expr, args: &'a [Arg]) -> R<'a, (Vec<Value<'a>>, Vec<InOut<'a>>)> {
        let lent = params.first().is_some_and(|p| p.inout) || self.info.ann.inout_self.contains(&e.id);
        let place = if lent { Some(InOut { param: 0, place: self.eval_place(recv)? }) } else { None };
        let sv = if lent { Value::Unit } else { self.eval(recv)? };
        let (mut vals, mut places) = self.eval_args(&params[1..], args)?;
        places.iter_mut().for_each(|p| p.param += 1);
        vals.insert(0, sv);
        places.splice(0..0, place);
        Ok((vals, places))
    }

    fn trait_method(&self, tr: &str, name: &str, span: Span) -> R<'a, &'a FnDecl> {
        match self.traits.get(tr).and_then(|t| t.methods.iter().find(|m| m.name == name)) {
            Some(d) => Ok(d),
            None => self.panic(span, format!("internal error: trait `{tr}` has no method `{name}`")),
        }
    }

    fn method_decl(&self, self_ty: &Ty, trait_name: &Option<String>, name: &str, span: Span) -> R<'a, &'a FnDecl> {
        let st = self.ty_now(self_ty);
        match self.find_impl(&st, trait_name, name) {
            Some(d) => Ok(d),
            None => self.panic(span, format!("internal error: no implementation of `{name}` for `{st}`")),
        }
    }

    /// Call the function value `f` with `args`, lending the places of the `inout` ones.
    fn call_value_args(&mut self, f: &Value<'a>, args: &'a [Arg], e: &'a Expr) -> R<'a, Value<'a>> {
        let mut vals = Vec::with_capacity(args.len());
        let mut places = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if a.inout {
                places.push(InOut { param: i, place: self.eval_place(&a.value)? });
                vals.push(Value::Unit);
            } else {
                vals.push(self.eval(&a.value)?);
            }
        }
        if places.is_empty() {
            return self.call_value(f, vals, e.span);
        }
        self.lend(places, vals, false, e, |s, vals, finals| s.apply(f, vals, e.span, finals))
    }

    pub fn call_value(&mut self, f: &Value<'a>, vals: Vec<Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        self.apply(f, vals, span, &mut Vec::new())
    }

    /// `call_value`, leaving in `finals` what the `inout` parameters hold at the end, in order.
    fn apply(&mut self, f: &Value<'a>, vals: Vec<Value<'a>>, span: Span, finals: &mut Vec<Value<'a>>) -> R<'a, Value<'a>> {
        let Value::Func(func) = f else { return self.panic(span, "internal error: not a function") };
        match &**func {
            Func::User { name, targs } => {
                let d = self.fns[name.as_str()];
                let tyenv = self.generic_env(d, targs, None);
                self.call_decl(d, tyenv, Vec::new(), vals, span, finals)
            }
            Func::Method { self_ty: Ty::Dyn(_), trait_name, name, targs } => {
                let mut vals = vals;
                let (st, inner) = self.undyn(vals.remove(0), span)?;
                vals.insert(0, inner);
                let d = self.method_decl(&st, trait_name, name, span)?;
                let tyenv = self.generic_env(d, targs, Some(&st));
                self.call_decl(d, tyenv, Vec::new(), vals, span, finals)
            }
            Func::Method { self_ty, trait_name, name, targs } => {
                let d = self.method_decl(self_ty, trait_name, name, span)?;
                let tyenv = self.generic_env(d, targs, Some(self_ty));
                self.call_decl(d, tyenv, Vec::new(), vals, span, finals)
            }
            Func::Closure { params, body, env, tyenv } => {
                if self.depth >= MAX_DEPTH {
                    return self.panic(span, format!("call depth limit of {MAX_DEPTH} exceeded (unbounded recursion?)"));
                }
                let mut env = env.clone();
                let caps: Vec<usize> = match self.info.ann.own.move_caps.get(&body.id) {
                    Some(ns) => ns.iter().filter_map(|n| env.iter().rposition(|(k, _)| &**k == n.as_str())).collect(),
                    None => Vec::new(),
                };
                let first = env.len();
                for (p, v) in params.iter().zip(vals) {
                    env.push((Rc::from(p.name.as_str()), v));
                }
                let saved_ty = std::mem::replace(&mut self.tyenv, tyenv.clone());
                self.depth += 1;
                if let Some(l) = &mut self.lane {
                    l.enter(&**body as *const Expr as usize, || format!("closure {}", place(body.span, self.sm)));
                }
                let r = self.with_env(env, |s| {
                    s.owned = caps;
                    let r = match s.eval(body) {
                        Ok(v) | Err(Ctrl::Return(v)) => Ok(v),
                        Err(e) => Err(e),
                    };
                    // What the `inout` parameters hold goes back, also after a panic.
                    for (i, p) in params.iter().enumerate() {
                        if p.inout {
                            finals.push(std::mem::replace(&mut s.env[first + i].1, Value::Unit));
                        }
                    }
                    s.leave(0, r)
                });
                self.depth -= 1;
                if let Some(l) = &mut self.lane {
                    l.leave();
                }
                self.tyenv = saved_ty;
                r
            }
            Func::Static(res) => self.static_builtin(res, vals, span),
        }
    }

    fn static_builtin(&mut self, res: &Res, vals: Vec<Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        let arg = vals.into_iter().next().unwrap_or(Value::Unit);
        match res {
            Res::Check { alias, targs } => {
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                Ok(match self.refine_ok(alias, &targs, &arg, span)? {
                    Ok(()) => ok(arg),
                    Err(m) => err(string(m)),
                })
            }
            Res::Parse { alias } => {
                let s = str_of(&arg);
                match s.parse::<i64>() {
                    Err(_) => Ok(err(string(format!("invalid integer: \"{s}\"")))),
                    Ok(n) => match alias {
                        None => Ok(ok(Value::Int(n))),
                        Some(a) => Ok(match self.refine_ok(a, &[], &Value::Int(n), span)? {
                            Ok(()) => ok(Value::Int(n)),
                            Err(m) => err(string(m)),
                        }),
                    },
                }
            }
            Res::From => Ok(arg),
            Res::IntConv { to, mode } => self.int_conv(*to, *mode, &arg, span),
            Res::IntParse(k) => Ok(Self::sized_parse(*k, &str_of(&arg))),
            Res::MapEmpty => Ok(Value::Map(Rc::new(BTreeMap::new()))),
            Res::ListEmpty => Ok(Value::List(Rc::new(Vec::new()))),
            Res::ArgsFrom => Ok(Value::Args(Rc::new(list_of(&arg).iter().map(|v| str_of(v).to_string()).collect()))),
            _ => self.panic(span, "internal error: unsupported static function"),
        }
    }

    /// Does `v` satisfy refinement `alias` (and every refinement it is built on)?
    fn refine_ok(&mut self, alias: &str, targs: &[Ty], v: &Value<'a>, _span: Span) -> R<'a, Result<(), String>> {
        let Some(decl) = self.aliases.get(alias).copied() else { return Ok(Ok(())) };
        if let Some(Ty::Named(base, _)) = self.info.refined.get(alias) {
            if self.info.refined.contains_key(base) {
                let base = base.clone();
                if let Err(m) = self.refine_ok(&base, &[], v, _span)? {
                    return Ok(Err(m));
                }
            }
        }
        let AliasKind::Refined { lo, hi, pred, .. } = &decl.kind else { return Ok(Ok(())) };
        if let Value::Int(n) = v {
            if lo.is_some_and(|l| *n < l) || hi.is_some_and(|h| *n > h) {
                let r = format!("{}..{}", lo.map(|l| l.to_string()).unwrap_or_default(), hi.map(|h| format!("={h}")).unwrap_or_default());
                return Ok(Err(format!("{n} is outside the range of {} ({r})", plain(alias))));
            }
        }
        if let Some(p) = pred {
            let tyenv: Vec<(String, Ty)> = decl.generics.iter().map(|g| g.name.clone()).zip(targs.iter().cloned()).collect();
            let saved = std::mem::replace(&mut self.tyenv, tyenv);
            let r = self.with_env(vec![("it".into(), v.clone())], |s| s.eval_bool(p));
            self.tyenv = saved;
            if !r? {
                return Ok(Err(format!("{} does not satisfy `{}` required by {}", show(v, false), self.sm.snippet(p.span), plain(alias))));
            }
        }
        Ok(Ok(()))
    }

    fn check_invariants(&mut self, rec: &Rec<'a>, span: Span) -> R<'a, ()> {
        let Some(decl) = self.records.get(&*rec.name).copied() else { return Ok(()) };
        if decl.invariants.is_empty() {
            return Ok(());
        }
        let env: Env<'a> = rec.fields.clone();
        self.with_env(env, |s| {
            for inv in &decl.invariants {
                if !s.eval_bool(inv)? {
                    return Err(s.contract_failure(&format!("invariant of `{}` violated:", plain(&decl.name)), inv, span));
                }
            }
            Ok(())
        })
    }

    fn construct_record(&mut self, name: &str, args: &'a [Arg], span: Span) -> R<'a, Value<'a>> {
        let decl = self.records[name];
        let mut vals: Vec<Option<Value<'a>>> = vec![None; decl.fields.len()];
        for a in args {
            let n = a.name.as_ref().map(|n| n.0.as_str()).unwrap_or("");
            let i = decl.fields.iter().position(|f| f.name == n).unwrap_or(0);
            vals[i] = Some(self.eval(&a.value)?);
        }
        let fields = decl.fields.iter().zip(vals).map(|(f, v)| (Rc::from(f.name.as_str()), v.unwrap_or(Value::Unit))).collect();
        let rec = Rec { name: name.into(), fields };
        self.check_invariants(&rec, span)?;
        Ok(Value::Record(Rc::new(rec)))
    }

    fn construct_variant(&mut self, enum_name: &str, vname: &str, args: &'a [Arg]) -> R<'a, Value<'a>> {
        if matches!(enum_name, "Option" | "Result") {
            let v = self.eval(&args[0].value)?;
            let f = if vname == "Err" { "error" } else { "value" };
            return Ok(variant(enum_name, vname, vec![(f.into(), v)]));
        }
        let (idx, names) = self.variants.get(vname).map(|v| (v.1, v.2.clone())).unwrap_or_default();
        let mut vals: Vec<Option<Value<'a>>> = vec![None; names.len()];
        for a in args {
            let n = a.name.as_ref().map(|n| n.0.as_str()).unwrap_or("");
            let i = names.iter().position(|f| &**f == n).unwrap_or(0);
            vals[i] = Some(self.eval(&a.value)?);
        }
        let fields = names.into_iter().zip(vals).map(|(n, v)| (n, v.unwrap_or(Value::Unit))).collect();
        Ok(variant_at(enum_name, vname, idx, fields))
    }

    /// The value of a variant without fields.
    fn unit_variant(&self, enum_name: &str, vname: &str) -> Value<'a> {
        match self.variants.get(vname) {
            Some((e, idx, _)) if *e == enum_name => variant_at(enum_name, vname, *idx, vec![]),
            _ => variant(enum_name, vname, vec![]),
        }
    }

    // ===== order =====
    /// `v` with every value whose type defines an `order_key` replaced by its key, so that
    /// `cmp_values` gives the order of `v`'s type. The C runtime's `mz_order_form` does the same at
    /// the same points, so a key that panics does so at the same moment in every backend.
    fn order_form(&mut self, v: &Value<'a>, span: Span) -> R<'a, Value<'a>> {
        if !self.order_keys {
            return Ok(v.clone());
        }
        Ok(match v {
            Value::List(l) => Value::List(Rc::new(l.iter().map(|x| self.order_form(x, span)).collect::<R<'a, _>>()?)),
            Value::Tuple(l) => Value::Tuple(Rc::new(l.iter().map(|x| self.order_form(x, span)).collect::<R<'a, _>>()?)),
            Value::Map(m) => {
                let mut out = Vec::with_capacity(m.len() * 2);
                for (k, x) in m.iter() {
                    out.push(self.order_form(&k.0, span)?);
                    out.push(self.order_form(x, span)?);
                }
                Value::List(Rc::new(out))
            }
            Value::Record(r) => {
                if let Some(k) = self.order_key(&r.name, v, span)? {
                    return Ok(k);
                }
                let mut r = (**r).clone();
                for f in &mut r.fields {
                    f.1 = self.order_form(&f.1, span)?;
                }
                Value::Record(Rc::new(r))
            }
            Value::Variant(x) => {
                if let Some(k) = self.order_key(&x.enum_name, v, span)? {
                    return Ok(k);
                }
                let mut x = (**x).clone();
                for f in &mut x.fields {
                    f.1 = self.order_form(&f.1, span)?;
                }
                Value::Variant(Rc::new(x))
            }
            _ => v.clone(),
        })
    }

    fn order_key(&mut self, ty: &str, v: &Value<'a>, span: Span) -> R<'a, Option<Value<'a>>> {
        let Some(d) = self.impls.get(&("Ord".to_string(), ty.to_string())).and_then(|m| m.get("order_key")).copied() else { return Ok(None) };
        let tyenv = self.generic_env(d, &[], Some(&Ty::named(ty)));
        let k = self.call_decl(d, tyenv, Vec::new(), vec![v.clone()], span, &mut Vec::new())?;
        self.order_form(&k, span).map(Some)
    }

    /// `v` as a map key.
    fn key(&mut self, v: Value<'a>, span: Span) -> R<'a, Key<'a>> {
        let form = if self.order_keys { Some(Box::new(self.order_form(&v, span)?)) } else { None };
        Ok(Key(v, form))
    }

    /// A map holding `items`; of equal keys, the first key and the last value stay.
    fn map_of(&mut self, items: Vec<(Value<'a>, Value<'a>)>, span: Span) -> R<'a, Value<'a>> {
        let mut m = BTreeMap::new();
        for (k, v) in items {
            m.insert(self.key(k, span)?, v);
        }
        Ok(Value::Map(Rc::new(m)))
    }

    fn compare(&mut self, a: &Value<'a>, b: &Value<'a>, span: Span) -> R<'a, std::cmp::Ordering> {
        if !self.order_keys {
            return Ok(cmp_values(a, b));
        }
        let (a, b) = (self.order_form(a, span)?, self.order_form(b, span)?);
        Ok(cmp_values(&a, &b))
    }

    /// Give the map keys in the path of `p` their order forms. Done once per place, when the
    /// operands have been evaluated and before the place is read or changed.
    fn norm_place(&mut self, p: &mut Place<'a>, span: Span) -> R<'a, ()> {
        if self.order_keys {
            for s in &mut p.path {
                if let Seg::Index(k) = s {
                    if k.1.is_none() {
                        *k = self.key(k.0.clone(), span)?;
                    }
                }
            }
        }
        Ok(())
    }

    // ===== places =====
    fn eval_place(&mut self, e: &'a Expr) -> R<'a, Place<'a>> {
        match &e.kind {
            ExprKind::Ident(n) => match self.lookup(n) {
                Some(slot) => Ok(Place { id: e.id, slot, path: Vec::new() }),
                None => self.panic(e.span, format!("internal error: unbound variable `{n}`")),
            },
            ExprKind::Field { recv, name, .. } => {
                let mut p = self.eval_place(recv)?;
                p.id = e.id;
                if self.res(e.id) != Some(&Res::Unwrap) {
                    p.path.push(Seg::Field(name.as_str().into()));
                }
                Ok(p)
            }
            ExprKind::Index { recv, index } => {
                let mut p = self.eval_place(recv)?;
                let k = self.eval(index)?;
                p.id = e.id;
                p.path.push(Seg::Index(Key(k, None)));
                Ok(p)
            }
            _ => self.panic(e.span, "internal error: not a place"),
        }
    }

    fn place_get(&mut self, p: &Place<'a>, span: Span) -> R<'a, Value<'a>> {
        // A byte of `Bytes` is not a stored `Value`, so `nav` cannot borrow it.
        if let Some((Seg::Index(k), parent)) = p.path.split_last() {
            if let Ok(Value::Bytes(b)) = nav(&self.env[p.slot].1, parent) {
                return self.byte_at(b, int(&k.0), span);
            }
        }
        match nav(&self.env[p.slot].1, &p.path) {
            Ok(v) => Ok(v.clone()),
            Err(m) => self.panic(span, m),
        }
    }

    /// After a change of the place `p`: check the invariants of the records around it and the
    /// refinements of its parts (`Annotations::recheck`), innermost first.
    fn recheck_path(&mut self, p: &Place<'a>, span: Span) -> R<'a, ()> {
        let info = self.info;
        let parts = if info.ann.recheck.is_empty() { None } else { info.ann.recheck.get(&p.id) }.map_or(&[][..], |v| v);
        for k in (0..=p.path.len()).rev() {
            if k < p.path.len() {
                let v = nav(&self.env[p.slot].1, &p.path[..k]).ok().cloned();
                if let Some(Value::Record(r)) = v {
                    self.check_invariants(&r, span)?;
                }
            }
            for (_, t) in parts.iter().filter(|(d, _)| *d == k) {
                let Ty::Named(alias, targs) = self.ty_now(t) else { continue };
                if !info.refined.contains_key(&alias) {
                    continue;
                }
                let Ok(v) = nav(&self.env[p.slot].1, &p.path[..k]).cloned() else { continue };
                if let Err(m) = self.refine_ok(&alias, &targs, &v, span)? {
                    return self.panic(span, format!("refinement violated: {m}"));
                }
            }
        }
        Ok(())
    }

    /// The checks after the call `e` changed `places` and returned `v`. When one panics, nobody
    /// owns the result yet, so a resource in it drops here, first.
    fn recheck_call(&mut self, id: NodeId, places: &[&Place<'a>], v: Value<'a>, span: Span) -> R<'a, Value<'a>> {
        for p in places {
            if let Err(c) = self.recheck_path(p, span) {
                let mark = self.env.len();
                if self.info.ann.own.results.contains(&id) {
                    self.env.push((Rc::from("result"), v));
                    self.owned.push(mark);
                }
                return self.leave(mark, Err(c));
            }
        }
        Ok(v)
    }

    fn place_set(&mut self, p: &Place<'a>, v: Value<'a>, span: Span) -> R<'a, ()> {
        let Some((last, parent)) = p.path.split_last() else {
            self.env[p.slot].1 = v;
            return self.recheck_path(p, span);
        };
        let r: Result<(), String> = (|| {
            let par = nav_mut(&mut self.env[p.slot].1, parent)?;
            match (par, last) {
                (Value::Map(m), Seg::Index(k)) => {
                    Rc::make_mut(m).insert(k.clone(), v);
                    Ok(())
                }
                (Value::Bytes(b), Seg::Index(k)) => bytes::set_byte(b, int(&k.0), int(&v)),
                (par, seg) => {
                    *child_mut(par, seg)? = v;
                    Ok(())
                }
            }
        })();
        if let Err(m) = r {
            return self.panic(span, m);
        }
        self.recheck_path(p, span)
    }

    // ===== expressions =====
    /// Count what runs from now on in `c`.
    pub fn set_coverage(&mut self, c: Arc<Coverage>) {
        self.coverage = Some(c);
    }

    /// Time the calls from now on for `profile`, until the interpreter is dropped. `modules` are
    /// those of the program, which name the functions.
    pub fn set_profile(&mut self, profile: &Profile, modules: &'a [Module]) {
        let mut owners = HashMap::new();
        for m in modules {
            let module = m.name.as_ref().map(|n| n.join("."));
            for it in &m.items {
                let (fns, owner): (&[FnDecl], Option<String>) = match &it.kind {
                    ItemKind::Fn(f) => (std::slice::from_ref(f), None),
                    ItemKind::Impl(im) => (&im.methods, Some(mizan_check::type_expr_text(&im.target))),
                    ItemKind::Trait(t) => (&t.methods, Some(t.name.clone())),
                    ItemKind::Actor(a) => (&a.handlers, Some(a.name.clone())),
                    _ => continue,
                };
                for f in fns {
                    owners.insert(f as *const FnDecl as usize, (owner.clone(), module.clone()));
                }
            }
        }
        self.owners = Arc::new(owners);
        let mut lane = Lane::new(profile.clone());
        lane.resume();
        self.lane = Some(Box::new(lane));
    }

    /// Run `f`, which waits for something or for another task: the time is not this task's.
    pub(crate) fn parked<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        if let Some(l) = &mut self.lane {
            l.pause();
        }
        let r = f(self);
        if let Some(l) = &mut self.lane {
            l.resume();
        }
        r
    }

    pub fn eval(&mut self, e: &'a Expr) -> R<'a, Value<'a>> {
        if let Some(c) = &self.coverage {
            c.hit(expr_key(e));
        }
        let v = self.eval_kind(e)?;
        if let Some(Ty::Named(alias, targs)) = self.info.ann.narrow.get(&e.id) {
            if let Err(m) = self.refine_ok(alias, targs, &v, e.span)? {
                return self.panic(e.span, format!("refinement violated: {m}"));
            }
        }
        if let Some((_, t)) = self.info.ann.dyn_coerce.get(&e.id) {
            return Ok(Value::Dyn(Rc::new(DynVal { ty: self.ty_now(t), val: v })));
        }
        Ok(v)
    }

    /// The concrete type and value behind a `dyn` receiver.
    fn undyn(&self, v: Value<'a>, span: Span) -> R<'a, (Ty, Value<'a>)> {
        match v {
            Value::Dyn(d) => Ok((d.ty.clone(), d.val.clone())),
            _ => self.panic(span, "internal error: not a dyn value"),
        }
    }

    fn eval_kind(&mut self, e: &'a Expr) -> R<'a, Value<'a>> {
        match &e.kind {
            ExprKind::Int(n) => Ok(match self.info.ann.types.get(&e.id) {
                Some(Ty::Sized(k)) => sized(*k, *n),
                _ => Value::Int(*n as i64),
            }),
            ExprKind::Float(f) => Ok(Value::Float(*f)),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ExprKind::Unit => Ok(Value::Unit),
            ExprKind::Str(segs) => {
                let mut s = String::new();
                for seg in segs {
                    match seg {
                        StrSeg::Lit(l) => s.push_str(l),
                        StrSeg::Expr(x) => {
                            let v = self.eval(x)?;
                            s.push_str(&show(&v, true));
                        }
                    }
                }
                Ok(string(s))
            }
            ExprKind::Ident(n) => {
                if self.in_old {
                    if let Some(i) = self.lookup(&format!("old${n}")) {
                        return Ok(self.env[i].1.clone());
                    }
                }
                if let Some(i) = self.lookup(n) {
                    if self.info.ann.own.moves.contains(&e.id) {
                        return Ok(std::mem::replace(&mut self.env[i].1, Value::Unit));
                    }
                    return Ok(self.env[i].1.clone());
                }
                match self.res(e.id) {
                    Some(Res::Fn { name, targs }) => {
                        let targs = targs.iter().map(|t| self.ty_now(t)).collect();
                        Ok(Value::Func(Rc::new(Func::User { name: name.clone(), targs })))
                    }
                    Some(Res::Variant { enum_name, variant: v }) => Ok(self.unit_variant(enum_name, v)),
                    _ => self.panic(e.span, format!("internal error: unbound name `{n}`")),
                }
            }
            ExprKind::List(items) => {
                let mut v = Vec::with_capacity(items.len());
                for it in items {
                    v.push(self.eval(it)?);
                }
                Ok(Value::List(Rc::new(v)))
            }
            ExprKind::Tuple(items) => {
                let mut v = Vec::with_capacity(items.len());
                for it in items {
                    v.push(self.eval(it)?);
                }
                Ok(Value::Tuple(Rc::new(v)))
            }
            ExprKind::Unary(op, x) => {
                let v = self.eval(x)?;
                match (op, v) {
                    (UnOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
                    (UnOp::Neg, Value::Int(n)) => match n.checked_neg() {
                        Some(r) => Ok(Value::Int(r)),
                        None => self.panic(e.span, format!("integer overflow: -({n})")),
                    },
                    (UnOp::Neg, Value::Float(f)) => Ok(Value::Float(-f)),
                    (UnOp::Neg, Value::Sized(k, b)) => self.sized_neg(k, sized_get(k, b), e.span),
                    _ => self.panic(e.span, "internal error: bad unary operand"),
                }
            }
            ExprKind::Binary(op, l, r) => {
                match op {
                    BinOp::And => return Ok(Value::Bool(self.eval_bool(l)? && self.eval_bool(r)?)),
                    BinOp::Or => return Ok(Value::Bool(self.eval_bool(l)? || self.eval_bool(r)?)),
                    _ => {}
                }
                let a = self.eval(l)?;
                let b = self.eval(r)?;
                self.arith(*op, a, b, e.span)
            }
            ExprKind::Range { lo, hi, inclusive } => {
                let a = int(&self.eval(lo)?);
                let b = int(&self.eval(hi)?);
                let b = if *inclusive {
                    match b.checked_add(1) {
                        Some(x) => x,
                        None => return self.panic(e.span, "integer overflow in range bound"),
                    }
                } else {
                    b
                };
                Ok(Value::Range(a, b.max(a)))
            }
            ExprKind::Call { args, .. } if matches!(self.res(e.id), Some(Res::Builtin(b)) if b == "old") => {
                if let Some(i) = self.lookup(&format!("old@{:?}", e.id)) {
                    return Ok(self.env[i].1.clone()); // computed at entry
                }
                let prev = std::mem::replace(&mut self.in_old, true);
                let r = self.eval(&args[0].value);
                self.in_old = prev;
                r
            }
            ExprKind::Call { callee, args, .. } => self.call(e, callee, args),
            ExprKind::MethodCall { recv, args, .. } => self.method_call(e, recv, args),
            ExprKind::Field { recv, name, .. } => self.field(e, recv, name),
            ExprKind::Index { recv, index } => {
                let r = self.eval(recv)?;
                let k = self.eval(index)?;
                if let Value::Bytes(b) = &r {
                    return self.byte_at(b, int(&k), e.span);
                }
                match child(&r, &Seg::Index(self.key(k, e.span)?)) {
                    Ok(v) => Ok(v.clone()),
                    Err(m) => self.panic(e.span, m),
                }
            }
            ExprKind::TypeArgs { callee, .. } => self.eval(callee),
            ExprKind::Try(inner) => {
                let v = self.eval(inner)?;
                if let Value::Variant(x) = &v {
                    match &*x.name {
                        "Ok" | "Some" => return Ok(x.fields[0].1.clone()),
                        "Err" => {
                            if let Some(Res::Method { self_ty, trait_name, name, targs }) = self.res(e.id) {
                                // `impl From[E1] for E2`: convert the error before returning it.
                                let d = self.method_decl(self_ty, trait_name, name, e.span)?;
                                let tyenv = self.generic_env(d, targs, Some(self_ty));
                                let c = self.call_decl(d, tyenv, Vec::new(), vec![x.fields[0].1.clone()], e.span, &mut Vec::new())?;
                                let mut x2 = (**x).clone();
                                x2.fields[0].1 = c;
                                return Err(Ctrl::Return(Value::Variant(Rc::new(x2))));
                            }
                            return Err(Ctrl::Return(v));
                        }
                        "None" => return Err(Ctrl::Return(v)),
                        _ => {}
                    }
                }
                self.panic(e.span, "internal error: `?` on a non-Result value")
            }
            ExprKind::With { recv, updates } => {
                let v = self.eval(recv)?;
                match v {
                    Value::Record(r) => {
                        let mut r2 = (*r).clone();
                        for u in updates {
                            if let Update::Field(f, _, x) = u {
                                let nv = self.eval(x)?;
                                if let Some(slot) = r2.fields.iter_mut().find(|(n, _)| **n == **f) {
                                    slot.1 = nv;
                                }
                            }
                        }
                        self.check_invariants(&r2, e.span)?;
                        Ok(Value::Record(Rc::new(r2)))
                    }
                    Value::Map(m) => {
                        let mut m2 = (*m).clone();
                        for u in updates {
                            if let Update::Key(k, x) = u {
                                let k = self.eval(k)?;
                                let x = self.eval(x)?;
                                m2.insert(self.key(k, e.span)?, x);
                            }
                        }
                        Ok(Value::Map(Rc::new(m2)))
                    }
                    _ => self.panic(e.span, "internal error: bad `with` receiver"),
                }
            }
            ExprKind::If { cond, then, els } => {
                if self.eval_bool(cond)? {
                    self.eval(then)
                } else if let Some(x) = els {
                    self.eval(x)
                } else {
                    if let Some(c) = &self.coverage {
                        c.hit(no_else(e));
                    }
                    Ok(Value::Unit)
                }
            }
            ExprKind::Match { scrut, arms } => {
                let v = self.eval(scrut)?;
                for arm in arms {
                    let mark = self.env.len();
                    if self.match_pat(&arm.pat, &v) {
                        let pass = match &arm.guard {
                            Some(g) => match self.eval_bool(g) {
                                Ok(b) => b,
                                Err(c) => {
                                    self.owned.retain(|&i| i < mark);
                                    self.env.truncate(mark);
                                    return Err(c);
                                }
                            },
                            None => true,
                        };
                        if pass {
                            let r = self.statement(&arm.body);
                            return self.leave(mark, r);
                        }
                    }
                    self.owned.retain(|&i| i < mark);
                    self.env.truncate(mark);
                }
                self.panic(e.span, format!("no match arm matched {}", show(&v, false)))
            }
            ExprKind::Block(stmts) => {
                let mark = self.env.len();
                let r = self.block(stmts);
                self.leave(mark, r)
            }
            ExprKind::Lambda { params, body, .. } => {
                let f = Value::Func(Rc::new(Func::Closure { params, body, env: self.env.clone(), tyenv: self.tyenv.clone() }));
                if let Some(caps) = self.info.ann.own.move_caps.get(&body.id) {
                    for n in caps {
                        if let Some(i) = self.lookup(n) {
                            self.env[i].1 = Value::Unit;
                        }
                    }
                }
                Ok(f)
            }
            ExprKind::While { cond, invariants, decreases, body } => {
                let mut prev: Option<i64> = None;
                loop {
                    for inv in invariants {
                        if !self.eval_bool(inv)? {
                            return Err(self.contract_failure("loop invariant failed:", inv, inv.span));
                        }
                    }
                    if !self.eval_bool(cond)? {
                        break;
                    }
                    if let Some(d) = decreases {
                        let m = int(&self.eval(d)?);
                        if m < 0 {
                            let mut c = self.contract_failure("loop measure is negative:", d, d.span);
                            if let Ctrl::Panic(p) = &mut c {
                                p.notes.push(format!("`decreases` must stay >= 0, but it is {m}"));
                            }
                            return Err(c);
                        }
                        if let Some(p) = prev {
                            if m >= p {
                                let mut c = self.contract_failure("loop measure did not decrease:", d, d.span);
                                if let Ctrl::Panic(x) = &mut c {
                                    x.notes.push(format!("it was {p} on the previous iteration and is {m} now"));
                                }
                                return Err(c);
                            }
                        }
                        prev = Some(m);
                    }
                    match self.eval(body) {
                        Ok(_) | Err(Ctrl::Continue) => {}
                        Err(Ctrl::Break(_)) => break,
                        Err(c) => return Err(c),
                    }
                }
                Ok(Value::Unit)
            }
            ExprKind::For { pat, iter, body } => {
                let it = self.eval(iter)?;
                let items: Box<dyn Iterator<Item = Value<'a>>> = match &it {
                    Value::Range(a, b) => Box::new((*a..*b).map(Value::Int)),
                    Value::List(l) => {
                        let l = l.clone();
                        Box::new((0..l.len()).map(move |i| l[i].clone()))
                    }
                    Value::Bytes(b) => {
                        let b = b.clone();
                        Box::new((0..b.len()).map(move |i| Value::Int(i64::from(b[i]))))
                    }
                    Value::Map(m) => {
                        let entries: Vec<Value<'a>> = m.iter().map(|(k, v)| Value::Tuple(Rc::new(vec![k.0.clone(), v.clone()]))).collect();
                        Box::new(entries.into_iter())
                    }
                    _ => return self.panic(e.span, "internal error: not iterable"),
                };
                for v in items {
                    let mark = self.env.len();
                    self.match_pat(pat, &v);
                    let r = self.eval(body);
                    let r = self.leave(mark, r);
                    match r {
                        Ok(_) | Err(Ctrl::Continue) => {}
                        Err(Ctrl::Break(_)) => break,
                        Err(c) => return Err(c),
                    }
                }
                Ok(Value::Unit)
            }
            ExprKind::Loop(body) => loop {
                match self.eval(body) {
                    Ok(_) | Err(Ctrl::Continue) => {}
                    Err(Ctrl::Break(v)) => return Ok(v),
                    Err(c) => return Err(c),
                }
            },
            ExprKind::Break(v) => {
                let v = match v {
                    Some(x) => self.eval(x)?,
                    None => Value::Unit,
                };
                Err(Ctrl::Break(v))
            }
            ExprKind::Continue => Err(Ctrl::Continue),
            ExprKind::Return(v) => {
                let v = match v {
                    Some(x) => self.eval(x)?,
                    None => Value::Unit,
                };
                Err(Ctrl::Return(v))
            }
            ExprKind::Scope { deadline, param, body } => self.scope(deadline.as_deref(), &param.0, body, e.span),
            ExprKind::Channel { capacity, .. } => self.make_channel(capacity, e.span),
            ExprKind::Select { arms } => self.select(e, arms),
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => self.panic(e.span, "macro use was not expanded"),
            ExprKind::Quant { forall, var, iter, body } => {
                let it = self.eval(iter)?;
                let items: Vec<Value<'a>> = match &it {
                    Value::Range(a, b) => (*a..*b).map(Value::Int).collect(),
                    Value::List(l) => l.to_vec(),
                    Value::Bytes(b) => b.iter().map(|x| Value::Int(i64::from(*x))).collect(),
                    Value::Map(m) => m.iter().map(|(k, v)| Value::Tuple(Rc::new(vec![k.0.clone(), v.clone()]))).collect(),
                    _ => Vec::new(),
                };
                for v in items {
                    self.env.push((var.0.as_str().into(), v));
                    let r = self.eval_bool(body);
                    self.env.pop();
                    let b = r?;
                    if b != *forall {
                        return Ok(Value::Bool(!*forall));
                    }
                }
                Ok(Value::Bool(*forall))
            }
        }
    }

    /// `x` as a statement: a resource nobody wants drops at once.
    fn statement(&mut self, x: &'a Expr) -> R<'a, Value<'a>> {
        let v = self.eval(x)?;
        if self.info.ann.own.drop_now.contains(&x.id) {
            self.drop_value(v)?;
            return Ok(Value::Unit);
        }
        Ok(if self.info.ann.unwanted.contains(&x.id) { Value::Unit } else { v })
    }

    fn block(&mut self, stmts: &'a [Stmt]) -> R<'a, Value<'a>> {
        let mut last = Value::Unit;
        for (i, s) in stmts.iter().enumerate() {
            if let Some(c) = &self.coverage {
                c.hit(stmt_key(s));
            }
            match &s.kind {
                StmtKind::Expr(x) => {
                    let v = self.statement(x)?;
                    if i + 1 == stmts.len() {
                        last = v;
                    }
                }
                StmtKind::Let { pat, value, .. } => match value {
                    Some(x) => {
                        let v = self.eval(x)?;
                        if self.info.ann.own.drop_now.contains(&x.id) {
                            self.drop_value(v)?;
                            continue;
                        }
                        self.match_pat(pat, &v);
                    }
                    None => {
                        if let PatKind::Bind(n) = &pat.kind {
                            self.env.push((n.as_str().into(), Value::Unit));
                            self.own_pat(pat);
                        }
                    }
                },
                StmtKind::Assign { target, op, value } => {
                    if op.is_none() && self.append_in_place(target, value)? {
                        continue;
                    }
                    let mut place = self.eval_place(target)?;
                    let nv = match op {
                        None => self.eval(value)?,
                        Some(op) => {
                            self.norm_place(&mut place, target.span)?;
                            let cur = self.place_get(&place, target.span)?;
                            let rv = self.eval(value)?;
                            match (*op, cur, rv) {
                                (BinOp::Add, Value::Str(cur), Value::Str(more)) => {
                                    let Some(mut cur) = self.append_to(&place, cur, std::slice::from_ref(&more), target.span)? else {
                                        continue;
                                    };
                                    cur.append(&more);
                                    Value::Str(cur)
                                }
                                (op, cur, rv) => self.arith(op, cur, rv, s.span)?,
                            }
                        }
                    };
                    self.norm_place(&mut place, target.span)?;
                    if self.info.ann.own.drop_old.contains(&target.id) {
                        // The new value is in place before the old one drops, so a `drop` block
                        // that panics leaves each of them to be dropped once; a failing bounds
                        // check drops nothing.
                        let old = match nav_mut(&mut self.env[place.slot].1, &place.path) {
                            Ok(at) => std::mem::replace(at, nv),
                            Err(m) => return self.panic(target.span, m),
                        };
                        self.drop_value(old)?;
                        self.recheck_path(&place, target.span)?;
                        continue;
                    }
                    self.place_set(&place, nv, target.span)?;
                }
                StmtKind::Assert(x) => {
                    if !self.eval_bool(x)? {
                        return Err(self.contract_failure("assertion failed:", x, x.span));
                    }
                }
            }
        }
        Ok(last)
    }

    /// `x = x + a + b` on a `String` variable: `a` and `b` are added to `x` in place, as the
    /// native backends do. False when the statement is something else.
    fn append_in_place(&mut self, target: &'a Expr, value: &'a Expr) -> R<'a, bool> {
        let ExprKind::Ident(name) = &target.kind else { return Ok(false) };
        let (mut e, mut parts) = (value, Vec::new());
        let ann = &self.info.ann;
        while let ExprKind::Binary(BinOp::Add, l, r) = &e.kind {
            if ann.narrow.contains_key(&e.id) || ann.dyn_coerce.contains_key(&e.id) {
                return Ok(false);
            }
            parts.push(&**r);
            e = l;
        }
        if parts.is_empty() || !matches!(&e.kind, ExprKind::Ident(n) if n == name) || ann.narrow.contains_key(&e.id) {
            return Ok(false);
        }
        let Some(slot) = self.lookup(name) else { return Ok(false) };
        let Value::Str(cur) = &self.env[slot].1 else { return Ok(false) };
        let cur = cur.clone();
        let mut more = Vec::with_capacity(parts.len());
        for p in parts.into_iter().rev() {
            more.push(str_of(&self.eval(p)?));
        }
        let place = Place { id: target.id, slot, path: Vec::new() };
        if let Some(mut s) = self.append_to(&place, cur, &more, target.span)? {
            // A part changed the variable: the value from before is what is added to.
            more.iter().for_each(|m| s.append(m));
            self.place_set(&place, Value::Str(s), target.span)?;
        }
        Ok(true)
    }

    /// Append to the text at `place` if it is still `cur`, which was read before the parts;
    /// `cur` comes back when it is not.
    fn append_to(&mut self, place: &Place<'a>, cur: Text, more: &[Text], span: Span) -> R<'a, Option<Text>> {
        let at = match nav_mut(&mut self.env[place.slot].1, &place.path) {
            Ok(Value::Str(at)) if at.same(&cur) => at,
            _ => return Ok(Some(cur)),
        };
        drop(cur); // so that the place holds the only reference
        more.iter().for_each(|m| at.append(m));
        self.recheck_path(place, span)?;
        Ok(None)
    }

    fn arith(&mut self, op: BinOp, a: Value<'a>, b: Value<'a>, span: Span) -> R<'a, Value<'a>> {
        use BinOp::*;
        let sym = op.symbol();
        match op {
            Eq => return Ok(Value::Bool(values_eq(&a, &b))),
            Ne => return Ok(Value::Bool(!values_eq(&a, &b))),
            Lt | Le | Gt | Ge => {
                let o = self.compare(&a, &b, span)?;
                let nan = matches!((&a, &b), (Value::Float(x), Value::Float(y)) if x.is_nan() || y.is_nan());
                let r = !nan
                    && match op {
                        Lt => o.is_lt(),
                        Le => o.is_le(),
                        Gt => o.is_gt(),
                        _ => o.is_ge(),
                    };
                return Ok(Value::Bool(r));
            }
            _ => {}
        }
        match (a, b) {
            (Value::Int(x), Value::Int(y)) => {
                let r = match op {
                    Add => x.checked_add(y),
                    Sub => x.checked_sub(y),
                    Mul => x.checked_mul(y),
                    Div | Rem if y == 0 => return self.panic(span, format!("division by zero: {x} {sym} 0")),
                    Div => x.checked_div(y),
                    Rem => x.checked_rem(y),
                    AddWrap => Some(x.wrapping_add(y)),
                    SubWrap => Some(x.wrapping_sub(y)),
                    MulWrap => Some(x.wrapping_mul(y)),
                    AddSat | SubSat | MulSat => Some(Self::int_saturating(op, x, y)),
                    _ => None,
                };
                match r {
                    Some(v) => Ok(Value::Int(v)),
                    None => self.panic(span, format!("integer overflow: {x} {sym} {y}")),
                }
            }
            (Value::Sized(k, x), Value::Sized(_, y)) => self.sized_arith(op, k, sized_get(k, x), sized_get(k, y), span),
            (Value::Float(x), Value::Float(y)) => Ok(Value::Float(match op {
                Add => x + y,
                Sub => x - y,
                Mul => x * y,
                Div => x / y,
                Rem => x % y,
                _ => f64::NAN,
            })),
            (Value::Str(mut x), Value::Str(y)) => {
                x.append(&y);
                Ok(Value::Str(x))
            }
            _ => self.panic(span, "internal error: bad operands"),
        }
    }

    /// Bindings from `mark` on came from a later alternative: put them in the order of `first`,
    /// the first one, which is also the order in which resources drop.
    fn first_order(&mut self, first: &Pattern, mark: usize) {
        self.owned.retain(|&i| i < mark);
        let mut got = self.env.split_off(mark);
        for b in first.binders() {
            let PatKind::Bind(n) = &b.kind else { continue };
            if let Some(i) = got.iter().position(|(m, _)| **m == **n) {
                let x = got.swap_remove(i);
                self.env.push(x);
                self.own_pat(b);
            }
        }
    }

    fn match_pat(&mut self, p: &Pattern, v: &Value<'a>) -> bool {
        match (&p.kind, v) {
            (PatKind::Wild, _) => true,
            (PatKind::Or(alts), v) => {
                let mark = self.env.len();
                for (i, a) in alts.iter().enumerate() {
                    if self.match_pat(a, v) {
                        if i > 0 {
                            self.first_order(&alts[0], mark);
                        }
                        return true;
                    }
                    self.owned.retain(|&i| i < mark);
                    self.env.truncate(mark);
                }
                false
            }
            (PatKind::Bind(n), v) => {
                self.env.push((n.as_str().into(), v.clone()));
                self.own_pat(p);
                true
            }
            (PatKind::Int(n), Value::Int(x)) => n == x,
            (PatKind::Range(a, b), Value::Int(x)) => a <= x && x <= b,
            (PatKind::Int(n), Value::Sized(k, x)) => i128::from(*n) == sized_get(*k, *x),
            (PatKind::Range(a, b), Value::Sized(k, x)) => (i128::from(*a)..=i128::from(*b)).contains(&sized_get(*k, *x)),
            (PatKind::Str(s), Value::Str(x)) => s.as_str() == &**x,
            (PatKind::Bool(b), Value::Bool(x)) => b == x,
            (PatKind::Tuple(ps), Value::Tuple(xs)) => ps.iter().zip(xs.iter()).all(|(p, x)| self.match_pat(p, x)),
            (PatKind::Variant { name, fields, positional, .. }, Value::Variant(x)) => {
                if **name != *x.name {
                    return false;
                }
                for (i, sp) in positional.iter().enumerate() {
                    match x.fields.get(i) {
                        Some((_, fv)) if self.match_pat(sp, fv) => {}
                        _ => return false,
                    }
                }
                for pf in fields {
                    match x.fields.iter().find(|(n, _)| **n == *pf.name) {
                        Some((_, fv)) if self.match_pat(&pf.pat, fv) => {}
                        _ => return false,
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn call(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [Arg]) -> R<'a, Value<'a>> {
        if self.info.ann.piped_method.contains(&e.id) {
            return self.method_like(e, &args[0].value, &args[1..], false);
        }
        match self.res(e.id) {
            Some(Res::Fn { name, targs }) => self.call_user(name, targs, args, e),
            Some(Res::Record(n)) => self.construct_record(n, args, e.span),
            Some(Res::Variant { enum_name, variant }) => self.construct_variant(enum_name, variant, args),
            Some(Res::ActorNew(n)) => Ok(Value::ActorInit(n.as_str().into())),
            Some(Res::Method { .. }) => self.method_like(e, callee, args, true),
            _ => {
                let f = self.eval(callee)?;
                self.call_value_args(&f, args, e)
            }
        }
    }

    fn method_call(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg]) -> R<'a, Value<'a>> {
        let is_static = matches!(&recv.kind, ExprKind::Ident(n) if self.lookup(n).is_none()) && self.res(recv.id).is_none();
        self.method_like(e, recv, args, is_static)
    }

    /// Dispatch on the checker's resolution of a method-like node.
    fn method_like(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg], is_static: bool) -> R<'a, Value<'a>> {
        let res = self.res(e.id);
        if let Some((name, targs)) = self.info.ann.core_calls.get(&e.id) {
            let d = self.fns[name.as_str()];
            let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
            let tyenv = self.generic_env(d, &targs, None);
            let (vals, places) = match res {
                Some(Res::StaticBuiltin(_)) => self.eval_args(&d.params, args)?,
                _ => self.eval_method_args(e, &d.params, recv, args)?,
            };
            return self.call_inout(d, tyenv, vals, places, false, e);
        }
        match res {
            // A function in a field: `r.f(x)`.
            Some(Res::Closure) => {
                let r = self.eval(recv)?;
                let ExprKind::MethodCall { name, .. } = &e.kind else { return self.panic(e.span, "internal error: not a field call") };
                let f = match child(&r, &Seg::Field(name.as_str().into())) {
                    Ok(f) => f.clone(),
                    Err(m) => return self.panic(e.span, format!("internal error: {m}")),
                };
                self.call_value_args(&f, args, e)
            }
            Some(Res::StaticBuiltin(m)) => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(&a.value)?);
                }
                self.std_static(m, vals, e.span)
            }
            Some(Res::Builtin(m)) => {
                let r = self.eval(recv)?;
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(&a.value)?);
                }
                self.builtin(m, r, vals, e.span)
            }
            Some(Res::BuiltinMut(m)) => {
                let mut place = self.eval_place(recv)?;
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(&a.value)?);
                }
                self.norm_place(&mut place, e.span)?;
                let r = self.builtin_mut(m, &place, vals, e.span)?;
                self.recheck_call(e.id, &[&place], r, e.span)
            }
            Some(Res::Method { self_ty, trait_name: Some(tr), name, targs }) if matches!(self.ty_now(self_ty), Ty::Dyn(_)) => {
                let tm = self.trait_method(tr, name, e.span)?;
                let (vals, places) = if is_static { self.eval_args(&tm.params, args)? } else { self.eval_method_args(e, &tm.params, recv, args)? };
                self.call_dyn(tr, name, targs, vals, places, e)
            }
            Some(Res::Method { self_ty, trait_name, name, targs }) => {
                let d = self.method_decl(self_ty, trait_name, name, e.span)?;
                let tyenv = self.generic_env(d, targs, Some(self_ty));
                let has_self = d.params.first().is_some_and(|p| p.name == "self" && p.ty.is_none());
                let (vals, places) = if is_static || !has_self { self.eval_args(&d.params, args)? } else { self.eval_method_args(e, &d.params, recv, args)? };
                self.call_inout(d, tyenv, vals, places, false, e)
            }
            Some(Res::Variant { enum_name, variant }) => self.construct_variant(enum_name, variant, args),
            Some(r @ (Res::Check { .. } | Res::Parse { .. } | Res::From | Res::MapEmpty | Res::ListEmpty | Res::ArgsFrom | Res::IntConv { .. } | Res::IntParse(_))) => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(&a.value)?);
                }
                self.static_builtin(r, vals, e.span)
            }
            Some(Res::Send(h)) | Some(Res::Ask(h)) => {
                let is_ask = matches!(res, Some(Res::Ask(_)));
                let a = self.eval(recv)?;
                let Value::Actor(actor) = a else { return self.panic(e.span, "internal error: not an actor") };
                let margs = match &args[0].value.kind {
                    ExprKind::Call { args, .. } => args,
                    _ => return self.panic(e.span, "internal error: bad message"),
                };
                let decl = self.actors[&*actor.borrow().name];
                let hd = decl.handlers.iter().find(|x| x.name == *h).expect("handler");
                let (vals, _) = self.eval_args(&hd.params, margs)?;
                if is_ask {
                    self.ask(&actor, h, vals, e.span)
                } else {
                    self.send(&actor, h, vals, e.span)?;
                    Ok(Value::Unit)
                }
            }
            _ => self.panic(e.span, "internal error: unresolved method call"),
        }
    }

    fn field(&mut self, e: &'a Expr, recv: &'a Expr, name: &str) -> R<'a, Value<'a>> {
        match self.res(e.id) {
            Some(Res::FloatPi) => return Ok(Value::Float(std::f64::consts::PI)),
            Some(Res::FloatE) => return Ok(Value::Float(std::f64::consts::E)),
            Some(Res::IntLimit { kind, max }) => {
                let (lo, hi) = ints::bounds(*kind);
                return Ok(ints::mk_int(*kind, if *max { hi } else { lo }));
            }
            Some(Res::Unwrap) => return self.eval(recv),
            Some(Res::Builtin(b)) => {
                let v = self.eval(recv)?;
                return Ok(match (b.as_str(), &v) {
                    (s, Value::Cap(Cap::System)) if s.starts_with("sys_") => self.sys_field(s),
                    ("indices", Value::List(l)) => Value::Range(0, l.len() as i64),
                    ("seconds", Value::Int(n)) => Value::Duration(n.saturating_mul(1000)),
                    ("minutes", Value::Int(n)) => Value::Duration(n.saturating_mul(60_000)),
                    (_, Value::Int(n)) => Value::Duration(*n),
                    _ => return self.panic(e.span, "internal error: bad property"),
                });
            }
            Some(Res::Method { self_ty, trait_name, name, targs }) => {
                let st = self.ty_now(self_ty);
                let targs = targs.iter().map(|t| self.ty_now(t)).collect();
                return Ok(Value::Func(Rc::new(Func::Method { self_ty: st, trait_name: trait_name.clone(), name: name.clone(), targs })));
            }
            Some(Res::Variant { enum_name, variant: v }) => return Ok(self.unit_variant(enum_name, v)),
            Some(r @ (Res::Check { .. } | Res::Parse { .. } | Res::From)) => {
                let r = match r {
                    Res::Check { alias, targs } => Res::Check { alias: alias.clone(), targs: targs.iter().map(|t| self.ty_now(t)).collect() },
                    other => other.clone(),
                };
                return Ok(Value::Func(Rc::new(Func::Static(r))));
            }
            _ => {}
        }
        let v = self.eval(recv)?;
        match &v {
            Value::Cap(Cap::System) => Ok(match name {
                "out" => Value::Cap(Cap::Out),
                "err" => Value::Cap(Cap::ErrOut),
                "fs" => Value::Cap(Cap::Fs),
                _ => Value::Args(Rc::new(self.args.clone())),
            }),
            _ => match child(&v, &Seg::Field(name.into())) {
                Ok(x) => Ok(x.clone()),
                Err(m) => self.panic(e.span, format!("internal error: {m}")),
            },
        }
    }

    // ===== built-in methods =====
    fn builtin_mut(&mut self, m: &str, place: &Place<'a>, args: Vec<Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        if m.starts_with("crypto_") {
            return self.crypto_mut(m, place, args, span);
        }
        if m.starts_with("bytes_") {
            return self.bytes_mut(m, place, args, span);
        }
        if let Some(r) = self.std_builtin_mut(m, place, &args, span) {
            return r;
        }
        let k = match m {
            "insert" | "remove" => self.key(args.first().cloned().unwrap_or(Value::Unit), span)?,
            _ => Key(Value::Unit, None),
        };
        let target = match nav_mut(&mut self.env[place.slot].1, &place.path) {
            Ok(t) => t,
            Err(msg) => return self.panic(span, msg),
        };
        let mut args = args.into_iter();
        Ok(match (m, target) {
            ("push", Value::List(l)) => {
                Rc::make_mut(l).push(args.next().unwrap_or(Value::Unit));
                Value::Unit
            }
            ("pop", Value::List(l)) => match Rc::make_mut(l).pop() {
                Some(v) => some(v),
                None => none(),
            },
            ("remove", Value::Map(mp)) => {
                match Rc::make_mut(mp).remove(&k) {
                    Some(v) => some(v),
                    None => none(),
                }
            }
            ("insert", Value::Map(mp)) => {
                args.next();
                let v = args.next().unwrap_or(Value::Unit);
                Rc::make_mut(mp).insert(k, v);
                Value::Unit
            }
            _ => return self.panic(span, format!("internal error: bad mutating method `{m}`")),
        })
    }

    fn builtin(&mut self, m: &str, recv: Value<'a>, args: Vec<Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        if let Some(r) = self.std_builtin(m, &recv, &args, span) {
            return r;
        }
        let a0 = args.first().cloned().unwrap_or(Value::Unit);
        let a1 = args.get(1).cloned().unwrap_or(Value::Unit);
        let strs = |v: Vec<&str>| Value::List(Rc::new(v.into_iter().map(string).collect()));
        let opt = |v: Option<Value<'a>>| match v {
            Some(v) => some(v),
            None => none(),
        };
        let out = match (&recv, m) {
            (_, "compare") => Value::Int(self.compare(&recv, &a0, span)? as i64),
            (Value::Str(s), "len") => Value::Int(s.char_count() as i64),
            (Value::Str(s), "is_empty") => Value::Bool(s.is_empty()),
            (Value::Str(s), "split") => strs(s.split(&*str_of(&a0)).collect()),
            (Value::Str(s), "chars") => {
                let cs: Vec<String> = s.chars().map(String::from).collect();
                strs(cs.iter().map(|c| c.as_str()).collect())
            }
            // The hash of a value is the hash of its text, `"${v}"`.
            (_, "hash") => {
                // FNV-1a, 64 bit: deterministic across runs and platforms.
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for b in show(&recv, true).bytes() {
                    h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
                }
                Value::Int(h as i64)
            }
            (Value::Str(s), "words") => strs(s.split_whitespace().collect()),
            (Value::Str(s), "lines") => strs(s.lines().collect()),
            (Value::Str(s), "lowercase") => string(s.to_lowercase()),
            (Value::Str(s), "uppercase") => string(s.to_uppercase()),
            (Value::Str(s), "trim") => string(s.trim()),
            (Value::Str(_), "to_string") => recv.clone(),
            (Value::Str(s), "contains") => Value::Bool(s.contains(&*str_of(&a0))),
            (Value::Str(s), "starts_with") => Value::Bool(s.starts_with(&*str_of(&a0))),
            (Value::Str(s), "ends_with") => Value::Bool(s.ends_with(&*str_of(&a0))),
            (Value::Int(n), "abs") => match n.checked_abs() {
                Some(v) => Value::Int(v),
                None => return self.panic(span, format!("integer overflow: abs({n})")),
            },
            (Value::Int(n), "min") => Value::Int(*n.min(&int(&a0))),
            (Value::Int(n), "max") => Value::Int(*n.max(&int(&a0))),
            (Value::Int(n), "to_float") => Value::Float(*n as f64),
            (Value::Int(_) | Value::Float(_) | Value::Bool(_), "to_string") => string(show(&recv, true)),
            (Value::Float(f), _) if matches!(m, "abs" | "sqrt" | "floor" | "ceil" | "round" | "min" | "max" | "to_int") => {
                let g = if let Value::Float(g) = a0 { g } else { 0.0 };
                match m {
                    "abs" => Value::Float(f.abs()),
                    "sqrt" => Value::Float(f.sqrt()),
                    "floor" => Value::Float(f.floor()),
                    "ceil" => Value::Float(f.ceil()),
                    "round" => Value::Float(f.round()),
                    "min" => Value::Float(f.min(g)),
                    "max" => Value::Float(f.max(g)),
                    _ => {
                        if !f.is_finite() || *f >= 9.223_372_036_854_776e18 || *f < -9.223_372_036_854_776e18 {
                            return self.panic(span, format!("{} does not fit in Int", fmt_float(*f)));
                        }
                        Value::Int(f.trunc() as i64)
                    }
                }
            }
            (Value::List(l), _) => return self.list_method(m, l.clone(), a0, a1, span),
            (Value::Map(mp), _) => match m {
                "len" => Value::Int(mp.len() as i64),
                "is_empty" => Value::Bool(mp.is_empty()),
                "get" => opt(mp.get(&self.key(a0, span)?).cloned()),
                "contains_key" => Value::Bool(mp.contains_key(&self.key(a0, span)?)),
                "entries" => Value::List(Rc::new(mp.iter().map(|(k, v)| Value::Tuple(Rc::new(vec![k.0.clone(), v.clone()]))).collect())),
                "keys" => Value::List(Rc::new(mp.keys().map(|k| k.0.clone()).collect())),
                "values" => Value::List(Rc::new(mp.values().cloned().collect())),
                "fold" => {
                    let mut acc = a0;
                    for (k, v) in mp.iter() {
                        acc = self.call_value(&a1, vec![acc, k.0.clone(), v.clone()], span)?;
                    }
                    acc
                }
                _ => return self.panic(span, format!("internal error: no map method `{m}`")),
            },
            (Value::Variant(x), _) if matches!(&*x.enum_name, "Option" | "Result") => {
                let inner = x.fields.first().map(|f| f.1.clone()).unwrap_or(Value::Unit);
                let good = matches!(&*x.name, "Some" | "Ok");
                match m {
                    "is_some" | "is_ok" => Value::Bool(good),
                    "is_none" | "is_err" => Value::Bool(!good),
                    "or" => {
                        if good {
                            inner
                        } else {
                            a0
                        }
                    }
                    "ok" => {
                        if good {
                            some(inner)
                        } else {
                            none()
                        }
                    }
                    "ok_or" => {
                        if good {
                            ok(inner)
                        } else {
                            err(a0)
                        }
                    }
                    "map" if good => {
                        let v = self.call_value(&a0, vec![inner], span)?;
                        variant(&x.enum_name, &x.name, vec![(x.fields[0].0.clone(), v)])
                    }
                    "and_then" if good => self.call_value(&a0, vec![inner], span)?,
                    "map_err" if !good => err(self.call_value(&a0, vec![inner], span)?),
                    "map" | "and_then" | "map_err" => recv.clone(),
                    _ => return self.panic(span, format!("internal error: no method `{m}`")),
                }
            }
            (Value::Range(a, b), "len") => Value::Int(b - a),
            (Value::Range(a, b), "contains") => Value::Bool(*a <= int(&a0) && int(&a0) < *b),
            (Value::Range(a, b), "to_list") => Value::List(Rc::new((*a..*b).map(Value::Int).collect())),
            (Value::Task(v), "join") => {
                let v = v.clone();
                self.join(&v, span)?
            }
            (Value::Sender(t), "send" | "try_send") => {
                let c = t.chan.clone();
                self.chan_send(&c, a0, m == "try_send", span)?
            }
            (Value::Sender(t), "close") => {
                let id = {
                    let mut c = t.chan.borrow_mut();
                    c.closed = true;
                    c.id
                };
                self.sched.wake(id);
                Value::Unit
            }
            (Value::Receiver(c), "recv") => {
                let c = c.clone();
                self.chan_recv(&c, span)?
            }
            (Value::Cap(Cap::Out), "print_line" | "print") => {
                self.out.print(&str_of(&a0), m == "print_line");
                Value::Unit
            }
            (Value::Cap(Cap::ErrOut), "print_line" | "print") => {
                let mut text = str_of(&a0).to_string();
                if m == "print_line" {
                    text.push('\n');
                }
                self.write_err(text.as_bytes());
                Value::Unit
            }
            (Value::Cap(c @ (Cap::Out | Cap::ErrOut)), "flush") => {
                let sink = if matches!(c, Cap::Out) { &self.out } else { &self.errout };
                match sink.flush() {
                    None => ok(Value::Unit),
                    Some(e) => {
                        let mut s = sink.0.borrow_mut();
                        (s.failed, s.told) = (None, true);
                        err(io_error(e))
                    }
                }
            }
            (Value::Cap(Cap::Fs), "read_only") => Value::Cap(Cap::FsRead),
            (Value::Cap(Cap::FsRead), "read_text") => {
                let p = str_of(&a0);
                match std::fs::read_to_string(&*p) {
                    Ok(t) => ok(string(t)),
                    Err(e) => stdlib::io_fs(&p, &e),
                }
            }
            (Value::Args(a), _) => match m {
                "all" => strs(a.iter().map(|s| s.as_str()).collect()),
                "len" => Value::Int(a.len() as i64),
                "flag" => {
                    let want = format!("--{}", str_of(&a0));
                    let mut i = 0;
                    let mut found = None;
                    while i < a.len() {
                        if a[i] == want {
                            found = a.get(i + 1).cloned();
                            break;
                        }
                        if let Some(v) = a[i].strip_prefix(&format!("{want}=")) {
                            found = Some(v.to_string());
                            break;
                        }
                        i += 1;
                    }
                    opt(found.map(string))
                }
                _ => {
                    let mut pos = Vec::new();
                    let mut i = 0;
                    while i < a.len() {
                        if a[i].starts_with("--") {
                            i += if a[i].contains('=') { 1 } else { 2 };
                            continue;
                        }
                        pos.push(a[i].as_str());
                        i += 1;
                    }
                    strs(pos)
                }
            },
            (Value::Scope(st), _) => return self.scope_method(m, st.clone(), a0, a1, span),
            _ => return self.panic(span, format!("internal error: no built-in method `{m}` for {}", show(&recv, false))),
        };
        Ok(out)
    }

    fn list_method(&mut self, m: &str, l: Rc<Vec<Value<'a>>>, a0: Value<'a>, a1: Value<'a>, span: Span) -> R<'a, Value<'a>> {
        let mk = |v: Vec<Value<'a>>| Value::List(Rc::new(v));
        let opt = |v: Option<&Value<'a>>| match v {
            Some(v) => some(v.clone()),
            None => none(),
        };
        Ok(match m {
            "len" => Value::Int(l.len() as i64),
            "is_empty" => Value::Bool(l.is_empty()),
            "get" => {
                let i = int(&a0);
                opt(if i < 0 { None } else { l.get(i as usize) })
            }
            "first" => opt(l.first()),
            "last" => opt(l.last()),
            "contains" => Value::Bool(l.iter().any(|x| values_eq(x, &a0))),
            "map" => {
                let mut v = Vec::with_capacity(l.len());
                for x in l.iter() {
                    v.push(self.call_value(&a0, vec![x.clone()], span)?);
                }
                mk(v)
            }
            "filter" => {
                let mut v = Vec::new();
                for x in l.iter() {
                    if matches!(self.call_value(&a0, vec![x.clone()], span)?, Value::Bool(true)) {
                        v.push(x.clone());
                    }
                }
                mk(v)
            }
            "any" | "all" => {
                let want = m == "any";
                for x in l.iter() {
                    if matches!(self.call_value(&a0, vec![x.clone()], span)?, Value::Bool(b) if b == want) {
                        return Ok(Value::Bool(want));
                    }
                }
                Value::Bool(!want)
            }
            "fold" => {
                let mut acc = a0;
                for x in l.iter() {
                    acc = self.call_value(&a1, vec![acc, x.clone()], span)?;
                }
                acc
            }
            "sorted" => {
                let mut v = l.to_vec();
                if !self.order_keys {
                    v.sort_by(cmp_values);
                    return Ok(mk(v));
                }
                let mut keyed = Vec::with_capacity(v.len());
                for x in v {
                    keyed.push((self.order_form(&x, span)?, x));
                }
                keyed.sort_by(|a, b| cmp_values(&a.0, &b.0));
                mk(keyed.into_iter().map(|(_, x)| x).collect())
            }
            "sorted_by" => {
                let mut keyed = Vec::with_capacity(l.len());
                for x in l.iter() {
                    let k = self.call_value(&a0, vec![x.clone()], span)?;
                    keyed.push((self.order_form(&k, span)?, x.clone()));
                }
                keyed.sort_by(|a, b| cmp_values(&a.0, &b.0));
                mk(keyed.into_iter().map(|(_, x)| x).collect())
            }
            "reversed" => mk(l.iter().rev().cloned().collect()),
            "take" => mk(l.iter().take(int(&a0).max(0) as usize).cloned().collect()),
            "skip" => mk(l.iter().skip(int(&a0).max(0) as usize).cloned().collect()),
            "concat" => mk(l.iter().chain(list_of(&a0).iter()).cloned().collect()),
            "indices" => Value::Range(0, l.len() as i64),
            "join" => string(l.iter().map(|x| str_of(x).to_string()).collect::<Vec<_>>().join(&str_of(&a0))),
            _ => return self.panic(span, format!("internal error: no list method `{m}`")),
        })
    }

    // ===== concurrency =====
    fn scope(&mut self, deadline: Option<&'a Expr>, param: &str, body: &'a Expr, span: Span) -> R<'a, Value<'a>> {
        let d = match deadline {
            Some(Expr { kind: ExprKind::Ident(n), .. }) if n == "none" => None,
            Some(x) => Some(Duration::from_millis(int_or_dur(&self.eval(x)?).max(0) as u64)),
            None => None,
        };
        let start = Instant::now();
        let outer = self.io_until;
        if let Some((d, end)) = d.and_then(|d| Some((d, start.checked_add(d)?))) {
            if outer.is_none_or(|(e, _)| end < e) {
                self.io_until = Some((end, d));
            }
        }
        let st = Rc::new(RefCell::new(ScopeState { deadline: d, start, io_until: self.io_until, closed: false, actors: Vec::new(), tasks: Vec::new(), trim_at: 8, cancelled: false }));
        let mark = self.env.len();
        self.env.push((param.into(), Value::Scope(st.clone())));
        let r = match self.eval(body) {
            Ok(v) | Err(Ctrl::Return(v)) => Ok(v),
            Err(c) => Err(c),
        };
        self.env.truncate(mark);
        let r = self.finish_tasks(&st, r, span);
        self.io_until = outer;
        let expired = {
            let s = st.borrow();
            s.deadline.filter(|d| s.start.elapsed() > *d)
        };
        st.borrow_mut().closed = true;
        let actors = std::mem::take(&mut st.borrow_mut().actors);
        let mut failure = None;
        for a in &actors {
            let mut a = a.borrow_mut();
            a.stopped = true;
            if let (Some(f), false) = (&a.failed, a.observed) {
                failure.get_or_insert(format!("actor `{}` failed: {f}", plain(&a.name)));
            }
        }
        let v = r?;
        if let Some(f) = failure {
            return self.panic(span, f);
        }
        if let Some(d) = expired {
            return self.panic(span, format!("scope deadline of {} exceeded", show(&Value::Duration(d.as_millis() as i64), true)));
        }
        Ok(v)
    }

    fn scope_method(&mut self, m: &str, st: Rc<RefCell<ScopeState<'a>>>, a0: Value<'a>, a1: Value<'a>, span: Span) -> R<'a, Value<'a>> {
        if m == "cancel" {
            let ids: Vec<usize> = {
                let mut s = st.borrow_mut();
                s.cancelled = true;
                s.tasks.iter().map(|t| t.0).collect()
            };
            self.sched.cancel(&ids, STOPPED);
            return Ok(Value::Unit);
        }
        self.deadline_check(&st, span)?;
        let r = match m {
            "spawn" | "spawn_isolated" => self.spawn_task(a0, &st, m == "spawn_isolated", span)?,
            "par_map" => self.par_map(a0, a1, span)?,
            "map" | "map_result" => {
                let items = list_of(&a0);
                let mut out = Vec::with_capacity(items.len());
                for x in items.iter() {
                    let v = self.call_value(&a1, vec![x.clone()], span)?;
                    self.deadline_check(&st, span)?;
                    if m == "map_result" {
                        if let Value::Variant(var) = &v {
                            if &*var.name == "Err" {
                                return Ok(v);
                            }
                            out.push(var.fields[0].1.clone());
                            continue;
                        }
                    }
                    out.push(v);
                }
                let l = Value::List(Rc::new(out));
                if m == "map_result" {
                    ok(l)
                } else {
                    l
                }
            }
            "start" => {
                let Value::ActorInit(name) = a0 else { return self.panic(span, "internal error: bad actor") };
                let decl = self.actors[&*name];
                let mut fields: Env<'a> = Vec::new();
                for f in &decl.fields {
                    let v = self.with_env(Vec::new(), |s| s.eval(&f.init))?;
                    fields.push((f.name.as_str().into(), v));
                }
                self.actor_invariant(decl, &fields, span)?;
                let inst = Rc::new(RefCell::new(ActorInst {
                    name,
                    fields,
                    queue: VecDeque::new(),
                    running: false,
                    failed: None,
                    observed: false,
                    stopped: false,
                    reply: None,
                }));
                st.borrow_mut().actors.push(inst.clone());
                Value::Actor(inst)
            }
            _ => return self.panic(span, format!("internal error: no scope method `{m}`")),
        };
        self.deadline_check(&st, span)?;
        Ok(r)
    }

    /// `s.par_map(xs, f)`: `f` on every element on a pool of OS threads (`MIZAN_THREADS`, else the
    /// available cores), results in input order. The checker admits only a pure `f` over plain
    /// data (M0470), so each worker gets its own interpreter and its own deep copies of `f` and of
    /// its slice of `xs`, made here before any worker starts: no `Rc` a worker can reach is
    /// reachable from another thread. The workers' results are taken only after every worker has
    /// been joined. When workers panic, the panic of the lowest element index is raised, the one a
    /// sequential `map` would raise.
    fn par_map(&mut self, xs: Value<'a>, f: Value<'a>, span: Span) -> R<'a, Value<'a>> {
        let items = list_of(&xs);
        if items.is_empty() {
            return Ok(Value::List(Rc::new(Vec::new())));
        }
        let threads = par_threads().min(items.len());
        let chunk = items.len().div_ceil(threads);
        // Everything a worker can reach is its own: a fresh interpreter, a deep copy of `f` and
        // of its chunk, all made here before the threads start. Results move back after `join`.
        let jobs: Vec<_> = items.chunks(chunk).map(|c| AssertSend((self.worker(), deep(&f), c.iter().map(deep).collect::<Vec<_>>()))).collect();
        let _ = threads;
        if let Some(l) = &mut self.lane {
            l.pause();
        }
        let outs: Vec<Result<Vec<Value<'a>>, Panic>> = std::thread::scope(|sc| {
            let hs: Vec<_> = jobs
                .into_iter()
                .map(|job| {
                    std::thread::Builder::new().stack_size(TASK_STACK).spawn_scoped(sc, move || {
                        let (mut w, f, xs) = job.into_inner();
                        if let Some(l) = &mut w.lane {
                            l.resume();
                        }
                        let mut out = Vec::with_capacity(xs.len());
                        let mut failed = None;
                        for x in xs {
                            match w.call_value(&f, vec![x], span) {
                                Ok(v) | Err(Ctrl::Return(v)) => out.push(v),
                                Err(Ctrl::Panic(p)) => {
                                    failed = Some(*p);
                                    break;
                                }
                                Err(_) => out.push(Value::Unit),
                            }
                        }
                        drop(f);
                        drop(w);
                        AssertSend(match failed {
                            Some(p) => Err(p),
                            None => Ok(out),
                        })
                    })
                })
                .collect();
            hs.into_iter()
                .map(|h| match h {
                    Ok(h) => h.join().map(AssertSend::into_inner).unwrap_or_else(|_| {
                        Err(Panic { message: "internal error: the interpreter failed inside a worker".into(), span, notes: Vec::new() })
                    }),
                    Err(e) => Err(Panic { message: format!("cannot start a worker thread: {e}"), span, notes: Vec::new() }),
                })
                .collect()
        });
        if let Some(l) = &mut self.lane {
            l.resume();
        }
        let mut all = Vec::with_capacity(items.len());
        for o in outs {
            match o {
                Ok(v) => all.extend(v),
                Err(p) => return Err(Ctrl::Panic(Box::new(p))),
            }
        }
        Ok(Value::List(Rc::new(all)))
    }

    /// A fresh interpreter for a `par_map` worker: no shared output, scheduler or `Rc`.
    fn worker(&self) -> Interp<'a> {
        Interp {
            fns: self.fns.clone(),
            impls: self.impls.clone(),
            impl_of: self.impl_of.clone(),
            records: self.records.clone(),
            aliases: self.aliases.clone(),
            actors: self.actors.clone(),
            variants: self.variants.iter().map(|(k, (e, i, fs))| (*k, (*e, *i, fs.iter().map(|f| Rc::from(&**f)).collect()))).collect(),
            consts: Default::default(),
            order_keys: self.order_keys,
            laws: self.laws.clone(),
            traits: self.traits.clone(),
            tests: Vec::new(),
            info: self.info,
            sm: self.sm,
            env: Vec::new(),
            tyenv: self.tyenv.clone(),
            depth: 0,
            handler_depth: 0,
            io_until: self.io_until,
            in_old: false,
            old_uses: HashMap::new(),
            out: SharedOut::new(Box::new(std::io::sink())),
            errout: SharedOut::new(Box::new(std::io::sink())),
            args: self.args.clone(),
            sched: Sched::new(),
            me: 0,
            select_turn: HashMap::new(),
            owned: Vec::new(),
            std: Default::default(),
            coverage: self.coverage.clone(),
            lane: self.lane.as_ref().map(|l| Box::new(l.fork())),
            owners: self.owners.clone(),
        }
    }

    fn child(&mut self, id: usize) -> Interp<'a> {
        Interp {
            fns: self.fns.clone(),
            impls: self.impls.clone(),
            impl_of: self.impl_of.clone(),
            records: self.records.clone(),
            aliases: self.aliases.clone(),
            actors: self.actors.clone(),
            variants: self.variants.clone(),
            consts: self.consts.clone(),
            order_keys: self.order_keys,
            laws: self.laws.clone(),
            traits: self.traits.clone(),
            tests: Vec::new(),
            info: self.info,
            sm: self.sm,
            env: Vec::new(),
            tyenv: self.tyenv.clone(),
            depth: 0,
            handler_depth: 0,
            io_until: self.io_until,
            in_old: false,
            old_uses: HashMap::new(),
            out: self.out.clone(),
            errout: self.errout.clone(),
            args: self.args.clone(),
            sched: self.sched.clone(),
            me: id,
            select_turn: HashMap::new(),
            owned: Vec::new(),
            std: self.std.clone(),
            coverage: self.coverage.clone(),
            lane: self.lane.as_ref().map(|l| Box::new(l.fork())),
            owners: self.owners.clone(),
        }
    }

    /// A failed blocking operation (deadlock or cancellation) as a panic at `span`.
    fn block_panic(&self, msg: String, span: Span) -> Ctrl<'a> {
        let mut lines = msg.lines();
        let message = lines.next().unwrap_or("").to_string();
        Ctrl::Panic(Box::new(Panic { message, span, notes: lines.map(|l| l.to_string()).collect() }))
    }

    fn block_on(&mut self, what: String, keys: Vec<u64>, until: Option<Instant>, span: Span) -> R<'a, ()> {
        self.block_for(Wait { what, keys, until, io: None }, span)
    }

    fn block_for(&mut self, w: Wait, span: Span) -> R<'a, ()> {
        if self.handler_depth > 0 {
            return self.panic(span, format!("an actor handler cannot block: it would {}", w.what));
        }
        // What was printed is seen before a wait.
        let _ = self.out.flush();
        self.parked(|s| s.sched.block(s.me, w)).map_err(|m| self.block_panic(m, span))
    }

    /// The end of a task whose scope was cancelled before the task could start: `f` does not run,
    /// and the resources it was given drop.
    fn unstarted(&mut self, f: &Value<'a>, why: &str, span: Span) -> R<'a, Value<'a>> {
        let r = Err(self.block_panic(why.into(), span));
        let Value::Func(func) = f else { return r };
        let Func::Closure { body, env, .. } = &**func else { return r };
        let caps = match self.info.ann.own.move_caps.get(&body.id) {
            Some(ns) => ns.iter().filter_map(|n| env.iter().rposition(|(k, _)| &**k == n.as_str())).collect(),
            None => Vec::new(),
        };
        self.with_env(env.clone(), |s| {
            s.owned = caps;
            s.leave(0, r)
        })
    }

    /// The panic `p` of an isolated task: written to stderr, and its `TaskPanic`. Both come from
    /// the rendered text, as in the native runtime (`mz_task_panic`).
    fn contain(&mut self, p: &Panic, id: usize) -> Value<'a> {
        let text = p.render(self.sm);
        let _ = self.out.flush();
        eprintln!("{text}  = contained in {}", self.sched.name(id));
        let (message, rest) = text.strip_prefix("panic: ").unwrap_or(&text).split_once("\n  --> ").unwrap_or((&text, ""));
        let mut lines = rest.lines();
        let location = lines.next().unwrap_or("");
        let notes = lines.filter_map(|l| l.strip_prefix("  = ")).map(string).collect();
        let fields = vec![("message".into(), string(message)), ("location".into(), string(location)), ("notes".into(), Value::List(Rc::new(notes)))];
        Value::Record(Rc::new(Rec { name: "TaskPanic".into(), fields }))
    }

    /// Start a task for `f` in scope `st` and run it until it blocks or finishes.
    fn spawn_task(&mut self, f: Value<'a>, st: &Rc<RefCell<ScopeState<'a>>>, isolated: bool, span: Span) -> R<'a, Value<'a>> {
        // A scope that spawns for as long as the program runs holds only the tasks that matter.
        let full = st.borrow().tasks.len() >= st.borrow().trim_at;
        if full {
            let mut s = st.borrow_mut();
            let all = std::mem::take(&mut s.tasks);
            let (done, left): (Vec<_>, Vec<_>) = all.into_iter().partition(|t| matches!(t.1.borrow().result, Some(Ok(_))));
            s.tasks = left;
            s.trim_at = s.trim_at.max(s.tasks.len() * 2);
            drop(s);
            let done: Vec<TaskEntry<'a>> = done;
            for (_, _, h) in done {
                let _ = h.join();
            }
        }
        let loc = self.sm.location(span);
        let id = self.sched.add(|i| format!("task #{i} (spawned at {loc})"));
        let slot = Rc::new(RefCell::new(TaskSlot { id, result: None, cancelled: false }));
        if st.borrow().cancelled {
            self.sched.cancel(&[id], STOPPED);
        }
        let mut child = self.child(id);
        child.io_until = st.borrow().io_until;
        let sched = self.sched.clone();
        let state = AssertSend((child, f, slot.clone()));
        let job: Box<dyn FnOnce() + Send + 'a> = Box::new(move || {
            let (mut child, f, slot) = state.into_inner();
            sched.first_turn(id);
            if let Some(l) = &mut child.lane {
                l.resume();
            }
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match sched.cancelled(id) {
                Some(why) => child.unstarted(&f, why, span),
                None => child.call_value(&f, Vec::new(), span),
            }));
            let mut res = match r {
                Ok(Ok(v)) | Ok(Err(Ctrl::Return(v))) => Ok(v),
                Ok(Err(Ctrl::Panic(p))) => Err(*p),
                Ok(Err(_)) => Ok(Value::Unit),
                Err(_) => Err(Panic { message: "internal error: the interpreter failed inside a task".into(), span, notes: Vec::new() }),
            };
            if let Err(p) = &res {
                let cancelled = is_cancel(&p.message) && sched.cancelled(id).is_some();
                slot.borrow_mut().cancelled = cancelled;
                // A deadlock concerns the whole program, and no task contains its own cancellation.
                if isolated && !cancelled && !(sched.deadlocked() && p.message.starts_with("deadlock:")) {
                    res = Ok(err(child.contain(p, id)));
                }
            } else if isolated {
                res = res.map(ok);
            }
            slot.borrow_mut().result = Some(res);
            drop(child);
            drop(f);
            drop(slot);
            sched.finish(id);
        });
        // SAFETY: the thread only borrows data that lives for `'a` (the program, the check results,
        // the source map), and it is joined in `finish_tasks` before the scope that spawned it
        // returns, which is before `'a` ends.
        let job: Box<dyn FnOnce() + Send + 'static> = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'a>, Box<dyn FnOnce() + Send + 'static>>(job) };
        let h = match std::thread::Builder::new().name(format!("mizan-task-{id}")).stack_size(TASK_STACK).spawn(job) {
            Ok(h) => h,
            Err(e) => return self.panic(span, format!("cannot start a task: {e}")),
        };
        st.borrow_mut().tasks.push((id, slot.clone(), h));
        self.parked(|s| s.sched.start(s.me, id)).map_err(|m| self.block_panic(m, span))?;
        let failed = match &*slot.borrow() {
            TaskSlot { result: Some(Err(p)), cancelled: false, .. } => Some(p.clone()),
            _ => None,
        };
        if let Some(p) = failed {
            return Err(Ctrl::Panic(Box::new(p)));
        }
        Ok(Value::Task(slot))
    }

    fn join(&mut self, slot: &Rc<RefCell<TaskSlot<'a>>>, span: Span) -> R<'a, Value<'a>> {
        loop {
            let (id, done) = {
                let s = slot.borrow();
                (s.id, s.result.clone())
            };
            match done {
                Some(Ok(v)) => return Ok(v),
                Some(Err(p)) => return Err(Ctrl::Panic(Box::new(p))),
                None => {
                    let what = format!("join {}", self.sched.name(id));
                    self.block_on(what, vec![TASK_KEY + id as u64], None, span)?;
                }
            }
        }
    }

    /// Wait for every task of the scope, cancelling them when the scope failed; then report the
    /// first failure: the scope body's, a deadlock, or the first task panic in spawn order.
    fn finish_tasks(&mut self, st: &Rc<RefCell<ScopeState<'a>>>, r: R<'a, Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        let tasks = std::mem::take(&mut st.borrow_mut().tasks);
        if tasks.is_empty() {
            return r;
        }
        let pending = |ts: &[TaskEntry<'a>]| -> Vec<usize> {
            ts.iter().filter(|t| t.1.borrow().result.is_none()).map(|t| t.0).collect()
        };
        let failed = r.is_err() || tasks.iter().any(|t| matches!(&*t.1.borrow(), TaskSlot { result: Some(Err(_)), cancelled: false, .. }));
        let loc = self.sm.location(span);
        // The cancellation of this task itself reaches the tasks below it, also while it waits.
        let (mut stopped, mut cut) = (false, false);
        loop {
            let left = pending(&tasks);
            let mine = self.sched.cancelled(self.me);
            if let (false, Some(why)) = (stopped, if failed { Some(CANCELLED) } else { mine }) {
                stopped = true;
                cut = mine.is_some() && !left.is_empty();
                self.sched.cancel(&left, why);
            }
            if left.is_empty() {
                break;
            }
            let names: Vec<String> = left.iter().map(|i| format!("#{i}")).collect();
            let what = format!("leave the scope at {loc} (tasks {} have not finished)", names.join(", "));
            let _ = self.out.flush();
            self.parked(|s| s.sched.block_always(s.me, Wait { what, keys: left.iter().map(|i| TASK_KEY + *i as u64).collect(), until: None, io: None }));
        }
        let mut first_panic = None;
        for (_, slot, h) in tasks {
            let _ = h.join();
            if let TaskSlot { result: Some(Err(p)), cancelled: false, .. } = &*slot.borrow() {
                first_panic.get_or_insert_with(|| p.clone());
            }
        }
        // A body that failed only because it was cancelled reports a task's own panic instead.
        let r = match (r, &first_panic) {
            (Err(Ctrl::Panic(b)), Some(p)) if is_cancel(&b.message) => Err(Ctrl::Panic(Box::new(p.clone()))),
            (r, _) => r,
        };
        let v = r?;
        if let Err(m) = self.sched.check(self.me) {
            // A scope cut short by this task's cancellation has no value.
            if self.sched.deadlocked() || cut && first_panic.is_none() {
                return Err(self.block_panic(m, span));
            }
        }
        if let Some(p) = first_panic {
            return Err(Ctrl::Panic(Box::new(p)));
        }
        Ok(v)
    }

    fn make_channel(&mut self, capacity: &'a Expr, span: Span) -> R<'a, Value<'a>> {
        let cap = match self.eval(capacity)? {
            Value::Int(n) => n,
            _ => return self.panic(span, "internal error: channel capacity is not an Int"),
        };
        if cap < 1 {
            return self.panic(capacity.span, format!("channel capacity must be at least 1, got {cap}"));
        }
        let id = self.sched.chan_id();
        let chan = Rc::new(RefCell::new(Chan { id, cap: cap as usize, buf: VecDeque::new(), closed: false, origin: self.sm.location(span) }));
        let tx = Value::Sender(Rc::new(SenderTok { chan: chan.clone(), sched: self.sched.clone() }));
        Ok(Value::Tuple(Rc::new(vec![tx, Value::Receiver(chan)])))
    }

    fn chan_send(&mut self, c: &Rc<RefCell<Chan<'a>>>, v: Value<'a>, try_send: bool, span: Span) -> R<'a, Value<'a>> {
        let mut v = Some(v);
        let r = self.chan_send_in(c, &mut v, try_send, span);
        // A value the send still holds when it panics (closed channel, cancellation, deadlock)
        // drops with the frames it leaves (docs/resources.md).
        if let (Err(Ctrl::Panic(p)), Some(x), false) = (&r, v.take(), try_send) {
            let mut p = p.clone();
            if let Err(Ctrl::Panic(q)) = self.drop_value(x) {
                p.notes.push(unwind_note(&q, self.sm));
            }
            return Err(Ctrl::Panic(p));
        }
        r
    }

    fn chan_send_in(&mut self, c: &Rc<RefCell<Chan<'a>>>, v: &mut Option<Value<'a>>, try_send: bool, span: Span) -> R<'a, Value<'a>> {
        loop {
            let (id, cap, origin) = {
                let mut ch = c.borrow_mut();
                if ch.closed {
                    let id = ch.id;
                    drop(ch);
                    return self.panic(span, format!("send on closed channel #{id}"));
                }
                if ch.buf.len() < ch.cap {
                    ch.buf.push_back(v.take().unwrap_or(Value::Unit));
                    let id = ch.id;
                    drop(ch);
                    self.sched.wake(id);
                    return Ok(if try_send { ok(Value::Unit) } else { Value::Unit });
                }
                (ch.id, ch.cap, ch.origin.clone())
            };
            if try_send {
                let full = Value::Record(Rc::new(Rec { name: "Full".into(), fields: vec![("capacity".into(), Value::Int(cap as i64))] }));
                return Ok(err(full));
            }
            self.block_on(format!("send to channel #{id} (full, capacity {cap}, created at {origin})"), vec![id], None, span)?;
        }
    }

    fn chan_recv(&mut self, c: &Rc<RefCell<Chan<'a>>>, span: Span) -> R<'a, Value<'a>> {
        loop {
            let (id, origin) = {
                let mut ch = c.borrow_mut();
                if let Some(v) = ch.buf.pop_front() {
                    let id = ch.id;
                    drop(ch);
                    self.sched.wake(id);
                    return Ok(some(v));
                }
                if ch.closed {
                    return Ok(none());
                }
                (ch.id, ch.origin.clone())
            };
            self.block_on(format!("receive from channel #{id} (created at {origin})"), vec![id], None, span)?;
        }
    }

    fn select(&mut self, e: &'a Expr, arms: &'a [SelectArm]) -> R<'a, Value<'a>> {
        let mut chans: Vec<Option<Rc<RefCell<Chan<'a>>>>> = Vec::with_capacity(arms.len());
        let (mut deadline, mut after, mut closed) = (None, None, None);
        for (i, a) in arms.iter().enumerate() {
            chans.push(None);
            match &a.kind {
                SelectKind::Recv { chan, .. } => match self.eval(chan)? {
                    Value::Receiver(c) => chans[i] = Some(c),
                    _ => return self.panic(chan.span, "internal error: select on a non-receiver"),
                },
                SelectKind::After(d) => {
                    let ms = int_or_dur(&self.eval(d)?).max(0) as u64;
                    deadline = Some(Instant::now() + Duration::from_millis(ms));
                    after = Some(i);
                }
                SelectKind::Closed => closed = Some(i),
            }
        }
        let n = arms.len().max(1);
        let turn = self.select_turn.entry(e.id).or_insert(0);
        let start = *turn % n;
        *turn += 1;
        loop {
            for k in 0..arms.len() {
                let i = (start + k) % n;
                let Some(c) = &chans[i] else { continue };
                let got = {
                    let mut ch = c.borrow_mut();
                    ch.buf.pop_front().map(|v| (v, ch.id))
                };
                if let Some((v, id)) = got {
                    self.sched.wake(id);
                    let SelectKind::Recv { pat, .. } = &arms[i].kind else { unreachable!() };
                    let mark = self.env.len();
                    self.match_pat(pat, &v);
                    let r = self.eval(&arms[i].body);
                    return self.leave(mark, r);
                }
            }
            let open: Vec<u64> = chans.iter().flatten().filter(|c| !c.borrow().closed).map(|c| c.borrow().id).collect();
            if open.is_empty() {
                if let Some(i) = closed {
                    return self.eval(&arms[i].body);
                }
            }
            if let (Some(d), Some(i)) = (deadline, after) {
                if Instant::now() >= d {
                    return self.eval(&arms[i].body);
                }
            }
            if open.is_empty() && deadline.is_none() {
                return self.panic(e.span, "every channel of this `select` is closed and it has no `closed` arm");
            }
            let names: Vec<String> = open.iter().map(|i| format!("#{i}")).collect();
            let what = if names.is_empty() { "wait for the `after` arm of a select".to_string() } else { format!("select on channel(s) {}", names.join(", ")) };
            self.block_on(what, open, deadline, e.span)?;
        }
    }

    fn actor_invariant(&mut self, decl: &'a ActorDecl, fields: &Env<'a>, span: Span) -> R<'a, ()> {
        if decl.invariants.is_empty() {
            return Ok(());
        }
        self.with_env(fields.clone(), |s| {
            for inv in &decl.invariants {
                if !s.eval_bool(inv)? {
                    return Err(s.contract_failure(&format!("invariant of actor `{}` violated:", plain(&decl.name)), inv, span));
                }
            }
            Ok(())
        })
    }

    fn send(&mut self, actor: &Rc<RefCell<ActorInst<'a>>>, h: &str, args: Vec<Value<'a>>, span: Span) -> R<'a, ()> {
        {
            let mut a = actor.borrow_mut();
            if a.stopped {
                return self.panic(span, format!("actor `{}` has stopped: its scope has ended", plain(&a.name)));
            }
            if a.failed.is_some() {
                return Ok(());
            }
            a.queue.push_back(Msg { handler: h.to_string(), args, span, reply: false });
            if a.running {
                return Ok(());
            }
        }
        self.drain(actor);
        Ok(())
    }

    fn ask(&mut self, actor: &Rc<RefCell<ActorInst<'a>>>, h: &str, args: Vec<Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        if self.handler_depth > 0 {
            return self.panic(span, "`ask` was called while an actor handler is running; handlers must not block");
        }
        {
            let mut a = actor.borrow_mut();
            if a.stopped {
                return self.panic(span, format!("actor `{}` has stopped: its scope has ended", plain(&a.name)));
            }
            a.queue.push_back(Msg { handler: h.to_string(), args, span, reply: true });
        }
        self.drain(actor);
        let mut a = actor.borrow_mut();
        if let Some(f) = &a.failed {
            let msg = f.clone();
            a.observed = true;
            return Ok(err(variant("AskError", "Failed", vec![("message".into(), string(msg))])));
        }
        Ok(ok(a.reply.take().unwrap_or(Value::Unit)))
    }

    /// Run queued messages one at a time, each to completion.
    fn drain(&mut self, actor: &Rc<RefCell<ActorInst<'a>>>) {
        actor.borrow_mut().running = true;
        loop {
            let (msg, fields, name) = {
                let mut a = actor.borrow_mut();
                if a.failed.is_some() {
                    a.queue.clear();
                    break;
                }
                match a.queue.pop_front() {
                    Some(m) => (m, std::mem::take(&mut a.fields), a.name.clone()),
                    None => break,
                }
            };
            let decl = self.actors[&*name];
            let hd = decl.handlers.iter().find(|x| x.name == msg.handler).expect("handler");
            // The handler gets the only reference to each field, so it changes them in place. The
            // fields of an actor that failed are never read again.
            let mut finals = Vec::new();
            self.handler_depth += 1;
            let r = self.call_decl(hd, Vec::new(), fields, msg.args, msg.span, &mut finals);
            self.handler_depth -= 1;
            let r = r.and_then(|v| {
                let nfields: Env<'a> = decl.fields.iter().zip(finals).map(|(f, v)| (Rc::from(f.name.as_str()), v)).collect();
                self.actor_invariant(decl, &nfields, msg.span)?;
                Ok((v, nfields))
            });
            let mut a = actor.borrow_mut();
            match r {
                Ok((v, nfields)) => {
                    a.fields = nfields;
                    if msg.reply {
                        a.reply = Some(v);
                    }
                }
                Err(Ctrl::Panic(p)) => {
                    a.failed = Some(format!("{} (in handler `{}` at {})", p.message, msg.handler, self.sm.location(p.span)));
                }
                Err(_) => {}
            }
        }
        actor.borrow_mut().running = false;
    }

    // ===== entry points =====
    /// Run `main`. Returns `Some(text)` when main returned `Err(e)`.
    pub fn run_main(&mut self) -> Result<Option<String>, Panic> {
        let Some(d) = self.fns.get("main").copied() else {
            return Err(Panic { message: "no `main` function".into(), span: Span::default(), notes: Vec::new() });
        };
        self.sched = Sched::new();
        let vals = if d.params.is_empty() { Vec::new() } else { vec![Value::Cap(Cap::System)] };
        let r = self.call_decl(d, Vec::new(), Vec::new(), vals, d.name_span, &mut Vec::new());
        self.flush();
        match r {
            Ok(Value::Variant(x)) if &*x.name == "Err" => Ok(Some(show(&x.fields[0].1, false))),
            Ok(_) => Ok(None),
            Err(Ctrl::Panic(p)) => Err(*p),
            Err(_) => Ok(None),
        }
    }

    /// Call the top-level function `name`, which takes no parameters, and return its value
    /// (used by the differential test against the Lean reference evaluator).
    pub fn call_fn(&mut self, name: &str) -> Result<Value<'a>, Panic> {
        let Some(d) = self.fns.get(name).copied() else {
            return Err(Panic { message: format!("no function `{name}`"), span: Span::default(), notes: Vec::new() });
        };
        self.sched = Sched::new();
        let r = self.call_decl(d, Vec::new(), Vec::new(), Vec::new(), d.name_span, &mut Vec::new());
        self.flush();
        match r {
            Ok(v) | Err(Ctrl::Return(v)) => Ok(v),
            Err(Ctrl::Panic(p)) => Err(*p),
            Err(_) => Err(Panic { message: "`break` or `continue` outside a loop".into(), span: d.name_span, notes: Vec::new() }),
        }
    }

    /// Runs `main`'s body from its statement `skip` on, with `env` holding the bindings that the
    /// statements before `skip` made in an earlier run (empty on the first run, when `main`'s
    /// capability parameter is bound here). Returns how the run ended and the bindings after it,
    /// so an embedder (the REPL) runs each statement once and keeps its state between inputs.
    pub fn run_main_from(&mut self, skip: usize, env: Env<'a>) -> (Result<Option<String>, Panic>, Env<'a>) {
        let none = |m: &str| Err(Panic { message: m.into(), span: Span::default(), notes: Vec::new() });
        let Some(d) = self.fns.get("main").copied() else {
            return (none("no `main` function"), env);
        };
        let Some(Expr { kind: ExprKind::Block(stmts), .. }) = d.body.as_ref() else {
            return (none("`main` has no block body"), env);
        };
        self.sched = Sched::new();
        self.tyenv.clear();
        self.env = env;
        if let Some(p) = d.params.first() {
            if self.lookup(&p.name).is_none() {
                self.env.push((Rc::from(p.name.as_str()), Value::Cap(Cap::System)));
            }
        }
        let r = self.block(stmts.get(skip..).unwrap_or(&[]));
        self.flush();
        let env = std::mem::take(&mut self.env);
        let is_err = |v: &Value<'a>| match v {
            Value::Variant(x) if &*x.name == "Err" => Some(show(&x.fields[0].1, false)),
            _ => None,
        };
        let r = match r {
            Ok(v) | Err(Ctrl::Return(v)) => Ok(is_err(&v)),
            Err(Ctrl::Panic(p)) => Err(*p),
            Err(_) => Ok(None),
        };
        (r, env)
    }

    pub fn run_tests(&mut self) -> Vec<TestReport> {
        let tests = self.tests.clone();
        let mut out = Vec::new();
        for t in tests {
            self.sched = Sched::new();
            self.env.clear();
            self.tyenv.clear();
            let r = self.eval(&t.body);
            self.flush();
            let result = match r {
                Err(Ctrl::Panic(p)) => Err(p.render(self.sm)),
                _ => Ok(()),
            };
            out.push(TestReport { name: t.name.clone(), result });
        }
        out
    }

    fn gen(&mut self, t: &Ty, rng: &mut Rng, depth: u32) -> Option<Value<'a>> {
        Some(match t {
            Ty::Int => Value::Int(match rng.next() % 10 {
                0 => [0, 1, -1][(rng.next() % 3) as usize],
                1 => rng.range(-1000, 1000),
                _ => rng.range(-100, 100),
            }),
            Ty::Sized(k) => {
                let v = match rng.next() % 8 {
                    0 => IntKind::min(*k),
                    1 => IntKind::max(*k),
                    2 => 0,
                    _ => i128::from(rng.range(-100, 100)),
                };
                sized(*k, k.saturate(v))
            }
            Ty::Bool => Value::Bool(rng.next().is_multiple_of(2)),
            Ty::Str => {
                let chars: Vec<char> = "abcxyz AZ09".chars().collect();
                let n = rng.next() % 6;
                string((0..n).map(|_| chars[(rng.next() % chars.len() as u64) as usize]).collect::<String>())
            }
            Ty::Named(n, _) if depth < 5 => {
                let fields = self.info.records.get(n)?.clone();
                for _ in 0..100 {
                    let mut fs: Env<'a> = Vec::new();
                    for (f, ft) in &fields {
                        fs.push((f.as_str().into(), self.gen(ft, rng, depth + 1)?));
                    }
                    let rec = Rec { name: n.as_str().into(), fields: fs };
                    if self.check_invariants(&rec, Span::default()).is_ok() {
                        return Some(Value::Record(Rc::new(rec)));
                    }
                }
                return None;
            }
            _ => return None,
        })
    }

    /// Property-test every trait law against every impl whose values can be generated.
    pub fn run_laws(&mut self, seed: u64, cases: usize) -> Vec<LawReport> {
        let mut rng = Rng(seed);
        let mut reports = Vec::new();
        for lc in &self.info.laws {
            let name = names::shown(&format!("{}.{} for {}", lc.trait_name, lc.law_name, lc.impl_ty));
            if !lc.generatable {
                reports.push(LawReport { name, outcome: LawOutcome::Skipped("cannot generate values of its parameter types yet".into()) });
                continue;
            }
            let law = self.laws[&(lc.trait_name.clone(), lc.law_name.clone())];
            let mut outcome = LawOutcome::Passed(cases);
            'cases: for _ in 0..cases {
                let mut env: Env<'a> = Vec::new();
                for (p, t) in &lc.params {
                    match self.gen(t, &mut rng, 0) {
                        Some(v) => env.push((p.as_str().into(), v)),
                        None => {
                            outcome = LawOutcome::Skipped(names::shown(&format!("could not generate a valid `{t}`")));
                            break 'cases;
                        }
                    }
                }
                let shown: Vec<String> = env.iter().map(|(n, v)| format!("{n} = {}", show(v, false))).collect();
                self.tyenv = vec![("Self".into(), lc.impl_ty.clone())];
                let r = self.with_env(env, |s| s.eval_bool(&law.body));
                self.tyenv.clear();
                match r {
                    Ok(true) => {}
                    Ok(false) => {
                        outcome = LawOutcome::Failed(format!("counterexample: {}", shown.join(", ")));
                        break;
                    }
                    Err(Ctrl::Panic(p)) => {
                        outcome = LawOutcome::Failed(format!("counterexample: {} (panicked: {})", shown.join(", "), p.message));
                        break;
                    }
                    Err(_) => {}
                }
            }
            self.flush();
            reports.push(LawReport { name, outcome });
        }
        reports
    }
}

fn int_or_dur(v: &Value) -> i64 {
    match v {
        Value::Duration(ms) | Value::Int(ms) => *ms,
        _ => 0,
    }
}
