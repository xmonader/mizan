//! The primitives behind `std.crypto` (docs/stdlib.md): the hash compression functions, CRC-32
//! and constant-time comparison. The C runtime has the same ones in
//! `mizan-codegen-c/src/crypto.c`. SHA-2 is the code `mizan-tls` uses.

use super::*;
use mizan_tls::crypto::{ct, sha2};

/// FIPS 180-4, 6.1.2.
fn sha1(h: &mut [u32; 5], block: &[u8]) {
    let mut w = [0u32; 80];
    for (x, c) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *x = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *h;
    for (i, x) in w.iter().enumerate() {
        let (f, k) = match i / 20 {
            0 => ((b & c) | (!b & d), 0x5a82_7999u32),
            1 => (b ^ c ^ d, 0x6ed9_eba1),
            2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6),
        };
        let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*x);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
    }
    for (x, v) in h.iter_mut().zip([a, b, c, d, e]) {
        *x = x.wrapping_add(v);
    }
}

/// Compress the whole blocks of `data` into `state`, the working words in big-endian order.
fn blocks(m: &str, state: &mut [u8], data: &[u8]) -> bool {
    fn words<const N: usize, const W: usize>(state: &[u8]) -> [[u8; W]; N] {
        std::array::from_fn(|i| std::array::from_fn(|j| state[i * W + j]))
    }
    match (m, state.len()) {
        ("crypto_sha1", 20) => {
            let mut h = words::<5, 4>(state).map(u32::from_be_bytes);
            data.as_chunks::<64>().0.iter().for_each(|b| sha1(&mut h, b));
            state.copy_from_slice(h.map(u32::to_be_bytes).as_flattened());
        }
        ("crypto_sha256", 32) => {
            let mut h = words::<8, 4>(state).map(u32::from_be_bytes);
            data.as_chunks::<64>().0.iter().for_each(|b| sha2::compress256(&mut h, b));
            state.copy_from_slice(h.map(u32::to_be_bytes).as_flattened());
        }
        ("crypto_sha512", 64) => {
            let mut h = words::<8, 8>(state).map(u64::from_be_bytes);
            data.as_chunks::<128>().0.iter().for_each(|b| sha2::compress512(&mut h, b));
            state.copy_from_slice(h.map(u64::to_be_bytes).as_flattened());
        }
        _ => return false,
    }
    true
}

/// CRC-32 (reflected polynomial 0xEDB88320), continuing from `crc`.
fn crc32(crc: u32, data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| std::array::from_fn(|i| (0..8).fold(i as u32, |c, _| if c & 1 != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 })));
    !data.iter().fold(!crc, |c, b| (c >> 8) ^ t[((c ^ u32::from(*b)) & 255) as usize])
}

fn raw<'v>(v: &'v Value<'_>) -> &'v [u8] {
    match v {
        Value::Bytes(b) => b,
        _ => &[],
    }
}

impl<'a> Interp<'a> {
    pub(super) fn crypto_method(&mut self, m: &str, b: &[u8], args: &[Value<'a>], span: Span) -> R<Option<Value<'a>>> {
        let unit = Value::Unit;
        let arg = |i: usize| args.get(i).unwrap_or(&unit);
        let a0 = arg(0);
        Ok(Some(match m {
            "crypto_crc32" => Value::Int(i64::from(crc32(int(a0) as u32, b))),
            "crypto_ct_eq" => Value::Bool(ct::eq(b, raw(a0))),
            "crypto_sigverify" => Value::Int(mizan_tls::sigverify::run(int(a0), b, raw(arg(1)), raw(arg(2)))),
            "crypto_run" => match mizan_tls::primitives::run(int(a0), b, raw(arg(1)), raw(arg(2))) {
                Some(out) => some(Value::Bytes(Rc::new(out))),
                None => none(),
            },
            _ => return self.panic(span, format!("internal error: unknown built-in `{m}`")),
        }))
    }

    /// `state.sha256(data, from)` and its siblings.
    pub(super) fn crypto_mut(&mut self, m: &str, place: &Place<'a>, args: Vec<Value<'a>>, span: Span) -> R<Value<'a>> {
        let data = args.first().map(raw).unwrap_or_default();
        let from = args.get(1).map_or(0, |v| int(v) as usize);
        let done = match (self.at_mut(place), data.get(from..)) {
            (Ok(Value::Bytes(state)), Some(rest)) => blocks(m, &mut Rc::make_mut(state)[..], rest),
            _ => false,
        };
        if done {
            Ok(Value::Unit)
        } else {
            self.panic(span, format!("internal error: bad call of `{m}`"))
        }
    }
}
