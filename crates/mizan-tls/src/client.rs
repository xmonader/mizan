//! The TLS 1.3 client handshake (RFC 8446 section 4), with HelloRetryRequest, hostname
//! verification and certificate chain validation.
use crate::codec::{self, Buf};
use crate::crypto::random;
use crate::kx::{self, KeyShare};
use crate::tls::{alert, content, decode_err, finished, hs, proto, Error, Io, Keys, Records, Schedule, Session, Suite, TlsError, Transcript};
use crate::verify::{self, ServerName, TrustStore};
use crate::x509::Cert;
use std::sync::Arc;

pub const HRR_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

pub mod ext {
    pub const SERVER_NAME: u16 = 0;
    pub const SUPPORTED_GROUPS: u16 = 10;
    pub const SIGNATURE_ALGORITHMS: u16 = 13;
    pub const ALPN: u16 = 16;
    pub const PRE_SHARED_KEY: u16 = 41;
    pub const EARLY_DATA: u16 = 42;
    pub const SUPPORTED_VERSIONS: u16 = 43;
    pub const COOKIE: u16 = 44;
    pub const KEY_SHARE: u16 = 51;
}

#[derive(Clone)]
pub struct ClientConfig {
    pub trust: Arc<TrustStore>,
    /// ALPN protocols to offer, most preferred first (empty: no ALPN).
    pub alpn: Vec<Vec<u8>>,
    /// The time certificates are checked at (Unix seconds); `None` is the current time.
    pub now: Option<i64>,
    /// Key exchange groups to offer (empty: X25519, P-256, P-384); the first gets a key share.
    pub groups: Vec<u16>,
}

impl ClientConfig {
    pub fn new(trust: Arc<TrustStore>) -> ClientConfig {
        ClientConfig { trust, alpn: Vec::new(), now: None, groups: Vec::new() }
    }

    fn groups(&self) -> Vec<u16> {
        if self.groups.is_empty() {
            kx::GROUPS.to_vec()
        } else {
            self.groups.iter().copied().filter(|g| kx::GROUPS.contains(g)).collect()
        }
    }
}

struct Hello {
    random: [u8; 32],
    session_id: [u8; 32],
}

fn client_hello(h: &Hello, sni: Option<&str>, share: &KeyShare, cookie: Option<&[u8]>, alpn: &[Vec<u8>], offered: &[u16]) -> Vec<u8> {
    let mut b = Vec::with_capacity(512);
    codec::put16(&mut b, 0x0303);
    b.extend_from_slice(&h.random);
    codec::vec8(&mut b, &h.session_id);
    let mut suites = Vec::new();
    for s in Suite::preferred() {
        codec::put16(&mut suites, s.id());
    }
    codec::vec16(&mut b, &suites);
    codec::vec8(&mut b, &[0]);
    let mut e = Vec::new();
    if let Some(name) = sni {
        let mut list = vec![0u8];
        codec::vec16(&mut list, name.as_bytes());
        let mut v = Vec::new();
        codec::vec16(&mut v, &list);
        codec::ext(&mut e, ext::SERVER_NAME, &v);
    }
    let mut groups = Vec::new();
    for g in offered {
        codec::put16(&mut groups, *g);
    }
    let mut v = Vec::new();
    codec::vec16(&mut v, &groups);
    codec::ext(&mut e, ext::SUPPORTED_GROUPS, &v);
    let mut sigs = Vec::new();
    for s in kx::SCHEMES {
        codec::put16(&mut sigs, s);
    }
    let mut v = Vec::new();
    codec::vec16(&mut v, &sigs);
    codec::ext(&mut e, ext::SIGNATURE_ALGORITHMS, &v);
    if !alpn.is_empty() {
        let mut list = Vec::new();
        for p in alpn {
            codec::vec8(&mut list, p);
        }
        let mut v = Vec::new();
        codec::vec16(&mut v, &list);
        codec::ext(&mut e, ext::ALPN, &v);
    }
    codec::ext(&mut e, ext::SUPPORTED_VERSIONS, &[2, 0x03, 0x04]);
    if let Some(c) = cookie {
        let mut v = Vec::new();
        codec::vec16(&mut v, c);
        codec::ext(&mut e, ext::COOKIE, &v);
    }
    let mut entry = Vec::new();
    codec::put16(&mut entry, share.group);
    codec::vec16(&mut entry, &share.public);
    let mut v = Vec::new();
    codec::vec16(&mut v, &entry);
    codec::ext(&mut e, ext::KEY_SHARE, &v);
    codec::vec16(&mut b, &e);
    codec::handshake(hs::CLIENT_HELLO, &b)
}

struct ServerHello<'a> {
    random: &'a [u8],
    suite: u16,
    exts: Vec<(u16, &'a [u8])>,
}

fn parse_server_hello<'a>(body: &'a [u8], session_id: &[u8]) -> Result<ServerHello<'a>, TlsError> {
    let mut b = Buf::new(body);
    let version = b.u16()?;
    let random = b.take(32)?;
    let echo = b.vec8()?;
    let suite = b.u16()?;
    let comp = b.u8()?;
    let exts = if b.is_empty() { Vec::new() } else { codec::extensions(b.vec16()?)? };
    b.done()?;
    if version != 0x0303 || comp != 0 {
        return Err(proto(alert::ILLEGAL_PARAMETER, "bad ServerHello version or compression"));
    }
    if echo != session_id {
        return Err(proto(alert::ILLEGAL_PARAMETER, "the server did not echo the session id"));
    }
    match exts.iter().find(|(t, _)| *t == ext::SUPPORTED_VERSIONS) {
        Some((_, [0x03, 0x04])) => {}
        Some(_) => return Err(proto(alert::ILLEGAL_PARAMETER, "the server chose a TLS version we did not offer")),
        None => return Err(proto(alert::PROTOCOL_VERSION, "the server does not support TLS 1.3 (this client speaks only TLS 1.3)")),
    }
    Ok(ServerHello { random, suite, exts })
}

/// Run the client handshake over `io` for the host `name` (a DNS name or an IP address).
pub fn connect<I: Io>(io: &mut I, cfg: &ClientConfig, name: &str) -> Result<Session, Error<I::Error>> {
    let mut rec = Records::default();
    rec.first_record_version = 0x0301;
    match handshake(io, cfg, name, &mut rec) {
        Ok(s) => Ok(s),
        Err(e) => {
            match &e {
                Error::Tls(TlsError::Protocol { alert, .. }) => rec.send_alert(io, *alert),
                Error::Tls(TlsError::Certificate(c)) => rec.send_alert(io, c.alert()),
                _ => {}
            }
            Err(e)
        }
    }
}

fn handshake<I: Io>(io: &mut I, cfg: &ClientConfig, name: &str, rec: &mut Records) -> Result<Session, Error<I::Error>> {
    let server = ServerName::parse(name).ok_or_else(|| TlsError::Certificate(verify::CertError::NameMismatch(format!("`{name}` is not a valid host name"))))?;
    let sni = match &server {
        ServerName::Dns(d) => Some(d.clone()),
        ServerName::Ip(_) => None,
    };
    let hello = Hello { random: random::array(), session_id: random::array() };
    let offered = cfg.groups();
    let Some(first) = offered.first() else { return Err(proto(alert::INTERNAL_ERROR, "no supported key exchange group configured").into()) };
    let mut share = KeyShare::new(*first);
    let mut tr = Transcript::default();
    let ch1 = client_hello(&hello, sni.as_deref(), &share, None, &cfg.alpn, &offered);
    tr.add(&ch1);
    rec.send(io, content::HANDSHAKE, &ch1)?;
    rec.allow_ccs = true;

    let (mut typ, mut body, mut msg) = rec.handshake_msg(io)?;
    if typ != hs::SERVER_HELLO {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "expected ServerHello").into());
    }
    let mut retried_suite = None;
    let mut sent_ccs = false;
    {
        let sh = parse_server_hello(&body, &hello.session_id)?;
        if sh.random == HRR_RANDOM {
            let suite = Suite::from_id(sh.suite).ok_or_else(|| proto(alert::ILLEGAL_PARAMETER, "the server chose a cipher suite we did not offer"))?;
            let mut cookie = None;
            let mut group = None;
            for (t, v) in &sh.exts {
                match *t {
                    ext::SUPPORTED_VERSIONS => {}
                    ext::COOKIE => {
                        let mut b = Buf::new(v);
                        let c = b.vec16()?;
                        b.done()?;
                        if c.is_empty() {
                            return Err(decode_err("cookie").into());
                        }
                        cookie = Some(c.to_vec());
                    }
                    ext::KEY_SHARE => {
                        let mut b = Buf::new(v);
                        let g = b.u16()?;
                        b.done()?;
                        if !offered.contains(&g) || g == share.group {
                            return Err(proto(alert::ILLEGAL_PARAMETER, "the server asked for a key share group we did not offer").into());
                        }
                        group = Some(g);
                    }
                    _ => return Err(proto(alert::UNSUPPORTED_EXTENSION, "unexpected extension in HelloRetryRequest").into()),
                }
            }
            if cookie.is_none() && group.is_none() {
                return Err(proto(alert::ILLEGAL_PARAMETER, "a HelloRetryRequest that changes nothing").into());
            }
            if let Some(g) = group {
                share = KeyShare::new(g);
            }
            tr.restart_for_retry(suite.hash());
            tr.add(&msg);
            rec.check_boundary()?;
            rec.send_ccs(io)?;
            sent_ccs = true;
            let ch2 = client_hello(&hello, sni.as_deref(), &share, cookie.as_deref(), &cfg.alpn, &offered);
            tr.add(&ch2);
            rec.send(io, content::HANDSHAKE, &ch2)?;
            retried_suite = Some(suite);
            (typ, body, msg) = rec.handshake_msg(io)?;
            if typ != hs::SERVER_HELLO {
                return Err(proto(alert::UNEXPECTED_MESSAGE, "expected ServerHello").into());
            }
        }
    }
    let sh = parse_server_hello(&body, &hello.session_id)?;
    if sh.random == HRR_RANDOM {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "a second HelloRetryRequest").into());
    }
    let suite = Suite::from_id(sh.suite).ok_or_else(|| proto(alert::ILLEGAL_PARAMETER, "the server chose a cipher suite we did not offer"))?;
    if retried_suite.is_some_and(|s| s != suite) {
        return Err(proto(alert::ILLEGAL_PARAMETER, "the cipher suite changed after HelloRetryRequest").into());
    }
    let mut peer_share = None;
    for (t, v) in &sh.exts {
        match *t {
            ext::SUPPORTED_VERSIONS => {}
            ext::KEY_SHARE => {
                let mut b = Buf::new(v);
                let g = b.u16()?;
                let k = b.vec16()?;
                b.done()?;
                if g != share.group {
                    return Err(proto(alert::ILLEGAL_PARAMETER, "the server's key share is for a group we did not send").into());
                }
                peer_share = Some(k);
            }
            ext::PRE_SHARED_KEY => return Err(proto(alert::ILLEGAL_PARAMETER, "the server selected a PSK we did not offer").into()),
            _ => return Err(proto(alert::UNSUPPORTED_EXTENSION, "unexpected extension in ServerHello").into()),
        }
    }
    let peer_share = peer_share.ok_or_else(|| proto(alert::MISSING_EXTENSION, "the ServerHello has no key share"))?;
    let shared = share.agree(peer_share)?;
    if retried_suite.is_none() {
        tr.start(suite.hash());
    }
    tr.add(&msg);
    let sched = Schedule::new(suite.hash(), &shared, &tr.hash());
    rec.check_boundary()?;
    rec.read = Some(Keys::new(suite, &sched.server_hs));
    // From here on our alerts go out under the client handshake keys (the ChangeCipherSpec
    // record is always sent in the clear).
    rec.write = Some(Keys::new(suite, &sched.client_hs));

    // EncryptedExtensions
    let (typ, body, msg) = rec.handshake_msg(io)?;
    if typ != hs::ENCRYPTED_EXTENSIONS {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "expected EncryptedExtensions").into());
    }
    let mut b = Buf::new(&body);
    let exts = codec::extensions(b.vec16()?)?;
    b.done()?;
    let mut alpn = None;
    for (t, v) in &exts {
        match *t {
            ext::SERVER_NAME if sni.is_some() && v.is_empty() => {}
            ext::SUPPORTED_GROUPS => {}
            ext::ALPN if !cfg.alpn.is_empty() => {
                let mut b = Buf::new(v);
                let mut list = Buf::new(b.vec16()?);
                b.done()?;
                let p = list.vec8()?;
                list.done()?;
                if !cfg.alpn.iter().any(|x| x.as_slice() == p) {
                    return Err(proto(alert::ILLEGAL_PARAMETER, "the server chose an ALPN protocol we did not offer").into());
                }
                alpn = Some(p.to_vec());
            }
            _ => return Err(proto(alert::UNSUPPORTED_EXTENSION, format!("unexpected extension {t} in EncryptedExtensions")).into()),
        }
    }
    tr.add(&msg);

    // CertificateRequest (optional), Certificate, CertificateVerify, Finished
    let (mut typ, mut body, mut msg) = rec.handshake_msg(io)?;
    let mut cert_request: Option<Vec<u8>> = None;
    if typ == hs::CERTIFICATE_REQUEST {
        let mut b = Buf::new(&body);
        let ctx = b.vec8()?.to_vec();
        codec::extensions(b.vec16()?)?;
        b.done()?;
        cert_request = Some(ctx);
        tr.add(&msg);
        (typ, body, msg) = rec.handshake_msg(io)?;
    }
    if typ != hs::CERTIFICATE {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "expected Certificate").into());
    }
    let mut b = Buf::new(&body);
    if !b.vec8()?.is_empty() {
        return Err(proto(alert::ILLEGAL_PARAMETER, "a server Certificate with a request context").into());
    }
    let mut list = Buf::new(b.vec24()?);
    b.done()?;
    let mut chain = Vec::new();
    while !list.is_empty() {
        let c = list.vec24()?;
        list.vec16()?;
        if c.is_empty() {
            return Err(decode_err("Certificate").into());
        }
        chain.push(c.to_vec());
    }
    if chain.is_empty() {
        return Err(proto(alert::DECODE_ERROR, "the server sent an empty certificate chain").into());
    }
    let leaf: Cert = verify::verify_server(&chain, &server, &cfg.trust, cfg.now.unwrap_or_else(verify::now)).map_err(TlsError::Certificate)?;
    tr.add(&msg);

    let (typ, body, msg) = rec.handshake_msg(io)?;
    if typ != hs::CERTIFICATE_VERIFY {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "expected CertificateVerify").into());
    }
    let mut b = Buf::new(&body);
    let scheme = b.u16()?;
    let sig = b.vec16()?;
    b.done()?;
    if !kx::SCHEMES[..5].contains(&scheme) {
        return Err(proto(alert::ILLEGAL_PARAMETER, format!("the server signed with scheme 0x{scheme:04x}, which TLS 1.3 does not allow or we did not offer")).into());
    }
    kx::verify_cv(scheme, &leaf.key, &kx::cv_content(true, &tr.hash()), sig)?;
    tr.add(&msg);

    let (typ, body, msg) = rec.handshake_msg(io)?;
    if typ != hs::FINISHED {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "expected Finished").into());
    }
    let want = finished(suite.hash(), &sched.server_hs, &tr.hash());
    if !crate::crypto::ct::eq(&want, &body) {
        return Err(proto(alert::DECRYPT_ERROR, "the server's Finished message does not verify").into());
    }
    tr.add(&msg);
    rec.check_boundary()?;
    let (c_ap, s_ap) = sched.application(&tr.hash());
    rec.read = Some(Keys::new(suite, &s_ap));

    if !sent_ccs {
        rec.send_ccs(io)?;
    }
    if let Some(ctx) = cert_request {
        // We have no client certificate: an empty Certificate, and no CertificateVerify.
        let mut body = Vec::new();
        codec::vec8(&mut body, &ctx);
        codec::vec24(&mut body, &[]);
        let m = codec::handshake(hs::CERTIFICATE, &body);
        tr.add(&m);
        rec.send(io, content::HANDSHAKE, &m)?;
    }
    let fin = codec::handshake(hs::FINISHED, &finished(suite.hash(), &sched.client_hs, &tr.hash()));
    rec.send(io, content::HANDSHAKE, &fin)?;
    rec.write = Some(Keys::new(suite, &c_ap));
    rec.allow_ccs = false;

    let mut s = Session::new(std::mem::take(rec), suite, true);
    s.alpn = alpn;
    s.server_name = Some(server.show());
    s.peer_certs = chain;
    Ok(s)
}
