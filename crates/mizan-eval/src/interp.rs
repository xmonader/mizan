//! The reference interpreter. It runs the lowered form of a program (`code.rs`, docs/interpreter.md),
//! trusts the checker's annotations and re-checks at run time everything the language promises to
//! check in Checked mode: overflow, bounds, contracts, invariants, refinements and loop measures.
use mizan_check::names::{self, plain};
use mizan_check::harness;
use crate::code::*;
use crate::coverage::Coverage;
use crate::profile::{function_name, place, Lane, Profile};
use crate::value::*;
use mizan_check::{CheckOutput, LawCase, ConvMode, IntKind, Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{SourceMap, Span};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};
use crate::sched::{is_cancel, over_text, End, Sched, Wait, CANCELLED, STOPPED, TASK_KEY};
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

/// Why an evaluation ended early. The value of a `break` or `return` is in `Interp::passing`.
pub enum Ctrl {
    Break,
    Continue,
    Return,
    Panic(Box<Panic>),
}

pub type R<T> = Result<T, Ctrl>;

/// The keys of a place, in order. Most places have one at most.
#[derive(Default)]
struct Keys<'a>(Option<Key<'a>>, Vec<Key<'a>>);

impl<'a> Keys<'a> {
    fn push(&mut self, k: Key<'a>) {
        if self.0.is_none() {
            self.0 = Some(k);
        } else {
            self.1.push(k);
        }
    }

    fn get(&self, i: usize) -> Option<&Key<'a>> {
        if i == 0 {
            self.0.as_ref()
        } else {
            self.1.get(i - 1)
        }
    }

    fn last(&self) -> Option<&Key<'a>> {
        self.1.last().or(self.0.as_ref())
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut Key<'a>> {
        self.0.iter_mut().chain(&mut self.1)
    }
}

/// A place whose keys have been evaluated.
struct Place<'a> {
    /// Where its variable is in `Interp::stack`.
    slot: usize,
    code: Ref<PlaceCode<'a>>,
    keys: Keys<'a>,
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

const NOT_GENERATABLE: &str = "cannot generate values of its parameter types yet";

/// A generated value as the harness of a compiled backend writes it.
fn literal(v: &Value) -> harness::Value {
    match v {
        Value::Int(n) => harness::Value::Int(i128::from(*n)),
        Value::Sized(k, bits) => harness::Value::Int(if k.signed() { i128::from(*bits) } else { i128::from(*bits as u64) }),
        Value::Bool(b) => harness::Value::Bool(*b),
        Value::Str(s) => harness::Value::Str(s.to_string()),
        Value::Record(r) => harness::Value::Record(r.name.to_string(), r.fields.iter().map(|(f, v)| (f.to_string(), literal(v))).collect()),
        _ => unreachable!("`gen` makes no other values"),
    }
}

/// `show` of the value that `v` stands for.
fn show_literal(v: &harness::Value) -> String {
    match v {
        harness::Value::Int(n) => n.to_string(),
        harness::Value::Bool(b) => b.to_string(),
        // The generated strings need no escapes.
        harness::Value::Str(s) => format!("\"{s}\""),
        harness::Value::Record(name, fields) => {
            let fields: Vec<String> = fields.iter().map(|(f, v)| format!("{f}: {}", show_literal(v))).collect();
            format!("{}({})", plain(name), fields.join(", "))
        }
    }
}

pub struct Interp<'a> {
    program: Arc<Program<'a>>,
    sm: &'a SourceMap,
    /// The variables of all calls in progress, and the arguments of those that are being made.
    stack: Vec<Value<'a>>,
    /// Where the frame of the running function starts in `stack`.
    base: usize,
    /// Places in `stack` that own a resource, innermost last (docs/resources.md).
    owned: Vec<usize>,
    /// The value that a `break` or `return` on its way carries.
    passing: Value<'a>,
    /// A panic of a callback, to raise when the C function that called it returns (callback.rs).
    pub(crate) callback_panic: Option<Ctrl>,
    /// Values of the constants used so far, by the address of their function, shared by the tasks
    /// of the program.
    consts: Rc<RefCell<HashMap<usize, Value<'a>>>>,
    /// Buffered values of channels that are gone, in a program with resources.
    orphans: Option<Orphans<'a>>,
    made: Made<'a>,
    /// The `order_key` of each type that was compared, if it has one.
    order_fns: HashMap<&'a str, Option<Ref<Inst<'a>>>>,
    depth: usize,
    handler_depth: usize,
    /// The enclosing scope deadline that waits end at (`ScopeState::end`).
    pub(crate) end: End,
    /// The same in the time of fake clocks.
    pub(crate) limits: Limits,
    /// How many scopes this task has open itself.
    scopes: usize,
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
    /// The bytes of each literal that was asked for, by where the literal is in the code.
    literals: std::collections::HashMap<usize, Rc<Vec<u8>>>,
    /// The call stack with its times, for `mizan profile`.
    lane: Option<Box<Lane>>,
    /// The names of methods' types and modules, by declaration, for the profile.
    owners: Arc<HashMap<usize, Owner>>,
}

/// Values that literals and variants without fields gave before, so that a loop does not build them
/// anew. Each has one place, by the address of its text in the source or of its enum's name, and
/// takes it from whatever was there.
#[derive(Default)]
struct Made<'a> {
    texts: Vec<Option<(&'a str, Value<'a>)>>,
    units: Vec<Option<Value<'a>>>,
}

impl<'a> Made<'a> {
    const PLACES: usize = 256;

    fn place(s: &str, i: usize) -> usize {
        let a = s.as_ptr() as usize;
        (a ^ (a >> 8) ^ s.len()).wrapping_add(i) % Self::PLACES
    }

    fn text(&self, s: &str) -> Option<&Value<'a>> {
        self.texts.get(Self::place(s, 0))?.as_ref().filter(|(t, _)| std::ptr::eq(*t, s)).map(|(_, v)| v)
    }

    #[cold]
    fn keep_text(&mut self, s: &'a str, v: Value<'a>) {
        self.texts.resize(Self::PLACES, None);
        self.texts[Self::place(s, 0)] = Some((s, v));
    }

    fn unit(&self, r: &VariantRef<'a>) -> Option<&Value<'a>> {
        let v = self.units.get(Self::place(r.enum_name, r.idx))?.as_ref()?;
        matches!(v, Value::Variant(x) if std::ptr::eq(x.enum_name, r.enum_name) && x.idx == r.idx && same(x.name, r.name)).then_some(v)
    }

    #[cold]
    fn keep_unit(&mut self, r: &VariantRef<'a>, v: Value<'a>) {
        self.units.resize(Self::PLACES, None);
        self.units[Self::place(r.enum_name, r.idx)] = Some(v);
    }
}

#[path = "lower.rs"]
mod lower;

#[path = "quick.rs"]
mod quick;
pub use quick::Pure;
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
        Ty::Range => "Range".into(),
        Ty::List(_) => "List".into(),
        Ty::Map(..) => "Map".into(),
        Ty::Option(_) => "Option".into(),
        Ty::Result(..) => "Result".into(),
        Ty::Named(n, _) => n.clone(),
        _ => return None,
    })
}

/// A task of the scope failed: its unfinished siblings are cancelled at once, and what the scope's
/// body waits for inside the scope fails too.
fn fail_scope(sched: &Sched, st: &RefCell<ScopeState>) {
    let mut s = st.borrow_mut();
    s.cancelled = Some(CANCELLED);
    let left: Vec<usize> = s.tasks.iter().filter(|t| t.1.borrow().result.is_none()).map(|t| t.0).collect();
    sched.cancel(&left, CANCELLED);
    if !s.ending {
        sched.cut(s.body, s.depth);
    }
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
/// (M0470); they would become `Unit` in the copy, so that no worker can touch their `Rc`.
fn deep<'a>(v: &Value<'a>) -> Value<'a> {
    let fields = |fs: &[(&'a str, Value<'a>)]| fs.iter().map(|(n, x)| (*n, deep(x))).collect();
    match v {
        Value::Str(s) => string(&**s),
        Value::Bytes(b) => Value::Bytes(Rc::new((**b).clone())),
        Value::List(l) => Value::List(Rc::new(l.iter().map(deep).collect())),
        Value::Tuple(l) => Value::Tuple(l.iter().map(deep).collect()),
        Value::Map(m) => Value::Map(Rc::new(m.iter().map(|(k, x)| (Key(deep(&k.0), k.1.as_ref().map(|f| Box::new(deep(f)))), deep(x))).collect())),
        Value::Record(r) => Value::Record(Rc::new(Rec { name: r.name, fields: fields(&r.fields) })),
        Value::Variant(x) => Value::Variant(Rc::new(Var { idx: x.idx, enum_name: x.enum_name, name: x.name, fields: fields(&x.fields).into() })),
        Value::Args(a) => Value::Args(Rc::new((**a).clone())),
        Value::ActorInit(n) => Value::ActorInit(n),
        Value::Dyn(d) => Value::Dyn(Rc::new(DynVal { ty: d.ty.clone(), val: deep(&d.val) })),
        Value::Func(f) => {
            let kind = match &f.kind {
                FuncKind::Inst(i) => FuncKind::Inst(*i),
                FuncKind::Dyn { trait_name, name, targs } => FuncKind::Dyn { trait_name, name, targs: targs.clone() },
                FuncKind::Closure { code, captures } => FuncKind::Closure { code: *code, captures: captures.iter().map(deep).collect() },
                FuncKind::Static(r) => FuncKind::Static(*r),
            };
            Value::Func(Rc::new(Func { program: f.program.clone(), kind }))
        }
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

/// The same name? Names of one declaration are mostly one text, which needs no comparison.
#[inline]
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && (std::ptr::eq(a, b) || a == b)
}

fn field_of<'v, 'a>(cur: &'v Value<'a>, f: &FieldRef<'a>) -> Result<&'v Value<'a>, String> {
    match cur {
        Value::Record(r) => match r.fields.get(f.at) {
            Some((n, v)) if same(n, f.name) => Ok(v),
            _ => r.fields.iter().find(|(n, _)| *n == f.name).map(|(_, v)| v).ok_or_else(|| format!("no field `{}`", f.name)),
        },
        Value::Tuple(t) => t.get(f.at).ok_or_else(|| format!("no tuple field `{}`", f.name)),
        _ => Err("invalid place".into()),
    }
}

fn index_of<'v, 'a>(cur: &'v Value<'a>, k: &Key<'a>) -> Result<&'v Value<'a>, String> {
    match cur {
        Value::List(l) => {
            let i = int(&k.0);
            usize::try_from(i).ok().and_then(|i| l.get(i)).ok_or_else(|| format!("index {i} is out of bounds for a list of length {}", l.len()))
        }
        Value::Map(m) => m.get(k).ok_or_else(|| format!("key {} not found in map", show(&k.0, false))),
        _ => Err("invalid place".into()),
    }
}

fn field_mut<'v, 'a>(cur: &'v mut Value<'a>, f: &FieldRef<'a>) -> Result<&'v mut Value<'a>, String> {
    match cur {
        Value::Record(r) => {
            let r = Rc::make_mut(r);
            let at = match r.fields.get(f.at) {
                Some((n, _)) if same(n, f.name) => Some(f.at),
                _ => r.fields.iter().position(|(n, _)| *n == f.name),
            };
            at.map(|i| &mut r.fields[i].1).ok_or_else(|| format!("no field `{}`", f.name))
        }
        Value::Tuple(t) => Rc::make_mut(t).get_mut(f.at).ok_or_else(|| format!("no tuple field `{}`", f.name)),
        _ => Err("invalid place".into()),
    }
}

fn index_mut<'v, 'a>(cur: &'v mut Value<'a>, k: &Key<'a>) -> Result<&'v mut Value<'a>, String> {
    match cur {
        Value::List(l) => {
            let (i, len) = (int(&k.0), l.len());
            if i < 0 || i as usize >= len {
                return Err(format!("index {i} is out of bounds for a list of length {len}"));
            }
            Ok(&mut Rc::make_mut(l)[i as usize])
        }
        Value::Map(m) => Rc::make_mut(m).get_mut(k).ok_or_else(|| format!("key {} not found in map", show(&k.0, false))),
        _ => Err("invalid place".into()),
    }
}

fn nav<'v, 'a>(mut cur: &'v Value<'a>, path: &[Way<'a>], keys: &Keys<'a>) -> Result<&'v Value<'a>, String> {
    let mut k = 0;
    for w in path {
        cur = match w {
            Way::Field(f) => field_of(cur, f)?,
            Way::Index(_) => {
                k += 1;
                index_of(cur, keys.get(k - 1).ok_or("invalid place")?)?
            }
        };
    }
    Ok(cur)
}

fn nav_mut<'v, 'a>(mut cur: &'v mut Value<'a>, path: &[Way<'a>], keys: &Keys<'a>) -> Result<&'v mut Value<'a>, String> {
    let mut k = 0;
    for w in path {
        cur = match w {
            Way::Field(f) => field_mut(cur, f)?,
            Way::Index(_) => {
                k += 1;
                index_mut(cur, keys.get(k - 1).ok_or("invalid place")?)?
            }
        };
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
        let out = SharedOut::new(out);
        let errout = SharedOut::new(Box::new(std::io::stderr()));
        let mut it = Interp::on(Program::new(modules, info, sm), out, errout, args, Sched::new());
        let resources = modules.iter().flat_map(|m| &m.items).any(|i| matches!(&i.kind, ItemKind::Record(r) if r.resource));
        it.orphans = resources.then(Default::default);
        it
    }

    /// An interpreter of `program` in which nothing has run yet.
    fn on(program: Arc<Program<'a>>, out: SharedOut, errout: SharedOut, args: Vec<String>, sched: Arc<Sched>) -> Self {
        Interp {
            sm: program.sm,
            program,
            stack: Vec::new(),
            base: 0,
            owned: Vec::new(),
            passing: Value::Unit,
            callback_panic: None,
            consts: Default::default(),
            orphans: None,
            made: Made::default(),
            order_fns: HashMap::new(),
            depth: 0,
            handler_depth: 0,
            end: None,
            limits: None,
            scopes: 0,
            out,
            errout,
            args,
            sched,
            me: 0,
            select_turn: HashMap::new(),
            std: Default::default(),
            literals: Default::default(),
            lane: None,
            owners: Default::default(),
        }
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
    #[cold]
    fn panic<T>(&self, span: Span, msg: impl Into<String>) -> R<T> {
        Err(Ctrl::Panic(Box::new(Panic { message: msg.into(), span, notes: Vec::new() })))
    }

    /// The end of a function's body: what `return` carries is its value.
    #[inline]
    fn returned(&mut self, r: R<Value<'a>>) -> R<Value<'a>> {
        match r {
            Err(Ctrl::Return) => Ok(self.passed()),
            r => r,
        }
    }

    /// The value of the `break` or `return` that arrives here.
    fn passed(&mut self) -> Value<'a> {
        std::mem::replace(&mut self.passing, Value::Unit)
    }

    /// Run `f` on a frame of its own that starts with `vals`.
    fn in_frame<T>(&mut self, vals: impl IntoIterator<Item = Value<'a>>, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let start = self.stack.len();
        self.stack.extend(vals);
        let saved = std::mem::replace(&mut self.base, start);
        let r = f(self);
        self.base = saved;
        self.stack.truncate(start);
        self.disown(start);
        r
    }

    /// Forget the owners from `mark` on.
    fn disown(&mut self, mark: usize) {
        while self.owned.last().is_some_and(|&i| i >= mark) {
            self.owned.pop();
        }
    }

    /// Leave a scope that started at `mark`: drop the resources its variables still own, last
    /// declared first, then forget the variables. This runs on every exit, a panic included (a
    /// panic unwinds through the scope).
    #[inline]
    fn leave<T>(&mut self, mark: usize, r: R<T>) -> R<T> {
        let r = if self.owned.last().is_some_and(|&i| i >= mark) { self.drop_owned(mark, r) } else { r };
        self.stack.truncate(mark);
        match r {
            Ok(v) if self.orphans.is_some() => self.collect().map(|()| v),
            r => r,
        }
    }

    /// Run the `drop` blocks of what was buffered in channels that have gone since the last call
    /// (docs/resources.md). Called after each statement and on leaving a scope.
    #[cold]
    #[inline(never)]
    fn collect(&mut self) -> R<()> {
        loop {
            let Some(v) = self.orphans.as_ref().and_then(|q| q.borrow_mut().pop_front()) else { return Ok(()) };
            // The `drop` blocks have `return`s of their own.
            let passing = self.passed();
            let done = self.drop_value(v);
            self.passing = passing;
            done?;
        }
    }

    /// Drop the resources owned from `mark` on. A drop that panics while the scope is left normally
    /// starts that unwinding: the remaining drops still run. A drop that panics while a panic
    /// already unwinds is stopped and recorded as a note on the first panic, which goes on.
    #[cold]
    #[inline(never)]
    fn drop_owned<T>(&mut self, mark: usize, r: R<T>) -> R<T> {
        // The `drop` blocks have `return`s of their own.
        let passing = self.passed();
        let mut out = r;
        while let Some(&i) = self.owned.last() {
            if i < mark {
                break;
            }
            self.owned.pop();
            if i >= self.stack.len() {
                continue;
            }
            let v = std::mem::replace(&mut self.stack[i], Value::Unit);
            if let Err(c) = self.drop_value(v) {
                match (&mut out, c) {
                    (Err(Ctrl::Panic(p)), Ctrl::Panic(q)) => p.notes.push(unwind_note(&q, self.sm)),
                    (_, c) => out = Err(c),
                }
            }
        }
        self.passing = passing;
        out
    }

    /// Run the `drop` blocks of the resources inside `v`: a resource record's own block first,
    /// then its fields in reverse declaration order; list elements first to last.
    fn drop_value(&mut self, v: Value<'a>) -> R<()> {
        match &v {
            Value::Record(r) => {
                if let Some(code) = self.program.record(r.name) {
                    if let Some(body) = &code.drop {
                        let vars = std::iter::once(v.clone()).chain(r.fields.iter().map(|f| f.1.clone()));
                        self.in_frame(vars, |s| {
                            let r = s.eval(body);
                            s.returned(r).map(|_| ())
                        })?;
                    }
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

    /// A failed contract: the expression text and the values of its free variables.
    #[cold]
    fn contract_failure(&self, what: &str, c: &Contract<'a>, span: Span) -> Box<Panic> {
        let text = self.sm.snippet(c.span);
        let vals: Vec<String> = c.shown.iter().map(|(n, i)| format!("{n} = {}", show(&self.stack[self.base + *i as usize], false))).collect();
        let mut notes = Vec::new();
        if !vals.is_empty() {
            notes.push(format!("where {}", vals.join(", ")));
        }
        Box::new(Panic { message: format!("{what} `{text}`"), span, notes })
    }

    fn deadline_check(&self, st: &Rc<RefCell<ScopeState<'a>>>, span: Span) -> R<()> {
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
    /// Call `inst`, whose arguments are on top of the stack, from `base` on (after the fields of
    /// the actor, for a handler). They stay there for the caller, who takes back what the `inout`
    /// ones hold, also after a panic, and removes them.
    fn call_frame(&mut self, inst: Ref<Inst<'a>>, base: usize, span: Span) -> R<Value<'a>> {
        if self.depth >= MAX_DEPTH {
            return self.panic(span, format!("call depth limit of {MAX_DEPTH} exceeded (unbounded recursion?)"));
        }
        let code = inst.code();
        let top = base + code.slots;
        debug_assert_eq!(self.stack.len(), top, "arguments of {}", inst.decl.name);
        self.depth += usize::from(!inst.core);
        if self.lane.is_some() {
            self.enter_lane(&inst);
        }
        let saved = std::mem::replace(&mut self.base, base);
        let r = match (&code.extra, &code.body) {
            (None, Body::Code(b)) => {
                let r = self.eval(b);
                self.returned(r)
            }
            _ => self.call_full(&inst, code, span),
        };
        // Owned `sink` parameters drop when the call ends, also when it panics.
        let r = if self.owned.last().is_some_and(|&i| i >= base) { self.drop_owned(base, r) } else { r };
        self.stack.truncate(top);
        self.base = saved;
        self.depth -= usize::from(!inst.core);
        if self.lane.is_some() && !inst.core {
            self.leave_lane();
        }
        match r {
            // A panic inside a built-in written in Mizan is the caller's.
            Err(Ctrl::Panic(mut p)) if inst.core && inst.decl.body.as_ref().is_some_and(|b| b.span.file == p.span.file) => {
                p.span = span;
                Err(Ctrl::Panic(p))
            }
            r => r,
        }
    }

    #[cold]
    #[inline(never)]
    fn enter_lane(&mut self, inst: &Inst<'a>) {
        if let Some(l) = self.lane.as_mut().filter(|_| !inst.core) {
            let key = inst.decl as *const FnDecl as usize;
            let (owner, module) = self.owners.get(&key).map_or((None, None), |(o, m)| (o.as_deref(), m.as_deref()));
            l.enter(key, || function_name(inst.decl, owner, module, self.sm));
        }
    }

    #[cold]
    #[inline(never)]
    fn leave_lane(&mut self) {
        if let Some(l) = &mut self.lane {
            l.leave();
        }
    }

    /// The body of a call with contracts, owned parameters or a body that is not Mizan code.
    #[inline(never)]
    fn call_full(&mut self, inst: &Inst<'a>, code: &FnCode<'a>, call_span: Span) -> R<Value<'a>> {
        let (d, base) = (inst.decl, self.base);
        let none: &[Contract<'a>] = &[];
        let ensures = code.extra.as_ref().map_or(none, |x| &x.ensures);
        if let Some(x) = &code.extra {
            self.owned.extend(x.owned.iter().map(|&i| base + i as usize));
            for req in &x.requires {
                if !self.bool(&req.cond)? {
                    let mut p = self.contract_failure("precondition failed:", req, call_span);
                    p.notes.push(format!("the caller of `{}` must ensure it (declared at {})", plain(&d.name), self.sm.location(req.span)));
                    return Err(Ctrl::Panic(p));
                }
            }
            for &i in &x.old_copies {
                self.stack.push(self.stack[base + i as usize].clone());
            }
            for n in &x.old_values {
                let v = self.eval(n)?;
                self.stack.push(v);
            }
        }
        let v = match &code.body {
            Body::Code(b) => {
                let r = self.eval(b);
                self.returned(r)?
            }
            Body::Foreign => {
                let args: Vec<Value<'a>> = self.stack[base + inst.fields.len()..base + code.slots].to_vec();
                crate::ffi::call(self, d, &args, call_span)?
            }
            // `std.password`'s memory loop runs as compiled code (password.rs).
            Body::PwFill => {
                let n = base + code.slots;
                let (passes, lanes) = (int(&self.stack[n - 2]), int(&self.stack[n - 1]));
                let done = match &mut self.stack[n - 3] {
                    Value::List(words) => password::fill_list(Rc::make_mut(words).as_mut_slice(), passes, lanes),
                    _ => false,
                };
                if !done {
                    return self.panic(call_span, "internal error: bad call of `pw_fill`");
                }
                Value::Unit
            }
        };
        if !ensures.is_empty() {
            self.stack.push(v.clone());
            for en in ensures {
                if !self.bool(&en.cond)? {
                    let mut p = self.contract_failure("postcondition failed:", en, en.span);
                    p.notes.push(format!("`{}` broke its own guarantee", plain(&d.name)));
                    return Err(Ctrl::Panic(p));
                }
            }
            self.stack.pop();
        }
        Ok(v)
    }

    /// Evaluate the arguments of a call in written order into the frame of the callee, which
    /// starts at the returned position. The value of an `inout` argument is only read by `lend`,
    /// when all of them have been evaluated; until then its slot holds `Unit`.
    fn push_args(&mut self, args: &Args<'a>, places: &mut Vec<InOut<'a>>) -> R<usize> {
        let base = self.stack.len();
        if !args.in_order {
            self.stack.resize(base + args.n, Value::Unit);
        }
        for (i, a) in &args.items {
            let v = match a {
                ArgCode::Value(n) => self.eval(n),
                ArgCode::Place(_) if args.variables => Ok(Value::Unit),
                ArgCode::Place(p) => self.place(p).map(|place| {
                    places.push(InOut { param: *i as usize, place });
                    Value::Unit
                }),
            };
            match v {
                Ok(v) if args.in_order => self.stack.push(v),
                Ok(v) => self.stack[base + *i as usize] = v,
                Err(c) => {
                    self.stack.truncate(base);
                    return Err(c);
                }
            }
        }
        places.sort_by_key(|p| p.param);
        Ok(base)
    }

    #[inline(never)]
    fn call(&mut self, c: &Call<'a>, span: Span) -> R<Value<'a>> {
        if c.args.lends && c.args.variables {
            let base = self.push_args(&c.args, &mut Vec::new())?;
            self.swap_lent(&c.args, base);
            let r = self.call_frame(c.inst, base, span);
            self.swap_lent(&c.args, base);
            self.stack.truncate(base);
            return r;
        }
        if c.args.lends {
            let mut places = Vec::new();
            let base = self.push_args(&c.args, &mut places)?;
            return self.lend(base, places, false, c.owned, span, |s| s.call_frame(c.inst, base, span));
        }
        let base = self.push_args(&c.args, &mut Vec::new())?;
        let r = self.call_frame(c.inst, base, span);
        self.stack.truncate(base);
        r
    }

    /// What `lend` does for whole variables: move each into the frame of the callee at `base`, or back.
    fn swap_lent(&mut self, args: &Args<'a>, base: usize) {
        for (i, a) in &args.items {
            if let ArgCode::Place(p) = a {
                self.stack.swap(self.base + p.slot as usize, base + *i as usize);
            }
        }
    }

    /// Make `call` with `places` lent to its `inout` parameters; the other arguments are in the
    /// frame at `base`. Each value is moved out of its place for the call, so that the callee
    /// holds the only reference to it and changes it in place, and moved back when the call
    /// returns or panics: whoever owns a resource then drops the value the callee left. Nothing
    /// reads the places in between: the callee has its own frame, and the checker keeps the
    /// places of one call apart (different variables, or different fields of one). `dyn_recv`: the
    /// receiver's place holds a `dyn` value, and the callee takes the value inside.
    fn lend(&mut self, base: usize, mut places: Vec<InOut<'a>>, dyn_recv: bool, owned: bool, span: Span, call: impl FnOnce(&mut Self) -> R<Value<'a>>) -> R<Value<'a>> {
        let r = self.lend_in(base, &mut places, dyn_recv, span, call);
        self.stack.truncate(base);
        let places: Vec<&Place<'a>> = places.iter().map(|io| &io.place).collect();
        self.recheck_call(owned, &places, r?, span)
    }

    fn lend_in(&mut self, base: usize, places: &mut [InOut<'a>], dyn_recv: bool, span: Span, call: impl FnOnce(&mut Self) -> R<Value<'a>>) -> R<Value<'a>> {
        for io in places.iter_mut() {
            self.norm_place(&mut io.place, span)?;
        }
        for io in places.iter() {
            if let Err(m) = self.at(&io.place) {
                return self.panic(span, m);
            }
        }
        let mut dyn_ty = None;
        for io in places.iter() {
            let Ok(at) = self.at_mut(&io.place) else { continue };
            let mut v = std::mem::replace(at, Value::Unit);
            if let (true, 0, Value::Dyn(b)) = (dyn_recv, io.param, &v) {
                let b = b.clone();
                drop(v);
                let b = Rc::try_unwrap(b).unwrap_or_else(|b| DynVal { ty: b.ty.clone(), val: b.val.clone() });
                dyn_ty = Some(b.ty);
                v = b.val;
            }
            self.stack[base + io.param] = v;
        }
        let r = call(self);
        for io in places.iter() {
            let v = std::mem::replace(&mut self.stack[base + io.param], Value::Unit);
            let v = match dyn_ty.take() {
                Some(ty) if io.param == 0 => Value::Dyn(Rc::new(DynVal { ty, val: v })),
                _ => v,
            };
            if let Ok(at) = self.at_mut(&io.place) {
                *at = v;
            }
        }
        r
    }

    /// Call a trait method on the `dyn` value that is argument 0: the impl of the concrete type
    /// behind it. The arguments were placed by the trait's parameter names, which the checker used.
    #[inline(never)]
    fn call_dyn(&mut self, c: &CallDyn<'a>, span: Span) -> R<Value<'a>> {
        let mut places = Vec::new();
        let base = self.push_args(&c.args, &mut places)?;
        let lent = places.first().is_some_and(|p| p.param == 0);
        let st = if lent {
            let r = self.norm_place(&mut places[0].place, span).and_then(|()| match self.at(&places[0].place) {
                Ok(Value::Dyn(b)) => Ok(b.ty.clone()),
                Ok(_) => self.panic(span, "internal error: not a dyn value"),
                Err(m) => self.panic(span, m),
            });
            if r.is_err() {
                self.stack.truncate(base);
            }
            r?
        } else {
            self.undyn(base, span)?
        };
        let inst = self.dyn_method(&st, c.trait_name, c.name, &c.targs, span)?;
        self.lend(base, places, lent, c.owned, span, |s| s.call_frame(inst, base, span))
    }

    /// Put the value inside the `dyn` value at `at` of the stack in its place; its type.
    fn undyn(&mut self, at: usize, span: Span) -> R<Arc<Ty>> {
        let (ty, val) = match &self.stack[at] {
            Value::Dyn(d) => (d.ty.clone(), d.val.clone()),
            _ => return self.panic(span, "internal error: not a dyn value"),
        };
        self.stack[at] = val;
        Ok(ty)
    }

    /// `targs` are the types given for the parameters of the trait.
    fn dyn_method(&self, st: &Ty, trait_name: &str, name: &str, targs: &[Ty], span: Span) -> R<Ref<Inst<'a>>> {
        match self.program.method(st, trait_name, targs, name) {
            Some(i) => Ok(i),
            None => self.panic(span, format!("internal error: no implementation of `{name}` for `{st}`")),
        }
    }

    /// Call the function value that `f` gives, lending the places of the `inout` arguments.
    #[inline(never)]
    fn call_function(&mut self, f: &Node<'a>, args: &Args<'a>, span: Span) -> R<Value<'a>> {
        let f = self.eval(f)?;
        let mut places = Vec::new();
        let base = self.push_args(args, &mut places)?;
        if places.is_empty() {
            let r = self.apply(&f, base, span);
            self.stack.truncate(base);
            return r;
        }
        self.lend(base, places, false, false, span, |s| s.apply(&f, base, span))
    }

    pub fn call_value(&mut self, f: &Value<'a>, vals: impl IntoIterator<Item = Value<'a>>, span: Span) -> R<Value<'a>> {
        let base = self.stack.len();
        self.stack.extend(vals);
        let r = self.apply(f, base, span);
        self.stack.truncate(base);
        r
    }

    /// Call the top-level function `name`, which has no type parameters (used to run macros).
    pub fn call_named(&mut self, name: &str, vals: Vec<Value<'a>>, span: Span) -> R<Value<'a>> {
        let Some(d) = self.program.fns.get(name).copied() else { return self.panic(span, format!("no function `{name}`")) };
        let inst = self.program.inst(d, Vec::new());
        let base = self.stack.len();
        self.stack.extend(vals);
        let r = self.call_frame(inst, base, span);
        self.stack.truncate(base);
        r
    }

    /// Call the function value `f` with the arguments from `base` on, which stay where they are, as
    /// for `call_frame`.
    fn apply(&mut self, f: &Value<'a>, base: usize, span: Span) -> R<Value<'a>> {
        let Value::Func(func) = f else { return self.panic(span, "internal error: not a function") };
        match &func.kind {
            FuncKind::Inst(inst) => self.call_frame(*inst, base, span),
            FuncKind::Dyn { trait_name, name, targs } => {
                let st = self.undyn(base, span)?;
                let inst = self.dyn_method(&st, trait_name, name, targs, span)?;
                self.call_frame(inst, base, span)
            }
            FuncKind::Closure { code, captures } => {
                if self.depth >= MAX_DEPTH {
                    return self.panic(span, format!("call depth limit of {MAX_DEPTH} exceeded (unbounded recursion?)"));
                }
                let top = base + code.params.len();
                debug_assert_eq!(self.stack.len(), top, "arguments of a closure");
                self.stack.extend(captures.iter().cloned());
                self.owned.extend(code.moved.iter().map(|&i| top + i as usize));
                self.depth += 1;
                if let Some(l) = &mut self.lane {
                    l.enter(code.source as *const Expr as usize, || format!("closure {}", place(code.source.span, self.sm)));
                }
                let saved = std::mem::replace(&mut self.base, base);
                let r = self.eval(&code.body);
                let r = self.returned(r);
                let r = self.leave(top, r);
                self.base = saved;
                self.depth -= 1;
                if self.lane.is_some() {
                    self.leave_lane();
                }
                r
            }
            FuncKind::Static(f) => {
                let arg = self.stack.get(base).cloned().unwrap_or(Value::Unit);
                self.static_fn(f, arg, span)
            }
        }
    }

    fn static_fn(&mut self, f: &StaticFn<'a>, arg: Value<'a>, span: Span) -> R<Value<'a>> {
        match f {
            StaticFn::Check(r) => Ok(match self.refine_ok(r, &arg)? {
                Ok(()) => ok(arg),
                Err(m) => err(string(m)),
            }),
            StaticFn::Parse(alias) => {
                let s = str_of(&arg);
                match (s.parse::<i64>(), alias) {
                    (Err(_), _) => Ok(err(string(format!("invalid integer: \"{s}\"")))),
                    (Ok(n), None) => Ok(ok(Value::Int(n))),
                    (Ok(n), Some(a)) => Ok(match self.refine_ok(a, &Value::Int(n))? {
                        Ok(()) => ok(Value::Int(n)),
                        Err(m) => err(string(m)),
                    }),
                }
            }
            StaticFn::Res(Res::From) => Ok(arg),
            StaticFn::Res(Res::IntConv { to, mode }) => self.int_conv(*to, *mode, &arg, span),
            StaticFn::Res(Res::IntParse(k)) => Ok(Self::sized_parse(*k, &str_of(&arg))),
            StaticFn::Res(Res::MapEmpty) => Ok(Value::Map(Rc::new(BTreeMap::new()))),
            StaticFn::Res(Res::ListEmpty) => Ok(Value::List(Rc::new(Vec::new()))),
            StaticFn::Res(Res::ArgsFrom) => Ok(Value::Args(Rc::new(list_of(&arg).iter().map(|v| str_of(v).to_string()).collect()))),
            StaticFn::Res(_) => self.panic(span, "internal error: unsupported static function"),
        }
    }

    /// Does `v` satisfy the refinement `r` (and every refinement it is built on)?
    fn refine_ok(&mut self, r: &Refine<'a>, v: &Value<'a>) -> R<Result<(), String>> {
        let Some(decl) = r.decl else { return Ok(Ok(())) };
        if let Some(base) = r.base {
            if let Err(m) = self.refine_ok(&base, v)? {
                return Ok(Err(m));
            }
        }
        let AliasKind::Refined { lo, hi, .. } = &decl.kind else { return Ok(Ok(())) };
        if let Value::Int(n) = v {
            if lo.is_some_and(|l| *n < l) || hi.is_some_and(|h| *n > h) {
                let range = format!("{}..{}", lo.map(|l| l.to_string()).unwrap_or_default(), hi.map(|h| format!("={h}")).unwrap_or_default());
                return Ok(Err(format!("{n} is outside the range of {} ({range})", plain(&r.alias))));
            }
        }
        if let (AliasKind::Refined { pred: Some(e), .. }, Some(p)) = (&decl.kind, r.pred()) {
            if !self.in_frame([v.clone()], |s| s.bool(p))? {
                return Ok(Err(format!("{} does not satisfy `{}` required by {}", show(v, false), self.sm.snippet(e.span), plain(&r.alias))));
            }
        }
        Ok(Ok(()))
    }

    fn check_invariants(&mut self, inv: &Inv<'a>, rec: &Rec<'a>, span: Span) -> R<()> {
        self.in_frame(rec.fields.iter().map(|f| f.1.clone()), |s| {
            for c in inv.code() {
                if !s.bool(&c.cond)? {
                    return Err(Ctrl::Panic(s.contract_failure(&format!("invariant of `{}` violated:", plain(&inv.decl.name)), c, span)));
                }
            }
            Ok(())
        })
    }

    /// The fields of a record or a variant.
    fn make(&mut self, m: &Make<'a>) -> R<Vec<(&'a str, Value<'a>)>> {
        let mut fields: Vec<(&'a str, Value<'a>)> = Vec::with_capacity(m.names.len());
        if m.in_order {
            for (n, (_, x)) in m.names.iter().zip(&m.args) {
                fields.push((n, self.eval(x)?));
            }
        } else {
            fields.extend(m.names.iter().map(|n| (*n, Value::Unit)));
            for (i, x) in &m.args {
                fields[*i as usize].1 = self.eval(x)?;
            }
        }
        Ok(fields)
    }

    #[inline(never)]
    fn make_record(&mut self, m: &Make<'a>, span: Span) -> R<Value<'a>> {
        let rec = Rec { name: m.name, fields: self.make(m)? };
        if let Some(inv) = m.inv {
            self.check_invariants(&inv, &rec, span)?;
        }
        Ok(Value::Record(Rc::new(rec)))
    }

    #[inline(never)]
    fn make_variant(&mut self, m: &Make<'a>) -> R<Value<'a>> {
        if let ([name], [(_, x)]) = (&*m.names, &*m.args) {
            let v = self.eval(x)?;
            return Ok(variant_at(m.enum_name, m.name, m.idx, [(*name, v)]));
        }
        let fields = self.make(m)?;
        Ok(variant_at(m.enum_name, m.name, m.idx, fields))
    }

    // ===== order =====
    /// `v` with every value whose type defines an `order_key` replaced by its key, so that
    /// `cmp_values` gives the order of `v`'s type. The C runtime's `mz_order_form` does the same at
    /// the same points, so a key that panics does so at the same moment in every backend.
    fn order_form(&mut self, v: &Value<'a>, span: Span) -> R<Value<'a>> {
        if !self.program.order_keys {
            return Ok(v.clone());
        }
        Ok(match v {
            Value::List(l) => Value::List(Rc::new(l.iter().map(|x| self.order_form(x, span)).collect::<R<_>>()?)),
            Value::Tuple(l) => Value::Tuple(l.iter().map(|x| self.order_form(x, span)).collect::<R<_>>()?),
            Value::Map(m) => {
                let mut out = Vec::with_capacity(m.len() * 2);
                for (k, x) in m.iter() {
                    out.push(self.order_form(&k.0, span)?);
                    out.push(self.order_form(x, span)?);
                }
                Value::List(Rc::new(out))
            }
            Value::Record(r) => {
                if let Some(k) = self.order_key(r.name, v, span)? {
                    return Ok(k);
                }
                let mut r = (**r).clone();
                for f in &mut r.fields {
                    f.1 = self.order_form(&f.1, span)?;
                }
                Value::Record(Rc::new(r))
            }
            Value::Variant(x) => {
                if let Some(k) = self.order_key(x.enum_name, v, span)? {
                    return Ok(k);
                }
                let mut x = (**x).clone();
                for f in x.fields.iter_mut() {
                    f.1 = self.order_form(&f.1, span)?;
                }
                Value::Variant(Rc::new(x))
            }
            _ => v.clone(),
        })
    }

    fn order_key(&mut self, ty: &'a str, v: &Value<'a>, span: Span) -> R<Option<Value<'a>>> {
        let program = &self.program;
        let inst = *self.order_fns.entry(ty).or_insert_with(|| {
            let d = program.impls.get(&("Ord".to_string(), ty.to_string()))?.get("order_key")?;
            Some(program.inst(d, program.generic_env(d, &[], Some(&Ty::named(ty)), &[])))
        });
        let Some(inst) = inst else { return Ok(None) };
        let base = self.stack.len();
        self.stack.push(v.clone());
        let k = self.call_frame(inst, base, span);
        self.stack.truncate(base);
        self.order_form(&k?, span).map(Some)
    }

    /// `v` as a map key.
    fn key(&mut self, v: Value<'a>, span: Span) -> R<Key<'a>> {
        let form = if self.program.order_keys { Some(Box::new(self.order_form(&v, span)?)) } else { None };
        Ok(Key(v, form))
    }

    /// A map holding `items`; of equal keys, the first key and the last value stay.
    fn map_of(&mut self, items: Vec<(Value<'a>, Value<'a>)>, span: Span) -> R<Value<'a>> {
        let mut m = BTreeMap::new();
        for (k, v) in items {
            m.insert(self.key(k, span)?, v);
        }
        Ok(Value::Map(Rc::new(m)))
    }

    fn compare(&mut self, a: &Value<'a>, b: &Value<'a>, span: Span) -> R<std::cmp::Ordering> {
        if !self.program.order_keys {
            return Ok(cmp_values(a, b));
        }
        let (a, b) = (self.order_form(a, span)?, self.order_form(b, span)?);
        Ok(cmp_values(&a, &b))
    }

    /// Give the map keys in the path of `p` their order forms. Done once per place, when the
    /// operands have been evaluated and before the place is read or changed.
    fn norm_place(&mut self, p: &mut Place<'a>, span: Span) -> R<()> {
        if self.program.order_keys {
            for k in p.keys.iter_mut() {
                if k.1.is_none() {
                    *k = self.key(k.0.clone(), span)?;
                }
            }
        }
        Ok(())
    }

    // ===== places =====
    fn place(&mut self, p: &PlaceCode<'a>) -> R<Place<'a>> {
        let mut keys = Keys::default();
        for w in &p.path {
            if let Way::Index(n) = w {
                keys.push(Key(self.eval(n)?, None));
            }
        }
        Ok(Place { slot: self.base + p.slot as usize, code: Ref::new(p), keys })
    }

    /// The value at the place `p`.
    fn at(&self, p: &Place<'a>) -> Result<&Value<'a>, String> {
        nav(&self.stack[p.slot], &p.code.path, &p.keys)
    }

    fn at_mut(&mut self, p: &Place<'a>) -> Result<&mut Value<'a>, String> {
        nav_mut(&mut self.stack[p.slot], &p.code.path, &p.keys)
    }

    fn place_get(&mut self, p: &Place<'a>, span: Span) -> R<Value<'a>> {
        // A byte of `Bytes` is not a stored `Value`, so `nav` cannot borrow it.
        if let Some((Way::Index(_), parent)) = p.code.path.split_last() {
            if let (Ok(Value::Bytes(b)), Some(k)) = (nav(&self.stack[p.slot], parent, &p.keys), p.keys.last()) {
                return self.byte_at(b, int(&k.0), span);
            }
        }
        match self.at(p) {
            Ok(v) => Ok(v.clone()),
            Err(m) => self.panic(span, m),
        }
    }

    /// After a change of the place `p`: check the invariants of the records around it and the
    /// refinements of its parts, innermost first.
    #[inline]
    fn recheck_path(&mut self, p: &Place<'a>, span: Span) -> R<()> {
        if p.code.checks.is_empty() {
            return Ok(());
        }
        self.recheck_parts(p, span)
    }

    #[inline(never)]
    fn recheck_parts(&mut self, p: &Place<'a>, span: Span) -> R<()> {
        for (k, c) in &p.code.checks {
            let Ok(v) = nav(&self.stack[p.slot], &p.code.path[..*k as usize], &p.keys).cloned() else { continue };
            match (c, &v) {
                (Check::Inv(i), Value::Record(r)) => self.check_invariants(i, r, span)?,
                (Check::Inv(_), _) => {}
                (Check::Refine(r), v) => {
                    if let Err(m) = self.refine_ok(r, v)? {
                        return self.panic(span, format!("refinement violated: {m}"));
                    }
                }
            }
        }
        Ok(())
    }

    /// The checks after a call changed `places` and returned `v`. When one panics, nobody owns the
    /// result yet, so a resource in it (`owned`) drops here, first.
    fn recheck_call(&mut self, owned: bool, places: &[&Place<'a>], v: Value<'a>, span: Span) -> R<Value<'a>> {
        for p in places {
            if let Err(c) = self.recheck_path(p, span) {
                let mark = self.stack.len();
                if owned {
                    self.stack.push(v);
                    self.owned.push(mark);
                }
                return self.leave(mark, Err(c));
            }
        }
        Ok(v)
    }

    fn place_set(&mut self, p: &Place<'a>, v: Value<'a>, span: Span) -> R<()> {
        let code = p.code;
        let Some((last, parent)) = code.path.split_last() else {
            self.stack[p.slot] = v;
            return self.recheck_path(p, span);
        };
        let r: Result<(), String> = (|| {
            let par = nav_mut(&mut self.stack[p.slot], parent, &p.keys)?;
            match (par, last) {
                (par, Way::Field(f)) => *field_mut(par, f)? = v,
                (par, Way::Index(_)) => {
                    let k = p.keys.last().ok_or("invalid place")?;
                    match par {
                        Value::Map(m) => {
                            Rc::make_mut(m).insert(k.clone(), v);
                        }
                        Value::Bytes(b) => bytes::set_byte(b, int(&k.0), int(&v))?,
                        par => *index_mut(par, k)? = v,
                    }
                }
            }
            Ok(())
        })();
        if let Err(m) = r {
            return self.panic(span, m);
        }
        self.recheck_path(p, span)
    }

    // ===== expressions =====
    /// Count what runs from now on in `c`. Nothing may have run before.
    pub fn set_coverage(&mut self, c: Arc<Coverage>) {
        let _ = self.program.coverage.set(c);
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

    /// An `Int`.
    fn int(&mut self, n: &Node<'a>) -> R<i64> {
        if n.quick {
            if let Some(i) = self.quick_int(n) {
                return Ok(i);
            }
        }
        match &n.op {
            Op::Int(i) => Ok(*i),
            Op::Local(i) => Ok(int(&self.stack[self.base + *i as usize])),
            Op::IntBin(op, x) => {
                let a = self.int(&x[0])?;
                let b = self.int(&x[1])?;
                self.int_arith(*op, a, b, n.span)
            }
            _ => match self.eval(n)? {
                Value::Int(i) => Ok(i),
                _ => self.panic(n.span, "internal error: not an Int"),
            },
        }
    }

    #[inline]
    fn int_arith(&self, op: BinOp, x: i64, y: i64, span: Span) -> R<i64> {
        match quick::int_op(op, x, y) {
            Some(v) => Ok(v),
            None => self.no_int(op, x, y, span),
        }
    }

    #[cold]
    fn no_int(&self, op: BinOp, x: i64, y: i64, span: Span) -> R<i64> {
        match op {
            BinOp::Div | BinOp::Rem if y == 0 => self.panic(span, format!("division by zero: {x} {} 0", op.symbol())),
            _ => self.panic(span, format!("integer overflow: {x} {} {y}", op.symbol())),
        }
    }

    /// Is it `true`?
    fn bool(&mut self, n: &Node<'a>) -> R<bool> {
        if n.quick {
            if let Some(b) = self.quick_bool(n) {
                return Ok(b);
            }
        }
        match &n.op {
            Op::IntCmp(op, x) => {
                let a = self.int(&x[0])?;
                let b = self.int(&x[1])?;
                Ok(quick::int_cmp(*op, a, b))
            }
            Op::And(x) => Ok(self.bool(&x[0])? && self.bool(&x[1])?),
            Op::Or(x) => Ok(self.bool(&x[0])? || self.bool(&x[1])?),
            Op::Not(x) => Ok(!self.bool(x)?),
            _ => Ok(matches!(self.eval(n)?, Value::Bool(true))),
        }
    }

    pub(crate) fn eval(&mut self, n: &Node<'a>) -> R<Value<'a>> {
        if n.quick {
            if let Some(v) = self.quick(n) {
                return Ok(v);
            }
        }
        match &n.op {
            Op::Unit => Ok(Value::Unit),
            Op::Bool(b) => Ok(Value::Bool(*b)),
            Op::Int(i) => Ok(Value::Int(*i)),
            Op::Local(i) => Ok(self.stack[self.base + *i as usize].clone()),
            Op::IntBin(..) => Ok(Value::Int(self.int(n)?)),
            Op::IntCmp(..) | Op::And(_) | Op::Or(_) | Op::Not(_) => Ok(Value::Bool(self.bool(n)?)),
            Op::Call(c) => self.call(c, n.span),
            Op::If(x) => {
                if self.bool(&x[0])? {
                    self.eval(&x[1])
                } else {
                    self.eval(&x[2])
                }
            }
            Op::Block(steps) => {
                let mark = self.stack.len();
                let r = self.block(steps);
                self.leave(mark, r)
            }
            Op::Match(x) => self.match_arms(&x.0, &x.1, n.span),
            Op::Field(x) => self.field(&x.0, &x.1, n.span),
            Op::Index(x) => self.index(x, n.span),
            Op::Builtin(b) => self.call_builtin(b, n.span),
            Op::BuiltinMut(b) => self.call_builtin_mut(b, n.span),
            Op::Record(m) => self.make_record(m, n.span),
            Op::Variant(m) => self.make_variant(m),
            _ => self.eval_more(n),
        }
    }

    /// The rest of `eval`, apart to keep the stack frame of the common cases small.
    #[inline(never)]
    fn eval_more(&mut self, n: &Node<'a>) -> R<Value<'a>> {
        let span = n.span;
        match &n.op {
            Op::Sized(k, b) => Ok(Value::Sized(*k, *b)),
            Op::Float(f) => Ok(Value::Float(*f)),
            Op::Str(s) => {
                if let Some(v) = self.made.text(s) {
                    return Ok(v.clone());
                }
                let v = string(*s);
                self.made.keep_text(s, v.clone());
                Ok(v)
            }
            Op::Text(segs) => self.text(segs),
            Op::Move(i) => {
                let at = self.base + *i as usize;
                Ok(std::mem::replace(&mut self.stack[at], Value::Unit))
            }
            Op::Const(inst) => {
                let key = inst.address();
                if let Some(v) = self.consts.borrow().get(&key) {
                    return Ok(v.clone());
                }
                let base = self.stack.len();
                let v = self.call_frame(*inst, base, span)?;
                self.consts.borrow_mut().insert(key, v.clone());
                Ok(v)
            }
            Op::Func(f) => {
                let kind = match &f.1 {
                    FuncRef::Inst(i) => FuncKind::Inst(*i),
                    FuncRef::Dyn { trait_name, name, targs } => FuncKind::Dyn { trait_name, name, targs: targs.clone() },
                    FuncRef::Static(s) => FuncKind::Static(*s),
                };
                Ok(Value::Func(Rc::new(Func { program: f.0.keep(), kind })))
            }
            Op::UnitVariant(v) => {
                if let Some(v) = self.made.unit(v) {
                    return Ok(v.clone());
                }
                let made = variant_at(v.enum_name, v.name, v.idx, Vec::new());
                self.made.keep_unit(v, made.clone());
                Ok(made)
            }
            Op::List(items) => Ok(Value::List(Rc::new(self.values(items)?))),
            Op::Tuple(items) => Ok(Value::Tuple(match &**items {
                [a, b] => Rc::new([self.eval(a)?, self.eval(b)?]),
                items => self.values(items)?.into(),
            })),
            Op::Neg(x) => match self.eval(x)? {
                Value::Int(n) => match n.checked_neg() {
                    Some(r) => Ok(Value::Int(r)),
                    None => self.panic(span, format!("integer overflow: -({n})")),
                },
                Value::Float(f) => Ok(Value::Float(-f)),
                Value::Sized(k, b) => self.sized_neg(k, sized_get(k, b), span),
                _ => self.panic(span, "internal error: bad unary operand"),
            },
            Op::Bin(op, x) => {
                let a = self.eval(&x[0])?;
                let b = self.eval(&x[1])?;
                self.arith(*op, a, b, span)
            }
            Op::Range(x, inclusive) => {
                let a = int(&self.eval(&x[0])?);
                let b = int(&self.eval(&x[1])?);
                let b = if *inclusive {
                    match b.checked_add(1) {
                        Some(x) => x,
                        None => return self.panic(span, "integer overflow in range bound"),
                    }
                } else {
                    b
                };
                Ok(Value::Range(a, b.max(a)))
            }
            Op::CallDyn(c) => self.call_dyn(c, span),
            Op::CallValue(c) => self.call_function(&c.0, &c.1, span),
            Op::Bytes(b) => Ok(Value::Bytes(self.literals.entry(b.as_ptr() as usize).or_insert_with(|| Rc::new(b.to_vec())).clone())),
            Op::StaticBuiltin(x) => {
                let vals = self.values(&x.1)?;
                self.std_static(x.0, vals, span)
            }
            Op::Static(x) => {
                let vals = self.values(&x.1)?;
                self.static_fn(&x.0, vals.into_iter().next().unwrap_or(Value::Unit), span)
            }
            Op::Property(x) => {
                let v = self.eval(&x.0)?;
                Ok(match (x.1, &v) {
                    (s, Value::Cap(Cap::System)) if s.starts_with("sys_") => self.sys_field(s),
                    ("indices", Value::List(l)) => Value::Range(0, l.len() as i64),
                    ("seconds", Value::Int(n)) => Value::Duration(n.saturating_mul(1000)),
                    ("minutes", Value::Int(n)) => Value::Duration(n.saturating_mul(60_000)),
                    (_, Value::Int(n)) => Value::Duration(*n),
                    _ => return self.panic(span, "internal error: bad property"),
                })
            }
            Op::Try(x) => self.try_value(&x.0, x.1, span),
            Op::With(w) => self.with(w, span),
            Op::Lambda(l) => {
                let captures = l.captures.iter().map(|&i| self.stack[self.base + i as usize].clone()).collect();
                for &m in &l.moved {
                    let at = self.base + l.captures[m as usize] as usize;
                    self.stack[at] = Value::Unit;
                }
                Ok(Value::Func(Rc::new(Func { program: l.program.keep(), kind: FuncKind::Closure { code: Ref::new(l), captures } })))
            }
            Op::While(w) => self.while_loop(w),
            Op::For(x) => self.for_loop(&x.0, &x.1, &x.2, span),
            Op::Loop(body) => loop {
                match self.eval(body) {
                    Ok(_) | Err(Ctrl::Continue) => {}
                    Err(Ctrl::Break) => return Ok(self.passed()),
                    Err(c) => return Err(c),
                }
            },
            Op::Break(v) => {
                self.passing = match v {
                    Some(x) => self.eval(x)?,
                    None => Value::Unit,
                };
                Err(Ctrl::Break)
            }
            Op::Continue => Err(Ctrl::Continue),
            Op::Return(v) => {
                self.passing = match v {
                    Some(x) => self.eval(x)?,
                    None => Value::Unit,
                };
                Err(Ctrl::Return)
            }
            Op::Scope(x) => self.scope(x.0.as_ref(), &x.1, span),
            Op::Channel(capacity) => self.make_channel(capacity, span),
            Op::Select(s) => self.select(s, span),
            Op::Quant(x) => {
                let (forall, iter, body) = &**x;
                let items: Vec<Value<'a>> = match &self.eval(iter)? {
                    Value::Range(a, b) => (*a..*b).map(Value::Int).collect(),
                    Value::List(l) => l.to_vec(),
                    Value::Bytes(b) => b.iter().map(|x| Value::Int(i64::from(*x))).collect(),
                    Value::Map(m) => m.iter().map(|(k, v)| Value::Tuple(Rc::new([k.0.clone(), v.clone()]))).collect(),
                    _ => Vec::new(),
                };
                for v in items {
                    self.stack.push(v);
                    let r = self.bool(body);
                    self.stack.pop();
                    if r? != *forall {
                        return Ok(Value::Bool(!*forall));
                    }
                }
                Ok(Value::Bool(*forall))
            }
            Op::ActorNew(n) => Ok(Value::ActorInit(n)),
            Op::Message(m) => {
                let Value::Actor(actor) = self.eval(&m.recv)? else { return self.panic(span, "internal error: not an actor") };
                let base = self.push_args(&m.args, &mut Vec::new())?;
                let vals = self.stack.split_off(base);
                if m.ask {
                    self.ask(&actor, m.handler, vals, span)
                } else {
                    self.send(&actor, m.handler, vals, span)?;
                    Ok(Value::Unit)
                }
            }
            Op::DropNow(x) => {
                let v = self.eval(x)?;
                self.drop_value(v)?;
                Ok(Value::Unit)
            }
            Op::Unwanted(x) => {
                self.eval(x)?;
                Ok(Value::Unit)
            }
            Op::Narrow(x) => {
                let v = self.eval(&x.0)?;
                match self.refine_ok(&x.1, &v)? {
                    Ok(()) => Ok(v),
                    Err(m) => self.panic(span, format!("refinement violated: {m}")),
                }
            }
            Op::MakeDyn(x) => {
                let val = self.eval(&x.0)?;
                Ok(Value::Dyn(Rc::new(DynVal { ty: x.1.clone(), val })))
            }
            Op::Hit(i, x) => {
                if let Some(c) = self.program.coverage.get() {
                    c.hit(*i);
                }
                self.eval(x)
            }
            Op::Split(ways, x) => {
                let v = self.eval(x)?;
                if let Some(c) = self.program.coverage.get() {
                    let first = match &v {
                        Value::Bool(b) => *b,
                        Value::Variant(x) => matches!(x.name, "Ok" | "Some"),
                        _ => true,
                    };
                    c.hit(ways[usize::from(!first)]);
                }
                Ok(v)
            }
            Op::Fail(m) => self.panic(span, format!("internal error: {m}")),
            _ => self.eval(n),
        }
    }

    fn values(&mut self, nodes: &[Node<'a>]) -> R<Vec<Value<'a>>> {
        let mut v = Vec::with_capacity(nodes.len());
        for n in nodes {
            v.push(self.eval(n)?);
        }
        Ok(v)
    }

    fn text(&mut self, segs: &[Seg<'a>]) -> R<Value<'a>> {
        let mut s = String::new();
        for seg in segs {
            match seg {
                Seg::Lit(l) => s.push_str(l),
                Seg::Node(x) => {
                    let v = self.eval(x)?;
                    s.push_str(&show(&v, true));
                }
            }
        }
        Ok(string(s))
    }

    #[inline(never)]
    fn index(&mut self, x: &[Node<'a>; 2], span: Span) -> R<Value<'a>> {
        let r = self.eval(&x[0])?;
        let k = self.eval(&x[1])?;
        if let Value::Bytes(b) = &r {
            return self.byte_at(b, int(&k), span);
        }
        match index_of(&r, &self.key(k, span)?) {
            Ok(v) => Ok(v.clone()),
            Err(m) => self.panic(span, m),
        }
    }

    #[inline(never)]
    fn try_value(&mut self, inner: &Node<'a>, from: Option<Ref<Inst<'a>>>, span: Span) -> R<Value<'a>> {
        let v = self.eval(inner)?;
        if let Value::Variant(x) = &v {
            match (x.name, from) {
                ("Ok" | "Some", _) => return Ok(x.fields[0].1.clone()),
                ("Err", Some(from)) => {
                    let base = self.stack.len();
                    self.stack.push(x.fields[0].1.clone());
                    let c = self.call_frame(from, base, span);
                    self.stack.truncate(base);
                    let mut x2 = (**x).clone();
                    x2.fields[0].1 = c?;
                    self.passing = Value::Variant(Rc::new(x2));
                    return Err(Ctrl::Return);
                }
                ("Err" | "None", _) => {
                    self.passing = v;
                    return Err(Ctrl::Return);
                }
                _ => {}
            }
        }
        self.panic(span, "internal error: `?` on a non-Result value")
    }

    #[inline(never)]
    fn with(&mut self, w: &With<'a>, span: Span) -> R<Value<'a>> {
        match self.eval(&w.recv)? {
            Value::Record(r) => {
                let mut r2 = (*r).clone();
                for (f, x) in &w.fields {
                    let nv = self.eval(x)?;
                    if let Some(slot) = r2.fields.iter_mut().find(|(n, _)| n == f) {
                        slot.1 = nv;
                    }
                }
                if let Some(inv) = w.inv {
                    self.check_invariants(&inv, &r2, span)?;
                }
                Ok(Value::Record(Rc::new(r2)))
            }
            Value::Map(m) => {
                let mut m2 = (*m).clone();
                for (k, x) in &w.keys {
                    let k = self.eval(k)?;
                    let x = self.eval(x)?;
                    m2.insert(self.key(k, span)?, x);
                }
                Ok(Value::Map(Rc::new(m2)))
            }
            _ => self.panic(span, "internal error: bad `with` receiver"),
        }
    }

    #[inline(never)]
    fn match_arms(&mut self, scrut: &Node<'a>, arms: &[ArmCode<'a>], span: Span) -> R<Value<'a>> {
        let v = self.eval(scrut)?;
        let mark = self.stack.len();
        for arm in arms {
            if self.match_pat(&arm.pat, &v) {
                let pass = match &arm.guard {
                    Some(g) => self.bool(g),
                    None => Ok(true),
                };
                match pass {
                    Ok(true) => {
                        let r = self.eval(&arm.body);
                        return self.leave(mark, r);
                    }
                    Ok(false) => {}
                    Err(c) => {
                        self.disown(mark);
                        self.stack.truncate(mark);
                        return Err(c);
                    }
                }
            }
            self.disown(mark);
            self.stack.truncate(mark);
        }
        self.panic(span, format!("no match arm matched {}", show(&v, false)))
    }

    #[inline(never)]
    fn while_loop(&mut self, w: &While<'a>) -> R<Value<'a>> {
        let mut prev: Option<i64> = None;
        loop {
            for inv in &w.invariants {
                if !self.bool(&inv.cond)? {
                    return Err(Ctrl::Panic(self.contract_failure("loop invariant failed:", inv, inv.span)));
                }
            }
            if !self.bool(&w.cond)? {
                break;
            }
            if let Some(d) = &w.decreases {
                let m = int(&self.eval(&d.cond)?);
                if m < 0 {
                    let mut p = self.contract_failure("loop measure is negative:", d, d.span);
                    p.notes.push(format!("`decreases` must stay >= 0, but it is {m}"));
                    return Err(Ctrl::Panic(p));
                }
                if let Some(last) = prev.filter(|&p| m >= p) {
                    let mut p = self.contract_failure("loop measure did not decrease:", d, d.span);
                    p.notes.push(format!("it was {last} on the previous iteration and is {m} now"));
                    return Err(Ctrl::Panic(p));
                }
                prev = Some(m);
            }
            match self.eval(&w.body) {
                Ok(_) | Err(Ctrl::Continue) => {}
                Err(Ctrl::Break) => {
                    self.passed();
                    break;
                }
                Err(c) => return Err(c),
            }
        }
        Ok(Value::Unit)
    }

    /// One round of a `for` loop; `false` ends it.
    fn round(&mut self, pat: &Pat<'a>, v: Value<'a>, body: &Node<'a>) -> R<bool> {
        let mark = self.stack.len();
        match pat {
            Pat::Bind(false) => self.stack.push(v),
            pat => {
                self.match_pat(pat, &v);
            }
        }
        let r = self.eval(body);
        match self.leave(mark, r) {
            Ok(_) | Err(Ctrl::Continue) => Ok(true),
            Err(Ctrl::Break) => {
                self.passed();
                Ok(false)
            }
            Err(c) => Err(c),
        }
    }

    #[inline(never)]
    fn for_loop(&mut self, pat: &Pat<'a>, iter: &Node<'a>, body: &Node<'a>, span: Span) -> R<Value<'a>> {
        match self.eval(iter)? {
            Value::Range(a, b) => {
                for i in a..b {
                    if !self.round(pat, Value::Int(i), body)? {
                        break;
                    }
                }
            }
            Value::List(l) => {
                for v in l.iter() {
                    if !self.round(pat, v.clone(), body)? {
                        break;
                    }
                }
            }
            Value::Bytes(b) => {
                for x in b.iter() {
                    if !self.round(pat, Value::Int(i64::from(*x)), body)? {
                        break;
                    }
                }
            }
            Value::Map(m) => {
                let entries: Vec<Value<'a>> = m.iter().map(|(k, v)| Value::Tuple(Rc::new([k.0.clone(), v.clone()]))).collect();
                drop(m);
                for v in entries {
                    if !self.round(pat, v, body)? {
                        break;
                    }
                }
            }
            _ => return self.panic(span, "internal error: not iterable"),
        }
        Ok(Value::Unit)
    }

    /// The value of the last statement.
    fn block(&mut self, steps: &[Step<'a>]) -> R<Value<'a>> {
        let Some((last, before)) = steps.split_last() else { return Ok(Value::Unit) };
        for s in before {
            match s {
                Step::Expr(x) => {
                    self.eval(x)?;
                }
                s => self.step(s)?,
            }
            if self.orphans.is_some() {
                self.collect()?;
            }
        }
        let v = match last {
            Step::Expr(x) => self.eval(x)?,
            s => {
                self.step(s)?;
                Value::Unit
            }
        };
        if self.orphans.is_some() {
            self.collect()?;
        }
        Ok(v)
    }

    fn step(&mut self, s: &Step<'a>) -> R<()> {
        match s {
            Step::Expr(x) => {
                self.eval(x)?;
            }
            Step::Let(Pat::Bind(false), x) => {
                let v = self.eval(x)?;
                self.stack.push(v);
            }
            Step::Let(pat, x) => {
                let v = self.eval(x)?;
                self.match_pat(pat, &v);
            }
            Step::Declare(owns) => {
                if *owns {
                    self.owned.push(self.stack.len());
                }
                self.stack.push(Value::Unit);
            }
            Step::Drop(x) => {
                let v = self.eval(x)?;
                self.drop_value(v)?;
            }
            Step::Set(i, x) => {
                let v = self.eval(x)?;
                let at = self.base + *i as usize;
                self.stack[at] = v;
            }
            Step::SetInt(i, op, x, span) => {
                let at = self.base + *i as usize;
                match self.stack[at].clone() {
                    Value::Int(a) => {
                        let b = self.int(x)?;
                        self.stack[at] = Value::Int(self.int_arith(*op, a, b, *span)?);
                    }
                    a => {
                        let b = self.eval(x)?;
                        self.stack[at] = self.arith(*op, a, b, *span)?;
                    }
                }
            }
            Step::Append(x) => self.append(&x.0, &x.1)?,
            Step::Assign(a) => self.assign(a)?,
            Step::Assert(c) => {
                if !self.bool(&c.cond)? {
                    return Err(Ctrl::Panic(self.contract_failure("assertion failed:", c, c.span)));
                }
            }
            Step::Hit(i) => {
                if let Some(c) = self.program.coverage.get() {
                    c.hit(*i);
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn assign(&mut self, a: &Assign<'a>) -> R<()> {
        let target = a.place.span;
        let slot = self.base + a.place.slot as usize;
        match (a.simple, &*a.place.path) {
            (Simple::Fields, path) => {
                let none = Keys::default();
                let v = match a.op {
                    None => Some(self.eval(&a.value)?),
                    Some(op) => match nav(&self.stack[slot], path, &none) {
                        Ok(Value::Int(x)) => {
                            let x = *x;
                            let y = self.int(&a.value)?;
                            Some(Value::Int(self.int_arith(op, x, y, a.span)?))
                        }
                        _ => None,
                    },
                };
                if let Some(v) = v {
                    match nav_mut(&mut self.stack[slot], path, &none) {
                        Ok(at) => *at = v,
                        Err(m) => return self.panic(target, m),
                    }
                    return Ok(());
                }
            }
            (Simple::Element, [Way::Index(i)]) if a.op.is_none() && matches!(self.stack[slot], Value::List(_)) => {
                let i = self.int(i)?;
                let v = self.eval(&a.value)?;
                match index_mut(&mut self.stack[slot], &Key(Value::Int(i), None)) {
                    Ok(at) => *at = v,
                    Err(m) => return self.panic(target, m),
                }
                return Ok(());
            }
            (Simple::Element, [Way::Index(i)]) if matches!(self.stack[slot], Value::List(_)) => {
                // Only for a list of `Int`, whose elements are read and written without a copy.
                let quick = match (&self.stack[slot], &i.op) {
                    (Value::List(l), Op::Int(_) | Op::Local(_)) => self.quick_int(i).and_then(|i| usize::try_from(i).ok()).and_then(|i| match l.get(i) {
                        Some(Value::Int(x)) => Some((i, *x)),
                        _ => None,
                    }),
                    _ => None,
                };
                if let (Some((i, x)), Some(op)) = (quick, a.op) {
                    let y = self.int(&a.value)?;
                    let v = Value::Int(self.int_arith(op, x, y, a.span)?);
                    match index_mut(&mut self.stack[slot], &Key(Value::Int(i as i64), None)) {
                        Ok(at) => *at = v,
                        Err(m) => return self.panic(target, m),
                    }
                    return Ok(());
                }
            }
            _ => {}
        }
        let mut place = self.place(&a.place)?;
        let nv = match a.op {
            None => self.eval(&a.value)?,
            Some(op) => {
                self.norm_place(&mut place, target)?;
                let cur = self.place_get(&place, target)?;
                let rv = self.eval(&a.value)?;
                match (op, cur, rv) {
                    (BinOp::Add, Value::Str(cur), Value::Str(more)) => {
                        let Some(mut cur) = self.append_to(&place, cur, std::slice::from_ref(&more), target)? else { return Ok(()) };
                        cur.append(&more);
                        Value::Str(cur)
                    }
                    (op, cur, rv) => self.arith(op, cur, rv, a.span)?,
                }
            }
        };
        self.norm_place(&mut place, target)?;
        if a.drop_old {
            // The new value is in place before the old one drops, so a `drop` block that panics
            // leaves each of them to be dropped once; a failing bounds check drops nothing.
            let old = match self.at_mut(&place) {
                Ok(at) => std::mem::replace(at, nv),
                Err(m) => return self.panic(target, m),
            };
            self.drop_value(old)?;
            return self.recheck_path(&place, target);
        }
        self.place_set(&place, nv, target)
    }

    /// `x = x + a + b` on a `String` variable: `a` and `b` are added to `x` in place.
    #[inline(never)]
    fn append(&mut self, target: &PlaceCode<'a>, parts: &[Node<'a>]) -> R<()> {
        let place = self.place(target)?;
        let cur = str_of(&self.stack[place.slot]);
        let mut more = Vec::with_capacity(parts.len());
        for p in parts {
            more.push(str_of(&self.eval(p)?));
        }
        if let Some(mut s) = self.append_to(&place, cur, &more, target.span)? {
            // A part changed the variable: the value from before is what is added to.
            more.iter().for_each(|m| s.append(m));
            self.place_set(&place, Value::Str(s), target.span)?;
        }
        Ok(())
    }

    /// Append to the text at `place` if it is still `cur`, which was read before the parts;
    /// `cur` comes back when it is not.
    fn append_to(&mut self, place: &Place<'a>, cur: Text, more: &[Text], span: Span) -> R<Option<Text>> {
        let at = match self.at_mut(place) {
            Ok(Value::Str(at)) if at.same(&cur) => at,
            _ => return Ok(Some(cur)),
        };
        drop(cur); // so that the place holds the only reference
        more.iter().for_each(|m| at.append(m));
        self.recheck_path(place, span)?;
        Ok(None)
    }

    fn arith(&mut self, op: BinOp, a: Value<'a>, b: Value<'a>, span: Span) -> R<Value<'a>> {
        use BinOp::*;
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
            (Value::Int(x), Value::Int(y)) => Ok(Value::Int(self.int_arith(op, x, y, span)?)),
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

    /// Match `v`, pushing the values of the pattern's variables. A pattern that does not match may
    /// have pushed some.
    fn match_pat(&mut self, p: &Pat<'a>, v: &Value<'a>) -> bool {
        match (p, v) {
            (Pat::Wild, _) => true,
            (Pat::Bind(owns), v) => {
                if *owns {
                    self.owned.push(self.stack.len());
                }
                self.stack.push(v.clone());
                true
            }
            (Pat::Or(o), v) => {
                let mark = self.stack.len();
                for (i, (a, order)) in o.alts.iter().enumerate() {
                    if self.match_pat(a, v) {
                        if i > 0 {
                            // The order of the first alternative, in which resources drop.
                            self.disown(mark);
                            let got = self.stack.split_off(mark);
                            for (&at, &owns) in order.iter().zip(&o.owners) {
                                if owns {
                                    self.owned.push(self.stack.len());
                                }
                                self.stack.push(got[at as usize].clone());
                            }
                        }
                        return true;
                    }
                    self.disown(mark);
                    self.stack.truncate(mark);
                }
                false
            }
            (Pat::Int(n), Value::Int(x)) => n == x,
            (Pat::Range(a, b), Value::Int(x)) => a <= x && x <= b,
            (Pat::Int(n), Value::Sized(k, x)) => i128::from(*n) == sized_get(*k, *x),
            (Pat::Range(a, b), Value::Sized(k, x)) => (i128::from(*a)..=i128::from(*b)).contains(&sized_get(*k, *x)),
            (Pat::Str(s), Value::Str(x)) => *s == &**x,
            (Pat::Bool(b), Value::Bool(x)) => b == x,
            (Pat::Tuple(ps), Value::Tuple(xs)) => ps.iter().zip(xs.iter()).all(|(p, x)| self.match_pat(p, x)),
            (Pat::Variant(pat), Value::Variant(x)) => {
                if !same(pat.name, x.name) {
                    return false;
                }
                for (i, p) in pat.positional.iter().enumerate() {
                    match x.fields.get(i) {
                        Some((_, fv)) if self.match_pat(p, fv) => {}
                        _ => return false,
                    }
                }
                for (name, p) in &pat.fields {
                    match x.fields.iter().find(|(n, _)| same(n, name)) {
                        Some((_, fv)) if self.match_pat(p, fv) => {}
                        _ => return false,
                    }
                }
                true
            }
            _ => false,
        }
    }

    #[inline(never)]
    fn call_builtin(&mut self, b: &Builtin<'a>, span: Span) -> R<Value<'a>> {
        let r = self.eval(&b.recv)?;
        let vals = self.values(&b.args)?;
        self.builtin(b.name, r, vals, span)
    }

    #[inline(never)]
    fn call_builtin_mut(&mut self, b: &BuiltinMut<'a>, span: Span) -> R<Value<'a>> {
        if b.list_end {
            let new = match b.args.first() {
                Some(x) => Some(self.eval(x)?),
                None => None,
            };
            let at = nav_mut(&mut self.stack[self.base + b.place.slot as usize], &b.place.path, &Keys::default());
            return match (at, new) {
                (Ok(Value::List(l)), Some(v)) => {
                    Rc::make_mut(l).push(v);
                    Ok(Value::Unit)
                }
                (Ok(Value::List(l)), None) => Ok(Rc::make_mut(l).pop().map_or_else(none, some)),
                (Err(m), _) => self.panic(span, m),
                _ => self.panic(span, format!("internal error: bad mutating method `{}`", b.name)),
            };
        }
        let mut place = self.place(&b.place)?;
        let vals = self.values(&b.args)?;
        self.norm_place(&mut place, span)?;
        let r = self.builtin_mut(b.name, &place, vals, span)?;
        self.recheck_call(b.owned, &[&place], r, span)
    }

    #[inline(never)]
    fn field(&mut self, recv: &Node<'a>, f: &FieldRef<'a>, span: Span) -> R<Value<'a>> {
        let v = self.eval(recv)?;
        match &v {
            Value::Cap(Cap::System) => Ok(match f.name {
                "out" => Value::Cap(Cap::Out),
                "err" => Value::Cap(Cap::ErrOut),
                "fs" => Value::Cap(Cap::Fs),
                _ => Value::Args(Rc::new(self.args.clone())),
            }),
            _ => match field_of(&v, f) {
                Ok(x) => Ok(x.clone()),
                Err(m) => self.panic(span, format!("internal error: {m}")),
            },
        }
    }

    // ===== built-in methods =====
    fn builtin_mut(&mut self, m: &str, place: &Place<'a>, args: Vec<Value<'a>>, span: Span) -> R<Value<'a>> {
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
        let target = match self.at_mut(place) {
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

    fn builtin(&mut self, m: &str, recv: Value<'a>, args: Vec<Value<'a>>, span: Span) -> R<Value<'a>> {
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
                "first" => opt(mp.first_key_value().map(|(k, v)| Value::Tuple(Rc::new([k.0.clone(), v.clone()])))),
                "last" => opt(mp.last_key_value().map(|(k, v)| Value::Tuple(Rc::new([k.0.clone(), v.clone()])))),
                "map_range" => {
                    let (from, to) = (self.key(a0, span)?, self.key(a1, span)?);
                    // `BTreeMap::range` panics when the start is above the end.
                    let part = (from < to).then(|| mp.range(from..to).map(|(k, v)| (k.clone(), v.clone())).collect());
                    Value::Map(Rc::new(part.unwrap_or_default()))
                }
                "entries" => Value::List(Rc::new(mp.iter().map(|(k, v)| Value::Tuple(Rc::new([k.0.clone(), v.clone()]))).collect())),
                "keys" => Value::List(Rc::new(mp.keys().map(|k| k.0.clone()).collect())),
                "values" => Value::List(Rc::new(mp.values().cloned().collect())),
                "fold" => {
                    let mut acc = a0;
                    for (k, v) in mp.iter() {
                        acc = self.call_value(&a1, [acc, k.0.clone(), v.clone()], span)?;
                    }
                    acc
                }
                _ => return self.panic(span, format!("internal error: no map method `{m}`")),
            },
            (Value::Variant(x), _) if matches!(x.enum_name, "Option" | "Result") => {
                let inner = x.fields.first().map(|f| f.1.clone()).unwrap_or(Value::Unit);
                let good = matches!(x.name, "Some" | "Ok");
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
                        let v = self.call_value(&a0, [inner], span)?;
                        variant(x.enum_name, x.name, vec![(x.fields[0].0, v)])
                    }
                    "and_then" if good => self.call_value(&a0, [inner], span)?,
                    "map_err" if !good => err(self.call_value(&a0, [inner], span)?),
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

    fn list_method(&mut self, m: &str, l: Rc<Vec<Value<'a>>>, a0: Value<'a>, a1: Value<'a>, span: Span) -> R<Value<'a>> {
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
                    v.push(self.call_value(&a0, [x.clone()], span)?);
                }
                mk(v)
            }
            "filter" => {
                let mut v = Vec::new();
                for x in l.iter() {
                    if matches!(self.call_value(&a0, [x.clone()], span)?, Value::Bool(true)) {
                        v.push(x.clone());
                    }
                }
                mk(v)
            }
            "any" | "all" => {
                let want = m == "any";
                for x in l.iter() {
                    if matches!(self.call_value(&a0, [x.clone()], span)?, Value::Bool(b) if b == want) {
                        return Ok(Value::Bool(want));
                    }
                }
                Value::Bool(!want)
            }
            "fold" => {
                let mut acc = a0;
                for x in l.iter() {
                    acc = self.call_value(&a1, [acc, x.clone()], span)?;
                }
                acc
            }
            "sorted" => {
                let mut v = l.to_vec();
                if !self.program.order_keys {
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
                    let k = self.call_value(&a0, [x.clone()], span)?;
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
    fn scope(&mut self, deadline: Option<&Node<'a>>, body: &Node<'a>, span: Span) -> R<Value<'a>> {
        let d = match deadline {
            Some(x) => Some(Duration::from_millis(int_or_dur(&self.eval(x)?).max(0) as u64)),
            None => None,
        };
        let start = Instant::now();
        let outer = (self.end, self.limits.clone());
        if let Some((d, end)) = d.and_then(|d| Some((d, start.checked_add(d)?))) {
            if self.end.is_none_or(|(e, _)| end < e) {
                self.set_end(Some((end, d)));
            }
        }
        if let Some(deadline) = d {
            self.limits = Some(Rc::new(Limit { deadline, clocks: self.fake_clocks(), up: self.limits.take() }));
        }
        self.scopes += 1;
        let st = Rc::new(RefCell::new(ScopeState {
            deadline: d,
            start,
            end: self.end,
            limits: self.limits.clone(),
            body: self.me,
            depth: self.scopes,
            ending: false,
            closed: false,
            actors: Vec::new(),
            tasks: Vec::new(),
            trim_at: 8,
            cancelled: None,
        }));
        let mark = self.stack.len();
        self.stack.push(Value::Scope(st.clone()));
        let r = self.eval(body);
        let r = self.returned(r);
        self.stack.truncate(mark);
        let r = self.finish_tasks(&st, r, span);
        self.scopes -= 1;
        self.set_end(outer.0);
        self.limits = outer.1;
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
                failure.get_or_insert(format!("actor `{}` failed: {f}", plain(a.name)));
            }
        }
        let v = r?;
        if let Some(f) = failure {
            return self.panic(span, f);
        }
        if let Some(d) = expired {
            return self.panic(span, over_text(d));
        }
        Ok(v)
    }

    fn scope_method(&mut self, m: &str, st: Rc<RefCell<ScopeState<'a>>>, a0: Value<'a>, a1: Value<'a>, span: Span) -> R<Value<'a>> {
        if m == "cancel" {
            let ids: Vec<usize> = {
                let mut s = st.borrow_mut();
                s.cancelled.get_or_insert(STOPPED);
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
                    let v = self.call_value(&a1, [x.clone()], span)?;
                    self.deadline_check(&st, span)?;
                    if m == "map_result" {
                        if let Value::Variant(var) = &v {
                            if var.name == "Err" {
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
                let Some(code) = self.program.actor(name) else { return self.panic(span, "internal error: bad actor") };
                let mut fields = Vec::with_capacity(code.inits.len());
                for n in &code.inits {
                    fields.push(self.in_frame([], |s| s.eval(n))?);
                }
                self.actor_invariant(&code, &fields, span)?;
                let inst = Rc::new(RefCell::new(ActorInst {
                    end: st.borrow().end,
                    limits: st.borrow().limits.clone(),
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
    fn par_map(&mut self, xs: Value<'a>, f: Value<'a>, span: Span) -> R<Value<'a>> {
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
                            match w.call_value(&f, [x], span) {
                                Ok(v) => out.push(v),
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
        let sink = || SharedOut::new(Box::new(std::io::sink()));
        Interp {
            end: self.end,
            lane: self.lane.as_ref().map(|l| Box::new(l.fork())),
            owners: self.owners.clone(),
            ..Interp::on(self.program.clone(), sink(), sink(), self.args.clone(), Sched::new())
        }
    }

    /// The interpreter of the task `id`, which shares what the program's tasks share.
    fn child(&self, id: usize) -> Interp<'a> {
        Interp {
            callback_panic: None,
            consts: self.consts.clone(),
            orphans: self.orphans.clone(),
            me: id,
            std: self.std.clone(),
            literals: Default::default(),
            lane: self.lane.as_ref().map(|l| Box::new(l.fork())),
            owners: self.owners.clone(),
            ..Interp::on(self.program.clone(), self.out.clone(), self.errout.clone(), self.args.clone(), self.sched.clone())
        }
    }

    /// A failed blocking operation (deadlock or cancellation) as a panic at `span`.
    fn block_panic(&self, msg: String, span: Span) -> Ctrl {
        let mut lines = msg.lines();
        let message = lines.next().unwrap_or("").to_string();
        Ctrl::Panic(Box::new(Panic { message, span, notes: lines.map(|l| l.to_string()).collect() }))
    }

    /// Has an operation's own timeout passed, and before the scopes' deadline?
    pub(crate) fn timed_out(&self, until: Instant) -> bool {
        Instant::now() >= until && self.end.is_none_or(|(end, _)| until <= end)
    }

    /// The waits of this task end at `end` from now on.
    fn set_end(&mut self, end: End) {
        if self.end != end {
            self.end = end;
            self.sched.set_end(self.me, end);
        }
    }

    fn block_on(&mut self, what: String, keys: Vec<u64>, until: Option<Instant>, span: Span) -> R<()> {
        self.block_for(Wait { what, keys, until, io: None }, span)
    }

    fn block_for(&mut self, w: Wait, span: Span) -> R<()> {
        if self.handler_depth > 0 {
            return self.panic(span, format!("an actor handler cannot block: it would {}", w.what));
        }
        // What was printed is seen before a wait.
        let _ = self.out.flush();
        self.parked(|s| s.sched.block(s.me, w)).map_err(|m| self.block_panic(m, span))
    }

    /// The end of a task whose scope was cancelled before the task could start: `f` does not run,
    /// and the resources it was given drop.
    fn unstarted(&mut self, f: &Value<'a>, why: &str, span: Span) -> R<Value<'a>> {
        let r = Err(self.block_panic(why.into(), span));
        let Value::Func(func) = f else { return r };
        let FuncKind::Closure { code, captures } = &func.kind else { return r };
        self.in_frame(captures.iter().cloned(), |s| {
            s.owned.extend(code.moved.iter().map(|&i| s.base + i as usize));
            s.leave(s.base, r)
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
        let fields = vec![("message", string(message)), ("location", string(location)), ("notes", Value::List(Rc::new(notes)))];
        Value::Record(Rc::new(Rec { name: "TaskPanic", fields }))
    }

    /// Start a task for `f` in scope `st` and run it until it blocks or finishes.
    fn spawn_task(&mut self, f: Value<'a>, st: &Rc<RefCell<ScopeState<'a>>>, isolated: bool, span: Span) -> R<Value<'a>> {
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
        let mut child = self.child(id);
        child.set_end(st.borrow().end);
        child.limits = st.borrow().limits.clone();
        if let Some(why) = st.borrow().cancelled {
            self.sched.cancel(&[id], why);
        }
        let sched = self.sched.clone();
        let state = AssertSend((child, f, slot.clone(), st.clone()));
        let job: Box<dyn FnOnce() + Send + 'a> = Box::new(move || {
            let (mut child, f, slot, st) = state.into_inner();
            sched.first_turn(id);
            if let Some(l) = &mut child.lane {
                l.resume();
            }
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match sched.cancelled(id) {
                Some(why) => child.unstarted(&f, why, span),
                None => child.call_value(&f, [], span),
            }));
            let mut res = match r {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(Ctrl::Panic(p))) => Err(*p),
                Ok(Err(_)) => Ok(Value::Unit),
                Err(_) => Err(Panic { message: "internal error: the interpreter failed inside a task".into(), span, notes: Vec::new() }),
            };
            if let Err(p) = &res {
                // The deadline of a scope around an isolated task cancels it. (One of a scope that
                // the task itself opened is a panic like any other.)
                let over = isolated && child.end.is_some_and(|(end, d)| Instant::now() >= end && p.message == over_text(d));
                let cancelled = over || is_cancel(&p.message) && sched.cancelled(id).is_some();
                slot.borrow_mut().cancelled = cancelled;
                // A deadlock concerns the whole program, and no task contains its own cancellation.
                if isolated && !cancelled && !(sched.deadlocked() && p.message.starts_with("deadlock:")) {
                    // What the failed task had in channels drops before the report, as in the
                    // native runtime, which frees the task's memory here.
                    let _ = child.collect();
                    res = Ok(err(child.contain(p, id)));
                }
            } else if isolated {
                res = res.map(ok);
            }
            let failed = res.is_err() && !slot.borrow().cancelled;
            slot.borrow_mut().result = Some(res);
            drop(child);
            drop(f);
            drop(slot);
            if failed {
                fail_scope(&sched, &st);
            }
            drop(st);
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
        let started = self.parked(|s| s.sched.start(s.me, id));
        let failed = match &*slot.borrow() {
            TaskSlot { result: Some(Err(p)), cancelled: false, .. } => Some(p.clone()),
            _ => None,
        };
        if let Some(p) = failed {
            return Err(Ctrl::Panic(Box::new(p)));
        }
        started.map_err(|m| self.block_panic(m, span))?;
        Ok(Value::Task(slot))
    }

    fn join(&mut self, slot: &Rc<RefCell<TaskSlot<'a>>>, span: Span) -> R<Value<'a>> {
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
    fn finish_tasks(&mut self, st: &Rc<RefCell<ScopeState<'a>>>, r: R<Value<'a>>, span: Span) -> R<Value<'a>> {
        // A task that fails from now on does not cut the body short: the body is over.
        st.borrow_mut().ending = true;
        self.sched.end_cut(self.me, st.borrow().depth);
        if st.borrow().tasks.is_empty() {
            return r;
        }
        let pending = |ts: &[TaskEntry<'a>]| -> Vec<usize> {
            ts.iter().filter(|t| t.1.borrow().result.is_none()).map(|t| t.0).collect()
        };
        let loc = self.sm.location(span);
        // The cancellation of this task itself reaches the tasks below it, also while it waits.
        let (mut stopped, mut cut) = (false, false);
        loop {
            let left = pending(&st.borrow().tasks);
            let failed = r.is_err() || st.borrow().tasks.iter().any(|t| matches!(&*t.1.borrow(), TaskSlot { result: Some(Err(_)), cancelled: false, .. }));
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
        let tasks = std::mem::take(&mut st.borrow_mut().tasks);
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

    fn make_channel(&mut self, capacity: &Node<'a>, span: Span) -> R<Value<'a>> {
        let cap = match self.eval(capacity)? {
            Value::Int(n) => n,
            _ => return self.panic(span, "internal error: channel capacity is not an Int"),
        };
        if cap < 1 {
            return self.panic(capacity.span, format!("channel capacity must be at least 1, got {cap}"));
        }
        let id = self.sched.chan_id();
        let chan = Rc::new(RefCell::new(Chan { id, cap: cap as usize, buf: VecDeque::new(), closed: false, origin: self.sm.location(span), orphans: self.orphans.clone() }));
        let tx = Value::Sender(Rc::new(SenderTok { chan: chan.clone(), sched: self.sched.clone() }));
        Ok(Value::Tuple(Rc::new([tx, Value::Receiver(chan)])))
    }

    fn chan_send(&mut self, c: &Rc<RefCell<Chan<'a>>>, v: Value<'a>, try_send: bool, span: Span) -> R<Value<'a>> {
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

    fn chan_send_in(&mut self, c: &Rc<RefCell<Chan<'a>>>, v: &mut Option<Value<'a>>, try_send: bool, span: Span) -> R<Value<'a>> {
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
                let full = Value::Record(Rc::new(Rec { name: "Full", fields: vec![("capacity", Value::Int(cap as i64))] }));
                return Ok(err(full));
            }
            self.block_on(format!("send to channel #{id} (full, capacity {cap}, created at {origin})"), vec![id], None, span)?;
        }
    }

    fn chan_recv(&mut self, c: &Rc<RefCell<Chan<'a>>>, span: Span) -> R<Value<'a>> {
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

    fn select(&mut self, code: &SelectCode<'a>, span: Span) -> R<Value<'a>> {
        let arms = &code.arms;
        let mut chans: Vec<Option<Rc<RefCell<Chan<'a>>>>> = Vec::with_capacity(arms.len());
        let (mut deadline, mut after, mut closed) = (None, None, None);
        for (i, a) in arms.iter().enumerate() {
            chans.push(None);
            match &a.0 {
                SelectArmCode::Recv(_, chan) => match self.eval(chan)? {
                    Value::Receiver(c) => chans[i] = Some(c),
                    _ => return self.panic(chan.span, "internal error: select on a non-receiver"),
                },
                SelectArmCode::After(d) => {
                    let ms = int_or_dur(&self.eval(d)?).max(0) as u64;
                    deadline = Some(Instant::now() + Duration::from_millis(ms));
                    after = Some(i);
                }
                SelectArmCode::Closed => closed = Some(i),
            }
        }
        let n = arms.len().max(1);
        let turn = self.select_turn.entry(code.id).or_insert(0);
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
                    let SelectArmCode::Recv(pat, _) = &arms[i].0 else { unreachable!() };
                    let mark = self.stack.len();
                    self.match_pat(pat, &v);
                    let r = self.eval(&arms[i].1);
                    return self.leave(mark, r);
                }
            }
            let open: Vec<u64> = chans.iter().flatten().filter(|c| !c.borrow().closed).map(|c| c.borrow().id).collect();
            if open.is_empty() {
                if let Some(i) = closed {
                    return self.eval(&arms[i].1);
                }
            }
            if let (Some(d), Some(i)) = (deadline, after) {
                if self.timed_out(d) {
                    return self.eval(&arms[i].1);
                }
            }
            if open.is_empty() && deadline.is_none() {
                return self.panic(span, "every channel of this `select` is closed and it has no `closed` arm");
            }
            let names: Vec<String> = open.iter().map(|i| format!("#{i}")).collect();
            let what = if names.is_empty() { "wait for the `after` arm of a select".to_string() } else { format!("select on channel(s) {}", names.join(", ")) };
            self.block_on(what, open, deadline, span)?;
        }
    }

    fn actor_invariant(&mut self, code: &ActorCode<'a>, fields: &[Value<'a>], span: Span) -> R<()> {
        if code.invariants.is_empty() {
            return Ok(());
        }
        self.in_frame(fields.iter().cloned(), |s| {
            for inv in &code.invariants {
                if !s.bool(&inv.cond)? {
                    return Err(Ctrl::Panic(s.contract_failure(&format!("invariant of actor `{}` violated:", plain(&code.decl.name)), inv, span)));
                }
            }
            Ok(())
        })
    }

    fn send(&mut self, actor: &Rc<RefCell<ActorInst<'a>>>, handler: Ref<Inst<'a>>, args: Vec<Value<'a>>, span: Span) -> R<()> {
        {
            let mut a = actor.borrow_mut();
            if a.stopped {
                return self.panic(span, format!("actor `{}` has stopped: its scope has ended", plain(a.name)));
            }
            if a.failed.is_some() {
                return Ok(());
            }
            a.queue.push_back(Msg { handler, args, span, reply: false });
            if a.running {
                return Ok(());
            }
        }
        self.drain(actor);
        Ok(())
    }

    fn ask(&mut self, actor: &Rc<RefCell<ActorInst<'a>>>, handler: Ref<Inst<'a>>, args: Vec<Value<'a>>, span: Span) -> R<Value<'a>> {
        if self.handler_depth > 0 {
            return self.panic(span, "`ask` was called while an actor handler is running; handlers must not block");
        }
        {
            let mut a = actor.borrow_mut();
            if a.stopped {
                return self.panic(span, format!("actor `{}` has stopped: its scope has ended", plain(a.name)));
            }
            a.queue.push_back(Msg { handler, args, span, reply: true });
        }
        self.drain(actor);
        let mut a = actor.borrow_mut();
        if let Some(f) = &a.failed {
            let msg = f.clone();
            a.observed = true;
            return Ok(err(variant("AskError", "Failed", vec![("message", string(msg))])));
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
                    Some(m) => (m, std::mem::take(&mut a.fields), a.name),
                    None => break,
                }
            };
            // The handler gets the only reference to each field, so it changes them in place. The
            // fields of an actor that failed are never read again.
            let base = self.stack.len();
            let count = fields.len();
            self.stack.extend(fields.into_iter().chain(msg.args));
            self.handler_depth += 1;
            let outer = (self.end, self.limits.clone());
            self.set_end(actor.borrow().end);
            self.limits = actor.borrow().limits.clone();
            let r = self.call_frame(msg.handler, base, msg.span);
            self.set_end(outer.0);
            self.limits = outer.1;
            self.handler_depth -= 1;
            self.stack.truncate(base + count);
            let fields = self.stack.split_off(base);
            let r = r.and_then(|v| {
                if let Some(code) = self.program.actor(name) {
                    self.actor_invariant(&code, &fields, msg.span)?;
                }
                Ok((v, fields))
            });
            let mut a = actor.borrow_mut();
            match r {
                Ok((v, fields)) => {
                    a.fields = fields;
                    if msg.reply {
                        a.reply = Some(v);
                    }
                }
                Err(Ctrl::Panic(p)) => {
                    a.failed = Some(format!("{} (in handler `{}` at {})", p.message, msg.handler.decl.name, self.sm.location(p.span)));
                }
                Err(_) => {}
            }
        }
        actor.borrow_mut().running = false;
    }

    // ===== entry points =====
    /// Run `main`. Returns `Some(text)` when main returned `Err(e)`.
    pub fn run_main(&mut self) -> Result<Option<String>, Panic> {
        let Some(d) = self.program.fns.get("main").copied() else {
            return Err(Panic { message: "no `main` function".into(), span: Span::default(), notes: Vec::new() });
        };
        self.sched = Sched::new();
        let vals = if d.params.is_empty() { Vec::new() } else { vec![Value::Cap(Cap::System)] };
        let r = self.call_named("main", vals, d.name_span);
        self.flush();
        // What is printed next, a panic for one, is to stay on the screen.
        stdin::raw::leave_screen();
        match r {
            Ok(Value::Variant(x)) if x.name == "Err" => Ok(Some(show(&x.fields[0].1, false))),
            Ok(_) => Ok(None),
            Err(Ctrl::Panic(p)) => Err(*p),
            Err(_) => Ok(None),
        }
    }

    /// Call the top-level function `name`, which takes no parameters, and return its value
    /// (used by the differential test against the Lean reference evaluator).
    pub fn call_fn(&mut self, name: &str) -> Result<Value<'a>, Panic> {
        let Some(d) = self.program.fns.get(name).copied() else {
            return Err(Panic { message: format!("no function `{name}`"), span: Span::default(), notes: Vec::new() });
        };
        self.sched = Sched::new();
        let r = self.call_named(name, Vec::new(), d.name_span);
        self.flush();
        match r {
            Ok(v) => Ok(v),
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
        let Some(d) = self.program.fns.get("main").copied() else {
            return (none("no `main` function"), env);
        };
        let Some(Expr { kind: ExprKind::Block(stmts), .. }) = d.body.as_ref() else {
            return (none("`main` has no block body"), env);
        };
        self.sched = Sched::new();
        let (mut names, vals): (Vec<&'a str>, Vec<Value<'a>>) = env.into_iter().unzip();
        self.stack = vals;
        self.base = 0;
        if let Some(p) = d.params.first() {
            if !names.contains(&p.name.as_str()) {
                names.push(&p.name);
                self.stack.push(Value::Cap(Cap::System));
            }
        }
        let program = self.program.clone();
        let none = Vec::new();
        let mut code = lower::Lower::new(&program, &none, names);
        let steps = program.hold(code.steps(stmts.get(skip..).unwrap_or(&[])));
        let r = self.block(&steps);
        let r = self.returned(r);
        self.flush();
        let env = code.variables().into_iter().zip(std::mem::take(&mut self.stack)).collect();
        let is_err = |v: &Value<'a>| match v {
            Value::Variant(x) if x.name == "Err" => Some(show(&x.fields[0].1, false)),
            _ => None,
        };
        let r = match r {
            Ok(v) => Ok(is_err(&v)),
            Err(Ctrl::Panic(p)) => Err(*p),
            Err(_) => Ok(None),
        };
        (r, env)
    }

    pub fn run_tests(&mut self) -> Vec<TestReport> {
        let tests = self.program.tests.clone();
        let mut out = Vec::new();
        for t in tests {
            self.sched = Sched::new();
            let r = self.in_frame([], |s| {
                let body = s.program.hold(lower::Lower::new(&s.program, &Vec::new(), []).expr(&t.body));
                s.eval(&body)
            });
            self.flush();
            let result = match r {
                Err(Ctrl::Panic(p)) => Err(p.render(self.sm)),
                _ => Ok(()),
            };
            out.push(TestReport { name: t.name.clone(), result });
        }
        out
    }

    fn gen(&mut self, t: &'a Ty, rng: &mut Rng, depth: u32) -> Option<Value<'a>> {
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
                let fields = self.program.info.records.get(n)?;
                for _ in 0..100 {
                    let mut fs: Env<'a> = Vec::new();
                    for (f, ft) in fields {
                        fs.push((f.as_str(), self.gen(ft, rng, depth + 1)?));
                    }
                    let rec = Rec { name: n.as_str(), fields: fs };
                    let fits = match self.program.inv_of(n) {
                        Some(inv) => self.check_invariants(&inv, &rec, Span::default()).is_ok(),
                        None => true,
                    };
                    if fits {
                        return Some(Value::Record(Rc::new(rec)));
                    }
                }
                return None;
            }
            _ => return None,
        })
    }

    /// The arguments of one case after another of law `lc`, and why they stop short of `cases`.
    fn cases_of(&mut self, lc: &'a LawCase, rng: &mut Rng, cases: usize) -> (Vec<Vec<Value<'a>>>, Option<String>) {
        let mut all = Vec::new();
        for _ in 0..cases {
            let mut args = Vec::new();
            for (_, t) in &lc.params {
                match self.gen(t, rng, 0) {
                    Some(v) => args.push(v),
                    None => return (all, Some(names::shown(&format!("could not generate a valid `{t}`")))),
                }
            }
            all.push(args);
        }
        (all, None)
    }

    /// The cases that [`Interp::run_laws`] checks, for a compiled backend to check: per law and
    /// type, in the same order, the arguments or why there are none.
    pub fn law_cases(&mut self, seed: u64, cases: usize) -> Vec<(harness::LawCases, Option<String>)> {
        let mut rng = Rng(seed);
        let program = self.program.clone();
        let mut out = Vec::new();
        for lc in &program.info.laws {
            let (all, short) = if lc.generatable { self.cases_of(lc, &mut rng, cases) } else { (Vec::new(), Some(NOT_GENERATABLE.to_string())) };
            let law = harness::LawCases {
                trait_name: lc.trait_name.clone(),
                trait_args: lc.trait_args.clone(),
                law_name: lc.law_name.clone(),
                impl_ty: lc.impl_ty.clone(),
                cases: all.iter().map(|args| args.iter().map(literal).collect()).collect(),
            };
            out.push((law, short));
        }
        out
    }

    /// What the report calls a case: `x = 1, y = true`.
    pub fn law_case_shown(&self, law: usize, case: &[harness::Value]) -> String {
        let params = &self.program.info.laws[law].params;
        params.iter().zip(case).map(|((n, _), v)| format!("{n} = {}", show_literal(v))).collect::<Vec<_>>().join(", ")
    }

    /// Property-test every trait law against every impl whose values can be generated.
    pub fn run_laws(&mut self, seed: u64, cases: usize) -> Vec<LawReport> {
        let mut rng = Rng(seed);
        let mut reports = Vec::new();
        let program = self.program.clone();
        for lc in &program.info.laws {
            let tr = mizan_check::TraitTy { name: lc.trait_name.clone(), args: lc.trait_args.clone() };
            let name = names::shown(&format!("{tr}.{} for {}", lc.law_name, lc.impl_ty));
            if !lc.generatable {
                reports.push(LawReport { name, outcome: LawOutcome::Skipped(NOT_GENERATABLE.into()) });
                continue;
            }
            // All of them first, so that a counterexample changes no later law's values.
            let (all, short) = self.cases_of(lc, &mut rng, cases);
            let law = program.laws[&(lc.trait_name.clone(), lc.law_name.clone())];
            let mut tyenv = vec![("Self".to_string(), lc.impl_ty.clone())];
            tyenv.extend(program.traits[lc.trait_name.as_str()].generics.iter().map(|g| g.name.clone()).zip(lc.trait_args.iter().cloned()));
            let body = program.hold(lower::Lower::new(&program, &tyenv, lc.params.iter().map(|p| p.0.as_str())).expr(&law.body));
            let mut outcome = match short {
                Some(why) => LawOutcome::Skipped(why),
                None => LawOutcome::Passed(cases),
            };
            for args in all {
                let env: Env<'a> = lc.params.iter().map(|p| p.0.as_str()).zip(args).collect();
                let shown: Vec<String> = env.iter().map(|(n, v)| format!("{n} = {}", show(v, false))).collect();
                let r = self.in_frame(env.into_iter().map(|x| x.1), |s| s.bool(&body));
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
