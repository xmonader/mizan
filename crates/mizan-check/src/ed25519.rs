//! Ed25519 signatures (RFC 8032), used to sign and verify registry packages. A port of the
//! TweetNaCl field and group arithmetic: field elements are 16 limbs of 16 bits, points are in
//! extended coordinates. Verification rejects non-canonical `S` (S >= L).
use crate::sha512;

type Gf = [i64; 16];

const GF0: Gf = [0; 16];
const GF1: Gf = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const D: Gf = [0x78a3, 0x1359, 0x4dca, 0x75eb, 0xd8ab, 0x4141, 0x0a4d, 0x0070, 0xe898, 0x7779, 0x4079, 0x8cc7, 0xfe73, 0x2b6f, 0x6cee, 0x5203];
const D2: Gf = [0xf159, 0x26b2, 0x9b94, 0xebd6, 0xb156, 0x8283, 0x149a, 0x00e0, 0xd130, 0xeef3, 0x80f2, 0x198e, 0xfce7, 0x56df, 0xd9dc, 0x2406];
const X: Gf = [0xd51a, 0x8f25, 0x2d60, 0xc956, 0xa7b2, 0x9525, 0xc760, 0x692c, 0xdc5c, 0xfdd6, 0xe231, 0xc0a4, 0x53fe, 0xcd6e, 0x36d3, 0x2169];
const Y: Gf = [0x6658, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666];
const I: Gf = [0xa0b0, 0x4a0e, 0x1b27, 0xc4ee, 0xe478, 0xad2f, 0x1806, 0x2f43, 0xd7a7, 0x3dfb, 0x0099, 0x2b4d, 0xdf0b, 0x4fc1, 0x2480, 0x2b83];
const L: [i64; 32] = [0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10];

fn car(o: &mut Gf) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
        o[i] -= c << 16;
    }
}

fn sel(p: &mut Gf, q: &mut Gf, b: i64) {
    let c = !(b - 1);
    for i in 0..16 {
        let t = c & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn pack25519(n: &Gf) -> [u8; 32] {
    let mut t = *n;
    car(&mut t);
    car(&mut t);
    car(&mut t);
    let mut m = GF0;
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        sel(&mut t, &mut m, 1 - b);
    }
    let mut o = [0u8; 32];
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xff) as u8;
        o[2 * i + 1] = (t[i] >> 8) as u8;
    }
    o
}

fn neq(a: &Gf, b: &Gf) -> bool {
    pack25519(a) != pack25519(b)
}

fn par(a: &Gf) -> u8 {
    pack25519(a)[0] & 1
}

fn unpack25519(n: &[u8]) -> Gf {
    let mut o = GF0;
    for i in 0..16 {
        o[i] = n[2 * i] as i64 + ((n[2 * i + 1] as i64) << 8);
    }
    o[15] &= 0x7fff;
    o
}

fn fadd(a: &Gf, b: &Gf) -> Gf {
    std::array::from_fn(|i| a[i] + b[i])
}

fn fsub(a: &Gf, b: &Gf) -> Gf {
    std::array::from_fn(|i| a[i] - b[i])
}

fn fmul(a: &Gf, b: &Gf) -> Gf {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut o: Gf = std::array::from_fn(|i| t[i]);
    car(&mut o);
    car(&mut o);
    o
}

fn inv(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=253).rev() {
        c = fmul(&c, &c);
        if a != 2 && a != 4 {
            c = fmul(&c, i);
        }
    }
    c
}

fn pow2523(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=250).rev() {
        c = fmul(&c, &c);
        if a != 1 {
            c = fmul(&c, i);
        }
    }
    c
}

type Point = [Gf; 4];

fn padd(p: &mut Point, q: &Point) {
    let a = fmul(&fsub(&p[1], &p[0]), &fsub(&q[1], &q[0]));
    let b = fmul(&fadd(&p[0], &p[1]), &fadd(&q[0], &q[1]));
    let c = fmul(&fmul(&p[3], &q[3]), &D2);
    let d = fmul(&p[2], &q[2]);
    let d = fadd(&d, &d);
    let (e, f, g, h) = (fsub(&b, &a), fsub(&d, &c), fadd(&d, &c), fadd(&b, &a));
    p[0] = fmul(&e, &f);
    p[1] = fmul(&h, &g);
    p[2] = fmul(&g, &f);
    p[3] = fmul(&e, &h);
}

fn cswap(p: &mut Point, q: &mut Point, b: i64) {
    for i in 0..4 {
        sel(&mut p[i], &mut q[i], b);
    }
}

fn pack(p: &Point) -> [u8; 32] {
    let zi = inv(&p[2]);
    let tx = fmul(&p[0], &zi);
    let ty = fmul(&p[1], &zi);
    let mut r = pack25519(&ty);
    r[31] ^= par(&tx) << 7;
    r
}

fn scalarmult(q: &Point, s: &[u8]) -> Point {
    let mut p = [GF0, GF1, GF1, GF0];
    let mut q = *q;
    for i in (0..256).rev() {
        let b = ((s[i / 8] >> (i & 7)) & 1) as i64;
        cswap(&mut p, &mut q, b);
        padd(&mut q, &p);
        let pc = p;
        padd(&mut p, &pc);
        cswap(&mut p, &mut q, b);
    }
    p
}

fn scalarbase(s: &[u8]) -> Point {
    scalarmult(&[X, Y, GF1, fmul(&X, &Y)], s)
}

fn mod_l(x: &mut [i64; 64]) -> [u8; 32] {
    for i in (32..64).rev() {
        let mut carry = 0;
        let mut j = i - 32;
        while j < i - 12 {
            x[j] += carry - 16 * x[i] * L[j - (i - 32)];
            carry = (x[j] + 128) >> 8;
            x[j] -= carry << 8;
            j += 1;
        }
        x[j] += carry;
        x[i] = 0;
    }
    let mut carry = 0;
    for j in 0..32 {
        x[j] += carry - (x[31] >> 4) * L[j];
        carry = x[j] >> 8;
        x[j] &= 255;
    }
    for j in 0..32 {
        x[j] -= carry * L[j];
    }
    let mut r = [0u8; 32];
    for i in 0..32 {
        x[i + 1] += x[i] >> 8;
        r[i] = (x[i] & 255) as u8;
    }
    r
}

fn reduce(h: &[u8; 64]) -> [u8; 32] {
    let mut x = [0i64; 64];
    for i in 0..64 {
        x[i] = h[i] as i64;
    }
    mod_l(&mut x)
}

fn sha(parts: &[&[u8]]) -> [u8; 64] {
    sha512::digest(&parts.concat())
}

fn expand(seed: &[u8; 32]) -> [u8; 64] {
    let mut d = sha512::digest(seed);
    d[0] &= 248;
    d[31] &= 127;
    d[31] |= 64;
    d
}

/// The public key of a 32-byte secret seed.
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    pack(&scalarbase(&expand(seed)[..32]))
}

/// The 64-byte signature of `msg` under the secret seed.
pub fn sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let d = expand(seed);
    let pk = pack(&scalarbase(&d[..32]));
    let r = reduce(&sha(&[&d[32..], msg]));
    let big_r = pack(&scalarbase(&r));
    let h = reduce(&sha(&[&big_r, &pk, msg]));
    let mut x = [0i64; 64];
    for i in 0..32 {
        x[i] = r[i] as i64;
    }
    for i in 0..32 {
        for j in 0..32 {
            x[i + j] += h[i] as i64 * d[j] as i64;
        }
    }
    let s = mod_l(&mut x);
    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&big_r);
    sig[32..].copy_from_slice(&s);
    sig
}

fn unpackneg(p: &[u8; 32]) -> Option<Point> {
    let mut r: Point = [GF0, unpack25519(p), GF1, GF0];
    let num = fmul(&r[1], &r[1]);
    let den = fmul(&num, &D);
    let num = fsub(&num, &r[2]);
    let den = fadd(&r[2], &den);
    let den2 = fmul(&den, &den);
    let den4 = fmul(&den2, &den2);
    let den6 = fmul(&den4, &den2);
    let mut t = fmul(&fmul(&den6, &num), &den);
    t = pow2523(&t);
    t = fmul(&fmul(&fmul(&t, &num), &den), &den);
    r[0] = fmul(&t, &den);
    if neq(&fmul(&fmul(&r[0], &r[0]), &den), &num) {
        r[0] = fmul(&r[0], &I);
    }
    if neq(&fmul(&fmul(&r[0], &r[0]), &den), &num) {
        return None;
    }
    if par(&r[0]) == (p[31] >> 7) {
        r[0] = fsub(&GF0, &r[0]);
    }
    r[3] = fmul(&r[0], &r[1]);
    Some(r)
}

fn s_canonical(s: &[u8]) -> bool {
    for i in (0..32).rev() {
        let (a, b) = (s[i] as i64, L[i]);
        if a != b {
            return a < b;
        }
    }
    false
}

/// Whether `sig` is a valid signature of `msg` under the public key `pk`.
pub fn verify(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    if !s_canonical(&sig[32..]) {
        return false;
    }
    let Some(q) = unpackneg(pk) else { return false };
    let h = reduce(&sha(&[&sig[..32], pk, msg]));
    let mut p = scalarmult(&q, &h);
    padd(&mut p, &scalarbase(&sig[32..]));
    pack(&p) == sig[..32]
}

/// Parse lowercase or uppercase hex into exactly `N` bytes.
pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let b = s.as_bytes();
    if b.len() != 2 * N {
        return None;
    }
    let nib = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = [0u8; N];
    for i in 0..N {
        out[i] = nib(b[2 * i])? << 4 | nib(b[2 * i + 1])?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256::hex;

    fn vector(sk: &str, pk: &str, msg: &str, sig: &str) {
        let seed: [u8; 32] = unhex(sk).unwrap();
        let msg: Vec<u8> = (0..msg.len() / 2).map(|i| u8::from_str_radix(&msg[2 * i..2 * i + 2], 16).unwrap()).collect();
        assert_eq!(hex(&public_key(&seed)), pk);
        let s = sign(&seed, &msg);
        assert_eq!(hex(&s), sig);
        let pkb: [u8; 32] = unhex(pk).unwrap();
        assert!(verify(&pkb, &msg, &s));
        let mut bad = s;
        bad[10] ^= 1;
        assert!(!verify(&pkb, &msg, &bad));
        let mut other = msg.clone();
        other.push(0);
        assert!(!verify(&pkb, &other, &s));
    }

    /// RFC 8032 section 7.1, tests 1, 2, 3 and SHA(abc).
    #[test]
    fn rfc8032() {
        vector(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        );
        vector(
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        );
        vector(
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        );
        vector(
            "833fe62409237b9d62ec77587520911e9a759cec1d19755b7da901b96dca3d42",
            "ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "dc2a4459e7369633a52b1bf277839a00201009a3efbf3ecb69bea2186c26b58909351fc9ac90b3ecfdfbc7c66431e0303dca179c138ac17ad9bef1177331a704",
        );
    }

    #[test]
    fn rejects_non_canonical_s() {
        let seed = [7u8; 32];
        let pk = public_key(&seed);
        let mut s = sign(&seed, b"m");
        // S + L encodes the same scalar but is not canonical.
        let mut carry = 0i64;
        for i in 0..32 {
            let v = s[32 + i] as i64 + L[i] + carry;
            s[32 + i] = (v & 255) as u8;
            carry = v >> 8;
        }
        assert!(!verify(&pk, b"m", &s));
    }
}
