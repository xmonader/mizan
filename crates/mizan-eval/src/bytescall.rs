//! Built-ins of `Bytes` (docs/stdlib.md, "Bytes"): a `Bytes` value is a list of `UInt8` at run
//! time, so the list built-ins (`len`, `list_slice`, `concat`) serve it too; these are the rest.
use super::*;
use crate::digest;

/// The bytes of a `Bytes` (or `List[UInt8]`) value.
pub(super) fn bytes_of(v: &Value) -> Vec<u8> {
    match v {
        Value::List(l) => l
            .iter()
            .map(|x| match x {
                Value::Sized(_, b) | Value::Int(b) => *b as u8,
                _ => 0,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) fn mk_bytes<'a>(b: &[u8]) -> Value<'a> {
    Value::List(Rc::new(b.iter().map(|x| Value::Sized(IntKind::U8, i64::from(*x))).collect()))
}

impl<'a> Interp<'a> {
    pub(super) fn bytes_method(&mut self, m: &str, recv: &Value<'a>, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<'a, Option<Value<'a>>> {
        let b = bytes_of(recv);
        Ok(Some(match m {
            "bytes_get" => {
                let i = int(a0);
                if i >= 0 && (i as usize) < b.len() {
                    some(Value::Sized(IntKind::U8, i64::from(b[i as usize])))
                } else {
                    none()
                }
            }
            "bytes_starts_with" => Value::Bool(b.starts_with(&bytes_of(a0))),
            "bytes_ends_with" => Value::Bool(b.ends_with(&bytes_of(a0))),
            "bytes_find" => {
                let s = bytes_of(a0);
                match (0..=b.len().saturating_sub(s.len())).find(|&i| b.len() >= s.len() && b[i..i + s.len()] == s[..]) {
                    Some(i) => some(Value::Int(i as i64)),
                    None => none(),
                }
            }
            "bytes_to_list" => recv.clone(),
            "bytes_to_ints" => Value::List(Rc::new(b.iter().map(|x| Value::Int(i64::from(*x))).collect())),
            "bytes_to_hex" => string(digest::to_hex(&b)),
            "bytes_to_base64" => string(digest::to_base64(&b, false)),
            "bytes_to_base64_url" => string(digest::to_base64(&b, true)),
            "bytes_to_text_lossy" => string(String::from_utf8_lossy(&b).into_owned()),
            "bytes_to_text" => match digest::utf8_error(&b) {
                None => ok(string(String::from_utf8(b).unwrap_or_default())),
                Some(at) => err(string(format!("invalid UTF-8 at byte {at}"))),
            },
            "bytes_digest" => {
                let alg = str_of(a0);
                match digest::digest(&alg, &b) {
                    Some(d) => mk_bytes(&d),
                    None => return self.panic(span, format!("unknown digest `{alg}` (sha1, sha256, sha384, sha512, md5)")),
                }
            }
            "bytes_hmac" => {
                let alg = str_of(a0);
                match digest::hmac(&alg, &bytes_of(a1), &b) {
                    Some(d) => mk_bytes(&d),
                    None => return self.panic(span, format!("unknown digest `{alg}` (sha1, sha256, sha384, sha512, md5)")),
                }
            }
            "bytes_crc32" => Value::Int(i64::from(digest::crc32(&b))),
            "bytes_adler32" => Value::Int(i64::from(digest::adler32(&b))),
            "bytes_fnv1a64" => Value::Sized(IntKind::U64, digest::fnv1a64(&b) as i64),
            "bytes_ct_eq" => Value::Bool(digest::ct_eq(&b, &bytes_of(a0))),
            _ => return Ok(None),
        }))
    }

    pub(super) fn bytes_static(&mut self, m: &str, a0: &Value<'a>, span: Span) -> R<'a, Option<Value<'a>>> {
        let res = |r: Result<Vec<u8>, String>| match r {
            Ok(b) => ok(mk_bytes(&b)),
            Err(e) => err(string(e)),
        };
        Ok(Some(match m {
            "bytes_empty" => mk_bytes(&[]),
            "bytes_from_ints" => {
                let mut out = Vec::new();
                for x in list_of(a0).iter() {
                    let n = int(x);
                    if !(0..=255).contains(&n) {
                        return self.panic(span, format!("byte {n} is out of range 0..=255"));
                    }
                    out.push(n as u8);
                }
                mk_bytes(&out)
            }
            "bytes_from_hex" => res(digest::from_hex(&str_of(a0))),
            "bytes_from_base64" => res(digest::from_base64(&str_of(a0), false)),
            "bytes_from_base64_url" => res(digest::from_base64(&str_of(a0), true)),
            _ => return Ok(None),
        }))
    }
}
