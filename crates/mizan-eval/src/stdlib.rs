//! Built-ins of the standard library (docs/stdlib.md): string, number, list, map and set
//! methods, and the `Clock`, `Rng`, `SecureRandom`, `Env` and `Process` capabilities and narrowed
//! or fake `Fs`.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path as FsPath, PathBuf};

#[derive(Default)]
pub(super) struct StdState {
    /// Fake clocks, in Unix milliseconds.
    clocks: Vec<i64>,
    /// PCG32 generators: (state, increment).
    rngs: Vec<(u64, u64)>,
    /// PCG32 states of `SecureRandom.fake`.
    fake_random: Vec<(u64, u64)>,
    /// In-memory file systems of `Fs.fake()`.
    stores: Vec<Store>,
    /// Narrowed file systems: (in-memory store, or `None` for the real one; root).
    roots: Vec<(Option<usize>, String)>,
    envs: Vec<Vec<(String, String)>>,
    start: Option<std::time::Instant>,
}

#[derive(Default)]
struct Store {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
}

enum Target {
    Real(PathBuf),
    Fake(usize, String),
}

type Opt<'a> = R<'a, Option<Value<'a>>>;

/// The PCG32 stream of `SecureRandom.fake` (`Rng` uses 54).
const FAKE_RANDOM_STREAM: u64 = 55;

fn rec<'a>(name: &str, fields: Vec<(&str, Value<'a>)>) -> Value<'a> {
    Value::Record(Rc::new(Rec { name: name.into(), fields: fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect() }))
}

fn mk<'a>(v: Vec<Value<'a>>) -> Value<'a> {
    Value::List(Rc::new(v))
}

fn pair<'a>(a: Value<'a>, b: Value<'a>) -> Value<'a> {
    Value::Tuple(Rc::new(vec![a, b]))
}

fn flt(v: &Value) -> f64 {
    if let Value::Float(f) = v {
        *f
    } else {
        0.0
    }
}

fn dur(v: &Value) -> i64 {
    match v {
        Value::Duration(d) | Value::Int(d) => *d,
        _ => 0,
    }
}

fn truthy(v: &Value) -> bool {
    matches!(v, Value::Bool(true))
}

/// What a file write stores: the UTF-8 of a `String`, or the `Bytes` themselves.
fn file_data<'v>(v: &'v Value) -> &'v [u8] {
    match v {
        Value::Str(s) => s.as_bytes(),
        Value::Bytes(b) => b,
        _ => &[],
    }
}

fn fs_err<'a>(kind: &str, path: &str, msg: Option<String>) -> Value<'a> {
    let mut f = vec![(Rc::from("path"), string(path))];
    if let Some(m) = msg {
        f.push((Rc::from("message"), string(m)));
    }
    err(variant("FsError", kind, f))
}

fn io_fs<'a>(path: &str, e: &std::io::Error) -> Value<'a> {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => fs_err("FsNotFound", path, None),
        PermissionDenied => fs_err("FsDenied", path, None),
        AlreadyExists => fs_err("FsExists", path, None),
        _ => fs_err("FsOther", path, Some(e.to_string())),
    }
}

/// `[+-]?digits(.digits)?([eE][+-]?digits)?`, the same grammar in both backends.
fn valid_float(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize| {
        let st = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i > st
    };
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    if !digits(&mut i) {
        return false;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        if !digits(&mut i) {
            return false;
        }
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        if !digits(&mut i) {
            return false;
        }
    }
    i == b.len()
}

fn ipow(b: i64, e: i64) -> Option<i64> {
    let (mut r, mut b, mut e) = (1i64, b, e);
    while e > 0 {
        if e & 1 == 1 {
            r = r.checked_mul(b)?;
        }
        e >>= 1;
        if e > 0 {
            b = b.checked_mul(b)?;
        }
    }
    Some(r)
}

fn scalar(n: i64) -> Option<char> {
    u32::try_from(n).ok().and_then(char::from_u32)
}

fn pcg_step(st: &mut (u64, u64)) -> u32 {
    let old = st.0;
    st.0 = old.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(st.1);
    let xs = (((old >> 18) ^ old) >> 27) as u32;
    xs.rotate_right((old >> 59) as u32)
}

fn pcg_seed(seed: u64, seq: u64) -> (u64, u64) {
    let mut st = (0, (seq << 1) | 1);
    pcg_step(&mut st);
    st.0 = st.0.wrapping_add(seed);
    pcg_step(&mut st);
    st
}

impl<'a> Interp<'a> {
    /// `sys.clock`, `sys.rng`, `sys.env`, `sys.process`.
    pub(super) fn sys_field(&mut self, b: &str) -> Value<'a> {
        match b {
            "sys_clock" => Value::Cap(Cap::Clock),
            "sys_foreign" => Value::Unit,
            "sys_rng" => {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
                let seed = t ^ (u64::from(std::process::id()) << 32) ^ (self.std.borrow().rngs.len() as u64);
                self.std.borrow_mut().rngs.push(pcg_seed(seed, 54));
                Value::Cap(Cap::Rng(self.std.borrow().rngs.len() - 1))
            }
            "sys_random" => Value::Cap(Cap::SecureRandom),
            "sys_env" => Value::Cap(Cap::Env(usize::MAX)),
            "sys_net" => Value::Net(Rc::new(crate::net::NetObj::new(crate::net::Obj::Cap(crate::net::Policy::default())))),
            _ => Value::Cap(Cap::Process),
        }
    }

    pub(super) fn std_static(&mut self, m: &str, args: Vec<Value<'a>>, span: Span) -> R<'a, Value<'a>> {
        let a0 = args.first().cloned().unwrap_or(Value::Unit);
        if m.starts_with("bytes_") {
            return self.bytes_static(m, &a0, span);
        }
        Ok(match m {
            "parse_float" => {
                let s = str_of(&a0);
                match s.parse::<f64>() {
                    Ok(f) if valid_float(&s) => ok(Value::Float(f)),
                    _ => err(string(format!("`{s}` is not a Float64"))),
                }
            }
            "parse_bool" => match &*str_of(&a0) {
                "true" => ok(Value::Bool(true)),
                "false" => ok(Value::Bool(false)),
                s => err(string(format!("`{s}` is not a Bool"))),
            },
            "from_codes" => {
                let mut s = String::new();
                for c in list_of(&a0).iter() {
                    let n = int(c);
                    match scalar(n) {
                        Some(ch) => s.push(ch),
                        None => return self.panic(span, format!("{n} is not a Unicode scalar value")),
                    }
                }
                string(s)
            }
            "set_empty" => Value::Map(Rc::new(BTreeMap::new())),
            "ptr_null" => Value::Int(0),
            "set_from" => self.map_of(list_of(&a0).iter().map(|x| (x.clone(), Value::Unit)).collect(), span)?,
            "map_from" => {
                let pairs = list_of(&a0).iter().filter_map(|p| if let Value::Tuple(t) = p { Some((t[0].clone(), t[1].clone())) } else { None }).collect();
                self.map_of(pairs, span)?
            }
            "clock_fake" => {
                self.std.borrow_mut().clocks.push(int(&a0));
                Value::Cap(Cap::FakeClock(self.std.borrow().clocks.len() - 1))
            }
            "rng_seeded" => {
                self.std.borrow_mut().rngs.push(pcg_seed(int(&a0) as u64, 54));
                Value::Cap(Cap::Rng(self.std.borrow().rngs.len() - 1))
            }
            "secure_fake" => {
                self.std.borrow_mut().fake_random.push(pcg_seed(int(&a0) as u64, FAKE_RANDOM_STREAM));
                Value::Cap(Cap::FakeSecureRandom(self.std.borrow().fake_random.len() - 1))
            }
            "str_from_utf8" => {
                let mut b = Vec::new();
                for x in list_of(&a0).iter() {
                    let n = int(x);
                    if !(0..=255).contains(&n) {
                        return self.panic(span, format!("byte {n} is out of range 0..=255"));
                    }
                    b.push(n as u8);
                }
                string(String::from_utf8_lossy(&b).into_owned())
            }
            "fs_fake" => {
                self.std.borrow_mut().stores.push(Store::default());
                let store = self.std.borrow().stores.len() - 1;
                self.std.borrow_mut().roots.push((Some(store), String::new()));
                Value::Cap(Cap::FsAt { write: true, id: self.std.borrow().roots.len() - 1 })
            }
            "env_fake" => {
                let v = list_of(&a0)
                    .iter()
                    .filter_map(|p| if let Value::Tuple(t) = p { Some((str_of(&t[0]).to_string(), str_of(&t[1]).to_string())) } else { None })
                    .collect();
                self.std.borrow_mut().envs.push(v);
                Value::Cap(Cap::Env(self.std.borrow().envs.len() - 1))
            }
            _ => return self.panic(span, format!("internal error: no static built-in `{m}`")),
        })
    }

    /// A std built-in method, or `None` when `m` is one of the core built-ins.
    pub(super) fn std_builtin(&mut self, m: &str, recv: &Value<'a>, args: &[Value<'a>], span: Span) -> Option<R<'a, Value<'a>>> {
        if m == "ptr_is_null" {
            return Some(Ok(Value::Bool(matches!(recv, Value::Int(0)))));
        }
        let a0 = args.first().cloned().unwrap_or(Value::Unit);
        let a1 = args.get(1).cloned().unwrap_or(Value::Unit);
        let r = match recv {
            Value::Bytes(b) if m.starts_with("crypto_") => self.crypto_method(m, b, &a0, span),
            Value::Bytes(b) => self.bytes_method(m, b, &a0, &a1, span),
            Value::Str(s) => self.std_str(m, s, &a0, &a1, span),
            Value::Int(n) => self.std_int(m, *n, &a0, &a1, span),
            Value::Sized(k, b) => self.std_sized(m, *k, sized_get(*k, *b), &a0, &a1, span),
            Value::Float(f) => self.std_float(m, *f, &a0, &a1, span),
            Value::Duration(d) => self.std_dur(m, *d, &a0, span),
            Value::List(l) => self.std_list(m, l.clone(), a0, &a1, span),
            Value::Map(mp) => {
                let k = if matches!(m, "map_get_or" | "set_contains") { self.key(a0.clone(), span) } else { Ok(Key(Value::Unit, None)) };
                k.map(|k| std_map(m, mp, &a0, &k, &a1))
            }
            Value::Cap(c) => self.std_cap(m, *c, &a0, &a1, span),
            Value::Net(o) => self.net_method(m, o, &a0, &a1, span),
            _ => Ok(None),
        };
        match r {
            Ok(Some(v)) => Some(Ok(v)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }

    fn std_str(&mut self, m: &str, s: &Rc<str>, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        let n = s.chars().count() as i64;
        Ok(Some(match m {
            "str_to_utf8" => mk(s.bytes().map(|b| Value::Int(i64::from(b))).collect()),
            "str_find" => match s.find(&*str_of(a0)) {
                Some(b) => some(Value::Int(s[..b].chars().count() as i64)),
                None => none(),
            },
            "replace" => {
                let (a, b) = (str_of(a0), str_of(a1));
                if a.is_empty() {
                    Value::Str(s.clone())
                } else {
                    string(s.replace(&*a, &b))
                }
            }
            "str_slice" => {
                let (lo, hi) = (int(a0), int(a1));
                if lo < 0 || hi < lo || hi > n {
                    return self.panic(span, format!("slice {lo}..<{hi} is out of range for length {n}"));
                }
                string(s.chars().skip(lo as usize).take((hi - lo) as usize).collect::<String>())
            }
            "repeat" => {
                let k = int(a0);
                if k < 0 {
                    return self.panic(span, format!("repeat count {k} is negative"));
                }
                if (s.len() as i64).saturating_mul(k) > 1 << 30 {
                    return self.panic(span, "repeat result is too long");
                }
                string(s.repeat(k as usize))
            }
            "pad_left" | "pad_right" => {
                let (w, fill) = (int(a0), str_of(a1));
                if fill.chars().count() != 1 {
                    return self.panic(span, "pad fill must be one character");
                }
                if n >= w {
                    Value::Str(s.clone())
                } else {
                    if w > 1 << 30 {
                        return self.panic(span, "pad width is too large");
                    }
                    let pad = fill.repeat((w - n) as usize);
                    string(if m == "pad_left" { pad + s } else { s.to_string() + &pad })
                }
            }
            "codes" => mk(s.chars().map(|c| Value::Int(c as i64)).collect()),
            _ => return Ok(None),
        }))
    }

    fn std_int(&mut self, m: &str, x: i64, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        let y = int(a0);
        Ok(Some(Value::Int(match m {
            "to_char" => match scalar(x) {
                Some(c) => return Ok(Some(string(c.to_string()))),
                None => return self.panic(span, format!("{x} is not a Unicode scalar value")),
            },
            "pow" => {
                if y < 0 {
                    return self.panic(span, format!("negative exponent: {x}.pow({y})"));
                }
                match ipow(x, y) {
                    Some(v) => v,
                    None => return self.panic(span, format!("integer overflow: {x}.pow({y})")),
                }
            }
            "checked_pow" => return Ok(Some(match ipow(x, y).filter(|_| y >= 0) {
                Some(v) => some(Value::Int(v)),
                None => none(),
            })),
            "gcd" => {
                let (mut a, mut b) = (x.unsigned_abs(), y.unsigned_abs());
                while b != 0 {
                    (a, b) = (b, a % b);
                }
                if a > i64::MAX as u64 {
                    return self.panic(span, "integer overflow: gcd");
                }
                a as i64
            }
            "isqrt" => {
                if x < 0 {
                    return self.panic(span, format!("isqrt of a negative number: {x}"));
                }
                let mut r = (x as f64).sqrt() as i64;
                while i128::from(r) * i128::from(r) > i128::from(x) {
                    r -= 1;
                }
                while i128::from(r + 1) * i128::from(r + 1) <= i128::from(x) {
                    r += 1;
                }
                r
            }
            "clamp" => {
                let hi = int(a1);
                if y > hi {
                    return self.panic(span, format!("clamp: the lower bound {y} is above the upper bound {hi}"));
                }
                x.clamp(y, hi)
            }
            "bit_and" => x & y,
            "bit_or" => x | y,
            "bit_xor" => x ^ y,
            "shift_left" | "shift_right" => {
                if !(0..64).contains(&y) {
                    return self.panic(span, format!("shift amount {y} is out of range 0..63"));
                }
                if m == "shift_left" {
                    ((x as u64) << y) as i64
                } else {
                    ((x as u64) >> y) as i64
                }
            }
            "wrapping_add" => x.wrapping_add(y),
            "wrapping_sub" => x.wrapping_sub(y),
            "wrapping_mul" => x.wrapping_mul(y),
            "bit_not" => !x,
            _ => return Ok(None),
        })))
    }

    fn std_float(&mut self, m: &str, f: f64, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        Ok(Some(match m {
            "clamp" => {
                let (lo, hi) = (flt(a0), flt(a1));
                if lo.is_nan() || hi.is_nan() || lo > hi {
                    return self.panic(span, "clamp: the lower bound is above the upper bound");
                }
                Value::Float(if f < lo { lo } else if f > hi { hi } else { f })
            }
            "powf" => Value::Float(f.powf(flt(a0))),
            "is_nan" => Value::Bool(f.is_nan()),
            "format_float" => {
                let p = int(a0);
                if !(0..=30).contains(&p) {
                    return self.panic(span, format!("format precision {p} is out of range 0..30"));
                }
                string(if f.is_nan() {
                    "NaN".to_string()
                } else if f.is_infinite() {
                    if f > 0.0 { "inf" } else { "-inf" }.to_string()
                } else {
                    format!("{:.*}", p as usize, f)
                })
            }
            _ => return Ok(None),
        }))
    }

    fn std_dur(&mut self, m: &str, d: i64, a0: &Value<'a>, span: Span) -> Opt<'a> {
        let o = dur(a0);
        Ok(Some(match m {
            "to_millis" => Value::Int(d),
            "dur_plus" | "dur_minus" => match if m == "dur_plus" { d.checked_add(o) } else { d.checked_sub(o) } {
                Some(v) => Value::Duration(v),
                None => return self.panic(span, "duration overflow"),
            },
            _ => return Ok(None),
        }))
    }

    fn std_list(&mut self, m: &str, l: Rc<Vec<Value<'a>>>, a0: Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        let len = l.len() as i64;
        Ok(Some(match m {
            "binary_search" => {
                let (mut lo, mut hi) = (0usize, l.len());
                let want = self.order_form(&a0, span)?;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    match cmp_values(&self.order_form(&l[mid], span)?, &want) {
                        std::cmp::Ordering::Less => lo = mid + 1,
                        std::cmp::Ordering::Greater => hi = mid,
                        std::cmp::Ordering::Equal => return Ok(Some(ok(Value::Int(mid as i64)))),
                    }
                }
                err(Value::Int(lo as i64))
            }
            "deduped" => {
                let mut out: Vec<Value<'a>> = Vec::new();
                for x in l.iter() {
                    if !out.last().is_some_and(|p| values_eq(p, x)) {
                        out.push(x.clone());
                    }
                }
                mk(out)
            }
            "zip" => mk(l.iter().zip(list_of(&a0).iter()).map(|(a, b)| pair(a.clone(), b.clone())).collect()),
            "enumerate" => mk(l.iter().enumerate().map(|(i, x)| pair(Value::Int(i as i64), x.clone())).collect()),
            "flat_map" => {
                let mut out = Vec::new();
                for x in l.iter() {
                    let r = self.call_value(&a0, vec![x.clone()], span)?;
                    out.extend(list_of(&r).iter().cloned());
                }
                mk(out)
            }
            "list_find" | "position" | "count" => {
                let mut c = 0;
                for (i, x) in l.iter().enumerate() {
                    if truthy(&self.call_value(&a0, vec![x.clone()], span)?) {
                        match m {
                            "list_find" => return Ok(Some(some(x.clone()))),
                            "position" => return Ok(Some(some(Value::Int(i as i64)))),
                            _ => c += 1,
                        }
                    }
                }
                if m == "count" {
                    Value::Int(c)
                } else {
                    none()
                }
            }
            "chunks" | "windows" => {
                let k = int(&a0);
                if k <= 0 {
                    return self.panic(span, format!("{m} size must be positive, found {k}"));
                }
                let k = k as usize;
                if m == "chunks" {
                    mk(l.chunks(k).map(|c| mk(c.to_vec())).collect())
                } else {
                    mk(l.windows(k).map(|c| mk(c.to_vec())).collect())
                }
            }
            "index_of" => match l.iter().position(|x| values_eq(x, &a0)) {
                Some(i) => some(Value::Int(i as i64)),
                None => none(),
            },
            "list_min" | "list_max" => {
                let want = if m == "list_min" { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
                let mut best: Option<(Value<'a>, &Value<'a>)> = None;
                for x in l.iter() {
                    let f = self.order_form(x, span)?;
                    if best.as_ref().is_none_or(|(b, _)| cmp_values(&f, b) == want) {
                        best = Some((f, x));
                    }
                }
                match best {
                    Some((_, b)) => some(b.clone()),
                    None => none(),
                }
            }
            "list_sum" => {
                let mut acc = 0i64;
                for x in l.iter() {
                    match acc.checked_add(int(x)) {
                        Some(v) => acc = v,
                        None => return Ok(Some(none())),
                    }
                }
                some(Value::Int(acc))
            }
            "list_sum_float" => some(Value::Float(l.iter().fold(0.0, |a, x| a + flt(x)))),
            "to_set" => self.map_of(l.iter().map(|x| (x.clone(), Value::Unit)).collect(), span)?,
            "list_slice" => {
                let (lo, hi) = (int(&a0), int(a1));
                if lo < 0 || hi < lo || hi > len {
                    return self.panic(span, format!("slice {lo}..<{hi} is out of range for length {len}"));
                }
                mk(l[lo as usize..hi as usize].to_vec())
            }
            _ => return Ok(None),
        }))
    }

    fn std_cap(&mut self, m: &str, c: Cap, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        if m.starts_with("fs_") || (m == "read_text" && matches!(c, Cap::FsAt { .. })) {
            return self.fs_op(m, c, a0, a1, span).map(Some);
        }
        Ok(Some(match (m, c) {
            ("read_only", Cap::FsAt { id, .. }) => Value::Cap(Cap::FsAt { write: false, id }),
            ("clock_now", Cap::Clock) => {
                let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
                rec("Instant", vec![("unix_millis", Value::Int(ms))])
            }
            ("clock_now", Cap::FakeClock(i)) => rec("Instant", vec![("unix_millis", Value::Int(self.std.borrow().clocks[i]))]),
            ("clock_ticks", Cap::Clock) => Value::Duration(self.std.borrow_mut().start.get_or_insert_with(std::time::Instant::now).elapsed().as_millis() as i64),
            ("clock_ticks", Cap::FakeClock(i)) => Value::Duration(self.std.borrow().clocks[i]),
            ("clock_sleep", Cap::Clock) => {
                let _ = self.out.flush();
                std::thread::sleep(std::time::Duration::from_millis(dur(a0).max(0) as u64));
                Value::Unit
            }
            ("clock_sleep" | "clock_advance", Cap::FakeClock(i)) => {
                let clock = &mut self.std.borrow_mut().clocks[i];
                *clock = clock.saturating_add(dur(a0).max(0));
                Value::Unit
            }
            ("clock_advance", _) => return self.panic(span, "`advance` needs a fake clock (`Clock.fake`)"),
            ("rng_next", Cap::Rng(i)) => Value::Int(i64::from(pcg_step(&mut self.std.borrow_mut().rngs[i]))),
            ("rng_int_in", Cap::Rng(i)) => {
                let (lo, hi) = (int(a0), int(a1));
                if lo > hi {
                    return self.panic(span, format!("int_in: the lower bound {lo} is above the upper bound {hi}"));
                }
                Value::Int(self.rng_in(i, lo, hi))
            }
            ("rng_float", Cap::Rng(i)) => {
                let x = self.rng_u64(i) >> 11;
                Value::Float(x as f64 / (1u64 << 53) as f64)
            }
            ("rng_shuffled", Cap::Rng(i)) => {
                let mut v = list_of(a0).to_vec();
                for k in (1..v.len()).rev() {
                    let j = self.rng_in(i, 0, k as i64) as usize;
                    v.swap(k, j);
                }
                mk(v)
            }
            ("rng_choice", Cap::Rng(i)) => {
                let v = list_of(a0);
                if v.is_empty() {
                    none()
                } else {
                    let j = self.rng_in(i, 0, v.len() as i64 - 1) as usize;
                    some(v[j].clone())
                }
            }
            ("secure_bytes", _) => {
                let n = int(a0);
                Value::Bytes(Rc::new(self.random_bytes(c, n, "bytes", span)?))
            }
            ("secure_token_hex", _) => {
                use std::fmt::Write as _;
                let n = int(a0);
                let b = self.random_bytes(c, n, "token_hex", span)?;
                let mut s = String::new();
                if s.try_reserve_exact(b.len().saturating_mul(2)).is_err() {
                    return self.panic(span, format!("SecureRandom.token_hex: cannot allocate {n} bytes"));
                }
                for x in b {
                    let _ = write!(s, "{x:02x}");
                }
                string(s)
            }
            ("secure_int_in", _) => {
                let (lo, hi) = (int(a0), int(a1));
                if lo > hi {
                    return self.panic(span, format!("int_in: the lower bound {lo} is above the upper bound {hi}"));
                }
                // The number of values less one: `u64::MAX` is the whole range of `Int`.
                let width = hi.wrapping_sub(lo) as u64;
                let x = loop {
                    let mut b = [0u8; 8];
                    self.random_fill(c, &mut b, span)?;
                    let x = u64::from_be_bytes(b);
                    match width.checked_add(1) {
                        None => break x,
                        // rejection sampling: only whole blocks of `w` values are used
                        Some(w) if x < (u64::MAX / w) * w => break x % w,
                        Some(_) => {}
                    }
                };
                Value::Int(lo.wrapping_add(x as i64))
            }
            ("env_get", Cap::Env(i)) => {
                let k = str_of(a0);
                let v = if i == usize::MAX { std::env::var(&*k).ok() } else { self.std.borrow().envs[i].iter().find(|(n, _)| **n == *k).map(|(_, v)| v.clone()) };
                match v {
                    Some(v) => some(string(v)),
                    None => none(),
                }
            }
            ("env_vars", Cap::Env(i)) => {
                let mut v: Vec<(String, String)> = if i == usize::MAX { std::env::vars().collect() } else { self.std.borrow().envs[i].clone() };
                v.sort();
                mk(v.into_iter().map(|(a, b)| pair(string(a), string(b))).collect())
            }
            ("process_run", Cap::Process) => {
                let cmd = str_of(a0);
                let args: Vec<String> = list_of(a1).iter().map(|x| str_of(x).to_string()).collect();
                let _ = self.out.flush();
                match std::process::Command::new(&*cmd).args(&args).output() {
                    Ok(o) => ok(rec(
                        "ProcessOutput",
                        vec![
                            ("status", Value::Int(i64::from(o.status.code().unwrap_or(-1)))),
                            ("stdout", string(String::from_utf8_lossy(&o.stdout).into_owned())),
                            ("stderr", string(String::from_utf8_lossy(&o.stderr).into_owned())),
                        ],
                    )),
                    Err(e) => err(io_error(format!("{cmd}: {e}"))),
                }
            }
            ("process_exit", Cap::Process) => {
                let failed = self.end_output();
                let mut code = int(a0) as i32;
                if let Some(e) = failed.filter(|_| code == 0) {
                    eprintln!("error: cannot write to standard output: {e}");
                    code = 1;
                }
                std::process::exit(code)
            }
            _ => return Ok(None),
        }))
    }

    /// The next bytes of `sys.random`, or of a fake's stream. There is no weaker source to fall
    /// back on: when the operating system gives none, the program panics.
    fn random_fill(&mut self, c: Cap, buf: &mut [u8], span: Span) -> R<'a, ()> {
        if let Cap::FakeSecureRandom(i) = c {
            let st = &mut self.std.borrow_mut().fake_random[i];
            buf.iter_mut().for_each(|b| *b = (pcg_step(st) >> 24) as u8);
        } else if mizan_tls::crypto::random::fill(buf).is_err() {
            return self.panic(span, "cannot read random bytes from the operating system");
        }
        Ok(())
    }

    fn random_bytes(&mut self, c: Cap, n: i64, what: &str, span: Span) -> R<'a, Vec<u8>> {
        if n < 0 {
            return self.panic(span, format!("SecureRandom.{what}: length {n} is negative"));
        }
        let mut b = Vec::new();
        if usize::try_from(n).ok().and_then(|k| b.try_reserve_exact(k).ok().map(|()| b.resize(k, 0))).is_none() {
            return self.panic(span, format!("SecureRandom.{what}: cannot allocate {n} bytes"));
        }
        self.random_fill(c, &mut b, span)?;
        Ok(b)
    }

    fn rng_u64(&mut self, i: usize) -> u64 {
        let std = &mut *self.std.borrow_mut();
        let st = &mut std.rngs[i];
        (u64::from(pcg_step(st)) << 32) | u64::from(pcg_step(st))
    }

    /// Uniform in `lo..=hi` by rejection sampling.
    fn rng_in(&mut self, i: usize, lo: i64, hi: i64) -> i64 {
        let width = (i128::from(hi) - i128::from(lo) + 1) as u128;
        if width > u128::from(u64::MAX) {
            return self.rng_u64(i) as i64;
        }
        let w = width as u64;
        let lim = (u64::MAX / w) * w;
        loop {
            let x = self.rng_u64(i);
            if x < lim {
                return (i128::from(lo) + i128::from(x % w)) as i64;
            }
        }
    }

    fn fs_target(&self, c: Cap, p: &str) -> Result<Target, Value<'a>> {
        let Cap::FsAt { id, .. } = c else { return Ok(Target::Real(PathBuf::from(p))) };
        let std = self.std.borrow();
        let (store, root) = &std.roots[id];
        let mut comps = Vec::new();
        for part in p.split('/') {
            match part {
                "" | "." => {}
                ".." => return Err(fs_err("FsEscapes", p, None)),
                x => comps.push(x),
            }
        }
        let rel = comps.join("/");
        match store {
            Some(s) => Ok(Target::Fake(*s, if root.is_empty() { rel } else if rel.is_empty() { root.clone() } else { format!("{root}/{rel}") })),
            None => {
                if p.starts_with('/') {
                    return Err(fs_err("FsEscapes", p, None));
                }
                let full = if rel.is_empty() { PathBuf::from(root) } else { FsPath::new(root).join(&rel) };
                // The deepest existing ancestor, symlinks resolved, must stay under the root.
                let mut probe = full.clone();
                loop {
                    if std::fs::symlink_metadata(&probe).is_ok() {
                        match std::fs::canonicalize(&probe) {
                            Ok(cp) if cp.starts_with(root) => break,
                            _ => return Err(fs_err("FsEscapes", p, None)),
                        }
                    }
                    if !probe.pop() {
                        break;
                    }
                }
                Ok(Target::Real(full))
            }
        }
    }

    fn fs_op(&mut self, m: &str, c: Cap, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<'a, Value<'a>> {
        let p = str_of(a0).to_string();
        let t = match self.fs_target(c, &p) {
            Ok(t) => t,
            Err(e) => {
                return Ok(match m {
                    "fs_exists" => Value::Bool(false),
                    "read_text" | "fs_read_text" => err(io_error(format!("{p}: path escapes the root"))),
                    "fs_under" => return self.panic(span, format!("`under({p})` escapes the root")),
                    _ => e,
                })
            }
        };
        if m == "fs_under" {
            let write = matches!(c, Cap::Fs | Cap::FsAt { write: true, .. });
            let entry = match t {
                Target::Fake(s, k) => (Some(s), k),
                Target::Real(pb) => {
                    let abs = std::fs::canonicalize(&pb).unwrap_or_else(|_| std::env::current_dir().map(|d| d.join(&pb)).unwrap_or(pb));
                    (None, abs.display().to_string())
                }
            };
            self.std.borrow_mut().roots.push(entry);
            return Ok(Value::Cap(Cap::FsAt { write, id: self.std.borrow().roots.len() - 1 }));
        }
        let t2 = if m == "fs_rename" {
            match self.fs_target(c, &str_of(a1)) {
                Ok(t) => Some(t),
                Err(e) => return Ok(e),
            }
        } else {
            None
        };
        let unit = || ok(Value::Unit);
        Ok(match t {
            Target::Real(pb) => match m {
                "read_text" | "fs_read_text" => match std::fs::read_to_string(&pb) {
                    Ok(s) => ok(string(s)),
                    Err(e) => err(io_error(format!("{p}: {e}"))),
                },
                "fs_read_bytes" => match std::fs::read(&pb) {
                    Ok(b) => ok(Value::Bytes(Rc::new(b))),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_exists" => Value::Bool(pb.exists()),
                "fs_list_dir" => match std::fs::read_dir(&pb) {
                    Ok(rd) => {
                        let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                        names.sort();
                        ok(mk(names.into_iter().map(string).collect()))
                    }
                    Err(e) => io_fs(&p, &e),
                },
                "fs_metadata" => match std::fs::metadata(&pb) {
                    Ok(md) => ok(rec("FileInfo", vec![("size", Value::Int(md.len() as i64)), ("is_dir", Value::Bool(md.is_dir()))])),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_write_text" | "fs_write_bytes" => match std::fs::write(&pb, file_data(a1)) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_append_text" | "fs_append_bytes" => {
                    use std::io::Write as _;
                    match std::fs::OpenOptions::new().append(true).create(true).open(&pb).and_then(|mut f| f.write_all(file_data(a1))) {
                        Ok(()) => unit(),
                        Err(e) => io_fs(&p, &e),
                    }
                }
                "fs_create_dir_all" => match std::fs::create_dir_all(&pb) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_remove_file" => match std::fs::remove_file(&pb) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                _ => match t2 {
                    Some(Target::Real(to)) => match std::fs::rename(&pb, &to) {
                        Ok(()) => unit(),
                        Err(e) => io_fs(&p, &e),
                    },
                    _ => fs_err("FsOther", &p, Some("internal error: rename".into())),
                },
            },
            Target::Fake(s, k) => {
                let std = &mut *self.std.borrow_mut();
                let st = &mut std.stores[s];
                let parent_ok = |st: &Store, k: &str| k.rsplit_once('/').is_none_or(|(par, _)| st.dirs.contains(par));
                match m {
                    "read_text" | "fs_read_text" => match st.files.get(&k) {
                        Some(b) => ok(string(String::from_utf8_lossy(b).into_owned())),
                        None => err(io_error(format!("{p}: not found"))),
                    },
                    "fs_read_bytes" => match st.files.get(&k) {
                        Some(b) => ok(Value::Bytes(Rc::new(b.clone()))),
                        None => fs_err("FsNotFound", &p, None),
                    },
                    "fs_exists" => Value::Bool(k.is_empty() || st.files.contains_key(&k) || st.dirs.contains(&k)),
                    "fs_list_dir" => {
                        if !(k.is_empty() || st.dirs.contains(&k)) {
                            fs_err("FsNotFound", &p, None)
                        } else {
                            let pre = if k.is_empty() { String::new() } else { format!("{k}/") };
                            let names: BTreeSet<String> = st
                                .files
                                .keys()
                                .chain(st.dirs.iter())
                                .filter_map(|x| x.strip_prefix(&pre))
                                .filter(|r| !r.is_empty() && !r.contains('/'))
                                .map(String::from)
                                .collect();
                            ok(mk(names.into_iter().map(string).collect()))
                        }
                    }
                    "fs_metadata" => match st.files.get(&k) {
                        Some(b) => ok(rec("FileInfo", vec![("size", Value::Int(b.len() as i64)), ("is_dir", Value::Bool(false))])),
                        None if k.is_empty() || st.dirs.contains(&k) => ok(rec("FileInfo", vec![("size", Value::Int(0)), ("is_dir", Value::Bool(true))])),
                        None => fs_err("FsNotFound", &p, None),
                    },
                    "fs_write_text" | "fs_append_text" | "fs_write_bytes" | "fs_append_bytes" => {
                        if !parent_ok(st, &k) {
                            fs_err("FsNotFound", &p, None)
                        } else if k.is_empty() || st.dirs.contains(&k) {
                            fs_err("FsOther", &p, Some("is a directory".into()))
                        } else {
                            let f = st.files.entry(k).or_default();
                            if m.starts_with("fs_write") {
                                f.clear();
                            }
                            f.extend_from_slice(file_data(a1));
                            unit()
                        }
                    }
                    "fs_create_dir_all" => {
                        let mut acc = String::new();
                        let mut bad = false;
                        for part in k.split('/').filter(|x| !x.is_empty()) {
                            if !acc.is_empty() {
                                acc.push('/');
                            }
                            acc.push_str(part);
                            if st.files.contains_key(&acc) {
                                bad = true;
                                break;
                            }
                            st.dirs.insert(acc.clone());
                        }
                        if bad {
                            fs_err("FsExists", &p, None)
                        } else {
                            unit()
                        }
                    }
                    "fs_remove_file" => match st.files.remove(&k) {
                        Some(_) => unit(),
                        None => fs_err("FsNotFound", &p, None),
                    },
                    _ => match t2 {
                        Some(Target::Fake(_, to)) => {
                            if !parent_ok(st, &to) {
                                fs_err("FsNotFound", &str_of(a1), None)
                            } else {
                                match st.files.remove(&k) {
                                    Some(b) => {
                                        st.files.insert(to, b);
                                        unit()
                                    }
                                    None => fs_err("FsNotFound", &p, None),
                                }
                            }
                        }
                        _ => fs_err("FsOther", &p, Some("internal error: rename".into())),
                    },
                }
            }
        })
    }

    pub(super) fn std_builtin_mut(&mut self, m: &str, place: &Place<'a>, args: &[Value<'a>], span: Span) -> Option<R<'a, Value<'a>>> {
        if !matches!(m, "map_update" | "map_merge" | "set_insert" | "set_remove") && !m.starts_with("list_") {
            return None;
        }
        if m == "list_sort_by" || m == "list_sort" && self.order_keys {
            // Finding the keys runs the program's code, which can panic: the list changes after it.
            let old = match nav(&self.env[place.slot].1, &place.path) {
                Ok(v) => v.clone(),
                Err(e) => return Some(self.panic(span, e)),
            };
            let new = match self.builtin(if m == "list_sort" { "sorted" } else { "sorted_by" }, old, args.to_vec(), span) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            if let Ok(at) = nav_mut(&mut self.env[place.slot].1, &place.path) {
                *at = new;
            }
            return Some(Ok(Value::Unit));
        }
        let a0 = args.first().cloned().unwrap_or(Value::Unit);
        let a1 = args.get(1).cloned().unwrap_or(Value::Unit);
        let key = match m {
            "map_update" | "set_insert" | "set_remove" => match self.key(a0.clone(), span) {
                Ok(k) => k,
                Err(e) => return Some(Err(e)),
            },
            _ => Key(Value::Unit, None),
        };
        if m == "map_update" {
            let old = match nav_mut(&mut self.env[place.slot].1, &place.path) {
                Ok(Value::Map(mp)) => mp.get(&key).cloned().unwrap_or(a1),
                _ => return Some(self.panic(span, "internal error: bad map_update")),
            };
            let f = args.get(2).cloned().unwrap_or(Value::Unit);
            let nv = match self.call_value(&f, vec![old], span) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            if let Ok(Value::Map(mp)) = nav_mut(&mut self.env[place.slot].1, &place.path) {
                Rc::make_mut(mp).insert(key, nv);
            }
            return Some(Ok(Value::Unit));
        }
        let res: Result<Value<'a>, String> = match (m, nav_mut(&mut self.env[place.slot].1, &place.path)) {
            ("list_insert", Ok(Value::List(l))) => {
                let (i, n) = (int(&a0), l.len() as i64);
                if i < 0 || i > n {
                    Err(format!("insert index {i} is out of range for length {n}"))
                } else {
                    Rc::make_mut(l).insert(i as usize, a1);
                    Ok(Value::Unit)
                }
            }
            ("list_sort" | "list_reverse" | "list_dedup" | "list_append", Ok(Value::List(l))) => {
                let l = Rc::make_mut(l);
                match m {
                    "list_sort" => l.sort_by(cmp_values),
                    "list_reverse" => l.reverse(),
                    "list_dedup" => l.dedup_by(|x, kept| values_eq(kept, x)),
                    _ => l.extend(list_of(&a0).iter().cloned()),
                }
                Ok(Value::Unit)
            }
            ("map_merge", Ok(Value::Map(mp))) => {
                if let Value::Map(o) = &a0 {
                    let mp = Rc::make_mut(mp);
                    for (k, v) in o.iter() {
                        mp.insert(k.clone(), v.clone());
                    }
                }
                Ok(Value::Unit)
            }
            ("list_remove", Ok(Value::List(l))) => {
                let (i, n) = (int(&a0), l.len() as i64);
                if i < 0 || i >= n {
                    Err(format!("remove index {i} is out of range for length {n}"))
                } else {
                    Ok(Rc::make_mut(l).remove(i as usize))
                }
            }
            ("set_insert", Ok(Value::Map(mp))) => Ok(Value::Bool(Rc::make_mut(mp).insert(key, Value::Unit).is_none())),
            ("set_remove", Ok(Value::Map(mp))) => Ok(Value::Bool(Rc::make_mut(mp).remove(&key).is_some())),
            (_, Err(e)) => Err(e),
            _ => Err(format!("internal error: bad mutating method `{m}`")),
        };
        Some(match res {
            Ok(v) => Ok(v),
            Err(msg) => self.panic(span, msg),
        })
    }
}

fn std_map<'a>(m: &str, mp: &Rc<BTreeMap<Key<'a>, Value<'a>>>, a0: &Value<'a>, key: &Key<'a>, a1: &Value<'a>) -> Option<Value<'a>> {
    let other = || match a0 {
        Value::Map(o) => o.clone(),
        _ => Rc::new(BTreeMap::new()),
    };
    let keys = |it: Vec<&Key<'a>>| {
        let mut out = BTreeMap::new();
        for k in it {
            // Of two equal keys the first stays, which `collect` does not promise.
            out.entry(k.clone()).or_insert(Value::Unit);
        }
        Value::Map(Rc::new(out))
    };
    Some(match m {
        "map_get_or" => return Some(mp.get(key).cloned().unwrap_or_else(|| a1.clone())),
        "map_merged" => {
            let mut out = (**mp).clone();
            for (k, v) in other().iter() {
                out.insert(k.clone(), v.clone());
            }
            Value::Map(Rc::new(out))
        }
        "set_contains" => Value::Bool(mp.contains_key(key)),
        "set_len" => Value::Int(mp.len() as i64),
        "set_is_empty" => Value::Bool(mp.is_empty()),
        "set_to_list" => mk(mp.keys().map(|k| k.0.clone()).collect()),
        "set_union" => {
            let o = other();
            keys(mp.keys().chain(o.keys()).collect())
        }
        "set_intersection" => {
            let o = other();
            keys(mp.keys().filter(|k| o.contains_key(k)).collect())
        }
        "set_difference" => {
            let o = other();
            keys(mp.keys().filter(|k| !o.contains_key(k)).collect())
        }
        "set_is_subset" => {
            let o = other();
            Value::Bool(mp.keys().all(|k| o.contains_key(k)))
        }
        _ => return None,
    })
}
