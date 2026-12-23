//! Key exchange groups and signature schemes as TLS 1.3 names them.
use crate::crypto::ec::{self, CurveId};
use crate::crypto::sha2::HashAlg;
use crate::crypto::{random, rsa, x25519};
use crate::keys::SigningKey;
use crate::tls::{alert, proto, TlsError};
use crate::verify::{self, CertError};
use crate::x509::{PublicKey, SigAlg};

pub const X25519: u16 = 0x001d;
pub const SECP256R1: u16 = 0x0017;
pub const SECP384R1: u16 = 0x0018;

/// Our groups in order of preference.
pub const GROUPS: [u16; 3] = [X25519, SECP256R1, SECP384R1];

pub struct KeyShare {
    pub group: u16,
    secret: Vec<u8>,
    pub public: Vec<u8>,
}

impl KeyShare {
    pub fn new(group: u16) -> KeyShare {
        match group {
            X25519 => {
                let s: [u8; 32] = random::array();
                KeyShare { group, public: x25519::x25519(&s, &x25519::BASE).to_vec(), secret: s.to_vec() }
            }
            SECP256R1 => {
                let d = ec::p256().random_scalar();
                KeyShare { group, public: ec::p256().public_key(&d), secret: d }
            }
            _ => {
                let d = ec::p384().random_scalar();
                KeyShare { group, public: ec::p384().public_key(&d), secret: d }
            }
        }
    }

    /// The shared secret with the peer's share, or an `illegal_parameter` error.
    pub fn agree(&self, peer: &[u8]) -> Result<Vec<u8>, TlsError> {
        let bad = || proto(alert::ILLEGAL_PARAMETER, "the peer's key share is not a valid public key");
        match self.group {
            X25519 => {
                let p: [u8; 32] = peer.try_into().map_err(|_| bad())?;
                let s: [u8; 32] = self.secret.as_slice().try_into().expect("32 bytes");
                let out = x25519::x25519(&s, &p);
                if out.iter().all(|b| *b == 0) {
                    return Err(bad());
                }
                Ok(out.to_vec())
            }
            SECP256R1 => ec::p256().ecdh(&self.secret, peer).ok_or_else(bad),
            _ => ec::p384().ecdh(&self.secret, peer).ok_or_else(bad),
        }
    }
}

impl Drop for KeyShare {
    fn drop(&mut self) {
        crate::crypto::ct::wipe(&mut self.secret);
    }
}

pub const ECDSA_P256_SHA256: u16 = 0x0403;
pub const ECDSA_P384_SHA384: u16 = 0x0503;
pub const RSA_PSS_SHA256: u16 = 0x0804;
pub const RSA_PSS_SHA384: u16 = 0x0805;
pub const RSA_PSS_SHA512: u16 = 0x0806;
pub const RSA_PKCS1_SHA256: u16 = 0x0401;
pub const RSA_PKCS1_SHA384: u16 = 0x0501;
pub const RSA_PKCS1_SHA512: u16 = 0x0601;

/// What we offer in signature_algorithms (PKCS#1 only for certificate signatures).
pub const SCHEMES: [u16; 8] = [ECDSA_P256_SHA256, ECDSA_P384_SHA384, RSA_PSS_SHA256, RSA_PSS_SHA384, RSA_PSS_SHA512, RSA_PKCS1_SHA256, RSA_PKCS1_SHA384, RSA_PKCS1_SHA512];

pub fn cv_content(server: bool, th: &[u8]) -> Vec<u8> {
    let mut m = vec![0x20u8; 64];
    m.extend_from_slice(if server { b"TLS 1.3, server CertificateVerify" } else { b"TLS 1.3, client CertificateVerify" });
    m.push(0);
    m.extend_from_slice(th);
    m
}

/// Check a CertificateVerify signature with the peer's certificate key.
pub fn verify_cv(scheme: u16, key: &PublicKey, msg: &[u8], sig: &[u8]) -> Result<(), TlsError> {
    let alg = match (scheme, key) {
        (ECDSA_P256_SHA256, PublicKey::Ec { curve: CurveId::P256, .. }) => SigAlg::Ecdsa(HashAlg::Sha256),
        (ECDSA_P384_SHA384, PublicKey::Ec { curve: CurveId::P384, .. }) => SigAlg::Ecdsa(HashAlg::Sha384),
        (RSA_PSS_SHA256, PublicKey::Rsa { .. }) => SigAlg::RsaPss(HashAlg::Sha256),
        (RSA_PSS_SHA384, PublicKey::Rsa { .. }) => SigAlg::RsaPss(HashAlg::Sha384),
        (RSA_PSS_SHA512, PublicKey::Rsa { .. }) => SigAlg::RsaPss(HashAlg::Sha512),
        _ => return Err(proto(alert::ILLEGAL_PARAMETER, format!("the server signed with scheme 0x{scheme:04x}, which does not fit its certificate or was not offered"))),
    };
    verify::verify_signature(key, alg, msg, sig).map_err(|e| match e {
        CertError::BadSignature(_) => proto(alert::DECRYPT_ERROR, "the server's CertificateVerify signature does not verify"),
        other => TlsError::Certificate(other),
    })
}

/// The schemes a key can sign with, in our preference order.
pub fn schemes_for(key: &SigningKey) -> Vec<u16> {
    match key {
        SigningKey::Rsa(_) => vec![RSA_PSS_SHA256, RSA_PSS_SHA384, RSA_PSS_SHA512],
        SigningKey::Ec { curve: CurveId::P256, .. } => vec![ECDSA_P256_SHA256],
        SigningKey::Ec { curve: CurveId::P384, .. } => vec![ECDSA_P384_SHA384],
    }
}

pub fn sign(key: &SigningKey, scheme: u16, msg: &[u8]) -> Result<Vec<u8>, TlsError> {
    let fail = || proto(alert::INTERNAL_ERROR, "signing the handshake failed");
    match key {
        SigningKey::Rsa(k) => {
            let h = match scheme {
                RSA_PSS_SHA256 => HashAlg::Sha256,
                RSA_PSS_SHA384 => HashAlg::Sha384,
                _ => HashAlg::Sha512,
            };
            rsa::sign_pss(k, h, &h.hash(msg)).ok_or_else(fail)
        }
        SigningKey::Ec { curve, d, .. } => {
            let (r, s) = match curve {
                CurveId::P256 => ec::p256().sign(d, &HashAlg::Sha256.hash(msg)),
                CurveId::P384 => ec::p384().sign(d, &HashAlg::Sha384.hash(msg)),
            };
            let mut body = crate::der::integer(&r);
            body.extend(crate::der::integer(&s));
            Ok(crate::der::tlv(crate::der::SEQUENCE, &body))
        }
    }
}
