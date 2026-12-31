//! Semantic types.
use std::fmt;

/// The name of the wrapper of an `inout` parameter's type (a keyword, so no user type has it).
pub const INOUT: &str = "inout";

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Int,
    /// A machine integer of fixed width and signedness (`Int8` .. `UInt64`), docs/integers.md.
    Sized(IntKind),
    Float,
    Bool,
    Str,
    Unit,
    /// The type of `return`, `break`, `continue`: never produces a value.
    Never,
    Duration,
    Range,
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Tuple(Vec<Ty>),
    Fn(Vec<Ty>, Box<Ty>),
    Task(Box<Ty>),
    /// User records, enums, aliases, actors and built-in opaque types (System, Out, ...).
    Named(String, Vec<Ty>),
    /// A not-yet-started actor, as produced by `Counter()`.
    ActorInit(String),
    Param(String),
    /// `dyn Trait`: an owned value of some type implementing the (object-safe) trait.
    Dyn(TraitTy),
    Var(u32),
    Error,
}

/// A trait with its type arguments: `Show`, `Convert[Int]`. In `dyn Iter[Item = Int]` what the
/// associated types are comes after the arguments, each as [`TraitTy::assoc`].
#[derive(Clone, Debug, PartialEq)]
pub struct TraitTy {
    pub name: String,
    pub args: Vec<Ty>,
}

impl TraitTy {
    pub fn plain(name: &str) -> TraitTy {
        TraitTy { name: name.into(), args: Vec::new() }
    }

    /// `name = t` among the arguments. No type can have such a name.
    pub fn assoc(name: &str, t: Ty) -> Ty {
        Ty::Named(format!("{name} ="), vec![t])
    }

    /// What the associated type `name` is.
    pub fn assoc_type(&self, name: &str) -> Option<&Ty> {
        self.args.iter().find_map(|a| match a {
            Ty::Named(n, t) if n.strip_suffix(" =") == Some(name) => t.first(),
            _ => None,
        })
    }

    /// The type arguments, without the associated types.
    pub fn params(&self) -> &[Ty] {
        let n = self.args.iter().take_while(|a| !matches!(a, Ty::Named(n, _) if n.ends_with(" ="))).count();
        &self.args[..n]
    }

    pub fn walk(&self, f: &mut dyn FnMut(&Ty) -> Option<Ty>) -> TraitTy {
        TraitTy { name: self.name.clone(), args: self.args.iter().map(|t| t.walk(f)).collect() }
    }

    pub fn subst(&self, map: &[(String, Ty)]) -> TraitTy {
        TraitTy { name: self.name.clone(), args: self.args.iter().map(|t| t.subst(map)).collect() }
    }
}

impl fmt::Display for TraitTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)?;
        if !self.args.is_empty() {
            write!(f, "[")?;
            list(f, &self.args)?;
            write!(f, "]")?;
        }
        Ok(())
    }
}

/// The fixed-width integer types. `Int` (64-bit signed) is separate and does not mix with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IntKind {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
}

impl IntKind {
    pub const ALL: [IntKind; 8] = [IntKind::I8, IntKind::I16, IntKind::I32, IntKind::I64, IntKind::U8, IntKind::U16, IntKind::U32, IntKind::U64];

    pub fn from_name(n: &str) -> Option<IntKind> {
        IntKind::ALL.into_iter().find(|k| k.name() == n)
    }
    pub fn name(self) -> &'static str {
        match self {
            IntKind::I8 => "Int8",
            IntKind::I16 => "Int16",
            IntKind::I32 => "Int32",
            IntKind::I64 => "Int64",
            IntKind::U8 => "UInt8",
            IntKind::U16 => "UInt16",
            IntKind::U32 => "UInt32",
            IntKind::U64 => "UInt64",
        }
    }
    pub fn bits(self) -> u32 {
        match self {
            IntKind::I8 | IntKind::U8 => 8,
            IntKind::I16 | IntKind::U16 => 16,
            IntKind::I32 | IntKind::U32 => 32,
            IntKind::I64 | IntKind::U64 => 64,
        }
    }
    pub fn signed(self) -> bool {
        matches!(self, IntKind::I8 | IntKind::I16 | IntKind::I32 | IntKind::I64)
    }
    pub fn min(self) -> i128 {
        if self.signed() {
            -(1i128 << (self.bits() - 1))
        } else {
            0
        }
    }
    pub fn max(self) -> i128 {
        if self.signed() {
            (1i128 << (self.bits() - 1)) - 1
        } else {
            (1i128 << self.bits()) - 1
        }
    }
    pub fn contains(self, v: i128) -> bool {
        self.min() <= v && v <= self.max()
    }
    /// The value modulo 2^bits, read back in this type's range (two's complement).
    pub fn wrap(self, v: i128) -> i128 {
        let m = 1i128 << self.bits();
        let r = v.rem_euclid(m);
        if self.signed() && r > self.max() {
            r - m
        } else {
            r
        }
    }
    /// The value clamped into this type's range.
    pub fn saturate(self, v: i128) -> i128 {
        v.clamp(self.min(), self.max())
    }
    /// C type of the value (`int32_t`, `uint64_t`, ...).
    pub fn c_type(self) -> &'static str {
        match self {
            IntKind::I8 => "int8_t",
            IntKind::I16 => "int16_t",
            IntKind::I32 => "int32_t",
            IntKind::I64 => "int64_t",
            IntKind::U8 => "uint8_t",
            IntKind::U16 => "uint16_t",
            IntKind::U32 => "uint32_t",
            IntKind::U64 => "uint64_t",
        }
    }
    /// Index 0..8 in `ALL`.
    pub fn index(self) -> usize {
        self as usize
    }
}

impl Ty {
    pub fn list(t: Ty) -> Ty {
        Ty::List(Box::new(t))
    }
    pub fn option(t: Ty) -> Ty {
        Ty::Option(Box::new(t))
    }
    pub fn result(t: Ty, e: Ty) -> Ty {
        Ty::Result(Box::new(t), Box::new(e))
    }
    pub fn func(ps: Vec<Ty>, r: Ty) -> Ty {
        Ty::Fn(ps, Box::new(r))
    }

    /// The type of an `inout` parameter in a function type: `t` inside a wrapper that only the
    /// parameter list of a `Ty::Fn` holds, so `fn(inout T)` and `fn(T)` differ everywhere.
    pub fn inout(t: Ty) -> Ty {
        Ty::Named(INOUT.into(), vec![t])
    }

    /// The type a parameter of a function type lends, when it is `inout`.
    pub fn lent(&self) -> Option<&Ty> {
        match self {
            Ty::Named(n, a) if n == INOUT => a.first(),
            _ => None,
        }
    }
    pub fn named(n: &str) -> Ty {
        Ty::Named(n.to_string(), Vec::new())
    }

    /// Rebuild the type, replacing nodes for which `f` returns `Some`.
    pub fn walk(&self, f: &mut dyn FnMut(&Ty) -> Option<Ty>) -> Ty {
        if let Some(t) = f(self) {
            return t;
        }
        match self {
            Ty::List(t) => Ty::List(Box::new(t.walk(f))),
            Ty::Option(t) => Ty::Option(Box::new(t.walk(f))),
            Ty::Task(t) => Ty::Task(Box::new(t.walk(f))),
            Ty::Map(a, b) => Ty::Map(Box::new(a.walk(f)), Box::new(b.walk(f))),
            Ty::Result(a, b) => Ty::Result(Box::new(a.walk(f)), Box::new(b.walk(f))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| t.walk(f)).collect()),
            Ty::Fn(ps, r) => Ty::Fn(ps.iter().map(|t| t.walk(f)).collect(), Box::new(r.walk(f))),
            Ty::Named(n, a) => Ty::Named(n.clone(), a.iter().map(|t| t.walk(f)).collect()),
            Ty::Dyn(t) => Ty::Dyn(t.walk(f)),
            t => t.clone(),
        }
    }

    /// The name of the outer type, by which impls are found: `List` for `List[Int]`.
    pub fn outer(&self) -> Option<String> {
        Some(match self {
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

    /// Does any node satisfy `p`?
    pub fn any(&self, p: &dyn Fn(&Ty) -> bool) -> bool {
        if p(self) {
            return true;
        }
        match self {
            Ty::List(t) | Ty::Option(t) | Ty::Task(t) => t.any(p),
            Ty::Map(a, b) | Ty::Result(a, b) => a.any(p) || b.any(p),
            Ty::Tuple(ts) | Ty::Named(_, ts) | Ty::Dyn(TraitTy { args: ts, .. }) => ts.iter().any(|t| t.any(p)),
            Ty::Fn(ps, r) => ps.iter().any(|t| t.any(p)) || r.any(p),
            _ => false,
        }
    }

    /// Replace type parameters by name.
    pub fn subst(&self, map: &[(String, Ty)]) -> Ty {
        self.walk(&mut |t| match t {
            Ty::Param(p) => map.iter().find(|(n, _)| n == p).map(|(_, t)| t.clone()),
            _ => None,
        })
    }
}

fn list(f: &mut fmt::Formatter<'_>, ts: &[Ty]) -> fmt::Result {
    for (i, t) in ts.iter().enumerate() {
        if i > 0 {
            write!(f, ", ")?;
        }
        write!(f, "{t}")?;
    }
    Ok(())
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Int => write!(f, "Int"),
            Ty::Sized(k) => write!(f, "{}", k.name()),
            Ty::Float => write!(f, "Float64"),
            Ty::Bool => write!(f, "Bool"),
            Ty::Str => write!(f, "String"),
            Ty::Unit => write!(f, "Unit"),
            Ty::Never => write!(f, "Never"),
            Ty::Duration => write!(f, "Duration"),
            Ty::Range => write!(f, "Range"),
            Ty::List(t) => write!(f, "List[{t}]"),
            Ty::Map(k, v) => write!(f, "Map[{k}, {v}]"),
            Ty::Option(t) => write!(f, "Option[{t}]"),
            Ty::Result(t, e) => write!(f, "Result[{t}, {e}]"),
            Ty::Task(t) => write!(f, "Task[{t}]"),
            Ty::Tuple(ts) => {
                write!(f, "(")?;
                list(f, ts)?;
                write!(f, ")")
            }
            Ty::Fn(ps, r) => {
                write!(f, "fn(")?;
                list(f, ps)?;
                write!(f, ") -> {r}")
            }
            Ty::Named(n, a) if n == INOUT => write!(f, "inout {}", a[0]),
            Ty::Named(n, a) if n.ends_with(" =") => write!(f, "{n} {}", a[0]),
            Ty::Named(n, a) if a.is_empty() => write!(f, "{n}"),
            Ty::Named(n, a) => {
                write!(f, "{n}[")?;
                list(f, a)?;
                write!(f, "]")
            }
            Ty::ActorInit(n) => write!(f, "new {n}"),
            Ty::Param(p) => write!(f, "{p}"),
            Ty::Dyn(t) => write!(f, "dyn {t}"),
            Ty::Var(_) => write!(f, "_"),
            Ty::Error => write!(f, "<error>"),
        }
    }
}
