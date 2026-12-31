//! Run-time values. Aggregates are reference counted and copied on write
//! (`Rc::make_mut`), so assignment is a logical copy: value semantics without deep copies.
use crate::sched::End;
use mizan_check::names::plain;
pub use crate::text::Text;
use crate::code::{Inst, Lambda, Program, Ref, StaticFn};
use mizan_check::{IntKind, Ty};
use mizan_syntax::Span;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Variables with their names, as the REPL keeps them between its inputs.
pub type Env<'a> = Vec<(&'a str, Value<'a>)>;

#[derive(Clone)]
pub enum Value<'a> {
    Unit,
    Int(i64),
    /// A sized integer (docs/integers.md): its type and its value's 64 bits (sign-extended for
    /// the signed types, zero-extended for the unsigned ones; `UInt64` uses all 64).
    Sized(IntKind, i64),
    Float(f64),
    Bool(bool),
    Str(Text),
    /// `Bytes`: one byte per element, copied on write like `List`.
    Bytes(Rc<Vec<u8>>),
    List(Rc<Vec<Value<'a>>>),
    Map(Rc<BTreeMap<Key<'a>, Value<'a>>>),
    Tuple(Rc<[Value<'a>]>),
    Record(Rc<Rec<'a>>),
    Variant(Rc<Var<'a>>),
    /// Half-open integer range `lo..<hi`.
    Range(i64, i64),
    Func(Rc<Func<'a>>),
    /// Milliseconds.
    Duration(i64),
    Cap(Cap),
    Args(Rc<Vec<String>>),
    Scope(Rc<RefCell<ScopeState<'a>>>),
    Task(Rc<RefCell<TaskSlot<'a>>>),
    Sender(Rc<SenderTok<'a>>),
    Receiver(Rc<RefCell<Chan<'a>>>),
    Actor(Rc<RefCell<ActorInst<'a>>>),
    ActorInit(&'a str),
    /// The `Net` capability or a socket (`TcpListener`, `TcpStream`, `UdpSocket`).
    Net(Rc<crate::net::NetObj>),
    /// A `dyn Trait` value: a value with the concrete type its methods dispatch on (docs/dyn.md).
    Dyn(Rc<DynVal<'a>>),
}

/// The payload of a `dyn Trait` value. It is never mutated: methods take `self` by value.
pub struct DynVal<'a> {
    pub ty: Arc<Ty>,
    pub val: Value<'a>,
}

#[derive(Clone)]
pub struct Rec<'a> {
    pub name: &'a str,
    pub fields: Vec<(&'a str, Value<'a>)>,
}

#[derive(Clone)]
pub struct Var<'a> {
    /// Position of the variant in its enum's declaration, which orders values.
    pub idx: usize,
    pub enum_name: &'a str,
    pub name: &'a str,
    pub fields: Fields<'a>,
}

/// The fields of a variant. One field, as in `Some`, `Ok` and `Err`, needs no allocation.
#[derive(Clone)]
pub enum Fields<'a> {
    One([(&'a str, Value<'a>); 1]),
    Many(Vec<(&'a str, Value<'a>)>),
}

impl<'a> From<Vec<(&'a str, Value<'a>)>> for Fields<'a> {
    fn from(v: Vec<(&'a str, Value<'a>)>) -> Self {
        <[_; 1]>::try_from(v).map_or_else(Fields::Many, Fields::One)
    }
}

impl<'a> From<[(&'a str, Value<'a>); 1]> for Fields<'a> {
    fn from(v: [(&'a str, Value<'a>); 1]) -> Self {
        Fields::One(v)
    }
}

impl<'a> std::ops::Deref for Fields<'a> {
    type Target = [(&'a str, Value<'a>)];
    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Fields::One(f) => f,
            Fields::Many(f) => f,
        }
    }
}

impl std::ops::DerefMut for Fields<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Fields::One(f) => f,
            Fields::Many(f) => f,
        }
    }
}

/// A function value. It keeps the program that its code is part of.
pub struct Func<'a> {
    pub program: Arc<Program<'a>>,
    pub kind: FuncKind<'a>,
}

pub enum FuncKind<'a> {
    Inst(Ref<Inst<'a>>),
    /// A trait method whose first argument is a `dyn` value.
    Dyn { trait_name: &'a str, name: &'a str, targs: Vec<Ty> },
    /// A lambda with the values of the variables around it that it uses.
    Closure { code: Ref<Lambda<'a>>, captures: Vec<Value<'a>> },
    /// `T.check`, `T.parse`, `T.from` used as function values.
    Static(StaticFn<'a>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cap {
    System,
    Out,
    /// `sys.err`, standard error.
    ErrOut,
    Fs,
    FsRead,
    /// A file system narrowed with `under` or made by `Fs.fake()` (index into the std state).
    FsAt { write: bool, id: usize },
    /// An open file, behind std.file's `File` (index into the std state).
    File(usize),
    Clock,
    FakeClock(usize),
    Rng(usize),
    /// `sys.random`: the operating system's random source.
    SecureRandom,
    /// `SecureRandom.fake(seed)`: a predictable stream (index into the std state).
    FakeSecureRandom(usize),
    /// `usize::MAX` is the real environment.
    Env(usize),
    Process,
    /// A narrowed or fake `Process`.
    ProcessAt(usize),
    /// `sys.signals`.
    Signals,
    /// `Signals.fake()` (index into the std state).
    FakeSignals(usize),
    /// `sys.stdin`.
    In,
}

/// The outcome of a spawned task, filled in when it finishes.
pub struct TaskSlot<'a> {
    pub id: usize,
    pub result: Option<Result<Value<'a>, crate::interp::Panic>>,
    /// Its panic only says that it was cancelled.
    pub cancelled: bool,
}

/// A bounded channel. Its buffer holds values; `closed` is set by `close()` or when the last
/// sender is dropped.
pub struct Chan<'a> {
    pub id: u64,
    pub cap: usize,
    pub buf: VecDeque<Value<'a>>,
    pub closed: bool,
    pub origin: String,
    /// Where what is still buffered goes when the channel does, for the interpreter to run the
    /// `drop` blocks of the resources in it; `None` in a program without resources.
    pub orphans: Option<Orphans<'a>>,
}

pub type Orphans<'a> = Rc<RefCell<VecDeque<Value<'a>>>>;

impl Drop for Chan<'_> {
    fn drop(&mut self) {
        if let Some(q) = &self.orphans {
            q.borrow_mut().append(&mut self.buf);
        }
    }
}

/// The sending side. Copies of a `Sender` value share one token; dropping the last copy closes
/// the channel.
pub struct SenderTok<'a> {
    pub chan: Rc<RefCell<Chan<'a>>>,
    pub sched: std::sync::Arc<crate::sched::Sched>,
}

impl Drop for SenderTok<'_> {
    fn drop(&mut self) {
        if let Ok(mut c) = self.chan.try_borrow_mut() {
            c.closed = true;
            let id = c.id;
            drop(c);
            self.sched.wake(id);
        }
    }
}

/// A task of a scope: its id, its outcome and its thread.
pub type TaskEntry<'a> = (usize, Rc<RefCell<TaskSlot<'a>>>, std::thread::JoinHandle<()>);

pub struct ScopeState<'a> {
    pub deadline: Option<Duration>,
    pub start: Instant,
    /// When waits in this scope end: the earliest deadline of it and of the scopes around it.
    pub end: End,
    /// The deadlines of the same scopes in the time of fake clocks.
    pub limits: Limits,
    /// The task that opened it, and how many scopes that had open then, with this one.
    pub body: usize,
    pub depth: usize,
    /// Its body is over, and it waits for its tasks.
    pub ending: bool,
    pub closed: bool,
    pub actors: Vec<Rc<RefCell<ActorInst<'a>>>>,
    /// Tasks spawned in this scope, in spawn order, with their threads.
    pub tasks: Vec<TaskEntry<'a>>,
    /// Forget finished tasks when `tasks` reaches this length.
    pub trim_at: usize,
    /// `s.cancel()` was called or a task failed: a task spawned now never starts.
    pub cancelled: Option<&'static str>,
}

/// The scopes with a deadline around some code, from the inside.
pub type Limits = Option<Rc<Limit>>;

pub struct Limit {
    pub deadline: Duration,
    /// What the fake clocks that existed showed when the scope began.
    pub clocks: Vec<i64>,
    pub up: Limits,
}

pub struct Msg<'a> {
    pub handler: Ref<Inst<'a>>,
    pub args: Vec<Value<'a>>,
    pub span: Span,
    pub reply: bool,
}

pub struct ActorInst<'a> {
    pub name: &'a str,
    /// The values of its fields, in declaration order.
    pub fields: Vec<Value<'a>>,
    pub queue: VecDeque<Msg<'a>>,
    pub running: bool,
    pub failed: Option<String>,
    pub observed: bool,
    pub stopped: bool,
    pub reply: Option<Value<'a>>,
    /// Those of the scope it was started in, which hold for its handlers.
    pub end: End,
    pub limits: Limits,
}

/// A map key and, in programs with an `order_key`, the form of it that orders it
/// (`Interp::order_form`). Keys compare by that form with `cmp_values`.
#[derive(Clone)]
pub struct Key<'a>(pub Value<'a>, pub Option<Box<Value<'a>>>);

impl<'a> Key<'a> {
    fn form(&self) -> &Value<'a> {
        self.1.as_deref().unwrap_or(&self.0)
    }
}

impl PartialEq for Key<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Key<'_> {}
impl PartialOrd for Key<'_> {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Key<'_> {
    fn cmp(&self, o: &Self) -> Ordering {
        cmp_values(self.form(), o.form())
    }
}

fn rank(v: &Value) -> u8 {
    match v {
        Value::Unit => 0,
        Value::Bool(_) => 1,
        Value::Int(_) | Value::Sized(..) => 2,
        Value::Float(_) => 3,
        Value::Str(_) => 4,
        Value::Tuple(_) => 5,
        Value::List(_) => 6,
        Value::Map(_) => 7,
        Value::Record(_) => 8,
        Value::Variant(_) => 9,
        Value::Range(..) => 10,
        Value::Duration(_) => 11,
        Value::Bytes(_) => 13,
        _ => 12,
    }
}

fn cmp_seq<'v, 'a: 'v>(a: impl Iterator<Item = &'v Value<'a>>, b: impl Iterator<Item = &'v Value<'a>>) -> Ordering {
    let (a, b): (Vec<_>, Vec<_>) = (a.collect(), b.collect());
    for (x, y) in a.iter().zip(b.iter()) {
        let c = cmp_values(x, y);
        if c != Ordering::Equal {
            return c;
        }
    }
    a.len().cmp(&b.len())
}

/// The total order on values: records by their fields in order, enums by the position of the
/// variant and then its fields, floats with `total_cmp` except that every NaN is the same and
/// comes last (its sign depends on how it was computed). Values whose type gives an `order_key`
/// are replaced by it before they get here (`Interp::order_form`).
pub fn cmp_values<'a>(a: &Value<'a>, b: &Value<'a>) -> Ordering {
    match (a, b) {
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Sized(k, x), Value::Sized(_, y)) => sized_get(*k, *x).cmp(&sized_get(*k, *y)),
        (Value::Float(x), Value::Float(y)) if x.is_nan() || y.is_nan() => x.is_nan().cmp(&y.is_nan()),
        (Value::Float(x), Value::Float(y)) => x.total_cmp(y),
        (Value::Str(x), Value::Str(y)) => x.cmp(y),
        (Value::Bytes(x), Value::Bytes(y)) => x.cmp(y),
        (Value::Duration(x), Value::Duration(y)) => x.cmp(y),
        (Value::Range(a1, b1), Value::Range(a2, b2)) => (a1, b1).cmp(&(a2, b2)),
        (Value::Tuple(x), Value::Tuple(y)) => cmp_seq(x.iter(), y.iter()),
        (Value::List(x), Value::List(y)) => cmp_seq(x.iter(), y.iter()),
        (Value::Map(x), Value::Map(y)) => {
            let xs: Vec<Value> = x.iter().flat_map(|(k, v)| [k.0.clone(), v.clone()]).collect();
            let ys: Vec<Value> = y.iter().flat_map(|(k, v)| [k.0.clone(), v.clone()]).collect();
            cmp_values(&Value::List(Rc::new(xs)), &Value::List(Rc::new(ys)))
        }
        (Value::Record(x), Value::Record(y)) => {
            x.name.cmp(y.name).then_with(|| cmp_seq(x.fields.iter().map(|f| &f.1), y.fields.iter().map(|f| &f.1)))
        }
        (Value::Dyn(x), Value::Dyn(y)) => x.ty.to_string().cmp(&y.ty.to_string()).then_with(|| cmp_values(&x.val, &y.val)),
        (Value::Variant(x), Value::Variant(y)) => x
            .enum_name
            .cmp(y.enum_name)
            .then_with(|| x.idx.cmp(&y.idx))
            .then_with(|| cmp_seq(x.fields.iter().map(|f| &f.1), y.fields.iter().map(|f| &f.1))),
        _ => rank(a).cmp(&rank(b)),
    }
}

/// Structural equality (IEEE equality for floats).
fn same_seq<'a>(x: &[Value<'a>], y: &[Value<'a>]) -> bool {
    x.len() == y.len() && x.iter().zip(y).all(|(p, q)| values_eq(p, q))
}

pub fn values_eq<'a>(a: &Value<'a>, b: &Value<'a>) -> bool {
    match (a, b) {
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Tuple(x), Value::Tuple(y)) => same_seq(x, y),
        (Value::List(x), Value::List(y)) => same_seq(x, y),
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|((k1, v1), (k2, v2))| cmp_values(&k1.0, &k2.0) == Ordering::Equal && values_eq(v1, v2))
        }
        (Value::Record(x), Value::Record(y)) => {
            x.name == y.name && x.fields.iter().zip(y.fields.iter()).all(|(p, q)| values_eq(&p.1, &q.1))
        }
        (Value::Variant(x), Value::Variant(y)) => {
            x.name == y.name
                && x.enum_name == y.enum_name
                && x.fields.iter().zip(y.fields.iter()).all(|(p, q)| values_eq(&p.1, &q.1))
        }
        (Value::Dyn(x), Value::Dyn(y)) => x.ty == y.ty && values_eq(&x.val, &y.val),
        (Value::Func(_), _) | (Value::Scope(_), _) | (Value::Actor(_), _) | (Value::Task(_), _) | (Value::Sender(_), _) | (Value::Receiver(_), _) | (Value::Net(_), _) => false,
        _ => cmp_values(a, b) == Ordering::Equal && rank(a) == rank(b),
    }
}

pub fn fmt_float(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{f:.1}")
    } else if !f.is_finite() {
        format!("{f}")
    } else {
        shortest(f)
    }
}

/// The fewest digits that read back as `f`, in plain notation. Halfway between two such numbers
/// the even digit wins, as in the native runtime (`sb_float`); Rust's own `Display` rounds up.
fn shortest(f: f64) -> String {
    let digits = |s: &str| s.bytes().take_while(|b| *b != b'e').filter(u8::is_ascii_digit).count();
    let short = format!("{f:e}");
    let from = digits(&short);
    let e = (from..=17).map(|n| format!("{f:.*e}", n - 1)).find(|s| s.parse() == Ok(f)).unwrap_or(short.clone());
    if e == short {
        return format!("{f}");
    }
    let (m, exp) = e.split_once('e').expect("an exponent");
    let after = digits(&e) as i64 - 1 - exp.parse::<i64>().expect("a number");
    if after > 0 {
        return format!("{f:.*}", after as usize);
    }
    m.chars().filter(|c| *c != '.').chain(std::iter::repeat_n('0', -after as usize)).collect()
}

fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// `Bytes(48 65 6c)`: every byte as two lowercase hex digits; `Bytes()` when empty.
fn show_bytes(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut o = String::with_capacity(7 + b.len() * 3);
    o.push_str("Bytes(");
    for (i, x) in b.iter().enumerate() {
        if i > 0 {
            o.push(' ');
        }
        o.push(char::from(HEX[usize::from(x >> 4)]));
        o.push(char::from(HEX[usize::from(x & 15)]));
    }
    o.push(')');
    o
}

/// Display a value. At the top level strings print raw; inside containers they are quoted.
pub fn show(v: &Value, top: bool) -> String {
    let seq = |xs: &mut dyn Iterator<Item = &Value>| xs.map(|x| show(x, false)).collect::<Vec<_>>().join(", ");
    let fields = |fs: &[(&str, Value)]| fs.iter().map(|(n, x)| format!("{n}: {}", show(x, false))).collect::<Vec<_>>().join(", ");
    match v {
        Value::Unit => "()".into(),
        Value::Int(n) => n.to_string(),
        Value::Sized(k, b) => sized_get(*k, *b).to_string(),
        Value::Float(f) => fmt_float(*f),
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => {
            if top {
                s.to_string()
            } else {
                quote(s)
            }
        }
        Value::Bytes(b) => show_bytes(b),
        Value::List(xs) => format!("[{}]", seq(&mut xs.iter())),
        Value::Tuple(xs) => format!("({})", seq(&mut xs.iter())),
        Value::Map(m) => {
            let inner: Vec<String> = m.iter().map(|(k, v)| format!("{}: {}", show(&k.0, false), show(v, false))).collect();
            format!("{{{}}}", inner.join(", "))
        }
        // `std.secret`'s `Secret` does not print what it holds.
        Value::Record(r) if r.name == "Secret" && r.fields.len() == 1 && r.fields[0].0 == "masked_secret" => "***".into(),
        Value::Record(r) => format!("{}({})", plain(r.name), fields(&r.fields)),
        Value::Variant(x) => {
            if x.fields.is_empty() {
                plain(x.name).to_string()
            } else if matches!(x.enum_name, "Option" | "Result") {
                format!("{}({})", plain(x.name), show(&x.fields[0].1, false))
            } else {
                format!("{}({})", plain(x.name), fields(&x.fields))
            }
        }
        Value::Range(a, b) => format!("{a}..<{b}"),
        Value::Func(_) => "<fn>".into(),
        Value::Duration(ms) => {
            if ms % 1000 == 0 {
                format!("{}s", ms / 1000)
            } else {
                format!("{ms}ms")
            }
        }
        Value::Cap(c) => format!("<{c:?}>"),
        Value::Args(a) => format!("Args({})", a.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", ")),
        Value::Scope(_) => "<scope>".into(),
        Value::Task(_) => "<task>".into(),
        Value::Sender(t) => format!("<sender of channel #{}>", t.chan.borrow().id),
        Value::Receiver(c) => format!("<receiver of channel #{}>", c.borrow().id),
        Value::Actor(a) => format!("<actor {}>", plain(a.borrow().name)),
        Value::ActorInit(n) => format!("<new {}>", plain(n)),
        Value::Net(o) => o.show(),
        Value::Dyn(d) => show(&d.val, top),
    }
}

pub fn variant<'a>(enum_name: &'a str, name: &'a str, fields: impl Into<Fields<'a>>) -> Value<'a> {
    variant_at(enum_name, name, usize::from(matches!(name, "Some" | "Ok")), fields)
}
/// A variant declared at position `idx` of its enum.
pub fn variant_at<'a>(enum_name: &'a str, name: &'a str, idx: usize, fields: impl Into<Fields<'a>>) -> Value<'a> {
    Value::Variant(Rc::new(Var { idx, enum_name, name, fields: fields.into() }))
}
pub fn some(v: Value) -> Value {
    variant("Option", "Some", [("value", v)])
}
pub fn none<'a>() -> Value<'a> {
    variant("Option", "None", Vec::new())
}
pub fn ok(v: Value) -> Value {
    variant("Result", "Ok", [("value", v)])
}
pub fn err(v: Value) -> Value {
    variant("Result", "Err", [("error", v)])
}
pub fn string<'a>(s: impl Into<Text>) -> Value<'a> {
    Value::Str(s.into())
}
pub fn io_error<'a>(msg: String) -> Value<'a> {
    Value::Record(Rc::new(Rec { name: "IoError", fields: vec![("message", string(msg))] }))
}

/// The value of a sized integer's stored bits.
pub fn sized_get(k: IntKind, bits: i64) -> i128 {
    if k == IntKind::U64 {
        i128::from(bits as u64)
    } else {
        i128::from(bits)
    }
}

/// A sized integer value; `v` must be in `k`'s range.
pub fn sized<'a>(k: IntKind, v: i128) -> Value<'a> {
    debug_assert!(k.contains(v));
    Value::Sized(k, v as i64)
}

/// The integer in an `Int` or sized value, with its kind (`None` for `Int`).
pub fn int_parts(v: &Value) -> Option<(Option<IntKind>, i128)> {
    match v {
        Value::Int(n) => Some((None, i128::from(*n))),
        Value::Sized(k, b) => Some((Some(*k), sized_get(*k, *b))),
        _ => None,
    }
}
