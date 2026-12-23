//! Byte encodings and digests behind `Bytes` and `std.hash` / `std.crypto` (docs/stdlib.md):
//! hex, base64, SHA-1, MD5, CRC-32, Adler-32 and FNV-1a here; the SHA-2 family, HMAC's building
//! blocks and constant-time comparison come from `mizan-tls`. The C runtime (`bytes.c`) has the
//! same algorithms; the differential tests compare the two.
use mizan_tls::crypto::sha2::HashAlg;

/// A digest by name: `sha1`, `sha256`, `sha384`, `sha512`, `md5`. Returns the output and the block size.
pub fn digest(alg: &str, data: &[u8]) -> Option<Vec<u8>> {
    Some(match alg {
        "sha256" => HashAlg::Sha256.hash(data),
        "sha384" => HashAlg::Sha384.hash(data),
        "sha512" => HashAlg::Sha512.hash(data),
        "sha1" => sha1(data).to_vec(),
        "md5" => md5(data).to_vec(),
        _ => return None,
    })
}

fn block(alg: &str) -> usize {
    match alg {
        "sha384" | "sha512" => 128,
        _ => 64,
    }
}

/// HMAC (RFC 2104) with any of the digests.
pub fn hmac(alg: &str, key: &[u8], msg: &[u8]) -> Option<Vec<u8>> {
    let bl = block(alg);
    let mut k = if key.len() > bl { digest(alg, key)? } else { key.to_vec() };
    k.resize(bl, 0);
    let mut inner: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    inner.extend_from_slice(msg);
    let ih = digest(alg, &inner)?;
    let mut outer: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&ih);
    digest(alg, &outer)
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    mizan_tls::crypto::ct::eq(a, b)
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
        21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let mut h: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = (0..16).map(|i| u32::from_le_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]])).collect();
        let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f2 = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f2.rotate_left(S[i]));
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, x) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&x.to_le_bytes());
    }
    out
}

/// CRC-32 (IEEE 802.3, the zlib and gzip one).
pub fn crc32(data: &[u8]) -> u32 {
    let mut c: u32 = 0xFFFF_FFFF;
    for b in data {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for x in chunk {
            a += u32::from(*x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

const HEX: &[u8; 16] = b"0123456789abcdef";

pub fn to_hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(HEX[usize::from(x >> 4)] as char);
        s.push(HEX[usize::from(x & 15)] as char);
    }
    s
}

pub fn from_hex(s: &str) -> Result<Vec<u8>, String> {
    let cs: Vec<char> = s.chars().collect();
    if !cs.len().is_multiple_of(2) {
        return Err("hex text has an odd number of digits".into());
    }
    let mut out = Vec::with_capacity(cs.len() / 2);
    for (i, pair) in cs.chunks(2).enumerate() {
        let mut v = 0u8;
        for (j, c) in pair.iter().enumerate() {
            let d = c.to_digit(16).ok_or_else(|| format!("invalid hex digit `{c}` at character {}", 2 * i + j))?;
            v = v * 16 + d as u8;
        }
        out.push(v);
    }
    Ok(out)
}

fn alphabet(url: bool) -> &'static [u8; 64] {
    if url {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    }
}

/// Base64 (RFC 4648): the standard alphabet with `=` padding, or the URL alphabet without.
pub fn to_base64(b: &[u8], url: bool) -> String {
    let a = alphabet(url);
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for ch in b.chunks(3) {
        let n = (u32::from(ch[0]) << 16) | (u32::from(*ch.get(1).unwrap_or(&0)) << 8) | u32::from(*ch.get(2).unwrap_or(&0));
        let k = ch.len() + 1;
        for i in 0..4 {
            if i < k {
                s.push(a[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else if !url {
                s.push('=');
            }
        }
    }
    s
}

/// Decode base64. The standard form needs padding to a multiple of 4; the URL form takes it or not.
pub fn from_base64(s: &str, url: bool) -> Result<Vec<u8>, String> {
    let a = alphabet(url);
    let cs: Vec<char> = s.chars().collect();
    let mut end = cs.len();
    while end > 0 && cs[end - 1] == '=' {
        end -= 1;
    }
    let pad = cs.len() - end;
    if (!url || pad > 0) && (!cs.len().is_multiple_of(4) || pad > 2) {
        return Err("base64 text has an invalid length".into());
    }
    if end % 4 == 1 {
        return Err("base64 text has an invalid length".into());
    }
    let mut out = Vec::with_capacity(end * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for (i, c) in cs[..end].iter().enumerate() {
        let Some(v) = a.iter().position(|x| char::from(*x) == *c) else {
            return Err(format!("invalid base64 character `{c}` at character {i}"));
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// The offset of the first byte that does not start a valid UTF-8 sequence, if any.
pub fn utf8_error(b: &[u8]) -> Option<usize> {
    std::str::from_utf8(b).err().map(|e| e.valid_up_to())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(to_hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(to_hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(to_hex(&md5(b"The quick brown fox jumps over the lazy dog")), "9e107d9d372bb6826bd81d3542a419d6");
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E60398);
        assert_eq!(to_base64(b"foob", false), "Zm9vYg==");
        assert_eq!(from_base64("Zm9vYg==", false).unwrap(), b"foob");
        assert_eq!(from_base64("Zm9vYg", true).unwrap(), b"foob");
        assert_eq!(to_hex(&hmac("sha256", b"key", b"The quick brown fox jumps over the lazy dog").unwrap()), "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8");
    }
}
