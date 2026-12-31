//! RSA signatures (RFC 8017): PKCS#1 v1.5 and PSS verification, PSS signing.
use super::bignum::{self, Modulus};
use super::ct;
use super::sha2::{HashAlg, Hasher};

pub struct PublicKey {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
}

pub struct PrivateKey {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
    pub d: Vec<u8>,
}

const MIN_BITS: usize = 2048;
const MAX_BITS: usize = 8192;

fn digest_info(h: HashAlg) -> &'static [u8] {
    match h {
        HashAlg::Sha256 => &[0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20],
        HashAlg::Sha384 => &[0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30],
        HashAlg::Sha512 => &[0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40],
    }
}

/// `s^e mod n` as `k` bytes, after the size checks every verification needs.
fn public_op(key: &PublicKey, sig: &[u8]) -> Option<(Vec<u8>, usize)> {
    let nb = trim(&key.n);
    let bits = bit_len(nb);
    if !(MIN_BITS..=MAX_BITS).contains(&bits) {
        return None;
    }
    let k = nb.len();
    if sig.len() != k {
        return None;
    }
    let l = k.div_ceil(8);
    let n = bignum::limbs(nb, l)?;
    let s = bignum::limbs(sig, l)?;
    if !bignum::lt(&s, &n) {
        return None;
    }
    let e = bignum::limbs(trim(&key.e), trim(&key.e).len().div_ceil(8).max(1))?;
    if bignum::bit_len(&e) < 2 || e[0] & 1 == 0 {
        return None;
    }
    let m = Modulus::new(n)?;
    let r = m.pow_public(&s, &e);
    Some((bignum::bytes(&r, k)?, bits))
}

/// The bit length of a big-endian magnitude without leading zero bytes.
pub fn bit_len(nb: &[u8]) -> usize {
    nb.first().map_or(0, |b| 8 * nb.len() - b.leading_zeros() as usize)
}

fn trim(b: &[u8]) -> &[u8] {
    &b[b.iter().position(|x| *x != 0).unwrap_or(b.len())..]
}

/// RSASSA-PKCS1-v1_5 verification of a message hash.
pub fn verify_pkcs1(key: &PublicKey, h: HashAlg, hash: &[u8], sig: &[u8]) -> bool {
    let Some((em, _)) = public_op(key, sig) else { return false };
    let di = digest_info(h);
    let t_len = di.len() + hash.len();
    if em.len() < t_len + 11 {
        return false;
    }
    let mut want = vec![0x00, 0x01];
    want.resize(em.len() - t_len - 1, 0xff);
    want.push(0x00);
    want.extend_from_slice(di);
    want.extend_from_slice(hash);
    ct::eq(&em, &want)
}

fn mgf1(h: HashAlg, seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + h.len());
    let mut c = 0u32;
    while out.len() < len {
        let mut x = Hasher::new(h);
        x.update(seed);
        x.update(&c.to_be_bytes());
        out.extend(x.finish());
        c += 1;
    }
    out.truncate(len);
    out
}

fn pss_hash(h: HashAlg, m_hash: &[u8], salt: &[u8]) -> Vec<u8> {
    let mut x = Hasher::new(h);
    x.update(&[0u8; 8]);
    x.update(m_hash);
    x.update(salt);
    x.finish()
}

/// RSASSA-PSS verification with MGF1 over the same hash and a salt as long as the hash.
pub fn verify_pss(key: &PublicKey, h: HashAlg, m_hash: &[u8], sig: &[u8]) -> bool {
    let Some((m, bits)) = public_op(key, sig) else { return false };
    let em_bits = bits - 1;
    let em_len = em_bits.div_ceil(8);
    // m has k bytes; the encoded message is its last em_len bytes and the rest must be zero.
    let (pre, em) = m.split_at(m.len() - em_len);
    if pre.iter().any(|b| *b != 0) {
        return false;
    }
    let (h_len, s_len) = (h.len(), h.len());
    if em_len < h_len + s_len + 2 || em[em_len - 1] != 0xbc {
        return false;
    }
    let (masked, rest) = em.split_at(em_len - h_len - 1);
    let hh = &rest[..h_len];
    let top = 8 * em_len - em_bits;
    if top > 0 && masked[0] >> (8 - top) != 0 {
        return false;
    }
    let mask = mgf1(h, hh, masked.len());
    let mut db: Vec<u8> = masked.iter().zip(&mask).map(|(a, b)| a ^ b).collect();
    if top > 0 {
        db[0] &= 0xff >> top;
    }
    let ps = em_len - h_len - s_len - 2;
    if db[..ps].iter().any(|b| *b != 0) || db[ps] != 1 {
        return false;
    }
    let salt = &db[ps + 1..];
    ct::eq(&pss_hash(h, m_hash, salt), hh)
}

/// RSASSA-PKCS1-v1_5 signature of a message hash, checked like `sign_pss`.
pub fn sign_pkcs1(key: &PrivateKey, h: HashAlg, hash: &[u8]) -> Option<Vec<u8>> {
    let nb = trim(&key.n);
    if !(MIN_BITS..=MAX_BITS).contains(&bit_len(nb)) {
        return None;
    }
    let k = nb.len();
    let di = digest_info(h);
    let mut em = vec![0x00, 0x01];
    em.resize(k - di.len() - hash.len() - 1, 0xff);
    em.push(0x00);
    em.extend_from_slice(di);
    em.extend_from_slice(hash);
    let s = private_op(key, &em)?;
    let public = PublicKey { n: key.n.clone(), e: key.e.clone() };
    verify_pkcs1(&public, h, hash, &s).then_some(s)
}

/// `em^d mod n` as many bytes as `n` has.
fn private_op(key: &PrivateKey, em: &[u8]) -> Option<Vec<u8>> {
    let nb = trim(&key.n);
    let k = nb.len();
    let l = k.div_ceil(8);
    let n = bignum::limbs(nb, l)?;
    let m = bignum::limbs(em, l)?;
    let d = bignum::limbs(trim(&key.d), l)?;
    bignum::bytes(&Modulus::new(n)?.pow_secret(&m, &d), k)
}

/// RSASSA-PSS signature (salt as long as the hash), checked with the public key before it is
/// returned so that a computation fault cannot leak the key.
pub fn sign_pss(key: &PrivateKey, h: HashAlg, m_hash: &[u8]) -> Option<Vec<u8>> {
    let nb = trim(&key.n);
    let bits = bit_len(nb);
    if !(MIN_BITS..=MAX_BITS).contains(&bits) {
        return None;
    }
    let em_bits = bits - 1;
    let em_len = em_bits.div_ceil(8);
    let (h_len, s_len) = (h.len(), h.len());
    let salt = super::random::bytes(s_len);
    let hh = pss_hash(h, m_hash, &salt);
    let mut db = vec![0u8; em_len - h_len - s_len - 2];
    db.push(1);
    db.extend_from_slice(&salt);
    let mask = mgf1(h, &hh, db.len());
    for (x, m) in db.iter_mut().zip(&mask) {
        *x ^= m;
    }
    let top = 8 * em_len - em_bits;
    if top > 0 {
        db[0] &= 0xff >> top;
    }
    let mut em = db;
    em.extend_from_slice(&hh);
    em.push(0xbc);
    let s = private_op(key, &em)?;
    let public = PublicKey { n: key.n.clone(), e: key.e.clone() };
    verify_pss(&public, h, m_hash, &s).then_some(s)
}
