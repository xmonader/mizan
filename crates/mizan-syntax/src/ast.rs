//! Abstract syntax tree. Every expression and pattern carries a unique `NodeId` that later
//! phases use to attach resolution information.
use crate::span::Span;
use std::sync::Arc;

pub type NodeId = u32;

#[derive(Debug, Clone)]
pub struct Module {
    pub name: Option<Vec<String>>,
    /// Span of the dotted path after `module` (default when there is no `module` line).
    pub name_span: Span,
    /// `module m @total` / `module m @proved`.
    pub level: Option<Level>,
    /// `module m @proved(laws)`: every trait impl in the module proves its trait's laws.
    pub laws: bool,
    /// `@trusted module m`: may declare `foreign` blocks and use raw C types.
    pub trusted: bool,
    pub imports: Vec<Import>,
    pub items: Vec<Item>,
}

/// Verification level of a module or function (`@total`, `@proved`). `@proved` implies total.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Total,
    Proved,
}

/// Ordinary function, `ghost fn` (proof-only, erased at run time) or `lemma`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnKind {
    Normal,
    Ghost,
    Lemma,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub path: Vec<String>,
    pub names: Vec<ImportName>,
    pub span: Span,
}

/// `Url` or `Url as WebUrl` in an import.
#[derive(Debug, Clone)]
pub struct ImportName {
    pub name: String,
    pub span: Span,
    /// The name that the importing module uses instead.
    pub alias: Option<(String, Span)>,
}

impl ImportName {
    /// What the importing module calls it.
    pub fn local(&self) -> &str {
        self.alias.as_ref().map_or(&self.name, |a| &a.0)
    }
}

#[derive(Debug, Clone)]
pub struct Item {
    pub kind: ItemKind,
    pub is_pub: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum ItemKind {
    Fn(FnDecl),
    Record(RecordDecl),
    Enum(EnumDecl),
    Alias(AliasDecl),
    Trait(TraitDecl),
    Impl(ImplDecl),
    Test(TestDecl),
    Actor(ActorDecl),
    /// `macro fn name(p: Kind, ...) -> Kind { body }`: runs at compile time.
    Macro(FnDecl),
    /// An item-level macro use `name! { ... }` that expands to items.
    MacroItems(MacroUse),
    /// An attribute macro use `@name(args)` on the following item.
    Attr { attr: MacroUse, item: Box<Item> },
}

#[derive(Debug, Clone)]
pub struct Generic {
    pub name: String,
    pub bounds: Vec<TraitRef>,
    pub span: Span,
}

/// A trait as a bound or after `dyn`: `Show`, `Convert[Int]`, `Iter[Item = Int]`.
#[derive(Debug, Clone)]
pub struct TraitRef {
    pub name: String,
    /// The span of the name.
    pub span: Span,
    /// The trait's type arguments.
    pub args: Vec<TypeExpr>,
    /// What its associated types are.
    pub assoc: Vec<(String, TypeExpr)>,
}

impl TraitRef {
    pub fn types(&self) -> impl Iterator<Item = &TypeExpr> {
        self.args.iter().chain(self.assoc.iter().map(|a| &a.1))
    }

    pub fn types_mut(&mut self) -> impl Iterator<Item = &mut TypeExpr> {
        self.args.iter_mut().chain(self.assoc.iter_mut().map(|a| &mut a.1))
    }
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    /// `None` for `self` in methods and for unannotated lambda parameters.
    pub ty: Option<TypeExpr>,
    pub inout: bool,
    /// `sink x: T`: the function takes ownership of the argument (it moves a resource in).
    pub sink: bool,
    /// `b: Int = 2`. Desugaring moves the expression into a hidden function and leaves its name.
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub name: String,
    pub name_span: Span,
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    /// Termination measure of a (possibly recursive) function: `decreases e`.
    pub decreases: Option<Expr>,
    /// `@total` / `@proved` written on the function itself.
    pub level: Option<Level>,
    pub kind: FnKind,
    /// `None` for trait method signatures.
    pub body: Option<Expr>,
    /// The body was written as `= expr`.
    pub expr_body: bool,
    pub is_pub: bool,
    pub span: Span,
    /// Declared in a `foreign "C" lib "name" { ... }` block: the library name.
    pub foreign: Option<String>,
    /// The C symbol of a foreign function when it differs from its Mizan name
    /// (`fn c_abs(x: CInt) -> CInt = "abs"`).
    pub symbol: Option<String>,
    /// `@export("C")`: the ABI the function is exported with.
    pub export: Option<String>,
    /// What C sees of a foreign function, or of a constant declared in a `foreign` block (then
    /// `foreign` is `None`). `params` and `ret` above are what Mizan code sees.
    pub cabi: Option<Box<CSig>>,
}

/// Where a C parameter of a foreign function gets its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CSource {
    /// The Mizan parameter with this index.
    Arg(usize),
    /// `n: CInt = len(data)`: the length of the Mizan parameter with this index.
    Len(usize),
    /// `out p: T`: C writes it, and it is part of the result.
    Out,
}

#[derive(Debug, Clone)]
pub struct CParam {
    pub name: String,
    pub span: Span,
    pub ty: TypeExpr,
    pub source: CSource,
    pub shape: CShape,
}

#[derive(Debug, Clone)]
pub struct CSig {
    /// Every C parameter, in order.
    pub params: Vec<CParam>,
    /// `...` in a variadic function: the index of the first parameter after it.
    pub variadic: Option<usize>,
    /// `@blocking`: the function may wait for long, and other tasks go on meanwhile.
    pub blocking: bool,
    /// The C result; `None` is `void`.
    pub ret: Option<TypeExpr>,
    /// `header "x.h"` of the `foreign` block, which checks its constants.
    pub header: Option<String>,
    /// An operation on the memory of a `struct` or kept callback, generated from its
    /// declaration (`foreign` is then `"mizan"`, and no library is called).
    pub memory: Option<Box<MemOp>>,
}

/// What a C parameter is, beyond its type.
#[derive(Debug, Clone, Default)]
pub enum CShape {
    #[default]
    Plain,
    /// A struct passed by value: Mizan passes a pointer to it.
    ByValue(Arc<CStruct>),
    /// Where the struct that C returns by value goes: not an argument of the C function.
    Result(Arc<CStruct>),
    /// A closure that C calls during this call.
    Callback(Arc<CCallback>),
    /// The function pointer of a kept callback: C gets the address, the `void *` carries the
    /// closure.
    Kept(Arc<CCallback>),
}

/// `struct Name { field: T, other: T[4] }` in a `foreign` block (docs/ffi.md).
#[derive(Debug, Clone)]
pub struct CStruct {
    /// The Mizan name (made unique over modules after loading).
    pub name: String,
    /// What C calls the type: the name written, or the string of `struct Name = "struct x"`.
    pub c_name: String,
    pub renamed: bool,
    pub fields: Vec<CField>,
    pub header: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct CField {
    pub name: String,
    pub span: Span,
    pub ty: TypeExpr,
    /// `T[n]`: a fixed array.
    pub len: Option<u64>,
    /// The name in C, when it cannot be written in Mizan: `kind: CInt = "type"`.
    pub c_name: Option<String>,
    /// The declaration of a field that is itself a struct (filled in after parsing).
    pub nested: Option<Arc<CStruct>>,
}

/// `callback Name(a: T) -> R` in a `foreign` block: a C function pointer type.
#[derive(Debug, Clone)]
pub struct CCallback {
    pub name: String,
    pub params: Vec<CField>,
    pub ret: Option<TypeExpr>,
    /// How a kept callback finds its closure: `user_data x` (its parameter `x` is the `void *`)
    /// or `user_data f(x)` (the foreign function `f` gets it from `x`). The function is `None`
    /// in the first form. After parsing, `f` is replaced by its C symbol.
    pub user_data: Option<(Option<String>, String)>,
    /// The library of that function (filled in after parsing).
    pub getter_lib: String,
    pub span: Span,
}

/// What a `foreign` block declares that is not a function or a constant.
#[derive(Debug, Clone)]
pub enum CDecl {
    Struct(CStruct),
    Callback(CCallback),
}

/// See [`CSig::memory`].
#[derive(Debug, Clone)]
pub enum MemOp {
    Struct { of: Arc<CStruct>, kind: MemKind },
    /// Keep a closure in memory that C can be given as its `void *`.
    Keep(Arc<CCallback>),
    Release(Arc<CCallback>),
}

/// The index is that of a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemKind {
    /// Zeroed memory for a struct.
    New,
    Free,
    /// The bytes of the struct, as `sizeof` gives them.
    Size,
    Get(usize),
    Set(usize),
    /// The address of a field.
    Addr(usize),
    /// Point a field at a copy of some bytes that the struct owns.
    SetBytes(usize),
    /// Point a field at a zeroed buffer that the struct owns.
    SetBuffer(usize),
    /// The buffer of a field, after checking that it holds the bytes asked for.
    Buffer(usize),
}

impl FnDecl {
    /// The C symbol of a foreign or exported function.
    pub fn c_symbol(&self) -> &str {
        self.symbol.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    /// A `pub` field of a record: code of other packages may use it. Fields of enum variants
    /// are always public.
    pub is_pub: bool,
    pub ty: TypeExpr,
    /// The value of a record field that a construction does not name, as in [`Param`].
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct RecordDecl {
    pub name: String,
    pub generics: Vec<Generic>,
    pub fields: Vec<Field>,
    pub invariants: Vec<Expr>,
    /// `resource record`: values are affine (moved, never copied) and dropped at scope end.
    pub resource: bool,
    /// The `drop { ... }` block of a resource record (a block expression).
    pub drop: Option<Expr>,
    pub span: Span,
    /// Written as a `struct` or `callback` of a `foreign` block.
    pub c: Option<Box<CDecl>>,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<Field>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub name: String,
    pub generics: Vec<Generic>,
    pub variants: Vec<Variant>,
    pub span: Span,
}

// `Refined` holds a predicate expression; an alias is declared once per type, so its size
// does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum AliasKind {
    Plain(TypeExpr),
    /// `base range lo..=hi where pred` (bounds inclusive, either may be open).
    Refined { base: TypeExpr, lo: Option<i64>, hi: Option<i64>, pred: Option<Expr> },
    Distinct(TypeExpr),
}

#[derive(Debug, Clone)]
pub struct AliasDecl {
    pub name: String,
    pub generics: Vec<Generic>,
    pub kind: AliasKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Law {
    pub name: String,
    pub params: Vec<Param>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TraitDecl {
    pub name: String,
    /// `trait Convert[T]`.
    pub generics: Vec<Generic>,
    /// Associated types declared with `type Item`.
    pub assoc: Vec<(String, Span)>,
    pub methods: Vec<FnDecl>,
    pub laws: Vec<Law>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ImplDecl {
    /// `impl[T: Show] Show for List[T]`.
    pub generics: Vec<Generic>,
    pub trait_name: Option<(String, Span)>,
    /// Type arguments of the trait: `impl From[IoError] for AppError`.
    pub trait_args: Vec<TypeExpr>,
    /// Associated types bound in the impl: `type Item = Int`.
    pub assoc: Vec<(String, TypeExpr, Span)>,
    pub target: TypeExpr,
    pub methods: Vec<FnDecl>,
    /// `@proved(laws) impl ...`: `mizan prove` proves the trait's laws for this impl.
    pub laws: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TestDecl {
    pub name: String,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ActorField {
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub init: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ActorDecl {
    pub name: String,
    pub fields: Vec<ActorField>,
    pub invariants: Vec<Expr>,
    pub handlers: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum TypeKind {
    Named(String, Vec<TypeExpr>),
    /// Empty tuple is `Unit`.
    Tuple(Vec<TypeExpr>),
    Fn(Vec<TypeExpr>, Box<TypeExpr>),
    /// `dyn Trait`: an owned value of any type that implements the trait (docs/dyn.md).
    Dyn(TraitRef),
    /// A macro use `name!(...)` in type position (a macro returning `Type`), replaced by its
    /// expansion before checking.
    Macro(Box<MacroUse>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add, Sub, Mul, Div, Rem, AddWrap, SubWrap, MulWrap, AddSat, SubSat, MulSat, Eq, Ne, Lt, Le, Gt, Ge, And, Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        use BinOp::*;
        match self {
            Add => "+", Sub => "-", Mul => "*", Div => "/", Rem => "%", AddWrap => "+%",
            SubWrap => "-%", MulWrap => "*%", AddSat => "+|", SubSat => "-|", MulSat => "*|", Eq => "==", Ne => "!=", Lt => "<", Le => "<=",
            Gt => ">", Ge => ">=", And => "and", Or => "or",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub id: NodeId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Arg {
    pub name: Option<(String, Span)>,
    pub inout: bool,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub enum Update {
    Field(String, Span, Expr),
    Key(Expr, Expr),
}

#[derive(Debug, Clone)]
pub enum StrSeg {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone)]
pub struct Arm {
    pub pat: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

impl Expr {
    /// The type that `List[Int]` in `List[Int].f` applies; every other expression is itself.
    pub fn applied(&self) -> &Expr {
        match &self.kind {
            ExprKind::TypeArgs { callee, .. } => callee,
            _ => self,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    /// Integer literal; up to `u64::MAX` so that `UInt64` literals fit (`Int` literals are
    /// range-checked by the checker).
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(Vec<StrSeg>),
    Unit,
    Ident(String),
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Range { lo: Box<Expr>, hi: Box<Expr>, inclusive: bool },
    /// `piped` marks a call produced by `|>` whose callee is a bare name: if no function of
    /// that name is in scope it becomes a method call on the first argument.
    Call { callee: Box<Expr>, args: Vec<Arg>, piped: bool },
    MethodCall { recv: Box<Expr>, name: String, name_span: Span, args: Vec<Arg> },
    Field { recv: Box<Expr>, name: String, name_span: Span },
    Index { recv: Box<Expr>, index: Box<Expr> },
    Try(Box<Expr>),
    /// Explicit type arguments on a called function: `f[Int](x)`. Only appears as a callee.
    TypeArgs { callee: Box<Expr>, targs: Vec<TypeExpr> },
    With { recv: Box<Expr>, updates: Vec<Update> },
    If { cond: Box<Expr>, then: Box<Expr>, els: Option<Box<Expr>> },
    Match { scrut: Box<Expr>, arms: Vec<Arm> },
    Block(Vec<Stmt>),
    Lambda { params: Vec<Param>, ret: Option<TypeExpr>, body: Box<Expr> },
    While { cond: Box<Expr>, invariants: Vec<Expr>, decreases: Option<Box<Expr>>, body: Box<Expr> },
    For { pat: Pattern, iter: Box<Expr>, body: Box<Expr> },
    Loop(Box<Expr>),
    Break(Option<Box<Expr>>),
    Continue,
    Return(Option<Box<Expr>>),
    /// `scope(deadline: e) { s => body }`; `deadline` is `None` when not written.
    Scope { deadline: Option<Box<Expr>>, param: (String, Span), body: Box<Expr> },
    /// `forall x in iter { pred }` / `exists ...`.
    Quant { forall: bool, var: (String, Span), iter: Box<Expr>, body: Box<Expr> },
    /// `channel[T](capacity: n)`: a bounded channel, as a `(Sender[T], Receiver[T])` pair.
    Channel { elem: TypeExpr, capacity: Box<Expr> },
    /// `select { x from rx => ..., after d => ..., closed => ... }`.
    Select { arms: Vec<SelectArm> },
    /// A macro use `name!(...)` or `name! { ... }`, replaced by its expansion before checking.
    MacroCall(MacroUse),
    /// `quote { ... }` inside a macro: raw tokens, with `$x` and `${e}` splices.
    Quote(Vec<crate::lexer::Token>),
}

/// A macro use: its name and the raw tokens between the delimiters (delimiters excluded).
#[derive(Debug, Clone)]
pub struct MacroUse {
    pub name: String,
    pub name_span: Span,
    pub args: Vec<crate::lexer::Token>,
    /// Written `name! { ... }` rather than `name!(...)`.
    pub brace: bool,
    /// From the name (or `@`) to the closing delimiter.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct SelectArm {
    pub kind: SelectKind,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum SelectKind {
    /// `pat from rx`: fires when `rx` has a value.
    Recv { pat: Pattern, chan: Expr },
    /// `after d`: fires when no other arm could fire for `d`.
    After(Expr),
    /// `closed`: fires when every channel of the `select` is closed and drained.
    Closed,
}

#[derive(Debug, Clone)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    Let { pat: Pattern, ty: Option<TypeExpr>, value: Option<Expr>, mutable: bool },
    Assign { target: Expr, op: Option<BinOp>, value: Expr },
    Expr(Expr),
    Assert(Expr),
}

#[derive(Debug, Clone)]
pub struct Pattern {
    pub id: NodeId,
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct PatField {
    pub name: String,
    pub span: Span,
    pub pat: Pattern,
}

#[derive(Debug, Clone)]
pub enum PatKind {
    Wild,
    Bind(String),
    Int(i64),
    Str(String),
    Bool(bool),
    /// Inclusive integer range.
    Range(i64, i64),
    Tuple(Vec<Pattern>),
    Variant { qual: Option<String>, name: String, fields: Vec<PatField>, positional: Vec<Pattern>, rest: bool },
    /// `p | q | ...`: at least two alternatives, which bind the same names with the same types.
    /// It matches like its first alternative that matches.
    Or(Vec<Pattern>),
    /// A macro use `name!(...)` in pattern position (a macro returning `Pattern`), replaced by
    /// its expansion before checking.
    Macro(MacroUse),
}

impl Pattern {
    /// The alternatives of an or-pattern; any other pattern is its own only one.
    pub fn alternatives(&self) -> &[Pattern] {
        match &self.kind {
            PatKind::Or(ps) => ps,
            _ => std::slice::from_ref(self),
        }
    }

    /// The `Bind` patterns inside, in the order they bind. An or-pattern gives those of its first
    /// alternative.
    pub fn binders(&self) -> Vec<&Pattern> {
        match &self.kind {
            PatKind::Bind(_) => vec![self],
            PatKind::Tuple(ps) => ps.iter().flat_map(|p| p.binders()).collect(),
            PatKind::Variant { fields, positional, .. } => positional.iter().chain(fields.iter().map(|f| &f.pat)).flat_map(|p| p.binders()).collect(),
            PatKind::Or(ps) => ps[0].binders(),
            _ => Vec::new(),
        }
    }
}

macro_rules! children {
    ($e:expr, $f:ident) => {{
        match $e {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) | ExprKind::Continue | ExprKind::MacroCall(_) | ExprKind::Quote(_) => {}
            ExprKind::Str(segs) => {
                for s in segs {
                    if let StrSeg::Expr(x) = s {
                        $f(x);
                    }
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => {
                for x in xs {
                    $f(x);
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Loop(x) | ExprKind::Field { recv: x, .. } | ExprKind::TypeArgs { callee: x, .. } => $f(x),
            ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } | ExprKind::Index { recv: a, index: b } => {
                $f(a);
                $f(b);
            }
            ExprKind::Call { callee, args, .. } => {
                $f(callee);
                for Arg { value, .. } in args {
                    $f(value);
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                $f(recv);
                for Arg { value, .. } in args {
                    $f(value);
                }
            }
            ExprKind::With { recv, updates } => {
                $f(recv);
                for u in updates {
                    match u {
                        Update::Field(_, _, v) => $f(v),
                        Update::Key(k, v) => {
                            $f(k);
                            $f(v);
                        }
                    }
                }
            }
            ExprKind::If { cond, then, els } => {
                $f(cond);
                $f(then);
                if let Some(x) = els {
                    $f(x);
                }
            }
            ExprKind::Match { scrut, arms } => {
                $f(scrut);
                for Arm { guard, body, .. } in arms {
                    if let Some(g) = guard {
                        $f(g);
                    }
                    $f(body);
                }
            }
            ExprKind::Block(stmts) => {
                for Stmt { kind, .. } in stmts {
                    match kind {
                        StmtKind::Let { value, .. } => {
                            if let Some(v) = value {
                                $f(v);
                            }
                        }
                        StmtKind::Assign { target, value, .. } => {
                            $f(target);
                            $f(value);
                        }
                        StmtKind::Expr(x) | StmtKind::Assert(x) => $f(x),
                    }
                }
            }
            ExprKind::Lambda { body, .. } => $f(body),
            ExprKind::While { cond, invariants, decreases, body } => {
                $f(cond);
                for x in invariants {
                    $f(x);
                }
                if let Some(d) = decreases {
                    $f(d);
                }
                $f(body);
            }
            ExprKind::For { iter, body, .. } | ExprKind::Quant { iter, body, .. } => {
                $f(iter);
                $f(body);
            }
            ExprKind::Break(x) | ExprKind::Return(x) => {
                if let Some(x) = x {
                    $f(x);
                }
            }
            ExprKind::Scope { deadline, body, .. } => {
                if let Some(d) = deadline {
                    $f(d);
                }
                $f(body);
            }
            ExprKind::Channel { capacity, .. } => $f(capacity),
            ExprKind::Select { arms } => {
                for SelectArm { kind, body, .. } in arms {
                    match kind {
                        SelectKind::Recv { chan, .. } => $f(chan),
                        SelectKind::After(d) => $f(d),
                        SelectKind::Closed => {}
                    }
                    $f(body);
                }
            }
        }
    }};
}

/// Visit `e` and every expression inside it, parents first.
/// The hidden local of a parsed `e as dyn Trait` (a name no source program can write).
pub const AS_DYN: &str = "as dyn";

/// `e as dyn Trait`, which the parser writes as `{ let <as dyn>: dyn Trait = e; <as dyn> }`:
/// the operand and the `dyn` type.
pub fn as_dyn(e: &Expr) -> Option<(&Expr, &TypeExpr)> {
    let ExprKind::Block(ss) = &e.kind else { return None };
    match ss.as_slice() {
        [Stmt { kind: StmtKind::Let { pat: Pattern { kind: PatKind::Bind(n), .. }, ty: Some(te), value: Some(x), mutable: false }, .. }, Stmt { kind: StmtKind::Expr(Expr { kind: ExprKind::Ident(m), .. }), .. }]
            if n == AS_DYN && m == AS_DYN && matches!(te.kind, TypeKind::Dyn(_)) =>
        {
            Some((x, te))
        }
        _ => None,
    }
}

pub fn visit(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    let mut go = |x: &Expr| visit(x, f);
    children!(&e.kind, go);
}

/// Call `f` on the direct children of `e`.
pub fn each_child<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
    let mut go = |x: &'a Expr| f(x);
    children!(&e.kind, go);
}

/// Like [`each_child`], with mutable access.
pub fn each_child_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    let mut go = |x: &mut Expr| f(x);
    children!(&mut e.kind, go);
}

/// Like [`visit`], with mutable access; `f` runs on a node before its children.
pub fn visit_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    f(e);
    let mut go = |x: &mut Expr| visit_mut(x, f);
    children!(&mut e.kind, go);
}

fn fn_exprs_mut(f: &mut FnDecl, g: &mut dyn FnMut(&mut Expr)) {
    let defaults = f.params.iter_mut().filter_map(|p| p.default.as_mut());
    for e in defaults.chain(&mut f.requires).chain(&mut f.ensures).chain(&mut f.decreases).chain(&mut f.body) {
        g(e);
    }
}

/// Call `g` on every top-level expression of an item (bodies, contracts, invariants,
/// initialisers), recursing into the item under an attribute.
pub fn item_exprs_mut(it: &mut Item, g: &mut dyn FnMut(&mut Expr)) {
    match &mut it.kind {
        ItemKind::Fn(f) | ItemKind::Macro(f) => fn_exprs_mut(f, g),
        ItemKind::Record(r) => {
            let defaults = r.fields.iter_mut().filter_map(|f| f.default.as_mut());
            defaults.chain(&mut r.invariants).chain(&mut r.drop).for_each(g)
        }
        ItemKind::Alias(a) => {
            if let AliasKind::Refined { pred: Some(p), .. } = &mut a.kind {
                g(p);
            }
        }
        ItemKind::Trait(t) => {
            for m in &mut t.methods {
                fn_exprs_mut(m, g);
            }
            for l in &mut t.laws {
                g(&mut l.body);
            }
        }
        ItemKind::Impl(im) => {
            for m in &mut im.methods {
                fn_exprs_mut(m, g);
            }
        }
        ItemKind::Test(t) => g(&mut t.body),
        ItemKind::Actor(a) => {
            for f in &mut a.fields {
                g(&mut f.init);
            }
            for e in &mut a.invariants {
                g(e);
            }
            for h in &mut a.handlers {
                fn_exprs_mut(h, g);
            }
        }
        ItemKind::Enum(_) | ItemKind::MacroItems(_) => {}
        ItemKind::Attr { item, .. } => item_exprs_mut(item, g),
    }
}

fn fn_types_mut(f: &mut FnDecl, g: &mut dyn FnMut(&mut TypeExpr)) {
    generics_types_mut(&mut f.generics, g);
    for t in f.params.iter_mut().filter_map(|p| p.ty.as_mut()).chain(f.ret.iter_mut()) {
        g(t);
    }
}

fn generics_types_mut(gs: &mut [Generic], g: &mut dyn FnMut(&mut TypeExpr)) {
    for gen in gs {
        gen.bounds.iter_mut().flat_map(TraitRef::types_mut).for_each(&mut *g);
    }
}

/// Call `g` on every type written at the item level (signatures, fields, aliases, impl
/// headers); types inside expressions are reached through the expressions.
pub fn item_types_mut(it: &mut Item, g: &mut dyn FnMut(&mut TypeExpr)) {
    match &mut it.kind {
        ItemKind::Fn(f) => fn_types_mut(f, g),
        ItemKind::Record(r) => {
            generics_types_mut(&mut r.generics, g);
            r.fields.iter_mut().for_each(|f| g(&mut f.ty));
        }
        ItemKind::Enum(e) => {
            generics_types_mut(&mut e.generics, g);
            e.variants.iter_mut().flat_map(|v| v.fields.iter_mut()).for_each(|f| g(&mut f.ty));
        }
        ItemKind::Alias(a) => {
            generics_types_mut(&mut a.generics, g);
            match &mut a.kind {
                AliasKind::Plain(t) | AliasKind::Distinct(t) | AliasKind::Refined { base: t, .. } => g(t),
            }
        }
        ItemKind::Trait(t) => {
            generics_types_mut(&mut t.generics, g);
            t.methods.iter_mut().for_each(|m| fn_types_mut(m, g));
        }
        ItemKind::Impl(im) => {
            generics_types_mut(&mut im.generics, g);
            im.trait_args.iter_mut().for_each(&mut *g);
            im.assoc.iter_mut().for_each(|(_, t, _)| g(t));
            g(&mut im.target);
            im.methods.iter_mut().for_each(|m| fn_types_mut(m, g));
        }
        ItemKind::Actor(a) => {
            a.fields.iter_mut().filter_map(|f| f.ty.as_mut()).for_each(&mut *g);
            a.handlers.iter_mut().for_each(|h| fn_types_mut(h, g));
        }
        ItemKind::Test(_) | ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. } => {}
    }
}

fn type_has_macro(t: &TypeExpr) -> bool {
    match &t.kind {
        TypeKind::Macro(_) => true,
        TypeKind::Named(_, a) | TypeKind::Tuple(a) => a.iter().any(type_has_macro),
        TypeKind::Fn(ps, r) => ps.iter().any(type_has_macro) || type_has_macro(r),
        TypeKind::Dyn(tr) => tr.types().any(type_has_macro),
    }
}

fn pat_has_macro(p: &Pattern) -> bool {
    match &p.kind {
        PatKind::Macro(_) => true,
        PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().any(pat_has_macro),
        PatKind::Variant { fields, positional, .. } => fields.iter().any(|f| pat_has_macro(&f.pat)) || positional.iter().any(pat_has_macro),
        _ => false,
    }
}

/// True when the types or patterns written directly in one expression node use a macro.
fn node_has_macro(x: &Expr) -> bool {
    match &x.kind {
        ExprKind::MacroCall(_) | ExprKind::Quote(_) => true,
        ExprKind::TypeArgs { targs, .. } => targs.iter().any(type_has_macro),
        ExprKind::Lambda { params, ret, .. } => params.iter().filter_map(|p| p.ty.as_ref()).chain(ret.iter()).any(type_has_macro),
        ExprKind::Channel { elem, .. } => type_has_macro(elem),
        ExprKind::Match { arms, .. } => arms.iter().any(|a| pat_has_macro(&a.pat)),
        ExprKind::For { pat, .. } => pat_has_macro(pat),
        ExprKind::Block(stmts) => stmts.iter().any(|s| match &s.kind {
            StmtKind::Let { pat, ty, .. } => pat_has_macro(pat) || ty.as_ref().is_some_and(type_has_macro),
            _ => false,
        }),
        ExprKind::Select { arms } => arms.iter().any(|a| matches!(&a.kind, SelectKind::Recv { pat, .. } if pat_has_macro(pat))),
        _ => false,
    }
}

/// True when the module uses or declares a macro anywhere (in expressions, types or patterns).
pub fn has_macros(m: &Module) -> bool {
    let mut m = m.clone();
    let mut found = false;
    for it in &mut m.items {
        if matches!(it.kind, ItemKind::Macro(_) | ItemKind::MacroItems(_) | ItemKind::Attr { .. }) {
            return true;
        }
        item_types_mut(it, &mut |t| found |= type_has_macro(t));
        item_exprs_mut(it, &mut |e| {
            visit(e, &mut |x| {
                if node_has_macro(x) {
                    found = true;
                }
            })
        });
    }
    found
}
