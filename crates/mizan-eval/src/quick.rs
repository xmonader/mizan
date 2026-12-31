//! Expressions that only read variables and compute: `i < xs.len() && xs[i] != 0`.
//!
//! Lowering marks the largest such expressions ([`Node::quick`]). They are computed here, on
//! borrowed values, where the general way copies each value it reads. Nothing here can change
//! anything (`&self`), so `None` may be returned at any point, for whatever is rare or would panic:
//! the expression is then evaluated again from the start in the general way, which gives the result
//! or the panic.
use super::*;

/// The built-in methods that can be part of a quick expression.
#[derive(Clone, Copy, PartialEq)]
pub enum Pure {
    No,
    Len,
    IsEmpty,
    Get,
    First,
    Last,
    ContainsKey,
    /// `is_some`, `is_ok` or their opposites.
    Is(bool),
    Int(IntFn),
}

#[derive(Clone, Copy, PartialEq)]
pub enum IntFn {
    Min,
    Max,
    BitAnd,
    BitOr,
    BitXor,
    ShiftLeft,
    ShiftRight,
    WrappingAdd,
    WrappingSub,
    WrappingMul,
}

impl Pure {
    /// The method `name` of a value of type `recv`. `order_keys`: map keys may need a call of an
    /// `order_key`.
    pub(crate) fn of(recv: &Ty, name: &str, order_keys: bool) -> Pure {
        match (recv, name) {
            (Ty::List(_) | Ty::Map(..) | Ty::Str, "len") => Pure::Len,
            (Ty::List(_) | Ty::Map(..) | Ty::Str, "is_empty") => Pure::IsEmpty,
            (Ty::List(_), "get") => Pure::Get,
            (Ty::List(_), "first") => Pure::First,
            (Ty::List(_), "last") => Pure::Last,
            (Ty::Map(..), "get") if !order_keys => Pure::Get,
            (Ty::Map(..), "contains_key") if !order_keys => Pure::ContainsKey,
            (Ty::Option(_), "is_some") | (Ty::Result(..), "is_ok") => Pure::Is(true),
            (Ty::Option(_), "is_none") | (Ty::Result(..), "is_err") => Pure::Is(false),
            (Ty::Int, name) => match name {
                "min" => Pure::Int(IntFn::Min),
                "max" => Pure::Int(IntFn::Max),
                "bit_and" => Pure::Int(IntFn::BitAnd),
                "bit_or" => Pure::Int(IntFn::BitOr),
                "bit_xor" => Pure::Int(IntFn::BitXor),
                "shift_left" => Pure::Int(IntFn::ShiftLeft),
                "shift_right" => Pure::Int(IntFn::ShiftRight),
                "wrapping_add" => Pure::Int(IntFn::WrappingAdd),
                "wrapping_sub" => Pure::Int(IntFn::WrappingSub),
                "wrapping_mul" => Pure::Int(IntFn::WrappingMul),
                _ => Pure::No,
            },
            _ => Pure::No,
        }
    }
}

/// `x op y`, or `None` when it has no result.
#[inline]
pub(super) fn int_op(op: BinOp, x: i64, y: i64) -> Option<i64> {
    match op {
        BinOp::Add => x.checked_add(y),
        BinOp::Sub => x.checked_sub(y),
        BinOp::Mul => x.checked_mul(y),
        BinOp::Div => x.checked_div(y),
        BinOp::Rem => x.checked_rem(y),
        BinOp::AddWrap => Some(x.wrapping_add(y)),
        BinOp::SubWrap => Some(x.wrapping_sub(y)),
        BinOp::MulWrap => Some(x.wrapping_mul(y)),
        BinOp::AddSat | BinOp::SubSat | BinOp::MulSat => Some(Interp::int_saturating(op, x, y)),
        _ => None,
    }
}

#[inline]
pub(super) fn int_cmp(op: BinOp, a: i64, b: i64) -> bool {
    match op {
        BinOp::Eq => a == b,
        BinOp::Ne => a != b,
        BinOp::Lt => a < b,
        BinOp::Le => a <= b,
        BinOp::Gt => a > b,
        _ => a >= b,
    }
}

impl<'a> Interp<'a> {
    /// The value of the variable, field or element `n`.
    pub(super) fn peek(&self, n: &Node<'a>) -> Option<&Value<'a>> {
        match &n.op {
            Op::Local(i) => self.stack.get(self.base + *i as usize),
            Op::Field(x) => field_of(self.peek(&x.0)?, &x.1).ok(),
            Op::Index(x) => match self.peek(&x[0])? {
                Value::List(l) => l.get(usize::try_from(self.quick_int(&x[1])?).ok()?),
                Value::Map(m) => m.get(&Key(self.quick(&x[1])?, None)),
                _ => None,
            },
            _ => None,
        }
    }

    /// `quick_int` that does not call it for a number or a variable.
    #[inline(always)]
    fn operand(&self, n: &Node<'a>) -> Option<i64> {
        match &n.op {
            Op::Int(i) => Some(*i),
            Op::Local(i) => match self.stack.get(self.base + *i as usize)? {
                Value::Int(i) => Some(*i),
                _ => None,
            },
            _ => self.quick_int(n),
        }
    }

    pub(super) fn quick_int(&self, n: &Node<'a>) -> Option<i64> {
        match &n.op {
            Op::Int(i) => Some(*i),
            Op::IntBin(op, x) => int_op(*op, self.operand(&x[0])?, self.operand(&x[1])?),
            Op::Builtin(b) => match self.quick_builtin(b)? {
                Value::Int(i) => Some(i),
                _ => None,
            },
            _ => match self.peek(n)? {
                Value::Int(i) => Some(*i),
                _ => None,
            },
        }
    }

    pub(super) fn quick_bool(&self, n: &Node<'a>) -> Option<bool> {
        match &n.op {
            Op::Bool(b) => Some(*b),
            Op::IntCmp(op, x) => Some(int_cmp(*op, self.operand(&x[0])?, self.operand(&x[1])?)),
            Op::And(x) => Some(self.quick_bool(&x[0])? && self.quick_bool(&x[1])?),
            Op::Or(x) => Some(self.quick_bool(&x[0])? || self.quick_bool(&x[1])?),
            Op::Not(x) => Some(!self.quick_bool(x)?),
            Op::Bin(op, x) => {
                let same = self.quick_text(&x[0])? == self.quick_text(&x[1])?;
                Some(same == (*op == BinOp::Eq))
            }
            Op::Builtin(b) => match self.quick_builtin(b)? {
                Value::Bool(b) => Some(b),
                _ => None,
            },
            _ => match self.peek(n)? {
                Value::Bool(b) => Some(*b),
                _ => None,
            },
        }
    }

    fn quick_text<'s>(&'s self, n: &'s Node<'a>) -> Option<&'s str> {
        match &n.op {
            Op::Str(s) => Some(s),
            _ => match self.peek(n)? {
                Value::Str(s) => Some(s),
                _ => None,
            },
        }
    }

    pub(super) fn quick(&self, n: &Node<'a>) -> Option<Value<'a>> {
        match &n.op {
            Op::Int(_) | Op::IntBin(..) => self.quick_int(n).map(Value::Int),
            Op::Bool(_) | Op::IntCmp(..) | Op::And(_) | Op::Or(_) | Op::Not(_) | Op::Bin(..) => self.quick_bool(n).map(Value::Bool),
            Op::Str(s) => Some(self.made.text(s).cloned().unwrap_or_else(|| string(*s))),
            Op::Builtin(b) => self.quick_builtin(b),
            _ => self.peek(n).cloned(),
        }
    }

    fn quick_builtin(&self, b: &Builtin<'a>) -> Option<Value<'a>> {
        let opt = |v: Option<&Value<'a>>| Some(v.map_or_else(none, |v| some(v.clone())));
        if let Pure::Int(f) = b.pure {
            let (x, y) = (self.quick_int(&b.recv)?, self.quick_int(b.args.first()?)?);
            return Some(Value::Int(match f {
                IntFn::Min => x.min(y),
                IntFn::Max => x.max(y),
                IntFn::BitAnd => x & y,
                IntFn::BitOr => x | y,
                IntFn::BitXor => x ^ y,
                IntFn::ShiftLeft if (0..64).contains(&y) => ((x as u64) << y) as i64,
                IntFn::ShiftRight if (0..64).contains(&y) => ((x as u64) >> y) as i64,
                IntFn::ShiftLeft | IntFn::ShiftRight => return None,
                IntFn::WrappingAdd => x.wrapping_add(y),
                IntFn::WrappingSub => x.wrapping_sub(y),
                IntFn::WrappingMul => x.wrapping_mul(y),
            }));
        }
        match (self.peek(&b.recv)?, b.pure) {
            (Value::List(l), Pure::Len) => Some(Value::Int(l.len() as i64)),
            (Value::Map(m), Pure::Len) => Some(Value::Int(m.len() as i64)),
            (Value::Str(s), Pure::Len) => Some(Value::Int(s.char_count() as i64)),
            (Value::List(l), Pure::IsEmpty) => Some(Value::Bool(l.is_empty())),
            (Value::Map(m), Pure::IsEmpty) => Some(Value::Bool(m.is_empty())),
            (Value::Str(s), Pure::IsEmpty) => Some(Value::Bool(s.is_empty())),
            (Value::List(l), Pure::Get) => {
                let i = self.quick_int(b.args.first()?)?;
                opt(usize::try_from(i).ok().and_then(|i| l.get(i)))
            }
            (Value::List(l), Pure::First) => opt(l.first()),
            (Value::List(l), Pure::Last) => opt(l.last()),
            (Value::Map(m), Pure::Get) => opt(m.get(&Key(self.quick(b.args.first()?)?, None))),
            (Value::Map(m), Pure::ContainsKey) => Some(Value::Bool(m.contains_key(&Key(self.quick(b.args.first()?)?, None)))),
            (Value::Variant(x), Pure::Is(good)) => Some(Value::Bool(matches!(x.name, "Some" | "Ok") == good)),
            _ => None,
        }
    }
}
