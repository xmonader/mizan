//! Sized integers in the interpreter (docs/integers.md): checked, wrapping and saturating
//! arithmetic at each type's width, conversions, limits and methods.

use super::*;

/// Bounds of an integer type (`None` is `Int`).
pub(super) fn bounds(k: Option<IntKind>) -> (i128, i128) {
    match k {
        Some(k) => (k.min(), k.max()),
        None => (i128::from(i64::MIN), i128::from(i64::MAX)),
    }
}

fn type_name(k: Option<IntKind>) -> &'static str {
    k.map_or("Int", IntKind::name)
}

/// An integer value of type `k` (`None` is `Int`); `v` must be in range.
pub(super) fn mk_int<'a>(k: Option<IntKind>, v: i128) -> Value<'a> {
    match k {
        Some(k) => sized(k, v),
        None => Value::Int(v as i64),
    }
}

/// `v is outside the range of T (lo..=hi)`: the text of a failed narrowing conversion.
pub(super) fn out_of_range(v: i128, k: Option<IntKind>) -> String {
    let (lo, hi) = bounds(k);
    format!("{v} is outside the range of {} ({lo}..={hi})", type_name(k))
}

impl<'a> Interp<'a> {
    /// `x op y` for two values of the sized type `k`.
    pub(super) fn sized_arith(&self, op: BinOp, k: IntKind, x: i128, y: i128, span: Span) -> R<'a, Value<'a>> {
        use BinOp::*;
        let sym = op.symbol();
        let r = match op {
            Add | AddWrap | AddSat => x + y,
            Sub | SubWrap | SubSat => x - y,
            Mul | MulWrap | MulSat => x * y,
            Div | Rem if y == 0 => return self.panic(span, format!("division by zero: {x} {sym} 0")),
            Div | Rem if x == k.min() && y == -1 => return self.panic(span, format!("integer overflow: {x} {sym} {y} ({})", k.name())),
            Div => x / y,
            Rem => x % y,
            _ => return self.panic(span, "internal error: bad operands"),
        };
        match op {
            AddWrap | SubWrap | MulWrap => Ok(sized(k, k.wrap(r))),
            AddSat | SubSat | MulSat => Ok(sized(k, k.saturate(r))),
            _ if k.contains(r) => Ok(sized(k, r)),
            _ => self.panic(span, format!("integer overflow: {x} {sym} {y} ({})", k.name())),
        }
    }

    /// Saturating `+|`, `-|`, `*|` on `Int`.
    pub(super) fn int_saturating(op: BinOp, x: i64, y: i64) -> i64 {
        match op {
            BinOp::AddSat => x.saturating_add(y),
            BinOp::SubSat => x.saturating_sub(y),
            _ => x.saturating_mul(y),
        }
    }

    /// `-x` for a sized integer.
    pub(super) fn sized_neg(&self, k: IntKind, x: i128, span: Span) -> R<'a, Value<'a>> {
        if k.contains(-x) {
            Ok(sized(k, -x))
        } else {
            self.panic(span, format!("integer overflow: -({x}) ({})", k.name()))
        }
    }

    /// `T.from(x)`, `T.narrow(x)`, `T.try_from(x)`, `T.wrapping_from(x)`, `T.saturating_from(x)`.
    pub(super) fn int_conv(&self, to: Option<IntKind>, mode: ConvMode, v: &Value<'a>, span: Span) -> R<'a, Value<'a>> {
        let Some((_, x)) = int_parts(v) else { return self.panic(span, "internal error: converting a non-integer") };
        let (lo, hi) = bounds(to);
        let fits = lo <= x && x <= hi;
        Ok(match mode {
            ConvMode::From => mk_int(to, x),
            ConvMode::Narrow if fits => mk_int(to, x),
            ConvMode::Narrow => return self.panic(span, out_of_range(x, to)),
            ConvMode::Try if fits => ok(mk_int(to, x)),
            ConvMode::Try => err(string(out_of_range(x, to))),
            ConvMode::Wrapping => match to {
                Some(k) => sized(k, k.wrap(x)),
                None => Value::Int(x as i64),
            },
            ConvMode::Saturating => mk_int(to, x.clamp(lo, hi)),
        })
    }

    /// `T.parse(text)` for a sized integer type.
    pub(super) fn sized_parse(k: IntKind, s: &str) -> Value<'a> {
        match s.parse::<i128>() {
            Ok(n) if k.contains(n) => ok(sized(k, n)),
            Ok(n) if s.parse::<i64>().is_ok() || s.parse::<u64>().is_ok() => err(string(out_of_range(n, Some(k)))),
            _ => err(string(format!("invalid integer: \"{s}\""))),
        }
    }

    /// Methods of the sized integer types; `None` for a name that is not one of them.
    pub(super) fn std_sized(&mut self, m: &str, k: IntKind, x: i128, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<'a, Option<Value<'a>>> {
        let y = int_parts(a0).map_or(0, |p| p.1);
        let bits = i128::from(k.bits());
        // Two's complement bit pattern of `v` at this width, as an unsigned number.
        let pat = |v: i128| v.rem_euclid(1i128 << bits);
        Ok(Some(match m {
            "abs" if k.contains(x.abs()) => sized(k, x.abs()),
            "abs" => return self.panic(span, format!("integer overflow: abs({x}) ({})", k.name())),
            "min" => sized(k, x.min(y)),
            "max" => sized(k, x.max(y)),
            "clamp" => {
                let hi = int_parts(a1).map_or(0, |p| p.1);
                if y > hi {
                    return self.panic(span, format!("clamp: the lower bound {y} is above the upper bound {hi}"));
                }
                sized(k, x.clamp(y, hi))
            }
            "to_float" => Value::Float(x as f64),
            "to_string" => string(x.to_string()),
            "wrapping_add" => sized(k, k.wrap(x + y)),
            "wrapping_sub" => sized(k, k.wrap(x - y)),
            "wrapping_mul" => sized(k, k.wrap(x * y)),
            "bit_and" => sized(k, k.wrap(pat(x) & pat(y))),
            "bit_or" => sized(k, k.wrap(pat(x) | pat(y))),
            "bit_xor" => sized(k, k.wrap(pat(x) ^ pat(y))),
            "bit_not" => sized(k, k.wrap(!pat(x))),
            "shift_left" | "shift_right" => {
                if !(0..bits).contains(&y) {
                    return self.panic(span, format!("shift amount {y} is out of range 0..{} ({})", bits - 1, k.name()));
                }
                if m == "shift_left" {
                    sized(k, k.wrap(pat(x) << y))
                } else {
                    // Arithmetic for the signed types, logical for the unsigned ones.
                    sized(k, x >> y)
                }
            }
            _ => return Ok(None),
        }))
    }
}
