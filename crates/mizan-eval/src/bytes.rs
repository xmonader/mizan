//! The `Bytes` type (docs/stdlib.md). The C runtime has the same functions and messages
//! (`mz_b_bytes_*` in `mizan-codegen-c/src/std.c`).

use super::*;

fn mk<'a>(b: Vec<u8>) -> Value<'a> {
    Value::Bytes(Rc::new(b))
}

fn opt<'a>(v: Option<i64>) -> Value<'a> {
    v.map_or_else(none, |x| some(Value::Int(x)))
}

fn raw<'v>(v: &'v Value<'_>) -> &'v [u8] {
    match v {
        Value::Bytes(b) => b,
        _ => &[],
    }
}

fn out_of_bounds(i: i64, n: usize) -> String {
    format!("index {i} is out of bounds for Bytes of length {n}")
}

fn to_byte(v: i64) -> Result<u8, String> {
    u8::try_from(v).map_err(|_| format!("byte {v} is out of range 0..=255"))
}

/// `b[i] = v`.
pub(super) fn set_byte(b: &mut Rc<Vec<u8>>, i: i64, v: i64) -> Result<(), String> {
    let n = b.len();
    let at = usize::try_from(i).ok().filter(|&k| k < n).ok_or_else(|| out_of_bounds(i, n))?;
    let x = to_byte(v)?;
    Rc::make_mut(b)[at] = x;
    Ok(())
}

/// The first occurrence of `sub` in `hay`, in time linear in both lengths (Knuth-Morris-Pratt).
fn find(hay: &[u8], sub: &[u8]) -> Option<usize> {
    if sub.is_empty() {
        return Some(0);
    }
    if sub.len() > hay.len() {
        return None;
    }
    let mut back = vec![0usize; sub.len()];
    let mut k = 0;
    for i in 1..sub.len() {
        while k > 0 && sub[i] != sub[k] {
            k = back[k - 1];
        }
        if sub[i] == sub[k] {
            k += 1;
        }
        back[i] = k;
    }
    k = 0;
    for (i, &c) in hay.iter().enumerate() {
        while k > 0 && c != sub[k] {
            k = back[k - 1];
        }
        if c == sub[k] {
            k += 1;
        }
        if k == sub.len() {
            return Some(i + 1 - k);
        }
    }
    None
}

/// The `w`-byte integer at `i`, or `None` when it does not fit inside `b`.
fn read(b: &[u8], i: i64, w: usize, big: bool) -> Option<i64> {
    let at = usize::try_from(i).ok()?;
    let s = b.get(at..at.checked_add(w)?)?;
    let step = |acc: u64, x: &u8| (acc << 8) | u64::from(*x);
    let v = if big { s.iter().fold(0, step) } else { s.iter().rev().fold(0, step) };
    Some(v as i64)
}

/// The width and byte order named by a `u16_le` .. `i64_be` suffix.
fn layout(kind: &str) -> Option<(&str, usize, bool)> {
    let (ty, order) = kind.split_once('_')?;
    let w = match ty {
        "u16" => 2,
        "u32" => 4,
        "i64" => 8,
        _ => return None,
    };
    Some((ty, w, order == "be"))
}

impl<'a> Interp<'a> {
    pub(super) fn byte_at(&self, b: &[u8], i: i64, span: Span) -> R<'a, Value<'a>> {
        match usize::try_from(i).ok().and_then(|k| b.get(k)) {
            Some(x) => Ok(Value::Int(i64::from(*x))),
            None => self.panic(span, out_of_bounds(i, b.len())),
        }
    }

    pub(super) fn bytes_static(&mut self, m: &str, a0: &Value<'a>, span: Span) -> R<'a, Value<'a>> {
        Ok(match m {
            "bytes_empty" => mk(Vec::new()),
            "bytes_from_text" => mk(str_of(a0).as_bytes().to_vec()),
            "bytes_from_list" => {
                let xs = list_of(a0);
                let mut b = Vec::with_capacity(xs.len());
                for (i, x) in xs.iter().enumerate() {
                    let v = int(x);
                    match u8::try_from(v) {
                        Ok(x) => b.push(x),
                        Err(_) => return Ok(err(string(format!("byte {v} at index {i} is out of range 0..=255")))),
                    }
                }
                ok(mk(b))
            }
            "bytes_zeros" => {
                let n = int(a0);
                if n < 0 {
                    return self.panic(span, format!("Bytes.zeros: length {n} is negative"));
                }
                let mut b = Vec::new();
                if usize::try_from(n).ok().and_then(|k| b.try_reserve_exact(k).ok().map(|()| b.resize(k, 0))).is_none() {
                    return self.panic(span, format!("Bytes.zeros: cannot allocate {n} bytes"));
                }
                mk(b)
            }
            _ => return self.panic(span, format!("internal error: unknown built-in `{m}`")),
        })
    }

    pub(super) fn bytes_method(&mut self, m: &str, b: &Rc<Vec<u8>>, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<'a, Option<Value<'a>>> {
        let n = b.len() as i64;
        let clamp = |k: i64| k.clamp(0, n) as usize;
        let m = m.strip_prefix("bytes_").unwrap_or(m);
        Ok(Some(match m {
            "len" => Value::Int(n),
            "is_empty" => Value::Bool(n == 0),
            "get" => opt(read(b, int(a0), 1, false)),
            "slice" => {
                let (lo, hi) = (int(a0), int(a1));
                if lo < 0 || hi < lo || hi > n {
                    return self.panic(span, format!("slice {lo}..<{hi} is out of range for length {n}"));
                }
                mk(b[lo as usize..hi as usize].to_vec())
            }
            "take" => mk(b[..clamp(int(a0))].to_vec()),
            "skip" => mk(b[clamp(int(a0))..].to_vec()),
            "concat" => mk([&b[..], raw(a0)].concat()),
            "index_of" => opt(find(b, raw(a0)).map(|i| i as i64)),
            "starts_with" => Value::Bool(b.starts_with(raw(a0))),
            "ends_with" => Value::Bool(b.ends_with(raw(a0))),
            "to_list" => Value::List(Rc::new(b.iter().map(|x| Value::Int(i64::from(*x))).collect())),
            "to_text" => match std::str::from_utf8(b) {
                Ok(s) => ok(string(s)),
                Err(e) => err(string(format!("invalid UTF-8 at byte offset {}", e.valid_up_to()))),
            },
            "to_text_lossy" => string(String::from_utf8_lossy(b)),
            _ => match layout(m) {
                Some((_, w, big)) => opt(read(b, int(a0), w, big)),
                None => return Ok(None),
            },
        }))
    }

    /// `push`, `append` and `push_u16_le` .. `push_i64_be`.
    pub(super) fn bytes_mut(&mut self, m: &str, place: &Place<'a>, args: Vec<Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        let a0 = args.into_iter().next().unwrap_or(Value::Unit);
        let res = match nav_mut(&mut self.env[place.slot].1, &place.path) {
            Ok(Value::Bytes(b)) => match m.strip_prefix("bytes_").unwrap_or(m) {
                "push" => to_byte(int(&a0)).map(|x| Rc::make_mut(b).push(x)),
                "append" => {
                    Rc::make_mut(b).extend_from_slice(raw(&a0));
                    Ok(())
                }
                m => match m.strip_prefix("push_").and_then(layout) {
                    Some((ty, w, big)) => {
                        let v = int(&a0);
                        let max = match ty {
                            "u16" => Some(i64::from(u16::MAX)),
                            "u32" => Some(i64::from(u32::MAX)),
                            _ => None,
                        };
                        match max {
                            Some(max) if v < 0 || v > max => Err(format!("value {v} is out of range for {ty} (0..={max})")),
                            _ => {
                                let le = v.to_le_bytes();
                                let out = Rc::make_mut(b);
                                if big {
                                    out.extend(le[..w].iter().rev());
                                } else {
                                    out.extend_from_slice(&le[..w]);
                                }
                                Ok(())
                            }
                        }
                    }
                    None => Err(format!("internal error: bad mutating method `{m}`")),
                },
            },
            Ok(_) => Err(format!("internal error: bad mutating method `{m}`")),
            Err(msg) => Err(msg),
        };
        match res {
            Ok(()) => Ok(Value::Unit),
            Err(msg) => self.panic(span, msg),
        }
    }
}
