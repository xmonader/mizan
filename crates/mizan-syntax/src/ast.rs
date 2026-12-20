//! Abstract syntax tree. Every expression and pattern carries a unique `NodeId` that later
//! phases use to attach resolution information.
use crate::span::Span;

pub type NodeId = u32;

#[derive(Debug, Clone)]
pub struct Module {
    pub name: Option<Vec<String>>,
    /// Span of the dotted path after `module` (default when there is no `module` line).
    pub name_span: Span,
    /// `module m @total` / `module m @proved`.
    pub level: Option<Level>,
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
    pub names: Vec<(String, Span)>,
    pub span: Span,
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
}

#[derive(Debug, Clone)]
pub struct Generic {
    pub name: String,
    pub bounds: Vec<(String, Span)>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    /// `None` for `self` in methods and for unannotated lambda parameters.
    pub ty: Option<TypeExpr>,
    pub inout: bool,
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
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct RecordDecl {
    pub name: String,
    pub generics: Vec<Generic>,
    pub fields: Vec<Field>,
    pub invariants: Vec<Expr>,
    pub span: Span,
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
    pub methods: Vec<FnDecl>,
    pub laws: Vec<Law>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ImplDecl {
    pub trait_name: Option<(String, Span)>,
    pub target: TypeExpr,
    pub methods: Vec<FnDecl>,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add, Sub, Mul, Div, Rem, AddWrap, SubWrap, MulWrap, Eq, Ne, Lt, Le, Gt, Ge, And, Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        use BinOp::*;
        match self {
            Add => "+", Sub => "-", Mul => "*", Div => "/", Rem => "%", AddWrap => "+%",
            SubWrap => "-%", MulWrap => "*%", Eq => "==", Ne => "!=", Lt => "<", Le => "<=",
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

#[derive(Debug, Clone)]
pub enum ExprKind {
    Int(i64),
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
}

macro_rules! children {
    ($e:expr, $f:ident) => {{
        match $e {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) | ExprKind::Continue => {}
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
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Loop(x) | ExprKind::Field { recv: x, .. } => $f(x),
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
pub fn visit(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    let mut go = |x: &Expr| visit(x, f);
    children!(&e.kind, go);
}

/// Like [`visit`], with mutable access; `f` runs on a node before its children.
pub fn visit_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    f(e);
    let mut go = |x: &mut Expr| visit_mut(x, f);
    children!(&mut e.kind, go);
}
