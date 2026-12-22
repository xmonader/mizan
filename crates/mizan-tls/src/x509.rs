//! X.509 certificates (RFC 5280): the fields that TLS server authentication needs.
use crate::crypto::ec::CurveId;
use crate::crypto::sha2::HashAlg;
use crate::der::{self, DerError, Reader};

pub mod oid {
    pub const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    pub const RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
    pub const RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
    pub const RSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
    pub const RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
    pub const MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x08];
    pub const EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    pub const P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    pub const P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
    pub const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    pub const ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
    pub const ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
    pub const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
    pub const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
    pub const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
    pub const SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
    pub const ANY_EKU: &[u8] = &[0x55, 0x1d, 0x25, 0x00];
    pub const EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
    pub const EXT_SAN: &[u8] = &[0x55, 0x1d, 0x11];
    pub const EXT_BASIC: &[u8] = &[0x55, 0x1d, 0x13];
    pub const EXT_NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x1e];
    pub const EXT_POLICIES: &[u8] = &[0x55, 0x1d, 0x20];
    pub const EXT_EKU: &[u8] = &[0x55, 0x1d, 0x25];
    pub const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublicKey {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    Ec { curve: CurveId, point: Vec<u8> },
    /// A key type we cannot verify with (its algorithm OID).
    Other(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigAlg {
    RsaPkcs1(HashAlg),
    RsaPss(HashAlg),
    Ecdsa(HashAlg),
    Unsupported,
}

#[derive(Clone, Debug, Default)]
pub struct NameConstraints {
    pub permitted_dns: Vec<String>,
    pub excluded_dns: Vec<String>,
    /// (address, mask) pairs of 4 or 16 bytes each.
    pub permitted_ip: Vec<(Vec<u8>, Vec<u8>)>,
    pub excluded_ip: Vec<(Vec<u8>, Vec<u8>)>,
    /// A constraint on a name form we do not check (e.g. a directory name).
    pub other_forms: bool,
}

#[derive(Clone, Debug)]
pub struct Cert {
    pub der: Vec<u8>,
    pub tbs: Vec<u8>,
    pub sig_alg: SigAlg,
    pub signature: Vec<u8>,
    /// The raw DER of the issuer and subject names, compared byte for byte.
    pub issuer: Vec<u8>,
    pub subject: Vec<u8>,
    pub not_before: i64,
    pub not_after: i64,
    pub key: PublicKey,
    pub is_ca: bool,
    pub path_len: Option<u64>,
    /// Bit i is KeyUsage bit i (0 = digitalSignature, 5 = keyCertSign).
    pub key_usage: Option<u16>,
    pub eku: Option<Vec<Vec<u8>>>,
    pub dns_names: Vec<String>,
    pub ip_addrs: Vec<Vec<u8>>,
    pub name_constraints: Option<NameConstraints>,
    pub unknown_critical: bool,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// UTCTime or GeneralizedTime (with seconds and `Z`) as Unix seconds.
fn time(r: &mut Reader) -> der::Res<i64> {
    let (tag, c, _) = r.any()?;
    let s = std::str::from_utf8(c).map_err(|_| DerError)?;
    let digits = |s: &str| -> der::Res<i64> {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse().map_err(|_| DerError)
        } else {
            Err(DerError)
        }
    };
    let (year, rest) = match tag {
        der::UTC_TIME if s.len() == 13 => {
            let yy = digits(&s[..2])?;
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &s[2..])
        }
        der::GENERALIZED_TIME if s.len() == 15 => (digits(&s[..4])?, &s[4..]),
        _ => return Err(DerError),
    };
    if !rest.ends_with('Z') {
        return Err(DerError);
    }
    let (mo, d, h, mi, se) = (digits(&rest[0..2])?, digits(&rest[2..4])?, digits(&rest[4..6])?, digits(&rest[6..8])?, digits(&rest[8..10])?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return Err(DerError);
    }
    Ok(days_from_civil(year, mo, d) * 86_400 + h * 3600 + mi * 60 + se)
}

fn hash_oid(o: &[u8]) -> Option<HashAlg> {
    match o {
        oid::SHA256 => Some(HashAlg::Sha256),
        oid::SHA384 => Some(HashAlg::Sha384),
        oid::SHA512 => Some(HashAlg::Sha512),
        _ => None,
    }
}

/// RSASSA-PSS parameters: only the usual form (MGF1 with the same hash, salt = hash length).
fn pss_params(params: &[u8]) -> der::Res<SigAlg> {
    let mut r = Reader::new(params);
    let mut h = HashAlg::Sha256;
    let mut mgf_hash = HashAlg::Sha256;
    let mut salt = 20u64;
    let mut explicit_hash = false;
    if let Some(c) = r.optional(0xa0)? {
        let mut a = Reader::new(c).sequence()?;
        h = hash_oid(a.expect(der::OID)?).ok_or(DerError)?;
        explicit_hash = true;
    }
    if let Some(c) = r.optional(0xa1)? {
        let mut a = Reader::new(c).sequence()?;
        if a.expect(der::OID)? != oid::MGF1 {
            return Ok(SigAlg::Unsupported);
        }
        let mut inner = a.sequence()?;
        mgf_hash = hash_oid(inner.expect(der::OID)?).ok_or(DerError)?;
    }
    if let Some(c) = r.optional(0xa2)? {
        salt = der::small_uint(Reader::new(c).expect(der::INTEGER)?)?;
    }
    if let Some(c) = r.optional(0xa3)? {
        if der::small_uint(Reader::new(c).expect(der::INTEGER)?)? != 1 {
            return Ok(SigAlg::Unsupported);
        }
    }
    r.finish()?;
    if !explicit_hash || mgf_hash != h || salt != h.len() as u64 {
        return Ok(SigAlg::Unsupported);
    }
    Ok(SigAlg::RsaPss(h))
}

pub fn sig_alg(r: &mut Reader) -> der::Res<SigAlg> {
    let mut a = r.sequence()?;
    let o = a.expect(der::OID)?;
    let alg = match o {
        oid::RSA_SHA256 | oid::RSA_SHA384 | oid::RSA_SHA512 => {
            // Parameters are NULL (or, rarely, absent).
            if !a.is_empty() {
                a.expect(der::NULL)?;
            }
            SigAlg::RsaPkcs1(match o {
                oid::RSA_SHA256 => HashAlg::Sha256,
                oid::RSA_SHA384 => HashAlg::Sha384,
                _ => HashAlg::Sha512,
            })
        }
        oid::ECDSA_SHA256 => SigAlg::Ecdsa(HashAlg::Sha256),
        oid::ECDSA_SHA384 => SigAlg::Ecdsa(HashAlg::Sha384),
        oid::ECDSA_SHA512 => SigAlg::Ecdsa(HashAlg::Sha512),
        oid::RSA_PSS => {
            let p = a.expect(der::SEQUENCE)?;
            return pss_params(p);
        }
        _ => return Ok(SigAlg::Unsupported),
    };
    a.finish()?;
    Ok(alg)
}

/// SubjectPublicKeyInfo.
pub fn spki(content: &[u8]) -> der::Res<PublicKey> {
    let mut r = Reader::new(content);
    let mut alg = r.sequence()?;
    let o = alg.expect(der::OID)?;
    let bits = der::bit_string_bytes(r.expect(der::BIT_STRING)?)?;
    r.finish()?;
    Ok(match o {
        oid::RSA => {
            let mut k = Reader::new(bits).sequence()?;
            let n = der::unsigned(k.expect(der::INTEGER)?)?.to_vec();
            let e = der::unsigned(k.expect(der::INTEGER)?)?.to_vec();
            k.finish()?;
            PublicKey::Rsa { n, e }
        }
        oid::EC => {
            let curve = match alg.expect(der::OID)? {
                oid::P256 => CurveId::P256,
                oid::P384 => CurveId::P384,
                other => return Ok(PublicKey::Other(other.to_vec())),
            };
            PublicKey::Ec { curve, point: bits.to_vec() }
        }
        other => PublicKey::Other(other.to_vec()),
    })
}

fn general_names(content: &[u8], dns: &mut Vec<String>, ips: &mut Vec<Vec<u8>>) -> der::Res<()> {
    let mut r = Reader::new(content);
    while !r.is_empty() {
        let (tag, c, _) = r.any()?;
        match tag {
            0x82 => dns.push(std::str::from_utf8(c).map_err(|_| DerError)?.to_ascii_lowercase()),
            0x87 => ips.push(c.to_vec()),
            _ => {}
        }
    }
    Ok(())
}

fn subtrees(content: &[u8], dns: &mut Vec<String>, ips: &mut Vec<(Vec<u8>, Vec<u8>)>, other: &mut bool) -> der::Res<()> {
    let mut r = Reader::new(content);
    while !r.is_empty() {
        let mut st = r.sequence()?;
        let (tag, c, _) = st.any()?;
        // minimum must be 0 and maximum absent (RFC 5280 4.2.1.10).
        if !st.is_empty() {
            return Err(DerError);
        }
        match tag {
            0x82 => dns.push(std::str::from_utf8(c).map_err(|_| DerError)?.to_ascii_lowercase()),
            0x87 if c.len() == 8 || c.len() == 32 => {
                let (a, m) = c.split_at(c.len() / 2);
                ips.push((a.to_vec(), m.to_vec()));
            }
            0x87 => return Err(DerError),
            _ => *other = true,
        }
    }
    Ok(())
}

impl Cert {
    pub fn parse(der_bytes: &[u8]) -> der::Res<Cert> {
        let mut outer = Reader::new(der_bytes);
        let mut cert = outer.sequence()?;
        outer.finish()?;
        let tbs_raw = cert.expect_raw(der::SEQUENCE)?;
        let outer_alg = sig_alg(&mut cert)?;
        let signature = der::bit_string_bytes(cert.expect(der::BIT_STRING)?)?.to_vec();
        cert.finish()?;

        let mut t = Reader::new(tbs_raw).sequence()?;
        let version = match t.optional(0xa0)? {
            Some(v) => der::small_uint(Reader::new(v).expect(der::INTEGER)?)?,
            None => 0,
        };
        if version > 2 {
            return Err(DerError);
        }
        t.expect(der::INTEGER)?;
        let inner_alg = sig_alg(&mut t)?;
        if inner_alg != outer_alg {
            return Err(DerError);
        }
        let issuer = t.expect_raw(der::SEQUENCE)?.to_vec();
        let mut validity = t.sequence()?;
        let not_before = time(&mut validity)?;
        let not_after = time(&mut validity)?;
        validity.finish()?;
        let subject = t.expect_raw(der::SEQUENCE)?.to_vec();
        let key = spki(t.expect(der::SEQUENCE)?)?;
        t.optional(0x81)?;
        t.optional(0x82)?;
        let mut c = Cert {
            der: der_bytes.to_vec(),
            tbs: tbs_raw.to_vec(),
            sig_alg: outer_alg,
            signature,
            issuer,
            subject,
            not_before,
            not_after,
            key,
            is_ca: false,
            path_len: None,
            key_usage: None,
            eku: None,
            dns_names: Vec::new(),
            ip_addrs: Vec::new(),
            name_constraints: None,
            unknown_critical: false,
        };
        if let Some(ext) = t.optional(0xa3)? {
            if version != 2 {
                return Err(DerError);
            }
            let mut seen: Vec<&[u8]> = Vec::new();
            let mut exts = Reader::new(ext).sequence()?;
            while !exts.is_empty() {
                let mut e = exts.sequence()?;
                let id = e.expect(der::OID)?;
                if seen.contains(&id) {
                    return Err(DerError);
                }
                seen.push(id);
                let critical = match e.optional(der::BOOLEAN)? {
                    Some([0xff]) => true,
                    Some([0x00]) => false,
                    Some(_) => return Err(DerError),
                    None => false,
                };
                let v = e.expect(der::OCTET_STRING)?;
                e.finish()?;
                c.extension(id, v, critical)?;
            }
        }
        t.finish()?;
        Ok(c)
    }

    fn extension(&mut self, id: &[u8], v: &[u8], critical: bool) -> der::Res<()> {
        match id {
            oid::EXT_BASIC => {
                let mut r = Reader::new(v).sequence()?;
                if let Some(b) = r.optional(der::BOOLEAN)? {
                    self.is_ca = b == [0xff];
                }
                if let Some(n) = r.optional(der::INTEGER)? {
                    self.path_len = Some(der::small_uint(n)?);
                }
                r.finish()?;
            }
            oid::EXT_KEY_USAGE => {
                let mut r = Reader::new(v);
                let b = r.expect(der::BIT_STRING)?;
                r.finish()?;
                let (unused, bytes) = b.split_first().ok_or(DerError)?;
                if *unused > 7 || bytes.len() > 2 {
                    return Err(DerError);
                }
                let mut ku = 0u16;
                for (i, byte) in bytes.iter().enumerate() {
                    for bit in 0..8 {
                        if byte >> (7 - bit) & 1 == 1 {
                            ku |= 1 << (8 * i + bit);
                        }
                    }
                }
                self.key_usage = Some(ku);
            }
            oid::EXT_EKU => {
                let mut r = Reader::new(v).sequence()?;
                let mut list = Vec::new();
                while !r.is_empty() {
                    list.push(r.expect(der::OID)?.to_vec());
                }
                self.eku = Some(list);
            }
            oid::EXT_SAN => {
                let mut r = Reader::new(v);
                let names = r.expect(der::SEQUENCE)?;
                r.finish()?;
                general_names(names, &mut self.dns_names, &mut self.ip_addrs)?;
            }
            oid::EXT_NAME_CONSTRAINTS => {
                let mut r = Reader::new(v).sequence()?;
                let mut nc = NameConstraints::default();
                if let Some(p) = r.optional(0xa0)? {
                    subtrees(p, &mut nc.permitted_dns, &mut nc.permitted_ip, &mut nc.other_forms)?;
                }
                if let Some(x) = r.optional(0xa1)? {
                    subtrees(x, &mut nc.excluded_dns, &mut nc.excluded_ip, &mut nc.other_forms)?;
                }
                r.finish()?;
                self.name_constraints = Some(nc);
            }
            // Certificate policies are not enforced (as by most TLS clients); a critical one
            // is accepted.
            oid::EXT_POLICIES => {}
            _ if critical => self.unknown_critical = true,
            _ => {}
        }
        Ok(())
    }

    /// The subject's common name, for messages.
    pub fn common_name(&self) -> Option<String> {
        let mut r = Reader::new(&self.subject).sequence().ok()?;
        while !r.is_empty() {
            let mut set = Reader::new(r.expect(0x31).ok()?);
            while !set.is_empty() {
                let mut atv = set.sequence().ok()?;
                if atv.expect(der::OID).ok()? == oid::COMMON_NAME {
                    let (_, v, _) = atv.any().ok()?;
                    return Some(String::from_utf8_lossy(v).into_owned());
                }
            }
        }
        None
    }
}
