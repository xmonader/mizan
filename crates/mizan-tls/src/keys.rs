//! Private keys from PEM: PKCS#8 (`PRIVATE KEY`), PKCS#1 (`RSA PRIVATE KEY`) and SEC 1
//! (`EC PRIVATE KEY`), for RSA and for P-256 / P-384.
use crate::crypto::ec::{self, CurveId};
use crate::crypto::rsa;
use crate::der::{self, Reader};
use crate::x509::{oid, PublicKey};

pub enum SigningKey {
    Rsa(rsa::PrivateKey),
    Ec { curve: CurveId, d: Vec<u8>, public: Vec<u8> },
}

pub(crate) fn rsa_key(der_bytes: &[u8]) -> der::Res<SigningKey> {
    let mut r = Reader::new(der_bytes).sequence()?;
    if der::small_uint(r.expect(der::INTEGER)?)? != 0 {
        return Err(der::DerError);
    }
    let n = der::unsigned(r.expect(der::INTEGER)?)?.to_vec();
    let e = der::unsigned(r.expect(der::INTEGER)?)?.to_vec();
    let d = der::unsigned(r.expect(der::INTEGER)?)?.to_vec();
    Ok(SigningKey::Rsa(rsa::PrivateKey { n, e, d }))
}

fn ec_key(der_bytes: &[u8], curve: Option<CurveId>) -> Result<SigningKey, String> {
    let bad = |_| "the EC private key is malformed".to_string();
    let mut r = Reader::new(der_bytes).sequence().map_err(bad)?;
    if der::small_uint(r.expect(der::INTEGER).map_err(bad)?).map_err(bad)? != 1 {
        return Err("the EC private key has an unknown version".into());
    }
    let d = r.expect(der::OCTET_STRING).map_err(bad)?.to_vec();
    let mut named = None;
    if let Some(p) = r.optional(0xa0).map_err(bad)? {
        named = Some(match Reader::new(p).expect(der::OID).map_err(bad)? {
            oid::P256 => CurveId::P256,
            oid::P384 => CurveId::P384,
            _ => return Err("the EC private key is on a curve other than P-256 or P-384".into()),
        });
    }
    let curve = named.or(curve).ok_or("the EC private key does not name its curve")?;
    let (len, n) = match curve {
        CurveId::P256 => (32, ec::p256().order().to_vec()),
        CurveId::P384 => (48, ec::p384().order().to_vec()),
    };
    if d.len() > len {
        return Err("the EC private key is too long for its curve".into());
    }
    let mut dp = vec![0u8; len - d.len()];
    dp.extend_from_slice(&d);
    let mut limbs = vec![0u64; len / 8];
    for (i, c) in dp.rchunks(8).enumerate() {
        limbs[i] = u64::from_be_bytes(c.try_into().expect("8 bytes"));
    }
    let zero = limbs.iter().all(|x| *x == 0);
    let below = {
        let mut lt = false;
        for i in (0..limbs.len()).rev() {
            if limbs[i] != n[i] {
                lt = limbs[i] < n[i];
                break;
            }
        }
        lt
    };
    if zero || !below {
        return Err("the EC private key is out of range".into());
    }
    let public = match curve {
        CurveId::P256 => ec::p256().public_key(&dp),
        CurveId::P384 => ec::p384().public_key(&dp),
    };
    Ok(SigningKey::Ec { curve, d: dp, public })
}

pub(crate) fn pkcs8(der_bytes: &[u8]) -> Result<SigningKey, String> {
    let bad = |_| "the PKCS#8 private key is malformed".to_string();
    let mut r = Reader::new(der_bytes).sequence().map_err(bad)?;
    r.expect(der::INTEGER).map_err(bad)?;
    let mut alg = r.sequence().map_err(bad)?;
    let o = alg.expect(der::OID).map_err(bad)?;
    let key = r.expect(der::OCTET_STRING).map_err(bad)?;
    match o {
        oid::RSA => rsa_key(key).map_err(|_| "the RSA private key is malformed".to_string()),
        oid::EC => {
            let curve = match alg.expect(der::OID).map_err(bad)? {
                oid::P256 => CurveId::P256,
                oid::P384 => CurveId::P384,
                _ => return Err("the EC private key is on a curve other than P-256 or P-384".into()),
            };
            ec_key(key, Some(curve))
        }
        _ => Err("unsupported private key type (supported: RSA, ECDSA P-256 and P-384)".into()),
    }
}

impl SigningKey {
    pub fn from_pem(pem: &str) -> Result<SigningKey, String> {
        for (label, der_bytes) in crate::pem::parse(pem)? {
            return match label.as_str() {
                "PRIVATE KEY" => pkcs8(&der_bytes),
                "RSA PRIVATE KEY" => rsa_key(&der_bytes).map_err(|_| "the RSA private key is malformed".to_string()),
                "EC PRIVATE KEY" => ec_key(&der_bytes, None),
                "ENCRYPTED PRIVATE KEY" => Err("encrypted private keys are not supported; decrypt it first (openssl pkey)".into()),
                "EC PARAMETERS" => continue,
                other => Err(format!("expected a private key, found a PEM `{other}` block")),
            };
        }
        Err("no private key found in the PEM text".into())
    }

    /// Whether `cert_key` is this key's public half.
    pub fn matches(&self, cert_key: &PublicKey) -> bool {
        match (self, cert_key) {
            (SigningKey::Rsa(k), PublicKey::Rsa { n, e }) => &k.n == n && &k.e == e,
            (SigningKey::Ec { curve, public, .. }, PublicKey::Ec { curve: c, point }) => curve == c && public == point,
            _ => false,
        }
    }
}
