//! Certificate chain validation for TLS servers (RFC 5280 path validation, reduced to what
//! the Web PKI uses, and RFC 6125 name matching).
use crate::crypto::sha2::HashAlg;
use crate::crypto::{ec, rsa};
use crate::der::{self, Reader};
use crate::x509::{oid, Cert, PublicKey, SigAlg};
use std::fmt;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertError {
    /// The certificate does not name the host we connected to.
    NameMismatch(String),
    /// No chain to a trusted certificate authority.
    UnknownIssuer(String),
    Expired(String),
    NotYetValid(String),
    BadSignature(String),
    BadEncoding(String),
    /// An algorithm, key or extension this implementation does not handle.
    Unsupported(String),
    /// A usage, basic or name constraint forbids this certificate here.
    NotAllowed(String),
}

impl CertError {
    pub fn kind(&self) -> &'static str {
        match self {
            CertError::NameMismatch(_) => "name_mismatch",
            CertError::UnknownIssuer(_) => "unknown_issuer",
            CertError::Expired(_) => "expired",
            CertError::NotYetValid(_) => "not_yet_valid",
            CertError::BadSignature(_) => "bad_signature",
            CertError::BadEncoding(_) => "bad_encoding",
            CertError::Unsupported(_) => "unsupported",
            CertError::NotAllowed(_) => "not_allowed",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            CertError::NameMismatch(s)
            | CertError::UnknownIssuer(s)
            | CertError::Expired(s)
            | CertError::NotYetValid(s)
            | CertError::BadSignature(s)
            | CertError::BadEncoding(s)
            | CertError::Unsupported(s)
            | CertError::NotAllowed(s) => s,
        }
    }

    /// The TLS alert this error is reported to the peer with.
    pub fn alert(&self) -> u8 {
        match self {
            CertError::UnknownIssuer(_) => 48,
            CertError::Expired(_) | CertError::NotYetValid(_) => 45,
            CertError::Unsupported(_) => 43,
            CertError::BadSignature(_) | CertError::BadEncoding(_) => 42,
            _ => 46,
        }
    }
}

impl fmt::Display for CertError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.detail())
    }
}

/// The certificate authorities a client trusts.
#[derive(Clone, Default)]
pub struct TrustStore {
    pub anchors: Vec<Cert>,
}

impl TrustStore {
    /// Every CERTIFICATE block in `pem` (other blocks are ignored). Fails when a certificate
    /// block cannot be parsed or there is none.
    pub fn from_pem(pem: &str) -> Result<TrustStore, String> {
        let mut anchors = Vec::new();
        for (label, der) in crate::pem::parse(pem)? {
            if label == "CERTIFICATE" {
                anchors.push(Cert::parse(&der).map_err(|_| format!("certificate {} in the CA bundle cannot be parsed", anchors.len() + 1))?);
            }
        }
        if anchors.is_empty() {
            return Err("the CA bundle holds no CERTIFICATE block".into());
        }
        Ok(TrustStore { anchors })
    }

    /// Like `from_pem`, skipping certificates that cannot be parsed (for the system bundle).
    fn from_pem_lenient(pem: &str) -> Result<TrustStore, String> {
        let mut anchors = Vec::new();
        for (label, der) in crate::pem::parse(pem)? {
            if label == "CERTIFICATE" {
                if let Ok(c) = Cert::parse(&der) {
                    anchors.push(c);
                }
            }
        }
        if anchors.is_empty() {
            return Err("the system CA bundle holds no usable certificate".into());
        }
        Ok(TrustStore { anchors })
    }

    /// The system trust store: `$SSL_CERT_FILE` if set, else the first of the usual bundle
    /// paths that exists (Debian/Ubuntu/Alpine, Fedora/RHEL, macOS and the BSDs, openSUSE,
    /// Homebrew's OpenSSL). On Windows, which has no such file, the certificates of the `ROOT`
    /// system store. Loaded once per process.
    pub fn system() -> Result<Arc<TrustStore>, String> {
        static S: OnceLock<Result<Arc<TrustStore>, String>> = OnceLock::new();
        S.get_or_init(|| {
            let mut paths: Vec<String> = Vec::new();
            if let Ok(p) = std::env::var("SSL_CERT_FILE") {
                paths.push(p);
            }
            #[cfg(windows)]
            if paths.is_empty() {
                return windows_roots().map(Arc::new);
            }
            for p in [
                "/etc/ssl/certs/ca-certificates.crt",
                "/etc/pki/tls/certs/ca-bundle.crt",
                "/etc/ssl/cert.pem",
                "/etc/ssl/ca-bundle.pem",
                "/usr/local/share/certs/ca-root-nss.crt",
                "/opt/homebrew/etc/openssl@3/cert.pem",
                "/usr/local/etc/openssl@3/cert.pem",
            ] {
                paths.push(p.into());
            }
            for p in &paths {
                if let Ok(text) = std::fs::read_to_string(p) {
                    return TrustStore::from_pem_lenient(&text).map(Arc::new).map_err(|e| format!("{p}: {e}"));
                }
            }
            Err(format!("no system CA bundle found (looked at {})", paths.join(", ")))
        })
        .clone()
    }
}

/// Parse an ECDSA signature `SEQUENCE { r INTEGER, s INTEGER }`.
pub fn ecdsa_sig(sig: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut outer = Reader::new(sig);
    let mut r = outer.sequence().ok()?;
    outer.finish().ok()?;
    let a = der::unsigned(r.expect(der::INTEGER).ok()?).ok()?.to_vec();
    let b = der::unsigned(r.expect(der::INTEGER).ok()?).ok()?.to_vec();
    r.finish().ok()?;
    Some((a, b))
}

/// Verify `sig` over `msg` with `key` and `alg`.
pub fn verify_signature(key: &PublicKey, alg: SigAlg, msg: &[u8], sig: &[u8]) -> Result<(), CertError> {
    match (key, alg) {
        (PublicKey::Rsa { n, e }, SigAlg::RsaPkcs1(h) | SigAlg::RsaPss(h)) => {
            let k = rsa::PublicKey { n: n.clone(), e: e.clone() };
            let hash = h.hash(msg);
            let ok = if matches!(alg, SigAlg::RsaPkcs1(_)) { rsa::verify_pkcs1(&k, h, &hash, sig) } else { rsa::verify_pss(&k, h, &hash, sig) };
            if ok {
                Ok(())
            } else {
                Err(CertError::BadSignature("RSA signature does not verify (or the key is smaller than 2048 bits)".into()))
            }
        }
        (PublicKey::Ec { curve, point }, SigAlg::Ecdsa(h)) => {
            let Some((r, s)) = ecdsa_sig(sig) else { return Err(CertError::BadSignature("malformed ECDSA signature".into())) };
            if ec::verify(*curve, point, &h.hash(msg), &r, &s) {
                Ok(())
            } else {
                Err(CertError::BadSignature("ECDSA signature does not verify".into()))
            }
        }
        (PublicKey::Other(_), _) => Err(CertError::Unsupported("unsupported public key algorithm".into())),
        (_, SigAlg::Unsupported) => Err(CertError::Unsupported("unsupported signature algorithm".into())),
        _ => Err(CertError::BadSignature("signature algorithm does not match the key".into())),
    }
}

/// A host to check a certificate against: a DNS name or an IP address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerName {
    Dns(String),
    Ip(Vec<u8>),
}

impl ServerName {
    pub fn parse(s: &str) -> Option<ServerName> {
        let s = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(s);
        if let Ok(ip) = s.parse::<std::net::IpAddr>() {
            return Some(ServerName::Ip(match ip {
                std::net::IpAddr::V4(a) => a.octets().to_vec(),
                std::net::IpAddr::V6(a) => a.octets().to_vec(),
            }));
        }
        let d = s.strip_suffix('.').unwrap_or(s).to_ascii_lowercase();
        let ok = !d.is_empty()
            && d.len() <= 253
            && d.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && !l.starts_with('-') && !l.ends_with('-'));
        ok.then_some(ServerName::Dns(d))
    }

    pub fn show(&self) -> String {
        match self {
            ServerName::Dns(d) => d.clone(),
            ServerName::Ip(a) if a.len() == 4 => std::net::Ipv4Addr::new(a[0], a[1], a[2], a[3]).to_string(),
            ServerName::Ip(a) => {
                let b: [u8; 16] = a.as_slice().try_into().unwrap_or([0; 16]);
                std::net::Ipv6Addr::from(b).to_string()
            }
        }
    }
}

/// RFC 6125: exact match, or a `*.` wildcard as the whole leftmost label matching one label.
fn dns_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.strip_suffix('.').unwrap_or(pattern);
    if let Some(rest) = p.strip_prefix("*.") {
        // At least two labels after the wildcard, and no wildcard elsewhere.
        if rest.contains('*') || !rest.contains('.') {
            return false;
        }
        match host.split_once('.') {
            Some((first, tail)) => !first.is_empty() && tail == rest,
            None => false,
        }
    } else {
        !p.contains('*') && p == host
    }
}

fn names_match(c: &Cert, name: &ServerName) -> bool {
    match name {
        ServerName::Dns(h) => c.dns_names.iter().any(|p| dns_matches(p, h)),
        ServerName::Ip(a) => c.ip_addrs.iter().any(|x| x == a),
    }
}

fn dns_in_subtree(name: &str, base: &str) -> bool {
    if base.is_empty() {
        return true;
    }
    if let Some(b) = base.strip_prefix('.') {
        return name.ends_with(&format!(".{b}"));
    }
    name == base || name.ends_with(&format!(".{base}"))
}

fn ip_in(addr: &[u8], net: &(Vec<u8>, Vec<u8>)) -> bool {
    addr.len() == net.0.len() && addr.iter().zip(&net.0).zip(&net.1).all(|((a, n), m)| a & m == n & m)
}

/// Apply `ca`'s name constraints to the end-entity certificate's names.
fn check_constraints(ca: &Cert, leaf: &Cert) -> Result<(), CertError> {
    let Some(nc) = &ca.name_constraints else { return Ok(()) };
    if nc.other_forms {
        return Err(CertError::Unsupported("name constraints on a name form other than DNS names and IP addresses".into()));
    }
    for d in &leaf.dns_names {
        let d = d.trim_start_matches("*.");
        if nc.excluded_dns.iter().any(|b| dns_in_subtree(d, b)) || (!nc.permitted_dns.is_empty() && !nc.permitted_dns.iter().any(|b| dns_in_subtree(d, b))) {
            return Err(CertError::NotAllowed(format!("the name `{d}` is outside the issuer's name constraints")));
        }
    }
    for a in &leaf.ip_addrs {
        let fam: Vec<&(Vec<u8>, Vec<u8>)> = nc.permitted_ip.iter().filter(|n| n.0.len() == a.len()).collect();
        if nc.excluded_ip.iter().any(|n| ip_in(a, n)) || (!fam.is_empty() && !fam.iter().any(|n| ip_in(a, n))) {
            return Err(CertError::NotAllowed("an IP address is outside the issuer's name constraints".into()));
        }
    }
    Ok(())
}

fn label(c: &Cert) -> String {
    c.common_name().map_or_else(|| "a certificate".to_string(), |n| format!("`{n}`"))
}

fn check_time(c: &Cert, now: i64) -> Result<(), CertError> {
    if now > c.not_after {
        return Err(CertError::Expired(format!("the certificate for {} has expired", label(c))));
    }
    if now < c.not_before {
        return Err(CertError::NotYetValid(format!("the certificate for {} is not valid yet", label(c))));
    }
    Ok(())
}

fn eku_allows(c: &Cert) -> bool {
    c.eku.as_ref().is_none_or(|l| l.iter().any(|o| o == oid::SERVER_AUTH || o == oid::ANY_EKU))
}

const MAX_DEPTH: usize = 8;
const MAX_SIGNATURES: usize = 64;

struct Search<'a> {
    leaf: &'a Cert,
    inter: &'a [Cert],
    anchors: &'a [Cert],
    now: i64,
    budget: usize,
    best: Option<CertError>,
}

impl Search<'_> {
    fn note(&mut self, e: CertError) {
        if self.best.is_none() {
            self.best = Some(e);
        }
    }

    /// Find an issuer for `child`, which already has `depth` CA certificates above the leaf.
    fn up(&mut self, child: &Cert, depth: usize, used: &mut Vec<usize>) -> bool {
        if depth > MAX_DEPTH {
            self.note(CertError::UnknownIssuer("the certificate chain is too long".into()));
            return false;
        }
        for a in self.anchors {
            if a.subject != child.issuer {
                continue;
            }
            if self.budget == 0 {
                return false;
            }
            self.budget -= 1;
            if let Err(e) = verify_signature(&a.key, child.sig_alg, &child.tbs, &child.signature) {
                self.note(e);
                continue;
            }
            if let Err(e) = check_time(a, self.now).and_then(|_| check_constraints(a, self.leaf)) {
                self.note(e);
                continue;
            }
            return true;
        }
        for (i, c) in self.inter.iter().enumerate() {
            if c.subject != child.issuer || used.contains(&i) {
                continue;
            }
            if self.budget == 0 {
                return false;
            }
            self.budget -= 1;
            if let Err(e) = verify_signature(&c.key, child.sig_alg, &child.tbs, &child.signature) {
                self.note(e);
                continue;
            }
            let usable = check_time(c, self.now).and_then(|_| {
                if !c.is_ca {
                    return Err(CertError::NotAllowed(format!("{} is not a certificate authority", label(c))));
                }
                if c.path_len.is_some_and(|n| (depth as u64) > n) {
                    return Err(CertError::NotAllowed(format!("{} allows a shorter chain", label(c))));
                }
                if c.key_usage.is_some_and(|ku| ku & (1 << 5) == 0) {
                    return Err(CertError::NotAllowed(format!("{} may not sign certificates", label(c))));
                }
                if !eku_allows(c) {
                    return Err(CertError::NotAllowed(format!("{} is not for TLS servers", label(c))));
                }
                if c.unknown_critical {
                    return Err(CertError::Unsupported(format!("{} has an unsupported critical extension", label(c))));
                }
                check_constraints(c, self.leaf)
            });
            if let Err(e) = usable {
                self.note(e);
                continue;
            }
            used.push(i);
            if self.up(c, depth + 1, used) {
                return true;
            }
            used.pop();
        }
        false
    }
}

/// Validate a server's chain (`chain[0]` is its certificate) for `name` at Unix time `now`.
pub fn verify_server(chain: &[Vec<u8>], name: &ServerName, trust: &TrustStore, now: i64) -> Result<Cert, CertError> {
    let Some(first) = chain.first() else { return Err(CertError::BadEncoding("the server sent no certificate".into())) };
    let leaf = Cert::parse(first).map_err(|_| CertError::BadEncoding("the server's certificate cannot be parsed".into()))?;
    let mut inter = Vec::new();
    for c in &chain[1..] {
        // Unparseable extra certificates are skipped: the path may not need them.
        if let Ok(x) = Cert::parse(c) {
            inter.push(x);
        }
    }
    if !names_match(&leaf, name) {
        let names: Vec<String> = leaf.dns_names.iter().cloned().chain(leaf.ip_addrs.iter().map(|a| ServerName::Ip(a.clone()).show())).collect();
        return Err(CertError::NameMismatch(format!(
            "the certificate is for {} and not for `{}`",
            if names.is_empty() { "no DNS name or IP address".to_string() } else { names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ") },
            name.show()
        )));
    }
    check_time(&leaf, now)?;
    if leaf.is_ca {
        return Err(CertError::NotAllowed("the server's certificate is a CA certificate".into()));
    }
    if leaf.key_usage.is_some_and(|ku| ku & 1 == 0) {
        return Err(CertError::NotAllowed("the server's certificate may not be used for signatures".into()));
    }
    if !eku_allows(&leaf) {
        return Err(CertError::NotAllowed("the server's certificate is not for TLS servers".into()));
    }
    if leaf.unknown_critical {
        return Err(CertError::Unsupported("the server's certificate has an unsupported critical extension".into()));
    }
    let mut s = Search { leaf: &leaf, inter: &inter, anchors: &trust.anchors, now, budget: MAX_SIGNATURES, best: None };
    if s.up(&leaf, 0, &mut Vec::new()) {
        return Ok(leaf);
    }
    Err(s.best.unwrap_or_else(|| CertError::UnknownIssuer(format!("the certificate for {} is not signed by a trusted certificate authority", label(&leaf)))))
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The hash a signature algorithm uses (for messages).
pub fn hash_of(alg: SigAlg) -> Option<HashAlg> {
    match alg {
        SigAlg::RsaPkcs1(h) | SigAlg::RsaPss(h) | SigAlg::Ecdsa(h) => Some(h),
        SigAlg::Unsupported => None,
    }
}

/// The trusted roots of the Windows system store. Certificates that cannot be parsed are
/// skipped. Windows adds some roots only when one of its own programs first needs them.
#[cfg(windows)]
fn windows_roots() -> Result<TrustStore, String> {
    #[repr(C)]
    struct CertContext {
        encoding: u32,
        encoded: *const u8,
        len: u32,
        info: *const std::ffi::c_void,
        store: *mut std::ffi::c_void,
    }
    #[link(name = "crypt32")]
    extern "system" {
        fn CertOpenSystemStoreW(provider: usize, name: *const u16) -> *mut std::ffi::c_void;
        fn CertEnumCertificatesInStore(store: *mut std::ffi::c_void, previous: *const CertContext) -> *const CertContext;
        fn CertCloseStore(store: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    let name: Vec<u16> = "ROOT\0".encode_utf16().collect();
    // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
    let store = unsafe { CertOpenSystemStoreW(0, name.as_ptr()) };
    if store.is_null() {
        return Err("cannot open the Windows root certificate store".into());
    }
    let mut anchors = Vec::new();
    let mut at: *const CertContext = std::ptr::null();
    loop {
        // SAFETY: `store` is open, and `at` is null or the context the last call returned, which
        // this call frees.
        at = unsafe { CertEnumCertificatesInStore(store, at) };
        if at.is_null() {
            break;
        }
        // SAFETY: a non-null context holds `len` bytes of certificate at `encoded`, valid until
        // the next call.
        let der = unsafe { std::slice::from_raw_parts((*at).encoded, (*at).len as usize) };
        if let Ok(c) = Cert::parse(der) {
            anchors.push(c);
        }
    }
    // SAFETY: `store` is open and no context of it is held.
    unsafe { CertCloseStore(store, 0) };
    if anchors.is_empty() {
        return Err("the Windows root certificate store holds no usable certificate".into());
    }
    Ok(TrustStore { anchors })
}
