//! Differential test on generated programs: a deterministic generator writes Mizan programs
//! in the Core subset, most well typed and some with one type error planted, and each is run
//! through the Rust checker and interpreter and through the Lean reference checker and
//! evaluator (`mizan-core-ref`). They must agree on accept/reject, trap versus success and
//! the result value. Skipped when `lake` is not on PATH.
//!
//! `LEAN_LINK_CASES=<n>` changes the number of programs (default 3000), `LEAN_LINK_SEED=<n>`
//! the seed, and `LEAN_LINK_DUMP=<file>` writes every case (name, Rust outcome, Core term).
mod lean_link;
use lean_link::*;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum T {
    Int,
    Bool,
    Pct,
    Small,
    P,
    Sh,
    Unit,
}

impl T {
    fn name(self) -> &'static str {
        match self {
            T::Int => "Int",
            T::Bool => "Bool",
            T::Pct => "Pct",
            T::Small => "Small",
            T::P => "P",
            T::Sh => "Sh",
            T::Unit => "Unit",
        }
    }
    /// Mizan widens `Small` to `Pct` and both to `Int`.
    fn fits(self, want: T) -> bool {
        self == want || matches!((self, want), (T::Small, T::Pct) | (T::Small | T::Pct, T::Int))
    }
}

const PRELUDE: &str = "type Pct = Int range 0..=100
type Small = Pct range 0..=10
record P { a: Int, b: Pct, c: Bool }
enum Sh { Dot, Sq(side: Int), Bx(w: Pct, h: Int) }
";

struct Helper {
    name: String,
    params: Vec<(String, T)>,
    ret: T,
}

struct Gen {
    rng: Rng,
    /// Variables in scope: name, type.
    vars: Vec<(String, T)>,
    helpers: Vec<Helper>,
    fresh: usize,
    /// When `Some(n)`, the `n`-th generated expression gets the wrong type.
    fault: Option<usize>,
    count: usize,
    planted: bool,
}

impl Gen {
    fn fresh(&mut self, base: &str) -> String {
        self.fresh += 1;
        format!("{base}{}", self.fresh)
    }

    fn int_lit(&mut self) -> String {
        match self.rng.below(12) {
            0 => "9223372036854775807".into(),
            1 => "(-9223372036854775807 - 1)".into(),
            2 => "4611686018427387904".into(),
            3 => "(-1)".into(),
            4 => "0".into(),
            _ => {
                let n = self.rng.range(-20, 40);
                if n < 0 {
                    format!("({n})")
                } else {
                    n.to_string()
                }
            }
        }
    }

    fn var_of(&mut self, want: T) -> Option<String> {
        let vs: Vec<String> = self.vars.iter().filter(|(_, t)| t.fits(want)).map(|(n, _)| n.clone()).collect();
        if vs.is_empty() {
            None
        } else {
            Some(vs[self.rng.below(vs.len() as u64) as usize].clone())
        }
    }

    /// An expression of a type other than `want` (a planted error).
    fn wrong(&mut self, want: T) -> String {
        match want {
            T::Int => "true".into(),
            T::Bool => "1".into(),
            T::Pct => match self.var_of(T::Int).filter(|_| self.rng.chance(50)) {
                Some(v) if !self.vars.iter().any(|(n, t)| *n == v && t.fits(T::Pct)) => v,
                _ => if self.rng.chance(50) { "101".into() } else { "(0 - 1)".into() },
            },
            T::Small => if self.rng.chance(50) { "11".into() } else { "(50 + 0)".into() },
            T::P => "Sh.Dot".into(),
            T::Sh => "P(a: 1, b: 2, c: true)".into(),
            T::Unit => "7".into(),
        }
    }

    fn call(&mut self, want: T, d: u32) -> Option<String> {
        let ok: Vec<usize> = (0..self.helpers.len()).filter(|&i| self.helpers[i].ret.fits(want)).collect();
        if ok.is_empty() {
            return None;
        }
        let i = ok[self.rng.below(ok.len() as u64) as usize];
        let (name, params) = (self.helpers[i].name.clone(), self.helpers[i].params.clone());
        let mut args = Vec::new();
        for (k, (pn, pt)) in params.iter().enumerate() {
            // Recursion stays shallow: the Lean evaluator's cost grows with the call depth.
            let a = if name == "rec" { self.rng.range(-1, 12).to_string() } else { self.expr(*pt, d) };
            args.push(if k == 0 { a } else { format!("{pn}: {a}") });
        }
        Some(format!("{name}({})", args.join(", ")))
    }

    fn expr(&mut self, want: T, d: u32) -> String {
        self.count += 1;
        if self.fault == Some(self.count) {
            self.planted = true;
            return self.wrong(want);
        }
        let leaf = d == 0 || self.rng.chance(25);
        if leaf {
            if let Some(v) = self.var_of(want).filter(|_| self.rng.chance(60)) {
                return v;
            }
            return match want {
                T::Int => self.int_lit(),
                T::Bool => if self.rng.chance(50) { "true".into() } else { "false".into() },
                T::Pct => self.rng.range(0, 100).to_string(),
                T::Small => self.rng.range(0, 10).to_string(),
                T::Unit => "()".into(),
                T::P | T::Sh => self.compound(want, 0),
            };
        }
        let d1 = d - 1;
        // Forms common to every type.
        match self.rng.below(10) {
            0 => {
                let c = self.expr(T::Bool, d1);
                let a = self.expr(want, d1);
                let b = self.expr(want, d1);
                return format!("(if {c} {{ {a} }} else {{ {b} }})");
            }
            1 => {
                let t = [T::Int, T::Pct, T::Bool, T::P, T::Sh][self.rng.below(5) as usize];
                let v = self.expr(t, d1);
                let x = self.fresh("x");
                let ann = if self.rng.chance(50) { format!(": {}", t.name()) } else { String::new() };
                self.vars.push((x.clone(), t));
                let body = self.expr(want, d1);
                self.vars.pop();
                return format!("{{\n  let {x}{ann} = {v}\n  {body}\n}}");
            }
            2 => {
                if let Some(c) = self.call(want, d1) {
                    return c;
                }
            }
            3 => return self.match_sh(want, d1),
            _ => {}
        }
        match want {
            T::Int => match self.rng.below(9) {
                0..=4 => {
                    let op = ["+", "-", "*", "/", "%"][self.rng.below(5) as usize];
                    let a = self.expr(T::Int, d1);
                    let b = self.expr(T::Int, d1);
                    format!("({a} {op} {b})")
                }
                5 => format!("(-{})", self.expr(T::Int, d1)),
                6 => format!("{}.a", self.expr(T::P, d1)),
                7 => self.match_check(T::Int, d1),
                _ => self.expr(T::Pct, d1),
            },
            T::Bool => match self.rng.below(7) {
                0..=2 => {
                    let op = ["<", "<=", ">", ">=", "==", "!="][self.rng.below(6) as usize];
                    let a = self.expr(T::Int, d1);
                    let b = self.expr(T::Int, d1);
                    format!("({a} {op} {b})")
                }
                3 => {
                    let op = ["and", "or", "==", "!="][self.rng.below(4) as usize];
                    let a = self.expr(T::Bool, d1);
                    let b = self.expr(T::Bool, d1);
                    format!("({a} {op} {b})")
                }
                4 => format!("(not {})", self.expr(T::Bool, d1)),
                5 => format!("{}.c", self.expr(T::P, d1)),
                _ => self.expr(T::Bool, 0),
            },
            T::Pct => match self.rng.below(3) {
                0 => self.match_check(T::Pct, d1),
                1 => format!("{}.b", self.expr(T::P, d1)),
                _ => self.expr(T::Small, d1),
            },
            T::Small | T::Unit => self.expr(want, 0),
            T::P | T::Sh => self.compound(want, d1),
        }
    }

    fn compound(&mut self, want: T, d: u32) -> String {
        match want {
            T::P => {
                if d > 0 && self.rng.chance(30) {
                    let r = self.expr(T::P, d - 1);
                    let (f, t) = [("a", T::Int), ("b", T::Pct), ("c", T::Bool)][self.rng.below(3) as usize];
                    let v = self.expr(t, d - 1);
                    return format!("({r} with {{ {f}: {v} }})");
                }
                let a = self.expr(T::Int, d.saturating_sub(1));
                let b = self.expr(T::Pct, d.saturating_sub(1));
                let c = self.expr(T::Bool, d.saturating_sub(1));
                format!("P(a: {a}, b: {b}, c: {c})")
            }
            _ => match self.rng.below(3) {
                0 => "Sh.Dot".into(),
                1 => format!("Sh.Sq(side: {})", self.expr(T::Int, d.saturating_sub(1))),
                _ => {
                    let w = self.expr(T::Pct, d.saturating_sub(1));
                    let h = self.expr(T::Int, d.saturating_sub(1));
                    format!("Sh.Bx(w: {w}, h: {h})")
                }
            },
        }
    }

    fn match_sh(&mut self, want: T, d: u32) -> String {
        let s = self.expr(T::Sh, d);
        let mut arms = Vec::new();
        let wild = self.rng.chance(30);
        let drop = if self.fault.is_some() && !self.planted && self.rng.chance(10) {
            self.planted = true;
            Some(self.rng.below(3))
        } else {
            None
        };
        if drop != Some(0) {
            arms.push(format!("Dot => {}", self.expr(want, d)));
        }
        if drop != Some(1) {
            let x = self.fresh("s");
            self.vars.push((x.clone(), T::Int));
            arms.push(format!("Sq(side: {x}) => {}", self.expr(want, d)));
            self.vars.pop();
        }
        if wild {
            arms.push(format!("_ => {}", self.expr(want, d)));
        } else if drop != Some(2) {
            let (w, h) = (self.fresh("w"), self.fresh("h"));
            let both = self.rng.chance(50);
            self.vars.push((w.clone(), T::Pct));
            if both {
                self.vars.push((h.clone(), T::Int));
            }
            let body = self.expr(want, d);
            self.vars.truncate(self.vars.len() - 1 - usize::from(both));
            arms.push(if both { format!("Bx(w: {w}, h: {h}) => {body}") } else { format!("Bx(w: {w}, ..) => {body}") });
        }
        format!("(match {s} {{ {} }})", arms.join(", "))
    }

    fn match_check(&mut self, want: T, d: u32) -> String {
        let (alias, t) = if self.rng.chance(70) { ("Pct", T::Pct) } else { ("Small", T::Small) };
        let e = self.expr(T::Int, d);
        let v = self.fresh("v");
        self.vars.push((v.clone(), t));
        let ok = self.expr(want, d);
        self.vars.pop();
        let err = self.expr(want, d);
        format!("(match {alias}.check({e}) {{ Ok({v}) => {ok}, Err(_) => {err} }})")
    }

    fn contract(&mut self, d: u32) -> String {
        self.expr(T::Bool, d)
    }

    fn helper(&mut self, k: usize) -> String {
        let name = format!("h{k}");
        let n = 1 + self.rng.below(3) as usize;
        let tys = [T::Int, T::Int, T::Pct, T::Bool, T::P, T::Sh, T::Small];
        let params: Vec<(String, T)> = (0..n).map(|i| (format!("p{i}"), tys[self.rng.below(tys.len() as u64) as usize])).collect();
        let ret = [T::Int, T::Int, T::Pct, T::Bool, T::P, T::Sh][self.rng.below(6) as usize];
        self.vars = params.clone();
        let mut s = format!(
            "fn {name}({}) -> {}",
            params.iter().map(|(p, t)| format!("{p}: {}", t.name())).collect::<Vec<_>>().join(", "),
            ret.name()
        );
        if self.rng.chance(40) {
            s += &format!("\n  requires {}", self.contract(1));
        }
        if self.rng.chance(30) {
            self.vars.push(("result".into(), ret));
            s += &format!("\n  ensures {}", self.contract(1));
            self.vars.pop();
        }
        let body = self.expr(ret, 3);
        s += &format!("\n{{\n  {body}\n}}\n");
        self.vars.clear();
        self.helpers.push(Helper { name, params, ret });
        s
    }

    fn recursive(&mut self) -> String {
        // A self-recursive function with a decreasing argument.
        self.vars = vec![("n".into(), T::Int)];
        let base = self.expr(T::Int, 2);
        let step = self.expr(T::Int, 1);
        self.vars.clear();
        let op = ["+", "-", "*"][self.rng.below(3) as usize];
        self.helpers.push(Helper { name: "rec".into(), params: vec![("n".into(), T::Int)], ret: T::Int });
        format!("fn rec(n: Int) -> Int\n  requires n >= 0\n{{\n  if n <= 0 {{ {base} }} else {{ ({step}) {op} rec(n - 1) }}\n}}\n")
    }

    fn entry(&mut self) -> String {
        let ret = [T::Int, T::Int, T::Int, T::Bool, T::Pct, T::P, T::Sh, T::Unit][self.rng.below(8) as usize];
        let mut s = format!("fn entry() -> {} {{\n", ret.name());
        for i in 0..self.helpers.len() {
            let (name, params, rt) = (self.helpers[i].name.clone(), self.helpers[i].params.clone(), self.helpers[i].ret);
            let mut args = Vec::new();
            for (k, (pn, pt)) in params.iter().enumerate() {
                let a = if name == "rec" { self.rng.range(-1, 12).to_string() } else { self.expr(*pt, 1) };
                args.push(if k == 0 { a } else { format!("{pn}: {a}") });
            }
            let x = format!("r{i}");
            s += &format!("  let {x} = {name}({})\n", args.join(", "));
            self.vars.push((x, rt));
        }
        if self.rng.chance(60) {
            let init = self.int_lit();
            let k = self.rng.range(0, 6);
            s += &format!("  var acc = {init}\n  var i = 0\n  while i < {k} {{\n");
            self.vars.push(("i".into(), T::Int));
            let e = self.expr(T::Int, 2);
            let op = ["+", "-", "*"][self.rng.below(3) as usize];
            if self.rng.chance(50) {
                s += &format!("    acc {op}= {e}\n");
            } else {
                s += &format!("    acc = acc {op} {e}\n");
            }
            if self.rng.chance(30) {
                let c = self.expr(T::Bool, 1);
                s += &format!("    if {c} {{ acc = acc + 1 }}\n");
            }
            s += "    i = i + 1\n  }\n";
            self.vars.push(("acc".into(), T::Int));
        }
        if self.rng.chance(20) {
            s += &format!("  var q = P(a: 0, b: {}, c: false)\n  q.a = {}\n", self.rng.range(0, 100), self.expr(T::Int, 1));
            self.vars.push(("q".into(), T::P));
        }
        if self.rng.chance(15) {
            s += &format!("  assert {}\n", self.expr(T::Bool, 1));
        }
        let body = if ret == T::Unit { "()".to_string() } else { self.expr(ret, 3) };
        s += &format!("  {body}\n}}\n");
        self.vars.clear();
        s
    }

    fn program(&mut self, ill: bool) -> String {
        self.helpers.clear();
        self.fresh = 0;
        self.count = 0;
        self.planted = false;
        self.fault = None;
        let mut s = PRELUDE.to_string();
        let mut body = String::new();
        if self.rng.chance(25) {
            body += &self.recursive();
        }
        let n = self.rng.below(3) as usize;
        // Plant the fault somewhere among the first expressions.
        if ill {
            self.fault = Some(1 + self.rng.below(12) as usize);
        }
        for k in 0..n {
            body += &self.helper(k);
        }
        body += &self.entry();
        s += &body;
        s
    }
}

#[test]
fn generated_programs_agree_with_lean() {
    let Some(exe) = lean_exe() else { return };
    let n: usize = std::env::var("LEAN_LINK_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(3000);
    let seed: u64 = std::env::var("LEAN_LINK_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x006d_697a_616e);
    let (all, planted, outside) = big_stack(move || {
        let mut g = Gen { rng: Rng(seed | 1), vars: Vec::new(), helpers: Vec::new(), fresh: 0, fault: None, count: 0, planted: false };
        let (mut all, mut planted, mut outside) = (Vec::new(), 0, 0);
        for i in 0..n {
            let ill = i % 3 == 2;
            let src = g.program(ill);
            if std::env::var("LEAN_LINK_TRACE").is_ok() {
                eprintln!("== gen{i}\n{src}");
            }
            planted += usize::from(g.planted);
            let cs = cases(&format!("gen{i}"), &src, Some(&["entry"]));
            if cs.is_empty() {
                outside += 1;
            }
            for mut c in cs {
                c.name = format!("{}\n{src}", c.name);
                all.push(c);
            }
        }
        (all, planted, outside)
    });
    let answers = run_lean_cases(&exe, &all);
    let bad = compare(&all, &answers);
    let count = |f: fn(&Rust) -> bool| all.iter().filter(|c| f(&c.rust)).count();
    let (vals, traps, rejs) = (count(|r| matches!(r, Rust::Value(_))), count(|r| matches!(r, Rust::Trap(_))), count(|r| matches!(r, Rust::Reject(_))));
    let fuel = answers.iter().filter(|a| a.ends_with(" fuel")).count();
    eprintln!("{n} programs ({planted} with a planted error): {} compared ({vals} values, {traps} traps, {rejs} rejected), {outside} skipped, {fuel} out of Lean fuel", all.len());
    assert!(bad.is_empty(), "{} disagreements (first 5):\n{}", bad.len(), bad.iter().take(5).cloned().collect::<Vec<_>>().join("\n\n"));
    assert!(all.len() * 10 >= n * 9, "too many generated programs were skipped: {outside} of {n}");
    assert!(vals > n / 4 && traps > n / 20 && rejs > n / 10, "unbalanced cases: {vals} values, {traps} traps, {rejs} rejected");
}
