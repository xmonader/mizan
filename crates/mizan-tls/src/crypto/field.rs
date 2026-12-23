//! Montgomery arithmetic modulo an odd N-limb modulus, in constant time for secret operands
//! (the modulus is public). Used for the P-256 and P-384 base and scalar fields.

pub type Limbs<const N: usize> = [u64; N];

#[inline]
fn adc(a: u64, b: u64, c: u64) -> (u64, u64) {
    let s = u128::from(a) + u128::from(b) + u128::from(c);
    (s as u64, (s >> 64) as u64)
}

#[inline]
fn sbb(a: u64, b: u64, borrow: u64) -> (u64, u64) {
    let d = u128::from(a).wrapping_sub(u128::from(b)).wrapping_sub(u128::from(borrow));
    (d as u64, ((d >> 64) as u64) & 1)
}

#[inline]
fn mac(t: u64, a: u64, b: u64, c: u64) -> (u64, u64) {
    let s = u128::from(t) + u128::from(a) * u128::from(b) + u128::from(c);
    (s as u64, (s >> 64) as u64)
}

/// `a - b` and the final borrow.
pub fn sub_raw<const N: usize>(a: &Limbs<N>, b: &Limbs<N>) -> (Limbs<N>, u64) {
    let mut r = [0u64; N];
    let mut borrow = 0;
    for i in 0..N {
        let (d, br) = sbb(a[i], b[i], borrow);
        r[i] = d;
        borrow = br;
    }
    (r, borrow)
}

/// `if mask { b } else { a }` limb by limb.
pub fn select<const N: usize>(a: &Limbs<N>, b: &Limbs<N>, mask: u64) -> Limbs<N> {
    let mut r = [0u64; N];
    for i in 0..N {
        r[i] = (a[i] & !mask) | (b[i] & mask);
    }
    r
}

pub fn is_zero<const N: usize>(a: &Limbs<N>) -> u64 {
    let mut d = 0u64;
    for x in a {
        d |= x;
    }
    // 1 when zero.
    ((d | d.wrapping_neg()) >> 63) ^ 1
}

/// Big-endian bytes (exactly 8N) to limbs.
pub fn from_be<const N: usize>(b: &[u8]) -> Limbs<N> {
    let mut r = [0u64; N];
    for i in 0..N {
        let off = b.len() - 8 * (i + 1);
        r[i] = u64::from_be_bytes(b[off..off + 8].try_into().expect("8 bytes"));
    }
    r
}

pub fn to_be<const N: usize>(a: &Limbs<N>) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 * N);
    for i in (0..N).rev() {
        out.extend_from_slice(&a[i].to_be_bytes());
    }
    out
}

/// `a < b` (variable time; for public values).
pub fn lt<const N: usize>(a: &Limbs<N>, b: &Limbs<N>) -> bool {
    sub_raw(a, b).1 == 1
}

#[derive(Clone, Debug)]
pub struct Field<const N: usize> {
    pub p: Limbs<N>,
    n0: u64,
    r2: Limbs<N>,
    /// R mod p: one in Montgomery form.
    pub one: Limbs<N>,
}

impl<const N: usize> Field<N> {
    pub fn new(p: Limbs<N>) -> Field<N> {
        let mut inv = 1u64;
        for _ in 0..7 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(p[0].wrapping_mul(inv)));
        }
        let mut f = Field { p, n0: inv.wrapping_neg(), r2: [0; N], one: [0; N] };
        let mut x = [0u64; N];
        x[0] = 1;
        for _ in 0..64 * N {
            x = f.add(&x, &x);
        }
        f.one = x;
        for _ in 0..64 * N {
            x = f.add(&x, &x);
        }
        f.r2 = x;
        f
    }

    /// `a + b mod p` for `a, b < p`.
    pub fn add(&self, a: &Limbs<N>, b: &Limbs<N>) -> Limbs<N> {
        let mut s = [0u64; N];
        let mut c = 0;
        for i in 0..N {
            let (v, cc) = adc(a[i], b[i], c);
            s[i] = v;
            c = cc;
        }
        let (d, borrow) = sub_raw(&s, &self.p);
        // Use the difference when the sum carried out or did not borrow.
        let use_d = c | (borrow ^ 1);
        select(&s, &d, 0u64.wrapping_sub(use_d))
    }

    pub fn sub(&self, a: &Limbs<N>, b: &Limbs<N>) -> Limbs<N> {
        let (d, borrow) = sub_raw(a, b);
        let mask = 0u64.wrapping_sub(borrow);
        let mut r = [0u64; N];
        let mut c = 0;
        for i in 0..N {
            let (v, cc) = adc(d[i], self.p[i] & mask, c);
            r[i] = v;
            c = cc;
        }
        r
    }

    /// Montgomery product `a * b / R mod p` for `a < R`, `b < p`.
    pub fn mul(&self, a: &Limbs<N>, b: &Limbs<N>) -> Limbs<N> {
        // `t` holds N limbs; `hi` and `top` are limbs N and N + 1.
        let mut t = [0u64; N];
        let mut hi = 0u64;
        for i in 0..N {
            let mut c = 0;
            for j in 0..N {
                let (v, cc) = mac(t[j], a[j], b[i], c);
                t[j] = v;
                c = cc;
            }
            let (v, top) = adc(hi, c, 0);
            hi = v;
            let m = t[0].wrapping_mul(self.n0);
            let (_, mut c) = mac(t[0], m, self.p[0], 0);
            for j in 1..N {
                let (v, cc) = mac(t[j], m, self.p[j], c);
                t[j - 1] = v;
                c = cc;
            }
            let (v, cc) = adc(hi, c, 0);
            t[N - 1] = v;
            hi = top + cc;
        }
        let (d, borrow) = sub_raw(&t, &self.p);
        let use_d = hi | (borrow ^ 1);
        select(&t, &d, 0u64.wrapping_sub(use_d & 1))
    }

    pub fn sqr(&self, a: &Limbs<N>) -> Limbs<N> {
        self.mul(a, a)
    }

    pub fn to_mont(&self, a: &Limbs<N>) -> Limbs<N> {
        self.mul(a, &self.r2)
    }

    pub fn from_mont(&self, a: &Limbs<N>) -> Limbs<N> {
        let mut one = [0u64; N];
        one[0] = 1;
        self.mul(a, &one)
    }

    /// `a mod p` for any `a < R`.
    pub fn reduce(&self, a: &Limbs<N>) -> Limbs<N> {
        self.from_mont(&self.to_mont(a))
    }

    /// `a^e` in Montgomery form; `e` is public (square-and-multiply on its bits).
    pub fn pow(&self, a: &Limbs<N>, e: &Limbs<N>) -> Limbs<N> {
        let mut r = self.one;
        for i in (0..64 * N).rev() {
            r = self.sqr(&r);
            if (e[i / 64] >> (i % 64)) & 1 == 1 {
                r = self.mul(&r, a);
            }
        }
        r
    }

    /// Inverse in Montgomery form by Fermat (p prime).
    pub fn inv(&self, a: &Limbs<N>) -> Limbs<N> {
        let mut two = [0u64; N];
        two[0] = 2;
        let (e, _) = sub_raw(&self.p, &two);
        self.pow(a, &e)
    }
}
