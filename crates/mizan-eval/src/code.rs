//! The form of a checked program that the interpreter runs.
//!
//! `lower.rs` turns the syntax tree of a function into [`Node`]s the first time the function is
//! called, once for each set of type arguments it is called with. What the tree walk would look up
//! again and again is settled there: a variable is a slot of the call's frame, a call names the
//! function it calls, a type parameter is a type, and what the checker noted about a node is part
//! of the node. A program that runs little is lowered little.
//!
//! Everything here belongs to a [`Program`], which only grows, and refers to other parts of it with
//! [`Ref`]. The interpreters of a program (its tasks and `par_map` workers) share it.
use crate::coverage::Coverage;
use crate::interp::Pure;
use mizan_check::{CheckOutput, IntKind, Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{SourceMap, Span};
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex, OnceLock};

/// A pointer to a part of a [`Program`].
///
/// The parts are boxed, are never moved or changed once a `Ref` to them exists, and are freed with
/// the program. Who holds a `Ref` keeps the program alive: an interpreter and a function value
/// ([`crate::value::Func`]) hold an `Arc` of it, and other parts are freed with it.
pub struct Ref<T>(*const T);

impl<T> Ref<T> {
    pub(crate) fn new(part: &T) -> Ref<T> {
        Ref(part)
    }
    pub(crate) fn address(self) -> usize {
        self.0 as usize
    }
}
impl<T> Clone for Ref<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Ref<T> {}
impl<T> Deref for Ref<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: see the type: the part is alive, does not move and is only read.
        unsafe { &*self.0 }
    }
}
// SAFETY: a `Ref` is a shared reference in all but its lifetime.
unsafe impl<T: Sync> Send for Ref<T> {}
unsafe impl<T: Sync> Sync for Ref<T> {}

pub type TyEnv = Vec<(String, Ty)>;

/// Enum, position and field names of a variant.
pub type VariantInfo<'a> = (&'a str, usize, Vec<&'a str>);

/// The parts made so far, by what they were made from (an address or a name, and the types).
#[derive(Default)]
#[allow(clippy::vec_box)] // The boxes keep the addresses.
pub(crate) struct Parts<'a> {
    pub insts: HashMap<(usize, String), Box<Inst<'a>>>,
    pub refines: HashMap<(String, String), Box<Refine<'a>>>,
    pub invs: HashMap<(usize, String), Box<Inv<'a>>>,
    pub records: HashMap<&'a str, Box<RecordCode<'a>>>,
    pub actors: HashMap<&'a str, Box<ActorCode<'a>>>,
    /// Code outside functions: lines of the REPL, tests and laws. A closure made there points into
    /// it and may live longer than the line.
    pub others: Vec<Box<dyn Send + Sync + 'a>>,
}

/// A program: its declarations by name, and what has been lowered of it.
pub struct Program<'a> {
    pub fns: HashMap<&'a str, &'a FnDecl>,
    pub impls: HashMap<(String, String), HashMap<&'a str, &'a FnDecl>>,
    /// The impl each impl method belongs to (keyed by the method's address), for generic impls.
    pub impl_of: HashMap<usize, &'a ImplDecl>,
    pub records: HashMap<&'a str, &'a RecordDecl>,
    pub aliases: HashMap<&'a str, &'a AliasDecl>,
    pub actors: HashMap<&'a str, &'a ActorDecl>,
    pub variants: HashMap<&'a str, VariantInfo<'a>>,
    /// Does any type define its order with an `order_key`?
    pub order_keys: bool,
    pub laws: HashMap<(String, String), &'a Law>,
    /// Trait declarations, for the parameter names of methods called on `dyn` values.
    pub traits: HashMap<&'a str, &'a TraitDecl>,
    pub tests: Vec<&'a TestDecl>,
    pub info: &'a CheckOutput,
    pub sm: &'a SourceMap,
    /// Counts what runs, for `mizan test --coverage`. Set before anything is lowered.
    pub coverage: OnceLock<Arc<Coverage>>,
    pub(crate) parts: Mutex<Parts<'a>>,
}

/// A function with its type arguments.
pub struct Inst<'a> {
    pub program: Ref<Program<'a>>,
    pub decl: &'a FnDecl,
    pub tyenv: TyEnv,
    /// The fields of the actor whose handler this is: variables in front of the parameters.
    pub fields: &'a [ActorField],
    /// A built-in written in Mizan: it does not count towards the call depth.
    pub core: bool,
    pub code: OnceLock<FnCode<'a>>,
}

pub struct FnCode<'a> {
    /// Variables in the frame when the call starts: the actor's fields and the parameters.
    pub slots: usize,
    pub body: Body<'a>,
    /// `None` when the function only has a body to run.
    pub extra: Option<Box<Extra<'a>>>,
}

pub enum Body<'a> {
    Code(Node<'a>),
    Foreign,
    /// The memory loop of `std.password` (password.rs).
    PwFill,
}

/// What a call does besides running the body.
pub struct Extra<'a> {
    pub requires: Box<[Contract<'a>]>,
    /// Slots of the `inout` parameters of which `old(...)` needs a copy, and then the values of
    /// `old(...)`s computed at entry.
    pub old_copies: Box<[u32]>,
    pub old_values: Box<[Node<'a>]>,
    pub ensures: Box<[Contract<'a>]>,
    /// `sink` parameters that own a resource: dropped when the call ends.
    pub owned: Box<[u32]>,
}

/// A condition that must hold, and the variables a failure shows.
pub struct Contract<'a> {
    pub cond: Node<'a>,
    pub shown: Box<[(String, u32)]>,
    pub span: Span,
}

/// A refinement type with its type arguments.
pub struct Refine<'a> {
    pub program: Ref<Program<'a>>,
    pub alias: String,
    pub targs: Vec<Ty>,
    pub base: Option<Ref<Refine<'a>>>,
    pub decl: Option<&'a AliasDecl>,
    /// The predicate, on a frame that holds only `it`.
    pub pred: OnceLock<Option<Node<'a>>>,
}

/// The invariants of a record type, on a frame that holds the fields.
pub struct Inv<'a> {
    pub program: Ref<Program<'a>>,
    pub decl: &'a RecordDecl,
    pub tyenv: TyEnv,
    pub code: OnceLock<Box<[Contract<'a>]>>,
}

/// What dropping a value of a record type runs, on a frame of `self` and the fields.
pub struct RecordCode<'a> {
    pub drop: Option<Node<'a>>,
}

pub struct ActorCode<'a> {
    pub decl: &'a ActorDecl,
    pub inits: Box<[Node<'a>]>,
    pub invariants: Box<[Contract<'a>]>,
}

pub struct Node<'a> {
    /// The whole of an expression that `quick.rs` computes.
    pub quick: bool,
    pub op: Op<'a>,
    pub span: Span,
}

pub type Two<'a> = Box<[Node<'a>; 2]>;

pub enum Op<'a> {
    Unit,
    Bool(bool),
    Int(i64),
    Sized(IntKind, i64),
    Float(f64),
    Str(&'a str),
    /// Text with `${...}` in it.
    Text(Box<[Seg<'a>]>),
    Local(u32),
    /// Take the value out of the slot: a resource moves.
    Move(u32),
    /// The value of a constant, computed once.
    Const(Ref<Inst<'a>>),
    /// A function as a value, and the program it is part of.
    Func(Box<(Ref<Program<'a>>, FuncRef<'a>)>),
    UnitVariant(Box<VariantRef<'a>>),
    List(Box<[Node<'a>]>),
    Tuple(Box<[Node<'a>]>),
    Not(Box<Node<'a>>),
    Neg(Box<Node<'a>>),
    And(Two<'a>),
    Or(Two<'a>),
    /// Arithmetic on two `Int`s.
    IntBin(BinOp, Two<'a>),
    /// Comparison of two `Int`s.
    IntCmp(BinOp, Two<'a>),
    Bin(BinOp, Two<'a>),
    Range(Two<'a>, bool),
    Call(Box<Call<'a>>),
    CallDyn(Box<CallDyn<'a>>),
    CallValue(Box<(Node<'a>, Args<'a>)>),
    Builtin(Box<Builtin<'a>>),
    BuiltinMut(Box<BuiltinMut<'a>>),
    /// A static function of a built-in type, by name.
    StaticBuiltin(Box<(&'a str, Box<[Node<'a>]>)>),
    /// `Bytes.from_text` or `from_latin1` of a literal: made once and shared.
    Bytes(Box<[u8]>),
    Static(Box<(StaticFn<'a>, Box<[Node<'a>]>)>),
    Record(Box<Make<'a>>),
    Variant(Box<Make<'a>>),
    Field(Box<(Node<'a>, FieldRef<'a>)>),
    /// A built-in property such as `xs.indices`, `5.seconds` or `sys.clock`.
    Property(Box<(Node<'a>, &'a str)>),
    Index(Two<'a>),
    /// `e?`, with the conversion of the error.
    Try(Box<(Node<'a>, Option<Ref<Inst<'a>>>)>),
    With(Box<With<'a>>),
    /// Condition, then, else.
    If(Box<[Node<'a>; 3]>),
    Match(Box<(Node<'a>, Box<[ArmCode<'a>]>)>),
    Block(Box<[Step<'a>]>),
    Lambda(Box<Lambda<'a>>),
    While(Box<While<'a>>),
    For(Box<(Pat<'a>, Node<'a>, Node<'a>)>),
    Loop(Box<Node<'a>>),
    Break(Option<Box<Node<'a>>>),
    Continue,
    Return(Option<Box<Node<'a>>>),
    /// `scope`: its deadline and its body, whose frame holds the scope.
    Scope(Box<(Option<Node<'a>>, Node<'a>)>),
    Channel(Box<Node<'a>>),
    Select(Box<SelectCode<'a>>),
    Quant(Box<(bool, Node<'a>, Node<'a>)>),
    ActorNew(&'a str),
    Message(Box<Message<'a>>),
    /// A value nobody takes: a resource in it drops.
    DropNow(Box<Node<'a>>),
    /// A value nobody takes: the result is `()`.
    Unwanted(Box<Node<'a>>),
    /// Check a refinement.
    Narrow(Box<(Node<'a>, Ref<Refine<'a>>)>),
    MakeDyn(Box<(Node<'a>, Arc<Ty>)>),
    /// Count a point of the coverage.
    Hit(u32, Box<Node<'a>>),
    /// Count, by the value of the node, the first point (`true`, `Ok`, `Some`) or the second.
    Split([u32; 2], Box<Node<'a>>),
    /// Reached only when the checker and the interpreter disagree.
    Fail(Box<str>),
}

pub enum Seg<'a> {
    Lit(&'a str),
    Node(Node<'a>),
}

pub struct VariantRef<'a> {
    pub enum_name: &'a str,
    pub name: &'a str,
    pub idx: usize,
}

/// A function used as a value.
pub enum FuncRef<'a> {
    Inst(Ref<Inst<'a>>),
    Dyn { trait_name: &'a str, name: &'a str, targs: Vec<Ty> },
    Static(StaticFn<'a>),
}

/// `T.check`, `T.parse`, `T.from` and their kin.
#[derive(Clone, Copy)]
pub enum StaticFn<'a> {
    Check(Ref<Refine<'a>>),
    Parse(Option<Ref<Refine<'a>>>),
    Res(&'a Res),
}

/// The arguments of a call. They are evaluated in written order into the frame of the callee.
pub struct Args<'a> {
    /// The parameters.
    pub n: usize,
    /// Is argument `i` for parameter `i`, and is there one for each?
    pub in_order: bool,
    /// Is any of them a place?
    pub lends: bool,
    /// Are the places whole variables, with nothing to check after the call? Only for a [`Call`],
    /// which then exchanges them with the callee's parameters.
    pub variables: bool,
    pub items: Box<[(u32, ArgCode<'a>)]>,
}

pub enum ArgCode<'a> {
    Value(Node<'a>),
    /// An `inout` argument.
    Place(PlaceCode<'a>),
}

pub struct Call<'a> {
    pub inst: Ref<Inst<'a>>,
    pub args: Args<'a>,
    /// The result is a resource that drops when a check after the call panics.
    pub owned: bool,
}

/// A method of trait `trait_name` called on a `dyn` value.
pub struct CallDyn<'a> {
    pub trait_name: &'a str,
    pub name: &'a str,
    pub targs: Vec<Ty>,
    pub args: Args<'a>,
    pub owned: bool,
}

pub struct Builtin<'a> {
    pub name: &'a str,
    pub pure: Pure,
    pub recv: Node<'a>,
    pub args: Box<[Node<'a>]>,
}

pub struct BuiltinMut<'a> {
    pub name: &'a str,
    /// `push` or `pop` of a list that is a variable or a field, with nothing to check after it.
    pub list_end: bool,
    pub place: PlaceCode<'a>,
    pub args: Box<[Node<'a>]>,
    pub owned: bool,
}

/// A record or a variant to build.
pub struct Make<'a> {
    pub enum_name: &'a str,
    pub name: &'a str,
    pub idx: usize,
    pub names: Box<[&'a str]>,
    /// The fields in written order, each with its position.
    pub args: Box<[(u32, Node<'a>)]>,
    pub in_order: bool,
    pub inv: Option<Ref<Inv<'a>>>,
}

pub struct FieldRef<'a> {
    pub name: &'a str,
    /// Where the declaration has it; the number of a tuple's field.
    pub at: usize,
}

pub struct With<'a> {
    pub recv: Node<'a>,
    pub fields: Box<[(&'a str, Node<'a>)]>,
    pub keys: Box<[(Node<'a>, Node<'a>)]>,
    pub inv: Option<Ref<Inv<'a>>>,
}

pub struct ArmCode<'a> {
    pub pat: Pat<'a>,
    pub guard: Option<Node<'a>>,
    pub body: Node<'a>,
}

/// A pattern. Matching pushes the values of its variables.
pub enum Pat<'a> {
    Wild,
    /// A variable; `true` when it owns a resource.
    Bind(bool),
    Int(i64),
    Str(&'a str),
    Bool(bool),
    Range(i64, i64),
    Tuple(Box<[Pat<'a>]>),
    Variant(Box<VariantPat<'a>>),
    Or(Box<OrPat<'a>>),
}

pub struct VariantPat<'a> {
    pub name: &'a str,
    pub positional: Box<[Pat<'a>]>,
    pub fields: Box<[(&'a str, Pat<'a>)]>,
}

pub struct OrPat<'a> {
    /// The alternatives, each with the places its variables have in the first one's order.
    pub alts: Box<[(Pat<'a>, Box<[u32]>)]>,
    /// Which variables, in the first one's order, own a resource.
    pub owners: Box<[bool]>,
}

/// A statement.
pub enum Step<'a> {
    Expr(Node<'a>),
    Let(Pat<'a>, Node<'a>),
    /// `let x: T`, without a value.
    Declare(bool),
    /// `let _ = e` where `e` is a resource.
    Drop(Node<'a>),
    /// Assign to a variable that needs no checks.
    Set(u32, Node<'a>),
    /// `n += e` on an `Int` variable that needs no checks.
    SetInt(u32, BinOp, Node<'a>, Span),
    /// `s = s + a + b` on a `String` variable.
    Append(Box<(PlaceCode<'a>, Box<[Node<'a>]>)>),
    Assign(Box<Assign<'a>>),
    Assert(Box<Contract<'a>>),
    Hit(u32),
}

pub struct Assign<'a> {
    pub place: PlaceCode<'a>,
    pub op: Option<BinOp>,
    pub value: Node<'a>,
    /// The old value is a resource, which drops.
    pub drop_old: bool,
    pub simple: Simple,
    /// Of the whole statement.
    pub span: Span,
}

/// Places with a shorter way to assign to them: nothing to drop or to check, and
#[derive(Clone, Copy, PartialEq)]
pub enum Simple {
    No,
    /// only fields on the way from the variable, or
    Fields,
    /// an element of a variable (which may turn out to be a map).
    Element,
}

/// A place: a variable and the way from it.
pub struct PlaceCode<'a> {
    pub slot: u32,
    pub path: Box<[Way<'a>]>,
    /// What must be checked after a change, in order.
    pub checks: Box<[(u32, Check<'a>)]>,
    pub span: Span,
}

pub enum Way<'a> {
    Field(FieldRef<'a>),
    Index(Node<'a>),
}

/// A check of the value that the first so many steps of a place lead to.
pub enum Check<'a> {
    Inv(Ref<Inv<'a>>),
    Refine(Ref<Refine<'a>>),
}

pub struct Lambda<'a> {
    /// The program it is part of, which its function values keep alive.
    pub program: Ref<Program<'a>>,
    pub params: &'a [Param],
    /// Slots of the variables around it that it uses. They come after the parameters.
    pub captures: Box<[u32]>,
    /// Those that move into it, by their place in `captures`: resources of a task.
    pub moved: Box<[u32]>,
    pub body: Node<'a>,
    /// The body as written, which names the closure in a profile.
    pub source: &'a Expr,
}

pub struct While<'a> {
    pub cond: Node<'a>,
    pub invariants: Box<[Contract<'a>]>,
    pub decreases: Option<Contract<'a>>,
    pub body: Node<'a>,
}

pub struct SelectCode<'a> {
    pub id: NodeId,
    pub arms: Box<[(SelectArmCode<'a>, Node<'a>)]>,
}

pub enum SelectArmCode<'a> {
    Recv(Pat<'a>, Node<'a>),
    After(Node<'a>),
    Closed,
}

pub struct Message<'a> {
    pub recv: Node<'a>,
    pub handler: Ref<Inst<'a>>,
    pub args: Args<'a>,
    pub ask: bool,
}
