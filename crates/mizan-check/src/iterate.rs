//! `for x in v` over a value whose type implements `Iter` of `std.iter` (docs/iteration.md).
//!
//! The checker types the loop as written and gives it node ids ([`Ids`]). Everything after it (the
//! ownership passes, the prover and the backends) sees the loop as core forms:
//!
//! ```text
//! { var it = v; loop { match it.next() { Some(x) => { ... }, None => break } } }
//! ```
//!
//! Loops over lists, ranges, maps and bytes stay what they are.
use crate::{Annotations, Res, Ty};
use mizan_syntax::ast::*;
use std::collections::HashMap;

/// The trait, its method and its associated type.
pub(crate) const ITER: &str = "Iter";
pub(crate) const NEXT: &str = "next";
pub(crate) const ITEM: &str = "Item";

/// The variable that holds the iterator. No program can write the name.
const HIDDEN: &str = "for::it";

/// The ids of the nodes made for one loop.
#[derive(Debug, Clone, Copy)]
pub struct Ids(pub NodeId);

impl Ids {
    pub(crate) const COUNT: NodeId = 9;

    /// The iterator: the pattern that binds it, its value where `next` is called.
    pub(crate) fn iterator(self) -> [NodeId; 2] {
        [self.0, self.0 + 1]
    }

    pub(crate) fn call(self) -> NodeId {
        self.0 + 2
    }

    /// The patterns `Some(x)` and `None`.
    pub(crate) fn patterns(self) -> [NodeId; 2] {
        [self.0 + 3, self.0 + 4]
    }

    /// The `match` and the `loop`, both `Unit`, and the block of the arm.
    pub(crate) fn units(self) -> [NodeId; 2] {
        [self.0 + 5, self.0 + 6]
    }

    pub(crate) fn stop(self) -> NodeId {
        self.0 + 7
    }
}

impl Ids {
    /// The types of the nodes, for an iterator of type `t` that gives values of type `item`.
    pub(crate) fn types(self, t: &Ty, item: &Ty) -> Vec<(NodeId, Ty)> {
        let given = Ty::Option(Box::new(item.clone()));
        let mut out: Vec<_> = self.iterator().map(|id| (id, t.clone())).into();
        out.push((self.call(), given.clone()));
        out.extend(self.patterns().map(|id| (id, given.clone())));
        out.extend(self.units().map(|id| (id, Ty::Unit)));
        out.push((self.stop(), Ty::Never));
        out
    }

    /// Record the loop `e` and its call of `next`.
    pub(crate) fn note(self, e: NodeId, t: &Ty, ann: &mut Annotations) {
        ann.iter_loops.insert(e, self);
        ann.inout_self.insert(self.call());
        ann.res.insert(self.call(), Res::Method { self_ty: t.clone(), trait_name: Some(ITER.into()), trait_args: Vec::new(), name: NEXT.into(), targs: Vec::new() });
    }
}

/// Write the loops `loops` as core forms.
pub(crate) fn lower(e: &mut Expr, loops: &HashMap<NodeId, Ids>) {
    let Some(&ids) = loops.get(&e.id) else { return };
    let ExprKind::For { pat, iter, body } = std::mem::replace(&mut e.kind, ExprKind::Unit) else { return };
    let (at, whole) = (iter.span, e.span);
    let ([bind, var], [some, none], [matched, looped]) = (ids.iterator(), ids.patterns(), ids.units());
    let mk = |id, kind, span| Expr { id, kind, span };
    let recv = Box::new(mk(var, ExprKind::Ident(HIDDEN.into()), at));
    let call = mk(ids.call(), ExprKind::MethodCall { recv, name: NEXT.into(), name_span: at, args: Vec::new() }, at);
    let variant = |name: &str, positional| PatKind::Variant { qual: None, name: name.into(), fields: Vec::new(), positional, rest: false };
    let some = Pattern { id: some, span: pat.span, kind: variant("Some", vec![pat]) };
    let none = Pattern { id: none, span: at, kind: variant("None", Vec::new()) };
    let arms = vec![
        Arm { pat: some, guard: None, span: body.span, body: *body },
        Arm { pat: none, guard: None, span: at, body: mk(ids.stop(), ExprKind::Break(None), at) },
    ];
    let turn = mk(matched, ExprKind::Match { scrut: Box::new(call), arms }, whole);
    let bind = Pattern { id: bind, kind: PatKind::Bind(HIDDEN.into()), span: at };
    let start = Stmt { span: at, kind: StmtKind::Let { pat: bind, ty: None, value: Some(*iter), mutable: true } };
    let turns = Stmt { span: whole, kind: StmtKind::Expr(mk(looped, ExprKind::Loop(Box::new(turn)), whole)) };
    e.kind = ExprKind::Block(vec![start, turns]);
}

/// The iterator and the body, if `e` is what [`lower`] makes of a loop.
pub fn lowered(e: &Expr) -> Option<(&Expr, &Expr)> {
    let ExprKind::Block(ss) = &e.kind else { return None };
    let [Stmt { kind: StmtKind::Let { pat, value: Some(iter), .. }, .. }, Stmt { kind: StmtKind::Expr(turns), .. }] = &ss[..] else { return None };
    let (PatKind::Bind(n), ExprKind::Loop(turn)) = (&pat.kind, &turns.kind) else { return None };
    match &turn.kind {
        ExprKind::Match { arms, .. } if n == HIDDEN => Some((iter, &arms[0].body)),
        _ => None,
    }
}
