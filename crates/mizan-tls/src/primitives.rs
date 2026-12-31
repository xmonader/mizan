//! What `std.crypto` of Mizan asks of this crate: authenticated encryption, X25519, and private
//! keys with their signatures. One entry point, `run`, so that the interpreter and compiled
//! programs share it. A failure is `None` and says nothing more.
use crate::crypto::aead::{Aead, AeadAlg};
use crate::crypto::chacha;
use crate::crypto::ec::{self, CurveId};
use crate::crypto::sha2::HashAlg;
use crate::crypto::{ed25519, rsa, rsagen, x25519};
use crate::der::{self, Reader};
use crate::keys::{self, SigningKey};
use crate::x509::oid;

pub const SEAL_AES256_GCM: i64 = 1;
pub const SEAL_CHACHA20_POLY1305: i64 = 2;
pub const SEAL_XCHACHA20_POLY1305: i64 = 3;
pub const OPEN_AES256_GCM: i64 = 4;
pub const OPEN_CHACHA20_POLY1305: i64 = 5;
pub const OPEN_XCHACHA20_POLY1305: i64 = 6;
pub const X25519_PUBLIC: i64 = 7;
pub const X25519_SHARED: i64 = 8;
pub const GENERATE_ED25519: i64 = 9;
pub const GENERATE_P256: i64 = 10;
pub const GENERATE_RSA: i64 = 11;
pub const IMPORT_KEY: i64 = 12;
pub const PUBLIC_KEY: i64 = 13;
pub const SIGN: i64 = 14;

/// The kind of a private key, the first byte of what `IMPORT_KEY` and `GENERATE_*` give; the
/// rest is the key as PKCS#8 DER.
const RSA: u8 = 0;
const P256: u8 = 1;
const P384: u8 = 2;
const ED25519: u8 = 3;

const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];

/// Do operation `op` with up to three inputs.
pub fn run(op: i64, a: &[u8], b: &[u8], c: &[u8]) -> Option<Vec<u8>> {
    match op {
        SEAL_AES256_GCM | SEAL_CHACHA20_POLY1305 => {
            // `c` is the nonce and then the plaintext; the nonce is put in front of the result.
            let (nonce, plain) = c.split_at_checked(12)?;
            let sealed = aead(op, a)?.seal(nonce.try_into().ok()?, b, plain);
            Some([nonce, &sealed].concat())
        }
        SEAL_XCHACHA20_POLY1305 => {
            let (nonce, plain) = c.split_at_checked(24)?;
            let (aead, inner) = xchacha(a, nonce)?;
            Some([nonce, &aead.seal(&inner, b, plain)].concat())
        }
        OPEN_AES256_GCM | OPEN_CHACHA20_POLY1305 => {
            let (nonce, sealed) = c.split_at_checked(12)?;
            aead(op - 3, a)?.open(nonce.try_into().ok()?, b, sealed)
        }
        OPEN_XCHACHA20_POLY1305 => {
            let (nonce, sealed) = c.split_at_checked(24)?;
            let (aead, inner) = xchacha(a, nonce)?;
            aead.open(&inner, b, sealed)
        }
        X25519_PUBLIC => Some(x25519::x25519(a.try_into().ok()?, &x25519::BASE).to_vec()),
        X25519_SHARED => {
            let shared = x25519::x25519(a.try_into().ok()?, b.try_into().ok()?);
            // All zeros: the other side sent a point of small order (RFC 7748, 6.1).
            (!crate::crypto::ct::eq(&shared, &[0; 32])).then(|| shared.to_vec())
        }
        GENERATE_ED25519 => Some(tagged(ED25519, ed_pkcs8(a.try_into().ok()?))),
        GENERATE_P256 => import_der(&ec_pkcs8(CurveId::P256, a.get(..32)?, None)),
        GENERATE_RSA => {
            let bits = usize::from(u16::from_be_bytes(b.try_into().ok()?));
            let k = rsagen::generate(bits, a)?;
            let numbers = [&[0][..], &k.n, &k.e, &k.d, &k.p, &k.q, &k.dp, &k.dq, &k.qinv].map(der::integer).concat();
            Some(tagged(RSA, rsa_pkcs8(&der::tlv(0x30, &numbers))))
        }
        IMPORT_KEY => {
            if b == [1] {
                import_pem(std::str::from_utf8(a).ok()?)
            } else {
                import_der(a)
            }
        }
        PUBLIC_KEY => public_key(a),
        SIGN => sign(a, i64::from(*b.first()?), c),
        _ => None,
    }
}

fn aead(op: i64, key: &[u8]) -> Option<Aead> {
    let alg = if op == SEAL_AES256_GCM { AeadAlg::Aes256Gcm } else { AeadAlg::ChaCha20Poly1305 };
    (key.len() == 32).then(|| Aead::new(alg, key))
}

/// ChaCha20-Poly1305 under the subkey of the first 16 bytes of the nonce (HChaCha20), and the
/// nonce made of the rest (draft-irtf-cfrg-xchacha).
fn xchacha(key: &[u8], nonce: &[u8]) -> Option<(Aead, [u8; 12])> {
    let key: &[u8; 32] = key.try_into().ok()?;
    let counter = u32::from_le_bytes(nonce[..4].try_into().ok()?);
    let middle: [u8; 12] = nonce[4..16].try_into().ok()?;
    let block = chacha::block(key, counter, &middle);
    // A ChaCha block is its final state plus its first one; HChaCha20 is words 0..4 and 12..16
    // of the final state.
    let first: Vec<u8> = [b"expand 32-byte k".as_slice(), &nonce[..16]].concat();
    let mut subkey = [0u8; 32];
    for (i, (at, from)) in [(0, 0), (48, 16)].iter().flat_map(|&(at, from)| (0..4).map(move |w| (at + 4 * w, from + 4 * w))).enumerate() {
        let word = |x: &[u8], i: usize| u32::from_le_bytes(x[i..i + 4].try_into().expect("4 bytes"));
        subkey[4 * i..4 * i + 4].copy_from_slice(&word(&block, at).wrapping_sub(word(&first, from)).to_le_bytes());
    }
    let mut inner = [0u8; 12];
    inner[4..].copy_from_slice(&nonce[16..24]);
    Some((Aead::new(AeadAlg::ChaCha20Poly1305, &subkey), inner))
}

fn tagged(kind: u8, der: Vec<u8>) -> Vec<u8> {
    [&[kind][..], &der].concat()
}

fn pkcs8(algorithm: &[u8], key: &[u8]) -> Vec<u8> {
    der::tlv(0x30, &[der::integer(&[0]), der::tlv(0x30, algorithm), der::tlv(0x04, key)].concat())
}

fn rsa_algorithm() -> Vec<u8> {
    [der::tlv(0x06, oid::RSA), vec![0x05, 0x00]].concat()
}

fn ec_algorithm(curve: CurveId) -> Vec<u8> {
    let name = match curve {
        CurveId::P256 => oid::P256,
        CurveId::P384 => oid::P384,
    };
    [der::tlv(0x06, oid::EC), der::tlv(0x06, name)].concat()
}

fn rsa_pkcs8(pkcs1: &[u8]) -> Vec<u8> {
    pkcs8(&rsa_algorithm(), pkcs1)
}

fn ed_pkcs8(seed: &[u8; 32]) -> Vec<u8> {
    pkcs8(&der::tlv(0x06, OID_ED25519), &der::tlv(0x04, seed))
}

/// SEC 1 inside PKCS#8, with the public point when it is known.
fn ec_pkcs8(curve: CurveId, d: &[u8], public: Option<&[u8]>) -> Vec<u8> {
    let mut inner = [der::integer(&[1]), der::tlv(0x04, d)].concat();
    if let Some(point) = public {
        inner.extend(der::tlv(0xa1, &der::tlv(0x03, &[&[0][..], point].concat())));
    }
    pkcs8(&ec_algorithm(curve), &der::tlv(0x30, &inner))
}

/// The algorithm and the key of a PKCS#8 structure.
fn open_pkcs8(input: &[u8]) -> der::Res<(&[u8], &[u8])> {
    let mut r = Reader::new(input).sequence()?;
    r.expect(der::INTEGER)?;
    let mut alg = r.sequence()?;
    Ok((alg.expect(der::OID)?, r.expect(der::OCTET_STRING)?))
}

fn ed_seed(key: &[u8]) -> Option<[u8; 32]> {
    Reader::new(key).expect(der::OCTET_STRING).ok()?.try_into().ok()
}

fn rsa_of(pkcs1: &[u8]) -> Option<rsa::PrivateKey> {
    match keys::rsa_key(pkcs1).ok()? {
        SigningKey::Rsa(k) => ((2048..=8192).contains(&rsa::bit_len(&k.n))).then_some(k),
        SigningKey::Ec { .. } => None,
    }
}

fn canonical_ec(key: SigningKey) -> Option<Vec<u8>> {
    match key {
        SigningKey::Ec { curve, d, public } => Some(tagged(if curve == CurveId::P256 { P256 } else { P384 }, ec_pkcs8(curve, &d, Some(&public)))),
        SigningKey::Rsa(_) => None,
    }
}

/// PKCS#8, or a PKCS#1 `RSAPrivateKey`.
fn import_der(input: &[u8]) -> Option<Vec<u8>> {
    if input.len() > 16384 {
        return None;
    }
    match open_pkcs8(input) {
        Ok((OID_ED25519, key)) => Some(tagged(ED25519, ed_pkcs8(&ed_seed(key)?))),
        Ok((o, key)) if o == oid::RSA => rsa_of(key).map(|_| tagged(RSA, rsa_pkcs8(key))),
        Ok(_) => canonical_ec(keys::pkcs8(input).ok()?),
        Err(_) => rsa_of(input).map(|_| tagged(RSA, rsa_pkcs8(input))),
    }
}

/// The first private key block of a PEM text.
fn import_pem(text: &str) -> Option<Vec<u8>> {
    for (label, body) in crate::pem::parse(text).ok()? {
        match label.as_str() {
            "PRIVATE KEY" | "RSA PRIVATE KEY" => return import_der(&body),
            // SEC 1, which `keys` reads from the text.
            "EC PRIVATE KEY" => return canonical_ec(SigningKey::from_pem(text).ok()?),
            "EC PARAMETERS" => {}
            _ => return None,
        }
    }
    None
}

/// The DER SubjectPublicKeyInfo of a PKCS#8 private key.
fn public_key(private: &[u8]) -> Option<Vec<u8>> {
    let (o, key) = open_pkcs8(private).ok()?;
    let (algorithm, public) = if o == OID_ED25519 {
        (der::tlv(0x06, OID_ED25519), ed25519::public(&ed_seed(key)?).to_vec())
    } else if o == oid::RSA {
        let k = rsa_of(key)?;
        (rsa_algorithm(), der::tlv(0x30, &[der::integer(&k.n), der::integer(&k.e)].concat()))
    } else {
        match keys::pkcs8(private).ok()? {
            SigningKey::Ec { curve, public, .. } => (ec_algorithm(curve), public),
            SigningKey::Rsa(_) => return None,
        }
    };
    Some(der::tlv(0x30, &[der::tlv(0x30, &algorithm), der::tlv(0x03, &[&[0][..], &public].concat())].concat()))
}

/// `alg` numbers the signature algorithms as `sigverify` does.
fn sign(private: &[u8], alg: i64, msg: &[u8]) -> Option<Vec<u8>> {
    let (o, key) = open_pkcs8(private).ok()?;
    let hash = match alg {
        1 | 4 | 7 | 8 => HashAlg::Sha256,
        2 | 5 | 9 | 10 => HashAlg::Sha384,
        3 | 6 => HashAlg::Sha512,
        11 => return (o == OID_ED25519).then(|| ed_seed(key).map(|s| ed25519::sign(&s, msg).to_vec())).flatten(),
        _ => return None,
    };
    let digest = hash.hash(msg);
    if (1..=6).contains(&alg) {
        if o != oid::RSA {
            return None;
        }
        let k = rsa_of(key)?;
        return if alg <= 3 { rsa::sign_pkcs1(&k, hash, &digest) } else { rsa::sign_pss(&k, hash, &digest) };
    }
    if o != oid::EC {
        return None;
    }
    let SigningKey::Ec { curve, d, .. } = keys::pkcs8(private).ok()? else { return None };
    let want = if alg <= 8 { CurveId::P256 } else { CurveId::P384 };
    if curve != want {
        return None;
    }
    let (r, s) = match curve {
        CurveId::P256 => ec::p256().sign(&d, &digest),
        CurveId::P384 => ec::p384().sign(&d, &digest),
    };
    Some(if alg == 8 || alg == 10 { [r, s].concat() } else { der::tlv(0x30, &[der::integer(&r), der::integer(&s)].concat()) })
}
