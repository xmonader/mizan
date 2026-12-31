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

impl<'a> Interp<'a> {
    pub(super) fn byte_at(&self, b: &[u8], i: i64, span: Span) -> R<Value<'a>> {
        match usize::try_from(i).ok().and_then(|k| b.get(k)) {
            Some(x) => Ok(Value::Int(i64::from(*x))),
            None => self.panic(span, out_of_bounds(i, b.len())),
        }
    }

    pub(super) fn bytes_static(&mut self, m: &str, a0: &Value<'a>, span: Span) -> R<Value<'a>> {
        Ok(match m {
            "bytes_empty" => mk(Vec::new()),
            "bytes_from_text" => mk(str_of(a0).as_bytes().to_vec()),
            "bytes_from_latin1" => match latin1(&str_of(a0)) {
                Ok(b) => mk(b),
                Err(msg) => return self.panic(span, msg),
            },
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

    pub(super) fn bytes_method(&mut self, m: &str, b: &Rc<Vec<u8>>, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<Option<Value<'a>>> {
        let n = b.len() as i64;
        let clamp = |k: i64| k.clamp(0, n) as usize;
        let m = m.strip_prefix("bytes_").unwrap_or(m);
        Ok(Some(match m {
            "len" => Value::Int(n),
            "is_empty" => Value::Bool(n == 0),
            "get" => opt(usize::try_from(int(a0)).ok().and_then(|i| b.get(i)).map(|x| i64::from(*x))),
            "slice" => {
                let (lo, hi) = (int(a0), int(a1));
                if lo < 0 || hi < lo || hi > n {
                    return self.panic(span, format!("slice {lo}..<{hi} is out of range for length {n}"));
                }
                mk(b[lo as usize..hi as usize].to_vec())
            }
            "u16_le" | "u16_be" | "u32_le" | "u32_be" | "i64_le" | "i64_be" => {
                let width = if m.starts_with("u16") { 2 } else if m.starts_with("u32") { 4 } else { 8 };
                let found = usize::try_from(int(a0)).ok().and_then(|at| b.get(at..at.checked_add(width)?));
                opt(found.map(|part| {
                    let add = |x: u64, b: &u8| x << 8 | u64::from(*b);
                    (if m.ends_with("be") { part.iter().fold(0, add) } else { part.iter().rev().fold(0, add) }) as i64
                }))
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
            "slice_text" => {
                let (lo, hi) = (int(a0), int(a1));
                if lo < 0 || hi < lo || hi > n {
                    return self.panic(span, format!("slice {lo}..<{hi} is out of range for length {n}"));
                }
                string(String::from_utf8_lossy(&b[lo as usize..hi as usize]))
            }
            _ => return Ok(None),
        }))
    }

    /// `push` and `append`.
    pub(super) fn bytes_mut(&mut self, m: &str, place: &Place<'a>, args: Vec<Value<'a>>, span: Span) -> R<Value<'a>> {
        let mut args = args.into_iter();
        let mut next = || args.next().unwrap_or(Value::Unit);
        let (a0, a1, a2) = (next(), next(), next());
        let res = match self.at_mut(place) {
            Ok(Value::Bytes(b)) => match m.strip_prefix("bytes_").unwrap_or(m) {
                "push" => to_byte(int(&a0)).map(|x| Rc::make_mut(b).push(x)),
                "append" => {
                    Rc::make_mut(b).extend_from_slice(raw(&a0));
                    Ok(())
                }
                "append_slice" => {
                    let (other, lo, hi) = (raw(&a0), int(&a1), int(&a2));
                    match usize::try_from(lo).ok().zip(usize::try_from(hi).ok()).and_then(|(lo, hi)| other.get(lo..hi)) {
                        Some(part) => {
                            Rc::make_mut(b).extend_from_slice(part);
                            Ok(())
                        }
                        None => Err(format!("slice {lo}..<{hi} is out of range for length {}", other.len())),
                    }
                }
                "set_u32_le" => {
                    let (at, value) = (int(&a0), int(&a1));
                    let len = b.len();
                    match (usize::try_from(at).ok().filter(|&at| len >= 4 && at <= len - 4), u32::try_from(value)) {
                        (Some(at), Ok(word)) => {
                            Rc::make_mut(b)[at..at + 4].copy_from_slice(&word.to_le_bytes());
                            Ok(())
                        }
                        (None, _) => Err(format!("set_u32_le at {at} is out of range for length {len}")),
                        (_, Err(_)) => Err(format!("value {value} is out of range for u32 (0..=4294967295)")),
                    }
                }
                "append_back" => append_back(Rc::make_mut(b), int(&a0), int(&a1)),
                "append_text" => {
                    Rc::make_mut(b).extend_from_slice(str_of(&a0).as_bytes());
                    Ok(())
                }
                m => Err(format!("internal error: bad mutating method `{m}`")),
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

/// `length` more bytes, each the one `distance` before it.
fn append_back(b: &mut Vec<u8>, distance: i64, length: i64) -> Result<(), String> {
    let len = b.len();
    let (Some(d), Ok(mut left)) = (usize::try_from(distance).ok().filter(|d| (1..=len).contains(d)), usize::try_from(length)) else {
        return Err(format!("append_back({distance}, {length}) is out of range for length {len}"));
    };
    b.try_reserve(left).map_err(|_| "out of memory".to_string())?;
    while left > 0 {
        let step = left.min(d);
        let from = b.len() - d;
        b.extend_from_within(from..from + step);
        left -= step;
    }
    Ok(())
}

/// The bytes numbered as the characters of `text` are (`Bytes.from_latin1`).
pub(crate) fn latin1(text: &str) -> Result<Vec<u8>, String> {
    text.chars().map(|c| u8::try_from(c).map_err(|_| "Bytes.from_latin1: a character past U+00FF".to_string())).collect()
}
