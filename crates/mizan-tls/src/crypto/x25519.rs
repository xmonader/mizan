//! X25519 (RFC 7748): field arithmetic mod 2^255 - 19 with five 51-bit limbs and the
//! Montgomery ladder with constant-time swaps.

const MASK: u64 = (1 << 51) - 1;

#[derive(Clone, Copy)]
pub(crate) struct Fe(pub(crate) [u64; 5]);

impl Fe {
    pub(crate) fn from_bytes(b: &[u8; 32]) -> Fe {
        let mut x = [0u8; 32];
        x.copy_from_slice(b);
        x[31] &= 0x7f;
        let ld = |i: usize| u64::from_le_bytes(x[i..i + 8].try_into().expect("8 bytes"));
        Fe([ld(0) & MASK, (ld(6) >> 3) & MASK, (ld(12) >> 6) & MASK, (ld(19) >> 1) & MASK, (ld(24) >> 12) & MASK])
    }

    pub(crate) fn to_bytes(self) -> [u8; 32] {
        let mut t = self.carry().0;
        // Fully reduce: compute t - p and keep it when non-negative.
        let mut q = (t[0] + 19) >> 51;
        q = (t[1] + q) >> 51;
        q = (t[2] + q) >> 51;
        q = (t[3] + q) >> 51;
        q = (t[4] + q) >> 51;
        t[0] += 19 * q;
        let mut c = t[0] >> 51;
        t[0] &= MASK;
        t[1] += c;
        c = t[1] >> 51;
        t[1] &= MASK;
        t[2] += c;
        c = t[2] >> 51;
        t[2] &= MASK;
        t[3] += c;
        c = t[3] >> 51;
        t[3] &= MASK;
        t[4] += c;
        t[4] &= MASK;
        let mut out = [0u8; 32];
        let v = [t[0] | (t[1] << 51), (t[1] >> 13) | (t[2] << 38), (t[2] >> 26) | (t[3] << 25), (t[3] >> 39) | (t[4] << 12)];
        for (i, w) in v.iter().enumerate() {
            out[8 * i..8 * i + 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    fn carry(self) -> Fe {
        let mut t = self.0;
        for _ in 0..2 {
            let c0 = t[0] >> 51;
            t[0] &= MASK;
            t[1] += c0;
            let c1 = t[1] >> 51;
            t[1] &= MASK;
            t[2] += c1;
            let c2 = t[2] >> 51;
            t[2] &= MASK;
            t[3] += c2;
            let c3 = t[3] >> 51;
            t[3] &= MASK;
            t[4] += c3;
            let c4 = t[4] >> 51;
            t[4] &= MASK;
            t[0] += 19 * c4;
        }
        Fe(t)
    }

    pub(crate) fn add(self, o: Fe) -> Fe {
        let a = self.0;
        let b = o.0;
        Fe([a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3], a[4] + b[4]]).carry()
    }

    pub(crate) fn sub(self, o: Fe) -> Fe {
        // Add 4p first so limbs stay non-negative.
        let a = self.carry().0;
        let b = o.carry().0;
        let p4 = [0x1f_ffff_ffff_ffb4u64, 0x1f_ffff_ffff_fffc, 0x1f_ffff_ffff_fffc, 0x1f_ffff_ffff_fffc, 0x1f_ffff_ffff_fffc];
        Fe([a[0] + p4[0] - b[0], a[1] + p4[1] - b[1], a[2] + p4[2] - b[2], a[3] + p4[3] - b[3], a[4] + p4[4] - b[4]]).carry()
    }

    pub(crate) fn mul(self, o: Fe) -> Fe {
        let a = self.carry().0;
        let b = o.carry().0;
        let m = |x: u64, y: u64| u128::from(x) * u128::from(y);
        let b19 = [b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];
        let r0 = m(a[0], b[0]) + m(a[1], b19[3]) + m(a[2], b19[2]) + m(a[3], b19[1]) + m(a[4], b19[0]);
        let r1 = m(a[0], b[1]) + m(a[1], b[0]) + m(a[2], b19[3]) + m(a[3], b19[2]) + m(a[4], b19[1]);
        let r2 = m(a[0], b[2]) + m(a[1], b[1]) + m(a[2], b[0]) + m(a[3], b19[3]) + m(a[4], b19[2]);
        let r3 = m(a[0], b[3]) + m(a[1], b[2]) + m(a[2], b[1]) + m(a[3], b[0]) + m(a[4], b19[3]);
        let r4 = m(a[0], b[4]) + m(a[1], b[3]) + m(a[2], b[2]) + m(a[3], b[1]) + m(a[4], b[0]);
        let mk = u128::from(MASK);
        let c = r0 >> 51;
        let t0 = (r0 & mk) as u64;
        let r1 = r1 + c;
        let c = r1 >> 51;
        let t1 = (r1 & mk) as u64;
        let r2 = r2 + c;
        let c = r2 >> 51;
        let t2 = (r2 & mk) as u64;
        let r3 = r3 + c;
        let c = r3 >> 51;
        let t3 = (r3 & mk) as u64;
        let r4 = r4 + c;
        let c = (r4 >> 51) as u64;
        let t4 = (r4 & mk) as u64;
        Fe([t0 + c * 19, t1, t2, t3, t4]).carry()
    }

    pub(crate) fn square(self) -> Fe {
        self.mul(self)
    }

    fn mul_small(self, k: u64) -> Fe {
        let a = self.carry().0;
        let mut r = [0u128; 5];
        for i in 0..5 {
            r[i] = u128::from(a[i]) * u128::from(k);
        }
        let mk = u128::from(MASK);
        let mut t = [0u64; 5];
        let mut c = 0u128;
        for i in 0..5 {
            let v = r[i] + c;
            t[i] = (v & mk) as u64;
            c = v >> 51;
        }
        t[0] += (c as u64) * 19;
        Fe(t).carry()
    }

    pub(crate) fn invert(self) -> Fe {
        // self^(p-2), p - 2 = 2^255 - 21.
        let mut r = Fe([1, 0, 0, 0, 0]);
        let e: [u8; 32] = {
            let mut e = [0xffu8; 32];
            e[0] = 0xeb;
            e[31] = 0x7f;
            e
        };
        for i in (0..255).rev() {
            r = r.square();
            if (e[i / 8] >> (i % 8)) & 1 == 1 {
                r = r.mul(self);
            }
        }
        r
    }
}

fn cswap(a: &mut Fe, b: &mut Fe, bit: u64) {
    let m = 0u64.wrapping_sub(bit);
    for i in 0..5 {
        let t = m & (a.0[i] ^ b.0[i]);
        a.0[i] ^= t;
        b.0[i] ^= t;
    }
}

/// X25519(k, u).
pub fn x25519(scalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x1 = Fe::from_bytes(u);
    let mut x2 = Fe([1, 0, 0, 0, 0]);
    let mut z2 = Fe([0; 5]);
    let mut x3 = x1;
    let mut z3 = Fe([1, 0, 0, 0, 0]);
    let mut swap = 0u64;
    for t in (0..255).rev() {
        let kt = u64::from((k[t / 8] >> (t % 8)) & 1);
        swap ^= kt;
        cswap(&mut x2, &mut x3, swap);
        cswap(&mut z2, &mut z3, swap);
        swap = kt;
        let a = x2.add(z2);
        let aa = a.square();
        let b = x2.sub(z2);
        let bb = b.square();
        let e = aa.sub(bb);
        let c = x3.add(z3);
        let d = x3.sub(z3);
        let da = d.mul(a);
        let cb = c.mul(b);
        x3 = da.add(cb).square();
        z3 = x1.mul(da.sub(cb).square());
        x2 = aa.mul(bb);
        z2 = e.mul(aa.add(e.mul_small(121665)));
    }
    cswap(&mut x2, &mut x3, swap);
    cswap(&mut z2, &mut z3, swap);
    x2.mul(z2.invert()).to_bytes()
}

pub const BASE: [u8; 32] = {
    let mut b = [0u8; 32];
    b[0] = 9;
    b
};
