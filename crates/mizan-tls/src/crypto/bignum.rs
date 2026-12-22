//! Fixed-size big integers modulo an odd modulus, for RSA. Montgomery multiplication runs in
//! constant time for secret operands; the modulus is public.

#[inline]
fn mac(t: u64, a: u64, b: u64, c: u64) -> (u64, u64) {
    let s = u128::from(t) + u128::from(a) * u128::from(b) + u128::from(c);
    (s as u64, (s >> 64) as u64)
}

/// Big-endian bytes to `len` little-endian limbs (`None` if the value does not fit).
pub fn limbs(b: &[u8], len: usize) -> Option<Vec<u64>> {
    let b = &b[b.iter().position(|x| *x != 0).unwrap_or(b.len())..];
    if b.len() > 8 * len {
        return None;
    }
    let mut r = vec![0u64; len];
    for (i, byte) in b.iter().rev().enumerate() {
        r[i / 8] |= u64::from(*byte) << (8 * (i % 8));
    }
    Some(r)
}

/// Limbs to `len` big-endian bytes (`None` if the value does not fit).
pub fn bytes(a: &[u64], len: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; len];
    for (i, l) in a.iter().enumerate() {
        for j in 0..8 {
            let v = (l >> (8 * j)) as u8;
            let pos = 8 * i + j;
            if pos < len {
                out[len - 1 - pos] = v;
            } else if v != 0 {
                return None;
            }
        }
    }
    Some(out)
}

fn sub(a: &[u64], b: &[u64]) -> (Vec<u64>, u64) {
    let mut r = vec![0u64; a.len()];
    let mut borrow = 0u64;
    for i in 0..a.len() {
        let d = u128::from(a[i]).wrapping_sub(u128::from(b[i])).wrapping_sub(u128::from(borrow));
        r[i] = d as u64;
        borrow = ((d >> 64) as u64) & 1;
    }
    (r, borrow)
}

fn select(a: &[u64], b: &[u64], mask: u64) -> Vec<u64> {
    a.iter().zip(b).map(|(x, y)| (x & !mask) | (y & mask)).collect()
}

/// `a < b` for equal-length limb vectors (variable time).
pub fn lt(a: &[u64], b: &[u64]) -> bool {
    sub(a, b).1 == 1
}

pub fn bit_len(a: &[u64]) -> usize {
    for i in (0..a.len()).rev() {
        if a[i] != 0 {
            return 64 * i + 64 - a[i].leading_zeros() as usize;
        }
    }
    0
}

pub struct Modulus {
    pub n: Vec<u64>,
    n0: u64,
    r2: Vec<u64>,
    one: Vec<u64>,
}

impl Modulus {
    /// `n` must be odd and greater than one.
    pub fn new(n: Vec<u64>) -> Option<Modulus> {
        if n.is_empty() || n[0] & 1 == 0 || bit_len(&n) < 2 {
            return None;
        }
        let mut inv = 1u64;
        for _ in 0..7 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(n[0].wrapping_mul(inv)));
        }
        let mut m = Modulus { n0: inv.wrapping_neg(), r2: Vec::new(), one: Vec::new(), n };
        let len = m.n.len();
        let mut x = vec![0u64; len];
        x[0] = 1;
        for _ in 0..64 * len {
            x = m.add(&x, &x);
        }
        m.one = x.clone();
        for _ in 0..64 * len {
            x = m.add(&x, &x);
        }
        m.r2 = x;
        Some(m)
    }

    fn add(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let mut s = vec![0u64; a.len()];
        let mut c = 0u64;
        for i in 0..a.len() {
            let v = u128::from(a[i]) + u128::from(b[i]) + u128::from(c);
            s[i] = v as u64;
            c = (v >> 64) as u64;
        }
        let (d, borrow) = sub(&s, &self.n);
        select(&s, &d, 0u64.wrapping_sub(c | (borrow ^ 1)))
    }

    /// Montgomery product for `a, b < n`.
    pub fn mul(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let l = self.n.len();
        let mut t = vec![0u64; l];
        let mut hi = 0u64;
        for i in 0..l {
            let mut c = 0;
            for j in 0..l {
                let (v, cc) = mac(t[j], a[j], b[i], c);
                t[j] = v;
                c = cc;
            }
            let s = u128::from(hi) + u128::from(c);
            hi = s as u64;
            let top = (s >> 64) as u64;
            let m = t[0].wrapping_mul(self.n0);
            let (_, mut c) = mac(t[0], m, self.n[0], 0);
            for j in 1..l {
                let (v, cc) = mac(t[j], m, self.n[j], c);
                t[j - 1] = v;
                c = cc;
            }
            let s = u128::from(hi) + u128::from(c);
            t[l - 1] = s as u64;
            hi = top + (s >> 64) as u64;
        }
        let (d, borrow) = sub(&t, &self.n);
        select(&t, &d, 0u64.wrapping_sub((hi | (borrow ^ 1)) & 1))
    }

    fn to_mont(&self, a: &[u64]) -> Vec<u64> {
        self.mul(a, &self.r2)
    }

    fn from_mont(&self, a: &[u64]) -> Vec<u64> {
        let mut one = vec![0u64; self.n.len()];
        one[0] = 1;
        self.mul(a, &one)
    }

    /// `base^e mod n` for a public exponent (variable time). `base < n`.
    pub fn pow_public(&self, base: &[u64], e: &[u64]) -> Vec<u64> {
        let b = self.to_mont(base);
        let mut r = self.one.clone();
        for i in (0..bit_len(e)).rev() {
            r = self.mul(&r, &r);
            if (e[i / 64] >> (i % 64)) & 1 == 1 {
                r = self.mul(&r, &b);
            }
        }
        self.from_mont(&r)
    }

    /// `base^d mod n` for a secret exponent: fixed 4-bit windows over all of `d`'s limbs and a
    /// table read by scanning every entry. `base < n`.
    pub fn pow_secret(&self, base: &[u64], d: &[u64]) -> Vec<u64> {
        let l = self.n.len();
        let mut table = vec![self.one.clone(), self.to_mont(base)];
        for i in 2..16 {
            let t = self.mul(&table[i - 1], &table[1]);
            table.push(t);
        }
        let mut r = self.one.clone();
        for i in (0..d.len() * 16).rev() {
            for _ in 0..4 {
                r = self.mul(&r, &r);
            }
            let w = (d[i / 16] >> (4 * (i % 16))) & 15;
            let mut sel = vec![0u64; l];
            for (j, t) in table.iter().enumerate() {
                let m = 0u64.wrapping_sub(u64::from(j as u64 == w));
                sel = select(&sel, t, m);
            }
            r = self.mul(&r, &sel);
        }
        self.from_mont(&r)
    }
}
