//! Verifying signatures with a public key given as a DER `SubjectPublicKeyInfo` (RFC 5280):
//! what `std.crypto`'s `PublicKey` calls, in the interpreter and in native programs.
use crate::crypto::ec::{self, CurveId};
use crate::crypto::sha2::HashAlg;
use crate::crypto::{ed25519, rsa};
use crate::der::{self, Reader};
use crate::x509::{self, PublicKey};

/// The kinds of key, as [`run`] with operation 0 returns them.
pub const RSA: i64 = 1;
pub const P256: i64 = 2;
pub const P384: i64 = 3;
pub const ED25519: i64 = 4;
/// Why a key is refused.
pub const MALFORMED: i64 = -1;
pub const WEAK: i64 = -2;
pub const UNSUPPORTED: i64 = -3;

enum Key {
    Rsa(rsa::PublicKey),
    Ec(CurveId, Vec<u8>),
    Ed25519(Vec<u8>),
}

const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];

/// RSA keys must have 2048 to 8192 bits, an odd modulus and an odd exponent of at least 65537
/// and at most 256 bits (FIPS 186-5); an EC point must be on its curve.
fn key(spki: &[u8]) -> Result<Key, i64> {
    let bad = |_| MALFORMED;
    let mut outer = Reader::new(spki);
    let content = outer.expect(der::SEQUENCE).map_err(bad)?;
    outer.finish().map_err(bad)?;
    Ok(match x509::spki(content).map_err(bad)? {
        PublicKey::Rsa { n, e } => {
            let big_enough = e.len() > 3 || e.iter().fold(0u32, |a, b| (a << 8) | u32::from(*b)) >= 65537;
            if !(2048..=8192).contains(&rsa::bit_len(&n)) || n.last().is_some_and(|b| b & 1 == 0) || !big_enough || e.len() > 32 || e.last().is_some_and(|b| b & 1 == 0) {
                return Err(WEAK);
            }
            Key::Rsa(rsa::PublicKey { n, e })
        }
        PublicKey::Ec { curve, point } => {
            let on_curve = match curve {
                CurveId::P256 => ec::p256().decode(&point).is_some(),
                CurveId::P384 => ec::p384().decode(&point).is_some(),
            };
            if !on_curve {
                return Err(MALFORMED);
            }
            Key::Ec(curve, point)
        }
        PublicKey::Other(oid) if oid == OID_ED25519 => {
            // RFC 8410: the algorithm has no parameters, and the BIT STRING is the key.
            let mut r = Reader::new(content);
            let mut alg = r.sequence().map_err(bad)?;
            alg.expect(der::OID).map_err(bad)?;
            alg.finish().map_err(bad)?;
            let point = der::bit_string_bytes(r.expect(der::BIT_STRING).map_err(bad)?).map_err(bad)?;
            if !ed25519::valid_key(point) {
                return Err(MALFORMED);
            }
            Key::Ed25519(point.to_vec())
        }
        PublicKey::Other(_) => return Err(UNSUPPORTED),
    })
}

fn check(op: i64, key: &Key, msg: &[u8], sig: &[u8]) -> bool {
    use HashAlg::{Sha256, Sha384, Sha512};
    let hash_of = |n: i64| [Sha256, Sha384, Sha512][n as usize % 3];
    match (op, key) {
        (1..=3, Key::Rsa(k)) => rsa::verify_pkcs1(k, hash_of(op - 1), &hash_of(op - 1).hash(msg), sig),
        (4..=6, Key::Rsa(k)) => rsa::verify_pss(k, hash_of(op - 4), &hash_of(op - 4).hash(msg), sig),
        // ECDSA: the signature in DER (7, 9) or as r || s of fixed length (8, 10).
        (7..=10, Key::Ec(curve, point)) => {
            let (want, h, len) = if op <= 8 { (CurveId::P256, Sha256, 32) } else { (CurveId::P384, Sha384, 48) };
            let pair = if op % 2 == 1 {
                crate::verify::ecdsa_sig(sig)
            } else {
                (sig.len() == 2 * len).then(|| (sig[..len].to_vec(), sig[len..].to_vec()))
            };
            *curve == want && pair.is_some_and(|(r, s)| ec::verify(*curve, point, &h.hash(msg), &r, &s))
        }
        (11, Key::Ed25519(point)) => ed25519::verify(point, msg, sig),
        _ => false,
    }
}

/// Operation 0 says what `spki` holds: a kind, or why it is refused. Operations 1 to 11 verify
/// `sig` over `msg` and give 1 or 0; a key of another kind than the operation gives 0.
pub fn run(op: i64, spki: &[u8], msg: &[u8], sig: &[u8]) -> i64 {
    match key(spki) {
        Err(why) => {
            if op == 0 {
                why
            } else {
                0
            }
        }
        Ok(k) if op == 0 => match k {
            Key::Rsa(_) => RSA,
            Key::Ec(CurveId::P256, _) => P256,
            Key::Ec(CurveId::P384, _) => P384,
            Key::Ed25519(_) => ED25519,
        },
        Ok(k) => i64::from(check(op, &k, msg, sig)),
    }
}
