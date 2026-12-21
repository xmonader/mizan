//! Verification-condition generation over the IR.
//!
//! The IR is executed symbolically in passive (SSA) form: every assignment introduces a fresh
//! SMT constant defined by an equation, branches split the path condition and are joined with
//! `ite`, and loops are cut at their head by havocking the variables they modify and assuming
//! the invariant. For each `Assert` the generator records one query: the path condition at that
//! point implies the asserted goal. This computes the same verification conditions as weakest
//! preconditions on the passified program (Flanagan and Saxe), with one solver query per
//! obligation so that every failure is reported at its own source location.
use crate::lower::{FnIr, Kind, Loop, Ob, S};
use crate::smt::T;
use mizan_syntax::Span;
use std::collections::HashMap;

pub struct Query {
    pub ob: Ob,
    /// Number of `decls` in scope for this query.
    pub decls: usize,
    pub pc: Vec<String>,
    pub goal: String,
    /// (label, SMT constant) pairs whose model values make up the counterexample.
    pub show: Vec<(String, String)>,
    pub ret: Option<Span>,
}

#[derive(Clone, Default)]
struct St {
    env: HashMap<String, String>,
    pc: Vec<String>,
    dead: bool,
}

/// A loop being executed: its states at `break`s, which join the loop's exit.
struct Frame<'f> {
    l: &'f Loop,
    measure: Option<String>,
    breaks: Vec<St>,
}

pub struct Gen<'f> {
    f: &'f FnIr,
    stack: Vec<Frame<'f>>,
    pub decls: Vec<(String, String)>,
    ver: HashMap<String, u32>,
    pub queries: Vec<Query>,
    entry: Vec<(String, String)>,
}

fn conj(v: &[String]) -> String {
    match v.len() {
        0 => "true".into(),
        1 => v[0].clone(),
        _ => format!("(and {})", v.join(" ")),
    }
}

impl<'f> Gen<'f> {
    pub fn new(f: &'f FnIr) -> Self {
        Gen { f, stack: Vec::new(), decls: Vec::new(), ver: HashMap::new(), queries: Vec::new(), entry: Vec::new() }
    }

    fn fresh(&mut self, v: &str) -> String {
        let sort = self.f.sorts.get(v).cloned().unwrap_or_else(|| "Int".into());
        let k = self.ver.entry(v.to_string()).or_insert(0);
        *k += 1;
        let sym = format!("|{v}~{k}|");
        self.decls.push((sym.clone(), sort));
        sym
    }

    fn render(st: &St, t: &T) -> String {
        t.render(&|x| st.env.get(x).cloned())
    }

    fn assign(&mut self, st: &mut St, v: &str, r: String) {
        let sym = self.fresh(v);
        st.pc.push(format!("(= {sym} {r})"));
        st.env.insert(v.to_string(), sym);
    }

    fn query(&mut self, st: &St, ob: Ob, goal: String, ret: Option<Span>) {
        if goal == "true" {
            return;
        }
        let mut show = self.entry.clone();
        let mut locals: Vec<(&String, &String)> = self.f.display.iter().collect();
        locals.sort();
        for (ir, src) in locals {
            if let Some(sym) = st.env.get(ir) {
                if !show.iter().any(|(_, s)| s == sym) {
                    show.push((src.clone(), sym.clone()));
                }
            }
        }
        for (src, ir, _) in &self.f.params {
            if let Some(sym) = st.env.get(ir) {
                if !show.iter().any(|(_, s)| s == sym) {
                    show.push((format!("{src} (now)"), sym.clone()));
                }
            }
        }
        if let Some(sym) = st.env.get("result") {
            if self.f.sorts.get("result").map(String::as_str) != Some("Unit") {
                show.push(("result".into(), sym.clone()));
            }
        }
        self.queries.push(Query { ob, decls: self.decls.len(), pc: st.pc.clone(), goal, show, ret });
    }

    pub fn run(&mut self) {
        let f = self.f;
        let mut st = St::default();
        for (src, ir, _) in &f.params {
            let sym = self.fresh(ir);
            st.env.insert(ir.clone(), sym.clone());
            self.entry.push((src.clone(), sym));
        }
        for ir in &f.inout {
            let s = st.env[ir].clone();
            st.env.insert(format!("old!{ir}"), s);
        }
        for (_, _, facts) in &f.params {
            if !facts.is_true() {
                st.pc.push(Self::render(&st, facts));
            }
        }
        for p in &f.pre {
            st.pc.push(Self::render(&st, p));
        }
        if let Some(d) = &f.dec_entry {
            let r = Self::render(&st, d);
            self.assign(&mut st, "dec!entry", r);
        }
        self.exec(&f.body, &mut st);
    }

    fn exec(&mut self, stmts: &'f [S], st: &mut St) {
        for s in stmts {
            if st.dead {
                return;
            }
            match s {
                S::Assign(v, t) => {
                    let r = Self::render(st, t);
                    self.assign(st, v, r);
                }
                S::Havoc(v) => {
                    let sym = self.fresh(v);
                    st.env.insert(v.clone(), sym);
                }
                S::Assume(t) => {
                    if !t.is_true() {
                        st.pc.push(Self::render(st, t));
                    }
                }
                S::Assert(ob, t) => {
                    let g = Self::render(st, t);
                    self.query(st, ob.clone(), g.clone(), None);
                    st.pc.push(g);
                }
                S::If(c, ta, tb) => {
                    let c = Self::render(st, c);
                    let base = st.pc.len();
                    let mut a = st.clone();
                    a.pc.push(c.clone());
                    self.exec(ta, &mut a);
                    let mut b = st.clone();
                    b.pc.push(format!("(not {c})"));
                    self.exec(tb, &mut b);
                    match (a.dead, b.dead) {
                        (true, true) => st.dead = true,
                        (true, false) => *st = b,
                        (false, true) => *st = a,
                        (false, false) => {
                            st.pc.push(format!("(or {} {})", conj(&a.pc[base..]), conj(&b.pc[base..])));
                            let mut keys: Vec<String> = a.env.keys().chain(b.env.keys()).cloned().collect();
                            keys.sort();
                            keys.dedup();
                            for k in keys {
                                match (a.env.get(&k), b.env.get(&k)) {
                                    (Some(x), Some(y)) if x != y => {
                                        let r = format!("(ite {c} {x} {y})");
                                        self.assign(st, &k, r);
                                    }
                                    (Some(x), _) | (None, Some(x)) => {
                                        st.env.insert(k.clone(), x.clone());
                                    }
                                    (None, None) => {}
                                }
                            }
                        }
                    }
                }
                S::While(l) => {
                    for (sp, txt, inv) in &l.invs {
                        let g = Self::render(st, inv);
                        let ob = Ob { kind: Kind::LoopInit, span: *sp, msg: format!("loop invariant `{txt}` may not hold when the loop is entered") };
                        self.query(st, ob, g, None);
                    }
                    let mut head = st.clone();
                    for (v, _) in &l.modified {
                        let sym = self.fresh(v);
                        head.env.insert(v.clone(), sym);
                    }
                    for (_, facts) in &l.modified {
                        if !facts.is_true() {
                            head.pc.push(Self::render(&head, facts));
                        }
                    }
                    for (_, _, inv) in &l.invs {
                        head.pc.push(Self::render(&head, inv));
                    }
                    self.exec(&l.pre, &mut head);
                    let c = Self::render(&head, &l.cond);
                    let mut body = head.clone();
                    body.pc.push(c.clone());
                    let mut measure = None;
                    if let Some((sp, txt, d)) = &l.dec {
                        let r = Self::render(&body, d);
                        let ob = Ob { kind: Kind::MeasureBound, span: *sp, msg: format!("loop measure `{txt}` may be negative when an iteration starts") };
                        self.query(&body, ob, format!("(<= 0 {r})"), None);
                        self.assign(&mut body, "m!loop", r);
                        measure = Some(body.env["m!loop"].clone());
                    }
                    let lp: &'f Loop = l;
                    self.stack.push(Frame { l: lp, measure: measure.clone(), breaks: Vec::new() });
                    self.exec(&l.body, &mut body);
                    if !body.dead {
                        self.iter_end(lp, &body, &measure);
                    }
                    let breaks = self.stack.pop().map(|f| f.breaks).unwrap_or_default();
                    let mut exit = head.clone();
                    exit.pc.push(format!("(not {c})"));
                    if breaks.is_empty() {
                        *st = exit;
                    } else {
                        let mut all = vec![exit];
                        all.extend(breaks);
                        *st = self.join(&head, all);
                    }
                }
                S::Return(t, sp) => {
                    let r = Self::render(st, t);
                    self.assign(st, "result", r);
                    for (ob, p) in &self.f.posts {
                        let g = Self::render(st, p);
                        self.query(st, ob.clone(), g, Some(*sp));
                    }
                    st.dead = true;
                }
                S::Break => {
                    if let Some(fr) = self.stack.last_mut() {
                        fr.breaks.push(st.clone());
                    }
                    st.dead = true;
                }
                S::Continue => {
                    if let Some((l, m)) = self.stack.last().map(|f| (f.l, f.measure.clone())) {
                        self.iter_end(l, st, &m);
                    }
                    st.dead = true;
                }
                S::Scoped(b) => {
                    let mut inner = st.clone();
                    self.exec(b, &mut inner);
                }
            }
        }
    }

    /// The obligations at the end of an iteration (also at `continue`): every invariant is
    /// preserved and the measure decreased.
    fn iter_end(&mut self, l: &Loop, body: &St, measure: &Option<String>) {
        for (sp, txt, inv) in &l.invs {
            let g = Self::render(body, inv);
            let ob = Ob { kind: Kind::LoopPreserve, span: *sp, msg: format!("loop invariant `{txt}` may not be preserved by an iteration") };
            self.query(body, ob, g, None);
        }
        if let (Some((sp, txt, d)), Some(m)) = (&l.dec, measure) {
            let r = Self::render(body, d);
            let ob = Ob { kind: Kind::MeasureDecrease, span: *sp, msg: format!("loop measure `{txt}` may not decrease in an iteration") };
            self.query(body, ob, format!("(< {r} {m})"), None);
        }
    }

    /// Join states that all extend `base` (a loop's exit and its `break`s).
    fn join(&mut self, base: &St, states: Vec<St>) -> St {
        let live: Vec<St> = states.into_iter().filter(|s| !s.dead).collect();
        if live.len() <= 1 {
            return live.into_iter().next().unwrap_or_else(|| St { dead: true, ..base.clone() });
        }
        let n = base.pc.len();
        let conds: Vec<String> = live.iter().map(|s| conj(&s.pc[n..])).collect();
        let mut out = base.clone();
        out.pc.push(format!("(or {})", conds.join(" ")));
        let mut keys: Vec<String> = live.iter().flat_map(|s| s.env.keys().cloned()).collect();
        keys.sort();
        keys.dedup();
        for k in keys {
            let vals: Vec<Option<&String>> = live.iter().map(|s| s.env.get(&k)).collect();
            let Some(first) = vals.iter().flatten().next().map(|s| s.to_string()) else { continue };
            if vals.iter().any(|v| v.is_none()) || vals.iter().all(|v| *v == Some(&first)) {
                out.env.insert(k, first);
                continue;
            }
            let mut acc = vals[vals.len() - 1].unwrap().clone();
            for (c, v) in conds.iter().zip(&vals).rev().skip(1) {
                acc = format!("(ite {c} {} {acc})", (*v).unwrap());
            }
            self.assign(&mut out, &k, acc);
        }
        out
    }
}
