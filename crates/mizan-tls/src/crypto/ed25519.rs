//! Ed25519 (RFC 8032, 5.1). Verification is without the cofactor, as OpenSSL does it; it works
//! on public values and is not constant-time. Signing and key derivation take constant time in the
//! private key.
use super::sha2::{HashAlg, Hasher};
use super::x25519::Fe;

/// The order of the base point, `2^252 + 27742317777372353535851937790883648493`.
const L: [u64; 4] = [0x5812_631a_5cf5_d3ed, 0x14de_f9de_a2f7_9cd6, 0, 0x1000_0000_0000_0000];

/// A point in extended coordinates: `x = X/Z`, `y = Y/Z`, `T = XY/Z`.
#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

const ZERO: Fe = Fe([0; 5]);
const ONE: Fe = Fe([1, 0, 0, 0, 0]);
const IDENTITY: Point = Point { x: ZERO, y: ONE, z: ONE, t: ZERO };

fn equal(a: Fe, b: Fe) -> bool {
    a.to_bytes() == b.to_bytes()
}

/// `a` to the power of the little-endian number `e`.
fn pow(a: Fe, e: &[u8; 32]) -> Fe {
    let mut r = ONE;
    for i in (0..256).rev() {
        r = r.square();
        if (e[i / 8] >> (i % 8)) & 1 == 1 {
            r = r.mul(a);
        }
    }
    r
}

fn exponent(low: u8, high: u8) -> [u8; 32] {
    let mut e = [0xff; 32];
    (e[0], e[31]) = (low, high);
    e
}

/// The curve constant `d = -121665/121666`.
fn d() -> Fe {
    ZERO.sub(Fe([121665, 0, 0, 0, 0])).mul(Fe([121666, 0, 0, 0, 0]).invert())
}

fn add(p: &Point, q: &Point, d2: Fe) -> Point {
    let a = p.y.sub(p.x).mul(q.y.sub(q.x));
    let b = p.y.add(p.x).mul(q.y.add(q.x));
    let c = p.t.mul(d2).mul(q.t);
    let zz = p.z.mul(q.z);
    let dd = zz.add(zz);
    let (e, f, g, h) = (b.sub(a), dd.sub(c), dd.add(c), b.add(a));
    Point { x: e.mul(f), y: g.mul(h), t: e.mul(h), z: f.mul(g) }
}

/// `k * p` for a little-endian scalar.
fn times(k: &[u8; 32], p: &Point, d2: Fe) -> Point {
    let mut q = IDENTITY;
    for i in (0..256).rev() {
        q = add(&q, &q, d2);
        if (k[i / 8] >> (i % 8)) & 1 == 1 {
            q = add(&q, p, d2);
        }
    }
    q
}

/// RFC 8032, 5.1.3. A non-canonical encoding is refused.
fn decode(b: &[u8; 32]) -> Option<Point> {
    let sign = b[31] >> 7;
    let y = Fe::from_bytes(b);
    let mut canonical = *b;
    canonical[31] &= 0x7f;
    if y.to_bytes() != canonical {
        return None;
    }
    let yy = y.square();
    let (u, v) = (yy.sub(ONE), d().mul(yy).add(ONE));
    let v3 = v.square().mul(v);
    let v7 = v3.square().mul(v);
    // (p - 5) / 8 = 2^252 - 3
    let mut x = u.mul(v3).mul(pow(u.mul(v7), &exponent(0xfd, 0x0f)));
    let vxx = v.mul(x.square());
    if !equal(vxx, u) {
        if !equal(vxx, ZERO.sub(u)) {
            return None;
        }
        // sqrt(-1) = 2^((p - 1) / 4), and (p - 1) / 4 = 2^253 - 5
        x = x.mul(pow(Fe([2, 0, 0, 0, 0]), &exponent(0xfb, 0x1f)));
    }
    if equal(x, ZERO) && sign == 1 {
        return None;
    }
    if x.to_bytes()[0] & 1 != sign {
        x = ZERO.sub(x);
    }
    Some(Point { x, y, z: ONE, t: x.mul(y) })
}

fn encode(p: &Point) -> [u8; 32] {
    let zi = p.z.invert();
    let mut out = p.y.mul(zi).to_bytes();
    out[31] |= (p.x.mul(zi).to_bytes()[0] & 1) << 7;
    out
}

fn limbs(b: &[u8]) -> [u64; 4] {
    std::array::from_fn(|i| u64::from_le_bytes(b[8 * i..8 * i + 8].try_into().expect("8 bytes")))
}

fn below_l(x: &[u64; 4]) -> bool {
    (0..4).rev().find(|&i| x[i] != L[i]).is_some_and(|i| x[i] < L[i])
}

/// The 512-bit little-endian number `h`, modulo `L`, by long division.
fn mod_l(h: &[u8]) -> [u8; 32] {
    let mut r = [0u64; 4];
    for i in (0..8 * h.len()).rev() {
        // r < L < 2^253, so doubling stays within 256 bits.
        let mut carry = u64::from((h[i / 8] >> (i % 8)) & 1);
        for w in r.iter_mut() {
            (*w, carry) = ((*w << 1) | carry, *w >> 63);
        }
        // Subtract L, and keep the difference unless that borrowed; without a branch, since
        // signing reduces secret numbers.
        let mut less = [0u64; 4];
        let mut borrow = 0u64;
        for i in 0..4 {
            let (a, b1) = r[i].overflowing_sub(L[i]);
            let (a, b2) = a.overflowing_sub(borrow);
            (less[i], borrow) = (a, u64::from(b1) | u64::from(b2));
        }
        let keep = 0u64.wrapping_sub(std::hint::black_box(borrow));
        for (w, l) in r.iter_mut().zip(less) {
            *w = (*w & keep) | (l & !keep);
        }
    }
    let mut out = [0u8; 32];
    for (c, w) in out.as_chunks_mut::<8>().0.iter_mut().zip(r) {
        c.copy_from_slice(&w.to_le_bytes());
    }
    out
}

/// The base point has y = 4/5 and an even x.
fn base() -> Point {
    let mut b = [0x66u8; 32];
    b[0] = 0x58;
    decode(&b).expect("the base point")
}

/// `k * p` in a time that does not depend on `k`: the addition formulas are complete, so it is
/// made for every bit and the result chosen by a mask.
fn times_secret(k: &[u8; 32], p: &Point, d2: Fe) -> Point {
    let mut q = IDENTITY;
    for i in (0..256).rev() {
        q = add(&q, &q, d2);
        let sum = add(&q, p, d2);
        let m = 0u64.wrapping_sub(std::hint::black_box(u64::from((k[i / 8] >> (i % 8)) & 1)));
        let pick = |a: Fe, b: Fe| Fe(std::array::from_fn(|j| (a.0[j] & !m) | (b.0[j] & m)));
        q = Point { x: pick(q.x, sum.x), y: pick(q.y, sum.y), z: pick(q.z, sum.z), t: pick(q.t, sum.t) };
    }
    q
}

fn sha512(parts: &[&[u8]]) -> Vec<u8> {
    let mut h = Hasher::new(HashAlg::Sha512);
    for p in parts {
        h.update(p);
    }
    h.finish()
}

/// The private scalar and the nonce prefix of the seed (RFC 8032, 5.1.5).
fn expand(seed: &[u8; 32]) -> ([u8; 32], Vec<u8>) {
    let h = sha512(&[seed]);
    let mut a: [u8; 32] = h[..32].try_into().expect("32 bytes");
    a[0] &= 248;
    a[31] &= 127;
    a[31] |= 64;
    (a, h[32..].to_vec())
}

/// The public key of the private key `seed`.
pub fn public(seed: &[u8; 32]) -> [u8; 32] {
    encode(&times_secret(&expand(seed).0, &base(), d().add(d())))
}

/// RFC 8032, 5.1.6.
pub fn sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let (a, prefix) = expand(seed);
    let d2 = d().add(d());
    let r = mod_l(&sha512(&[&prefix, msg]));
    let point = encode(&times_secret(&r, &base(), d2));
    let k = mod_l(&sha512(&[&point, &public(seed), msg]));
    // r + k * a as a 512-bit number, then modulo L.
    let (k, a, r) = (limbs(&k), limbs(&a), limbs(&r));
    let mut wide = [0u64; 8];
    for i in 0..4 {
        let mut carry = 0u128;
        for j in 0..4 {
            let v = u128::from(k[i]) * u128::from(a[j]) + u128::from(wide[i + j]) + carry;
            wide[i + j] = v as u64;
            carry = v >> 64;
        }
        wide[i + 4] = carry as u64;
    }
    let mut carry = 0u128;
    for (i, w) in wide.iter_mut().enumerate() {
        let v = u128::from(*w) + u128::from(r.get(i).copied().unwrap_or(0)) + carry;
        *w = v as u64;
        carry = v >> 64;
    }
    let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut out = [0u8; 64];
    out[..32].copy_from_slice(&point);
    out[32..].copy_from_slice(&mod_l(&bytes));
    out
}

/// Is `public` a point of the curve that is not of small order?
pub fn valid_key(public: &[u8]) -> bool {
    let Some(a) = <&[u8; 32]>::try_from(public).ok().and_then(decode) else { return false };
    let d2 = d().add(d());
    let mut p = a;
    for _ in 0..3 {
        p = add(&p, &p, d2);
    }
    !(equal(p.x, ZERO) && equal(p.y, p.z))
}

/// Is `sig` the signature of `msg` under `public`?
pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    if !valid_key(public) || sig.len() != 64 {
        return false;
    }
    let Some(mut a) = <&[u8; 32]>::try_from(public).ok().and_then(decode) else { return false };
    let (r, s) = sig.split_at(32);
    let s: [u8; 32] = s.try_into().expect("32 bytes");
    if !below_l(&limbs(&s)) {
        return false;
    }
    let mut h = Hasher::new(HashAlg::Sha512);
    h.update(r);
    h.update(public);
    h.update(msg);
    let k = mod_l(&h.finish());
    let d2 = d().add(d());
    let base = base();
    (a.x, a.t) = (ZERO.sub(a.x), ZERO.sub(a.t));
    let got = add(&times(&s, &base, d2), &times(&k, &a, d2), d2);
    encode(&got)[..] == *r
}
