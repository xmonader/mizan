//! RSA key generation: two random primes found by trial division and Miller-Rabin, and the
//! numbers of an RFC 8017 private key. All randomness comes from the seed given.
use super::bignum::{self, Modulus};
use super::sha2::HashAlg;

const E: u64 = 65537;
/// Miller-Rabin rounds. For random candidates of 1024 bits and more, far fewer already give an
/// error below 2^-100 (FIPS 186-5, table B.1).
const ROUNDS: usize = 16;

/// The numbers of a private key, big-endian.
pub struct Generated {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
    pub d: Vec<u8>,
    pub p: Vec<u8>,
    pub q: Vec<u8>,
    pub dp: Vec<u8>,
    pub dq: Vec<u8>,
    pub qinv: Vec<u8>,
}

/// Bytes derived from a seed: the hashes of the seed and a counter.
struct Stream<'a> {
    seed: &'a [u8],
    counter: u64,
}

impl Stream<'_> {
    fn limbs(&mut self, count: usize) -> Vec<u64> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            self.counter += 1;
            let h = HashAlg::Sha512.hash(&[self.seed, &self.counter.to_be_bytes()].concat());
            out.extend(h.as_chunks::<8>().0.iter().map(|c| u64::from_be_bytes(*c)));
        }
        out.truncate(count);
        out
    }
}

/// `a mod m` for a small `m`; `a` has its least limb first.
fn rem(a: &[u64], m: u64) -> u64 {
    a.iter().rev().fold(0u64, |r, &w| (((u128::from(r) << 64) | u128::from(w)) % u128::from(m)) as u64)
}

fn mul(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = vec![0u64; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u128;
        for (j, &y) in b.iter().enumerate() {
            let v = u128::from(x) * u128::from(y) + u128::from(out[i + j]) + carry;
            out[i + j] = v as u64;
            carry = v >> 64;
        }
        out[i + b.len()] = carry as u64;
    }
    out
}

/// `1 / E mod m` for `m` with `gcd(E, m) = 1`: with `k = -1/m mod E`, it is `(1 + k m) / E`.
fn inverse_of_e(m: &[u64]) -> Vec<u64> {
    let r = rem(m, E);
    // r^(E - 2) is 1 / r, since E is prime.
    let (mut inv, mut base, mut x) = (1u64, r, E - 2);
    while x > 0 {
        if x & 1 == 1 {
            inv = inv * base % E;
        }
        base = base * base % E;
        x >>= 1;
    }
    let mut top = mul(m, &[E - inv]);
    for w in top.iter_mut() {
        let (v, carry) = w.overflowing_add(1);
        *w = v;
        if !carry {
            break;
        }
    }
    let mut q = vec![0u64; top.len()];
    let mut r = 0u128;
    for i in (0..top.len()).rev() {
        let cur = (r << 64) | u128::from(top[i]);
        q[i] = (cur / u128::from(E)) as u64;
        r = cur % u128::from(E);
    }
    q.truncate(m.len());
    q
}

fn small_primes() -> Vec<u64> {
    (3u64..6000).step_by(2).filter(|n| (3..).step_by(2).take_while(|d| d * d <= *n).all(|d| n % d != 0)).collect()
}

fn probably_prime(n: &[u64], random: &mut Stream) -> bool {
    let Some(m) = Modulus::new(n.to_vec()) else { return false };
    let mut minus = n.to_vec();
    minus[0] -= 1;
    let s = minus.iter().take_while(|w| **w == 0).count() * 64 + minus.iter().find(|w| **w != 0).map_or(0, |w| w.trailing_zeros() as usize);
    let mut t = minus.clone();
    for _ in 0..s {
        for i in 0..t.len() {
            let high = t.get(i + 1).map_or(0, |w| w << 63);
            t[i] = (t[i] >> 1) | high;
        }
    }
    let mut one = vec![0u64; n.len()];
    one[0] = 1;
    (0..ROUNDS).all(|_| {
        let mut a = random.limbs(n.len());
        a[n.len() - 1] >>= 1; // below n, whose top bit is set
        a[0] |= 2;
        let mut x = m.pow_secret(&a, &t);
        if x == one || x == minus {
            return true;
        }
        for _ in 1..s {
            x = m.pow_public(&x, &[2]);
            if x == minus {
                return true;
            }
        }
        false
    })
}

/// A prime of `limbs` limbs whose top two bits are set and with `gcd(E, p - 1) = 1`.
fn prime(limbs: usize, random: &mut Stream, small: &[u64]) -> Vec<u64> {
    loop {
        let mut p = random.limbs(limbs);
        p[limbs - 1] |= 3 << 62;
        p[0] |= 1;
        if small.iter().all(|&s| rem(&p, s) != 0) && rem(&p, E) != 1 && probably_prime(&p, random) {
            return p;
        }
    }
}

/// A key of `bits` bits (2048, 3072 or 4096) from `seed`.
pub fn generate(bits: usize, seed: &[u8]) -> Option<Generated> {
    if !matches!(bits, 2048 | 3072 | 4096) || seed.len() < 32 {
        return None;
    }
    let half = bits / 128;
    let mut random = Stream { seed, counter: 0 };
    let small = small_primes();
    let p = prime(half, &mut random, &small);
    let q = loop {
        let q = prime(half, &mut random, &small);
        // The primes must not be near each other.
        if q[half - 1].abs_diff(p[half - 1]) > 1 << 20 {
            break q;
        }
    };
    let minus_one = |x: &[u64]| {
        let mut m = x.to_vec();
        m[0] -= 1;
        m
    };
    let (p1, q1) = (minus_one(&p), minus_one(&q));
    let d = inverse_of_e(&mul(&p1, &q1));
    // q mod p: both have their top two bits set, so one subtraction is enough.
    let mut reduced = q.clone();
    if !bignum::lt(&q, &p) {
        let mut borrow = 0;
        for i in 0..half {
            let (a, b1) = reduced[i].overflowing_sub(p[i]);
            let (a, b2) = a.overflowing_sub(borrow);
            (reduced[i], borrow) = (a, u64::from(b1 || b2));
        }
    }
    let mut p2 = p1.clone();
    p2[0] -= 1;
    let qinv = Modulus::new(p.clone())?.pow_secret(&reduced, &p2);
    let be = |x: &[u64]| x.iter().rev().flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>();
    Some(Generated { n: be(&mul(&p, &q)), e: E.to_be_bytes()[5..].to_vec(), d: be(&d), p: be(&p), q: be(&q), dp: be(&inverse_of_e(&p1)), dq: be(&inverse_of_e(&q1)), qinv: be(&qinv) })
}
