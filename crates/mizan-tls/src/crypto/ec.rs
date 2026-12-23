//! NIST P-256 and P-384 (FIPS 186-4, SEC 2): ECDH and ECDSA.
//!
//! Points use projective coordinates and the complete addition formulas of Renes, Costello and
//! Batina (2016, algorithm 4, a = -3), which have no special cases, so doubling is also an
//! addition. Scalar multiplication uses a fixed 4-bit window and selects table entries by
//! scanning the whole table, so its timing does not depend on the scalar.
use super::field::{self, Field, Limbs};
use super::sha2::{hkdf_expand, hkdf_extract, HashAlg};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveId {
    P256,
    P384,
}

pub struct Curve<const N: usize> {
    pub fp: Field<N>,
    pub fn_: Field<N>,
    /// b in Montgomery form.
    b: Limbs<N>,
    g: Point<N>,
    pub n: Limbs<N>,
}

#[derive(Clone, Copy, Debug)]
pub struct Point<const N: usize> {
    x: Limbs<N>,
    y: Limbs<N>,
    z: Limbs<N>,
}

fn hex_limbs<const N: usize>(h: &str) -> Limbs<N> {
    let b: Vec<u8> = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).expect("hex")).collect();
    field::from_be(&b)
}

pub fn p256() -> &'static Curve<4> {
    static C: OnceLock<Curve<4>> = OnceLock::new();
    C.get_or_init(|| {
        Curve::new(
            "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
            "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
            "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
            "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
            "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
        )
    })
}

pub fn p384() -> &'static Curve<6> {
    static C: OnceLock<Curve<6>> = OnceLock::new();
    C.get_or_init(|| {
        Curve::new(
            "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
            "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
            "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
            "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
            "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
        )
    })
}

impl<const N: usize> Curve<N> {
    fn new(p: &str, n: &str, b: &str, gx: &str, gy: &str) -> Curve<N> {
        let fp = Field::new(hex_limbs(p));
        let nl = hex_limbs(n);
        let fn_ = Field::new(nl);
        let b = fp.to_mont(&hex_limbs(b));
        let g = Point { x: fp.to_mont(&hex_limbs(gx)), y: fp.to_mont(&hex_limbs(gy)), z: fp.one };
        Curve { fp, fn_, b, g, n: nl }
    }

    pub fn bytes(&self) -> usize {
        8 * N
    }

    fn infinity(&self) -> Point<N> {
        Point { x: [0; N], y: self.fp.one, z: [0; N] }
    }

    /// Complete addition (RCB 2016, algorithm 4).
    fn add(&self, p: &Point<N>, q: &Point<N>) -> Point<N> {
        let f = &self.fp;
        let (x1, y1, z1) = (&p.x, &p.y, &p.z);
        let (x2, y2, z2) = (&q.x, &q.y, &q.z);
        let mut t0 = f.mul(x1, x2);
        let mut t1 = f.mul(y1, y2);
        let mut t2 = f.mul(z1, z2);
        let mut t3 = f.add(x1, y1);
        let mut t4 = f.add(x2, y2);
        t3 = f.mul(&t3, &t4);
        t4 = f.add(&t0, &t1);
        t3 = f.sub(&t3, &t4);
        t4 = f.add(y1, z1);
        let mut x3 = f.add(y2, z2);
        t4 = f.mul(&t4, &x3);
        x3 = f.add(&t1, &t2);
        t4 = f.sub(&t4, &x3);
        x3 = f.add(x1, z1);
        let mut y3 = f.add(x2, z2);
        x3 = f.mul(&x3, &y3);
        y3 = f.add(&t0, &t2);
        y3 = f.sub(&x3, &y3);
        let mut z3 = f.mul(&self.b, &t2);
        x3 = f.sub(&y3, &z3);
        z3 = f.add(&x3, &x3);
        x3 = f.add(&x3, &z3);
        z3 = f.sub(&t1, &x3);
        x3 = f.add(&t1, &x3);
        y3 = f.mul(&self.b, &y3);
        t1 = f.add(&t2, &t2);
        t2 = f.add(&t1, &t2);
        y3 = f.sub(&y3, &t2);
        y3 = f.sub(&y3, &t0);
        t1 = f.add(&y3, &y3);
        y3 = f.add(&t1, &y3);
        t1 = f.add(&t0, &t0);
        t0 = f.add(&t1, &t0);
        t0 = f.sub(&t0, &t2);
        t1 = f.mul(&t4, &y3);
        t2 = f.mul(&t0, &y3);
        y3 = f.mul(&x3, &z3);
        y3 = f.add(&y3, &t2);
        x3 = f.mul(&t3, &x3);
        x3 = f.sub(&x3, &t1);
        z3 = f.mul(&t4, &z3);
        t1 = f.mul(&t3, &t0);
        z3 = f.add(&z3, &t1);
        Point { x: x3, y: y3, z: z3 }
    }

    /// `k * p` for a big-endian scalar `k` (any length up to 8N bytes), in constant time.
    fn mul(&self, k: &[u8], p: &Point<N>) -> Point<N> {
        let mut table = [self.infinity(); 16];
        for i in 1..16 {
            table[i] = self.add(&table[i - 1], p);
        }
        let mut q = self.infinity();
        for byte in k {
            for half in [byte >> 4, byte & 15] {
                for _ in 0..4 {
                    q = self.add(&q, &q);
                }
                let mut sel = self.infinity();
                for (i, t) in table.iter().enumerate() {
                    let m = 0u64.wrapping_sub(u64::from(i as u8 == half));
                    sel.x = field::select(&sel.x, &t.x, m);
                    sel.y = field::select(&sel.y, &t.y, m);
                    sel.z = field::select(&sel.z, &t.z, m);
                }
                q = self.add(&q, &sel);
            }
        }
        q
    }

    /// Affine x and y (plain form), or `None` for the point at infinity.
    fn affine(&self, p: &Point<N>) -> Option<(Limbs<N>, Limbs<N>)> {
        if field::is_zero(&p.z) == 1 {
            return None;
        }
        let zi = self.fp.inv(&p.z);
        Some((self.fp.from_mont(&self.fp.mul(&p.x, &zi)), self.fp.from_mont(&self.fp.mul(&p.y, &zi))))
    }

    /// Decode an uncompressed point `04 || x || y`, checking that it is on the curve.
    pub fn decode(&self, b: &[u8]) -> Option<Point<N>> {
        let n = 8 * N;
        if b.len() != 1 + 2 * n || b[0] != 4 {
            return None;
        }
        let x: Limbs<N> = field::from_be(&b[1..1 + n]);
        let y: Limbs<N> = field::from_be(&b[1 + n..]);
        if !field::lt(&x, &self.fp.p) || !field::lt(&y, &self.fp.p) {
            return None;
        }
        let f = &self.fp;
        let (xm, ym) = (f.to_mont(&x), f.to_mont(&y));
        // y^2 = x^3 - 3x + b
        let lhs = f.sqr(&ym);
        let x3 = f.mul(&f.sqr(&xm), &xm);
        let three_x = f.add(&f.add(&xm, &xm), &xm);
        let rhs = f.add(&f.sub(&x3, &three_x), &self.b);
        if lhs != rhs {
            return None;
        }
        Some(Point { x: xm, y: ym, z: f.one })
    }

    pub fn encode(&self, p: &Point<N>) -> Option<Vec<u8>> {
        let (x, y) = self.affine(p)?;
        let mut out = vec![4u8];
        out.extend(field::to_be(&x));
        out.extend(field::to_be(&y));
        Some(out)
    }

    /// A uniformly random scalar in [1, n - 1].
    pub fn random_scalar(&self) -> Vec<u8> {
        loop {
            let b = super::random::bytes(8 * N);
            let k: Limbs<N> = field::from_be(&b);
            if field::is_zero(&k) == 0 && field::lt(&k, &self.n) {
                return b;
            }
        }
    }

    /// The public point `d * G`, encoded.
    pub fn public_key(&self, d: &[u8]) -> Vec<u8> {
        self.encode(&self.mul(d, &self.g)).expect("d is in [1, n - 1]")
    }

    /// ECDH: the x coordinate of `d * peer`, or `None` if `peer` is not a valid point.
    pub fn ecdh(&self, d: &[u8], peer: &[u8]) -> Option<Vec<u8>> {
        let q = self.decode(peer)?;
        let (x, _) = self.affine(&self.mul(d, &q))?;
        Some(field::to_be(&x))
    }

    /// The hash, truncated to the bit length of n (a multiple of 8 for these curves), mod n.
    fn hash_scalar(&self, h: &[u8]) -> Limbs<N> {
        let n = 8 * N;
        let mut b = vec![0u8; n];
        if h.len() >= n {
            b.copy_from_slice(&h[..n]);
        } else {
            b[n - h.len()..].copy_from_slice(h);
        }
        self.fn_.reduce(&field::from_be(&b))
    }

    /// Verify an ECDSA signature (`r`, `s` as big-endian integers) over the message hash `h`.
    pub fn verify(&self, public: &[u8], h: &[u8], r: &[u8], s: &[u8]) -> bool {
        let Some(q) = self.decode(public) else { return false };
        let n = 8 * N;
        if r.len() > n || s.len() > n {
            return false;
        }
        let pad = |x: &[u8]| {
            let mut b = vec![0u8; n];
            b[n - x.len()..].copy_from_slice(x);
            field::from_be::<N>(&b)
        };
        let (r, s) = (pad(r), pad(s));
        if field::is_zero(&r) == 1 || field::is_zero(&s) == 1 || !field::lt(&r, &self.n) || !field::lt(&s, &self.n) {
            return false;
        }
        let f = &self.fn_;
        let e = self.hash_scalar(h);
        let w = f.inv(&f.to_mont(&s));
        let u1 = f.from_mont(&f.mul(&f.to_mont(&e), &w));
        let u2 = f.from_mont(&f.mul(&f.to_mont(&r), &w));
        let pt = self.add(&self.mul(&field::to_be(&u1), &self.g), &self.mul(&field::to_be(&u2), &q));
        let Some((x, _)) = self.affine(&pt) else { return false };
        self.fn_.reduce(&x) == r
    }

    /// Sign the hash `h` with the private scalar `d`. The nonce is derived from `d`, `h` and
    /// fresh randomness (hedged), so a weak random source alone does not reveal the key.
    pub fn sign(&self, d: &[u8], h: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let f = &self.fn_;
        let dl: Limbs<N> = field::from_be(d);
        let e = self.hash_scalar(h);
        loop {
            let prk = hkdf_extract(HashAlg::Sha512, &super::random::bytes(32), &[d, h].concat());
            let wide = hkdf_expand(HashAlg::Sha512, &prk, b"mizan ecdsa nonce", 16 * N);
            let hi: Limbs<N> = field::from_be(&wide[..8 * N]);
            let lo: Limbs<N> = field::from_be(&wide[8 * N..]);
            // hi * R + lo mod n.
            let k = f.add(&f.to_mont(&hi), &f.reduce(&lo));
            if field::is_zero(&k) == 1 {
                continue;
            }
            let Some((x, _)) = self.affine(&self.mul(&field::to_be(&k), &self.g)) else { continue };
            let r = f.reduce(&x);
            if field::is_zero(&r) == 1 {
                continue;
            }
            // s = k^-1 (e + r d)
            let km = f.to_mont(&k);
            let rd = f.mul(&f.to_mont(&r), &f.to_mont(&dl));
            let sum = f.add(&f.to_mont(&e), &rd);
            let s = f.from_mont(&f.mul(&f.inv(&km), &sum));
            if field::is_zero(&s) == 1 {
                continue;
            }
            return (field::to_be(&r), field::to_be(&s));
        }
    }

    pub fn order(&self) -> &Limbs<N> {
        &self.n
    }
}

/// Dispatch on the curve.
pub fn verify(curve: CurveId, public: &[u8], h: &[u8], r: &[u8], s: &[u8]) -> bool {
    match curve {
        CurveId::P256 => p256().verify(public, h, r, s),
        CurveId::P384 => p384().verify(public, h, r, s),
    }
}
