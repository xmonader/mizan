//! SMT-LIB terms, solver discovery and invocation, model parsing and FNV-1a hashing.
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const I64_MIN: &str = "(- 9223372036854775808)";
pub const I64_MAX: &str = "9223372036854775807";

/// A term of the verification IR. `Var` names an IR variable and is replaced by its current
/// SSA constant when rendered; names that are not program variables (quantifier-bound
/// variables) render verbatim.
#[derive(Clone, Debug, PartialEq)]
pub enum T {
    Var(String),
    Atom(String),
    App(String, Vec<T>),
    /// `forall` (true) or `exists` (false) over Int-sorted bound variables.
    Quant(bool, Vec<String>, Box<T>),
}

impl T {
    pub fn atom(s: impl Into<String>) -> T {
        T::Atom(s.into())
    }
    pub fn var(s: impl Into<String>) -> T {
        T::Var(s.into())
    }
    pub fn int(n: i64) -> T {
        T::big(i128::from(n))
    }
    /// An integer constant of any size (`UInt64` values go past `i64`).
    pub fn big(n: i128) -> T {
        if n < 0 {
            T::Atom(format!("(- {})", -n))
        } else {
            T::Atom(n.to_string())
        }
    }
    /// `lo <= x <= hi`.
    pub fn in_range(x: &T, lo: i128, hi: i128) -> T {
        T::and(vec![T::le(T::big(lo), x.clone()), T::le(x.clone(), T::big(hi))])
    }
    pub fn ite(c: T, a: T, b: T) -> T {
        T::app("ite", vec![c, a, b])
    }
    pub fn tru() -> T {
        T::atom("true")
    }
    pub fn fls() -> T {
        T::atom("false")
    }
    pub fn unit() -> T {
        T::atom("unit")
    }
    pub fn app(f: impl Into<String>, args: Vec<T>) -> T {
        T::App(f.into(), args)
    }
    pub fn is_true(&self) -> bool {
        matches!(self, T::Atom(s) if s == "true")
    }
    pub fn and(v: Vec<T>) -> T {
        let mut v: Vec<T> = v.into_iter().filter(|t| !t.is_true()).collect();
        match v.len() {
            0 => T::tru(),
            1 => v.pop().unwrap(),
            _ => T::App("and".into(), v),
        }
    }
    pub fn or(a: T, b: T) -> T {
        if a.is_true() || b.is_true() {
            return T::tru();
        }
        T::app("or", vec![a, b])
    }
    pub fn negate(t: T) -> T {
        T::app("not", vec![t])
    }
    pub fn imp(a: T, b: T) -> T {
        if b.is_true() {
            return T::tru();
        }
        if a.is_true() {
            return b;
        }
        T::app("=>", vec![a, b])
    }
    pub fn eq(a: T, b: T) -> T {
        T::app("=", vec![a, b])
    }
    pub fn le(a: T, b: T) -> T {
        T::app("<=", vec![a, b])
    }
    pub fn lt(a: T, b: T) -> T {
        T::app("<", vec![a, b])
    }
    pub fn in_i64(x: &T) -> T {
        T::and(vec![T::le(T::atom(I64_MIN), x.clone()), T::le(x.clone(), T::atom(I64_MAX))])
    }
    pub fn render(&self, env: &dyn Fn(&str) -> Option<String>) -> String {
        let mut s = String::new();
        self.render_into(env, &mut s);
        s
    }
    fn render_into(&self, env: &dyn Fn(&str) -> Option<String>, s: &mut String) {
        match self {
            T::Var(x) => match env(x) {
                Some(v) => s.push_str(&v),
                None => s.push_str(x),
            },
            T::Atom(a) => s.push_str(a),
            T::App(f, args) if args.is_empty() => s.push_str(f),
            T::App(f, args) => {
                s.push('(');
                s.push_str(f);
                for a in args {
                    s.push(' ');
                    a.render_into(env, s);
                }
                s.push(')');
            }
            T::Quant(fa, vs, body) => {
                s.push_str(if *fa { "(forall (" } else { "(exists (" });
                for v in vs {
                    s.push_str(&format!("({v} Int)"));
                }
                s.push_str(") ");
                body.render_into(env, s);
                s.push(')');
            }
        }
    }
}

/// FNV-1a, 64-bit: a stable hash for the proof cache (std's hasher is randomized per run).
pub fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// S-expression, as printed by the solver.
#[derive(Clone, Debug, PartialEq)]
pub enum Sx {
    A(String),
    L(Vec<Sx>),
}

pub fn parse_sx(src: &str) -> Vec<Sx> {
    let cs: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut stack: Vec<Vec<Sx>> = vec![Vec::new()];
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '(' {
            stack.push(Vec::new());
            i += 1;
        } else if c == ')' {
            i += 1;
            if stack.len() > 1 {
                let l = stack.pop().unwrap();
                stack.last_mut().unwrap().push(Sx::L(l));
            }
        } else if c == '|' {
            let start = i + 1;
            i = start;
            while i < cs.len() && cs[i] != '|' {
                i += 1;
            }
            stack.last_mut().unwrap().push(Sx::A(cs[start..i.min(cs.len())].iter().collect()));
            i += 1;
        } else if c == '"' {
            let start = i;
            i += 1;
            while i < cs.len() && cs[i] != '"' {
                i += 1;
            }
            i += 1;
            stack.last_mut().unwrap().push(Sx::A(cs[start..i.min(cs.len())].iter().collect()));
        } else {
            let start = i;
            while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '(' && cs[i] != ')' {
                i += 1;
            }
            stack.last_mut().unwrap().push(Sx::A(cs[start..i].iter().collect()));
        }
    }
    while stack.len() > 1 {
        let l = stack.pop().unwrap();
        stack.last_mut().unwrap().push(Sx::L(l));
    }
    stack.pop().unwrap()
}

impl std::fmt::Display for Sx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Sx::A(a) => write!(f, "{a}"),
            Sx::L(v) => {
                write!(f, "(")?;
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        write!(f, " ")?;
                    }
                    write!(f, "{x}")?;
                }
                write!(f, ")")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Solver {
    pub path: PathBuf,
    pub cvc5: bool,
}

#[derive(Debug)]
pub enum Status {
    Unsat,
    /// Satisfiable: the obligation can fail. Carries the solver's `get-value` output.
    Sat(String),
    /// The solver gave up (resource limit reached or incomplete theory).
    Unknown,
}

impl Solver {
    /// `MIZAN_Z3` (a path to `z3` or `cvc5`) wins when set; otherwise `z3`, then `cvc5`, on PATH.
    pub fn find() -> Option<Solver> {
        if let Some(p) = std::env::var_os("MIZAN_Z3").filter(|p| !p.is_empty()) {
            let pb = PathBuf::from(p);
            let cvc5 = pb.file_name().map(|n| n.to_string_lossy().contains("cvc5")).unwrap_or(false);
            return pb.is_file().then_some(Solver { path: pb, cvc5 });
        }
        let path = std::env::var_os("PATH")?;
        for name in ["z3", "cvc5"] {
            for dir in std::env::split_paths(&path) {
                let c = dir.join(name);
                if c.is_file() {
                    return Some(Solver { path: c, cvc5: name == "cvc5" });
                }
            }
        }
        None
    }

    pub fn name(&self) -> &'static str {
        if self.cvc5 {
            "cvc5"
        } else {
            "z3"
        }
    }

    /// Options that start every query. Resource limits count solver steps, not time.
    pub fn header(&self, rlimit: u64) -> String {
        if self.cvc5 {
            "(set-logic ALL)\n(set-option :produce-models true)\n".to_string()
        } else {
            format!("(set-option :produce-models true)\n(set-option :rlimit {rlimit})\n")
        }
    }

    pub fn run(&self, text: &str, rlimit: u64) -> Result<Status, String> {
        let mut cmd = Command::new(&self.path);
        if self.cvc5 {
            cmd.arg("--lang=smt2").arg("--produce-models").arg(format!("--rlimit-per={rlimit}"));
        } else {
            cmd.arg("-in").arg("-smt2");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.path.display()))?;
        child.stdin.take().unwrap().write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        let o = child.wait_with_output().map_err(|e| e.to_string())?;
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        let mut lines = out.lines().filter(|l| !l.trim().is_empty());
        let first = lines.next().unwrap_or("").trim().to_string();
        match first.as_str() {
            "unsat" => Ok(Status::Unsat),
            "sat" => Ok(Status::Sat(lines.collect::<Vec<_>>().join("\n"))),
            "unknown" => Ok(Status::Unknown),
            _ => {
                let err = String::from_utf8_lossy(&o.stderr);
                Err(format!("{} {}", first, err.trim()).trim().to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_known_values() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn sexpr_roundtrip() {
        let v = parse_sx("((|x~1| (- 5)) (|s~2| (seq.++ (seq.unit 1) (seq.unit 2))))");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].to_string(), "((x~1 (- 5)) (s~2 (seq.++ (seq.unit 1) (seq.unit 2))))");
    }

    #[test]
    fn render_terms() {
        let t = T::and(vec![T::tru(), T::le(T::int(-3), T::var("x"))]);
        assert_eq!(t.render(&|v| (v == "x").then(|| "|x~1|".to_string())), "(<= (- 3) |x~1|)");
    }
}
