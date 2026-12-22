//! Semantic types.
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Int,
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
    Dyn(String),
    Var(u32),
    Error,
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
            t => t.clone(),
        }
    }

    /// Does any node satisfy `p`?
    pub fn any(&self, p: &dyn Fn(&Ty) -> bool) -> bool {
        if p(self) {
            return true;
        }
        match self {
            Ty::List(t) | Ty::Option(t) | Ty::Task(t) => t.any(p),
            Ty::Map(a, b) | Ty::Result(a, b) => a.any(p) || b.any(p),
            Ty::Tuple(ts) | Ty::Named(_, ts) => ts.iter().any(|t| t.any(p)),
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
