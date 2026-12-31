//! Line and branch coverage of an interpreted run (`mizan test --coverage`).
//!
//! The points are found before the run: the statements of every function and the branches of
//! every `if`, `match`, `select`, `while`, `and`, `or` and `?`. The interpreter counts them by the address of their node,
//! which stays where it is while the program runs. Tasks and `par_map` workers share the
//! counters.
use mizan_check::fuse::is_made;
use mizan_syntax::ast::*;
use mizan_syntax::Span;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

struct Point {
    span: Span,
    /// Does it stand for its line? A branch that is a block does not: its statements do.
    line: bool,
    /// The branching construct it is a way out of, and which.
    branch: Option<(u32, u32)>,
}

#[derive(Default)]
pub struct Coverage {
    points: Vec<Point>,
    by_node: HashMap<usize, u32>,
    counts: Vec<AtomicU64>,
    groups: u32,
}

/// A block that was written, whose statements stand for their lines.
fn is_block(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Block(_)) && !is_made(e)
}

/// The key of the way out of an `if` that has no `else`.
pub(crate) fn no_else(e: &Expr) -> usize {
    e as *const Expr as usize | 1
}

/// The keys of the two ways of an expression whose value decides where to go on: the condition of a
/// `while`, the left side of `and` and `or`, the operand of `?`.
pub(crate) fn way_keys(e: &Expr) -> [usize; 2] {
    let k = e as *const Expr as usize;
    [k | 2, k | 3]
}

pub(crate) fn expr_key(e: &Expr) -> usize {
    e as *const Expr as usize
}

pub(crate) fn stmt_key(s: &Stmt) -> usize {
    s as *const Stmt as usize
}

/// How often the code of one source line ran, and the ways each branch on it went.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Line {
    pub hits: u64,
    /// Is there code here, not only a branch?
    pub code: bool,
    /// Per branching construct that starts a way out on this line: `(group, way, hits)`.
    pub branches: Vec<(u32, u32, u64)>,
}

impl Coverage {
    /// The points of the functions of `modules` in the source files that `wanted` accepts, except
    /// where `generated` says the code is a macro's. Tests and laws are not measured.
    pub fn new(modules: &[Module], wanted: &dyn Fn(u16) -> bool, generated: &dyn Fn(Span) -> bool) -> Coverage {
        let mut c = Coverage::default();
        for m in modules {
            for it in &m.items {
                if wanted(it.span.file) {
                    c.item(it, wanted, generated);
                }
            }
        }
        c.counts = c.points.iter().map(|_| AtomicU64::new(0)).collect();
        c
    }

    fn item(&mut self, it: &Item, wanted: &dyn Fn(u16) -> bool, generated: &dyn Fn(Span) -> bool) {
        match &it.kind {
            ItemKind::Fn(f) => self.function(f, generated),
            // A default method of a trait elsewhere is in the impl too, as a copy.
            ItemKind::Impl(im) => im.methods.iter().filter(|f| wanted(f.span.file)).for_each(|f| self.function(f, generated)),
            // A trait method with a body is a default that impls may run.
            ItemKind::Trait(t) => t.methods.iter().for_each(|f| self.function(f, generated)),
            ItemKind::Actor(a) => a.handlers.iter().for_each(|f| self.function(f, generated)),
            ItemKind::Record(r) => r.drop.iter().for_each(|b| self.walk(b, generated)),
            ItemKind::Attr { item, .. } => self.item(item, wanted, generated),
            _ => {}
        }
    }

    fn function(&mut self, f: &FnDecl, generated: &dyn Fn(Span) -> bool) {
        let Some(body) = &f.body else { return };
        if !is_block(body) {
            self.point(expr_key(body), body.span, true, None, generated);
        }
        self.walk(body, generated);
    }

    fn point(&mut self, key: usize, span: Span, line: bool, branch: Option<(u32, u32)>, generated: &dyn Fn(Span) -> bool) {
        if span.line == 0 || generated(span) {
            return;
        }
        match self.by_node.get(&key) {
            // An arm that is also a lambda's or a function's body: one point, both facts.
            Some(&i) => {
                let p = &mut self.points[i as usize];
                p.line |= line;
                p.branch = p.branch.or(branch);
            }
            None => {
                self.by_node.insert(key, self.points.len() as u32);
                self.points.push(Point { span, line, branch });
            }
        }
    }

    /// A way out of a branch whose code is `e`.
    fn way(&mut self, e: &Expr, group: u32, way: u32, generated: &dyn Fn(Span) -> bool) {
        let line = !is_block(e);
        self.point(expr_key(e), e.span, line, Some((group, way)), generated);
    }

    /// The two ways of `e` that its value decides.
    fn two_ways(&mut self, e: &Expr, generated: &dyn Fn(Span) -> bool) {
        let group = self.groups;
        self.groups += 1;
        for (way, key) in way_keys(e).into_iter().enumerate() {
            self.point(key, e.span, false, Some((group, way as u32)), generated);
        }
    }

    fn walk(&mut self, e: &Expr, generated: &dyn Fn(Span) -> bool) {
        // A `for` loop is no branch, over an iterator either.
        if let Some((iter, body)) = mizan_check::iterate::lowered(e) {
            self.walk(iter, generated);
            self.walk(body, generated);
            return;
        }
        // The loop that a chain of iterators became: only the code of its functions was written.
        let made = is_made(e);
        match &e.kind {
            ExprKind::Block(stmts) if made => {
                for s in stmts {
                    if let StmtKind::Let { value: Some(x), mutable: false, .. } | StmtKind::Assign { value: x, .. } | StmtKind::Expr(x) = &s.kind {
                        if !is_block(x) && !is_made(x) && !matches!(x.kind, ExprKind::Lambda { .. } | ExprKind::Ident(_)) {
                            self.point(expr_key(x), x.span, true, None, generated);
                        }
                    }
                }
            }
            ExprKind::If { .. } if made => {}
            ExprKind::Block(stmts) => {
                for s in stmts {
                    self.point(stmt_key(s), s.span, true, None, generated);
                }
                // The condition of an `assert` is a contract: it has one way that passes.
                for s in stmts {
                    match &s.kind {
                        StmtKind::Let { value: Some(x), .. } | StmtKind::Expr(x) => self.walk(x, generated),
                        StmtKind::Assign { target, value, .. } => {
                            self.walk(target, generated);
                            self.walk(value, generated);
                        }
                        StmtKind::Let { value: None, .. } | StmtKind::Assert(_) => {}
                    }
                }
                return;
            }
            ExprKind::While { cond, body, .. } => {
                self.two_ways(e, generated);
                // Not the invariants: they are contracts.
                self.walk(cond, generated);
                self.walk(body, generated);
                return;
            }
            ExprKind::Binary(BinOp::And | BinOp::Or, ..) | ExprKind::Try(_) => self.two_ways(e, generated),
            ExprKind::If { then, els, .. } => {
                let group = self.groups;
                self.groups += 1;
                self.way(then, group, 0, generated);
                match els {
                    Some(x) => self.way(x, group, 1, generated),
                    None => self.point(no_else(e), e.span, false, Some((group, 1)), generated),
                }
            }
            ExprKind::Match { arms, .. } => {
                let group = self.groups;
                self.groups += 1;
                for (i, arm) in arms.iter().enumerate() {
                    if arms.len() > 1 {
                        self.way(&arm.body, group, i as u32, generated);
                    } else {
                        self.point(expr_key(&arm.body), arm.body.span, true, None, generated);
                    }
                }
            }
            ExprKind::Select { arms } => {
                let group = self.groups;
                self.groups += 1;
                for (i, arm) in arms.iter().enumerate() {
                    self.way(&arm.body, group, i as u32, generated);
                }
            }
            ExprKind::Lambda { body, .. } if !is_block(body) => self.point(expr_key(body), body.span, true, None, generated),
            _ => {}
        }
        each_child(e, &mut |x| self.walk(x, generated));
    }

    /// The point of the node with this key.
    pub(crate) fn point_of(&self, key: usize) -> Option<u32> {
        self.by_node.get(&key).copied()
    }

    pub(crate) fn hit(&self, point: u32) {
        self.counts[point as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// The counts by source file and line.
    pub fn lines(&self) -> std::collections::BTreeMap<u16, std::collections::BTreeMap<u32, Line>> {
        let mut out: std::collections::BTreeMap<u16, std::collections::BTreeMap<u32, Line>> = Default::default();
        for (p, n) in self.points.iter().zip(&self.counts) {
            let n = n.load(Ordering::Relaxed);
            let l = out.entry(p.span.file).or_default().entry(p.span.line).or_default();
            if p.line {
                l.code = true;
                l.hits = l.hits.max(n);
            }
            if let Some((group, way)) = p.branch {
                l.branches.push((group, way, n));
            }
        }
        for lines in out.values_mut() {
            for l in lines.values_mut() {
                l.branches.sort_unstable();
            }
        }
        out
    }
}
