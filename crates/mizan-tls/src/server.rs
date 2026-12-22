//! The TLS 1.3 server handshake: one certificate chain and key, no client certificates, no
//! session resumption or early data.
use crate::client::{ext, HRR_RANDOM};
use crate::codec::{self, Buf};
use crate::crypto::random;
use crate::keys::SigningKey;
use crate::kx::{self, KeyShare};
use crate::tls::{alert, content, finished, hs, proto, Error, Io, Keys, Records, Schedule, Session, Suite, TlsError, Transcript};
use crate::x509::Cert;

pub struct ServerConfig {
    pub chain: Vec<Vec<u8>>,
    pub key: SigningKey,
    /// ALPN protocols we accept, most preferred first (empty: ignore ALPN).
    pub alpn: Vec<Vec<u8>>,
}

impl ServerConfig {
    /// From a PEM certificate chain (server certificate first) and a PEM private key.
    pub fn from_pem(chain_pem: &str, key_pem: &str, alpn: Vec<Vec<u8>>) -> Result<ServerConfig, String> {
        let mut chain = Vec::new();
        for (label, der) in crate::pem::parse(chain_pem)? {
            if label == "CERTIFICATE" {
                chain.push(der);
            }
        }
        let Some(first) = chain.first() else { return Err("the certificate chain holds no CERTIFICATE block".into()) };
        let leaf = Cert::parse(first).map_err(|_| "the server certificate cannot be parsed".to_string())?;
        for (i, c) in chain.iter().enumerate().skip(1) {
            Cert::parse(c).map_err(|_| format!("certificate {} of the chain cannot be parsed", i + 1))?;
        }
        let key = SigningKey::from_pem(key_pem)?;
        if !key.matches(&leaf.key) {
            return Err("the private key does not belong to the server certificate".into());
        }
        if let SigningKey::Rsa(k) = &key {
            let bits = k.n.len() * 8 - k.n.first().map_or(8, |b| b.leading_zeros() as usize);
            if !(2048..=8192).contains(&bits) {
                return Err(format!("RSA keys must have 2048 to 8192 bits (this one has {bits})"));
            }
        }
        Ok(ServerConfig { chain, key, alpn })
    }
}

struct ClientHello {
    session_id: Vec<u8>,
    suites: Vec<u16>,
    sni: Option<String>,
    groups: Vec<u16>,
    shares: Vec<(u16, Vec<u8>)>,
    schemes: Vec<u16>,
    alpn: Option<Vec<Vec<u8>>>,
    cookie: bool,
    early_data: bool,
}

fn parse_client_hello(body: &[u8]) -> Result<ClientHello, TlsError> {
    let mut b = Buf::new(body);
    b.u16()?;
    b.take(32)?;
    let session_id = b.vec8()?.to_vec();
    if session_id.len() > 32 {
        return Err(crate::tls::decode_err("ClientHello"));
    }
    let mut sb = Buf::new(b.vec16()?);
    let mut suites = Vec::new();
    while !sb.is_empty() {
        suites.push(sb.u16()?);
    }
    if b.vec8()? != [0] {
        return Err(proto(alert::ILLEGAL_PARAMETER, "the ClientHello offers compression"));
    }
    let exts = if b.is_empty() { Vec::new() } else { codec::extensions(b.vec16()?)? };
    b.done()?;
    let mut ch = ClientHello { session_id, suites, sni: None, groups: Vec::new(), shares: Vec::new(), schemes: Vec::new(), alpn: None, cookie: false, early_data: false };
    let mut versions = false;
    for (i, (t, v)) in exts.iter().enumerate() {
        let mut b = Buf::new(v);
        match *t {
            ext::SUPPORTED_VERSIONS => {
                let mut l = Buf::new(b.vec8()?);
                while !l.is_empty() {
                    if l.u16()? == 0x0304 {
                        versions = true;
                    }
                }
            }
            ext::SERVER_NAME => {
                let mut l = Buf::new(b.vec16()?);
                while !l.is_empty() {
                    let typ = l.u8()?;
                    let n = l.vec16()?;
                    if typ == 0 {
                        let s = std::str::from_utf8(n).map_err(|_| crate::tls::decode_err("server_name"))?;
                        ch.sni = Some(s.to_ascii_lowercase());
                    }
                }
            }
            ext::SUPPORTED_GROUPS => {
                let mut l = Buf::new(b.vec16()?);
                while !l.is_empty() {
                    ch.groups.push(l.u16()?);
                }
            }
            ext::KEY_SHARE => {
                let mut l = Buf::new(b.vec16()?);
                while !l.is_empty() {
                    let g = l.u16()?;
                    let k = l.vec16()?.to_vec();
                    if ch.shares.iter().any(|(x, _)| *x == g) {
                        return Err(proto(alert::ILLEGAL_PARAMETER, "two key shares for one group"));
                    }
                    ch.shares.push((g, k));
                }
            }
            ext::SIGNATURE_ALGORITHMS => {
                let mut l = Buf::new(b.vec16()?);
                while !l.is_empty() {
                    ch.schemes.push(l.u16()?);
                }
            }
            ext::ALPN => {
                let mut l = Buf::new(b.vec16()?);
                let mut list = Vec::new();
                while !l.is_empty() {
                    let p = l.vec8()?;
                    if p.is_empty() {
                        return Err(crate::tls::decode_err("ALPN"));
                    }
                    list.push(p.to_vec());
                }
                ch.alpn = Some(list);
            }
            ext::COOKIE => {
                ch.cookie = true;
                b.vec16()?;
            }
            ext::EARLY_DATA => {
                ch.early_data = true;
            }
            // pre_shared_key must be the last extension.
            ext::PRE_SHARED_KEY if i + 1 != exts.len() => return Err(proto(alert::ILLEGAL_PARAMETER, "pre_shared_key is not the last extension")),
            _ => continue,
        }
        b.done()?;
    }
    if !versions {
        return Err(proto(alert::PROTOCOL_VERSION, "the client does not offer TLS 1.3 (this server speaks only TLS 1.3)"));
    }
    if ch.schemes.is_empty() {
        return Err(proto(alert::MISSING_EXTENSION, "the ClientHello has no signature_algorithms"));
    }
    if ch.groups.is_empty() {
        return Err(proto(alert::MISSING_EXTENSION, "the ClientHello has no supported_groups"));
    }
    Ok(ch)
}

/// Run the server handshake over `io`.
pub fn accept<I: Io>(io: &mut I, cfg: &ServerConfig) -> Result<Session, Error<I::Error>> {
    let mut rec = Records::default();
    match handshake(io, cfg, &mut rec) {
        Ok(s) => Ok(s),
        Err(e) => {
            if let Error::Tls(TlsError::Protocol { alert, .. }) = &e {
                rec.send_alert(io, *alert);
            }
            Err(e)
        }
    }
}

fn server_hello(random: &[u8; 32], session_id: &[u8], suite: Suite, exts: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    codec::put16(&mut b, 0x0303);
    b.extend_from_slice(random);
    codec::vec8(&mut b, session_id);
    codec::put16(&mut b, suite.id());
    b.push(0);
    codec::vec16(&mut b, exts);
    codec::handshake(hs::SERVER_HELLO, &b)
}

fn handshake<I: Io>(io: &mut I, cfg: &ServerConfig, rec: &mut Records) -> Result<Session, Error<I::Error>> {
    let mut tr = Transcript::default();
    let (typ, body, msg) = rec.handshake_msg(io)?;
    if typ != hs::CLIENT_HELLO {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "expected ClientHello").into());
    }
    rec.check_boundary()?;
    let mut ch = parse_client_hello(&body)?;
    if ch.cookie {
        return Err(proto(alert::ILLEGAL_PARAMETER, "a cookie in the first ClientHello").into());
    }
    tr.add(&msg);
    rec.allow_ccs = true;
    let suite = Suite::preferred()
        .into_iter()
        .find(|s| ch.suites.contains(&s.id()))
        .ok_or_else(|| proto(alert::HANDSHAKE_FAILURE, "no cipher suite in common (we support the three TLS 1.3 AEAD suites)"))?;
    let ours = kx::schemes_for(&cfg.key);
    let scheme = *ours.iter().find(|s| ch.schemes.contains(s)).ok_or_else(|| proto(alert::HANDSHAKE_FAILURE, "no signature scheme in common with the client"))?;
    let alpn = match (&ch.alpn, cfg.alpn.is_empty()) {
        (Some(offered), false) => Some(cfg.alpn.iter().find(|p| offered.contains(p)).cloned().ok_or_else(|| proto(alert::NO_APPLICATION_PROTOCOL, "no ALPN protocol in common"))?),
        _ => None,
    };
    let compat = !ch.session_id.is_empty();
    let mut sent_ccs = false;
    let shared_share = kx::GROUPS.iter().find_map(|g| ch.shares.iter().find(|(x, _)| x == g).cloned());
    let (group, peer) = match shared_share {
        Some(x) => x,
        None => {
            let g = *kx::GROUPS.iter().find(|g| ch.groups.contains(g)).ok_or_else(|| proto(alert::HANDSHAKE_FAILURE, "no key exchange group in common"))?;
            // HelloRetryRequest for group g.
            let mut e = Vec::new();
            codec::ext(&mut e, ext::SUPPORTED_VERSIONS, &[0x03, 0x04]);
            codec::ext(&mut e, ext::KEY_SHARE, &g.to_be_bytes());
            let hrr = server_hello(&HRR_RANDOM, &ch.session_id, suite, &e);
            tr.restart_for_retry(suite.hash());
            tr.add(&hrr);
            rec.send(io, content::HANDSHAKE, &hrr)?;
            if compat {
                rec.send_ccs(io)?;
                sent_ccs = true;
            }
            let (typ, body, msg) = rec.handshake_msg(io)?;
            if typ != hs::CLIENT_HELLO {
                return Err(proto(alert::UNEXPECTED_MESSAGE, "expected the second ClientHello").into());
            }
            rec.check_boundary()?;
            let ch2 = parse_client_hello(&body)?;
            if !ch2.suites.contains(&suite.id()) || ch2.session_id != ch.session_id {
                return Err(proto(alert::ILLEGAL_PARAMETER, "the second ClientHello does not match the first").into());
            }
            let Some(share) = ch2.shares.iter().find(|(x, _)| *x == g).cloned() else {
                return Err(proto(alert::ILLEGAL_PARAMETER, "the second ClientHello has no key share for the requested group").into());
            };
            if ch2.shares.len() != 1 {
                return Err(proto(alert::ILLEGAL_PARAMETER, "the second ClientHello has extra key shares").into());
            }
            tr.add(&msg);
            ch.sni = ch2.sni.or(ch.sni);
            share
        }
    };
    if !tr_started(&tr) {
        tr.start(suite.hash());
    }
    let share = KeyShare::new(group);
    let shared = share.agree(&peer)?;
    let mut e = Vec::new();
    codec::ext(&mut e, ext::SUPPORTED_VERSIONS, &[0x03, 0x04]);
    let mut ks = Vec::new();
    codec::put16(&mut ks, group);
    codec::vec16(&mut ks, &share.public);
    codec::ext(&mut e, ext::KEY_SHARE, &ks);
    let sh = server_hello(&random::array(), &ch.session_id, suite, &e);
    tr.add(&sh);
    rec.send(io, content::HANDSHAKE, &sh)?;
    if compat && !sent_ccs {
        rec.send_ccs(io)?;
    }
    let sched = Schedule::new(suite.hash(), &shared, &tr.hash());
    rec.write = Some(Keys::new(suite, &sched.server_hs));
    rec.read = Some(Keys::new(suite, &sched.client_hs));

    let mut flight = Vec::new();
    let mut ee = Vec::new();
    if let Some(p) = &alpn {
        let mut list = Vec::new();
        codec::vec8(&mut list, p);
        let mut v = Vec::new();
        codec::vec16(&mut v, &list);
        codec::ext(&mut ee, ext::ALPN, &v);
    }
    let mut body = Vec::new();
    codec::vec16(&mut body, &ee);
    let m = codec::handshake(hs::ENCRYPTED_EXTENSIONS, &body);
    tr.add(&m);
    flight.extend_from_slice(&m);

    let mut list = Vec::new();
    for c in &cfg.chain {
        codec::vec24(&mut list, c);
        codec::vec16(&mut list, &[]);
    }
    let mut body = vec![0u8];
    codec::vec24(&mut body, &list);
    let m = codec::handshake(hs::CERTIFICATE, &body);
    tr.add(&m);
    flight.extend_from_slice(&m);

    let sig = kx::sign(&cfg.key, scheme, &kx::cv_content(true, &tr.hash()))?;
    let mut body = Vec::new();
    codec::put16(&mut body, scheme);
    codec::vec16(&mut body, &sig);
    let m = codec::handshake(hs::CERTIFICATE_VERIFY, &body);
    tr.add(&m);
    flight.extend_from_slice(&m);

    let m = codec::handshake(hs::FINISHED, &finished(suite.hash(), &sched.server_hs, &tr.hash()));
    tr.add(&m);
    flight.extend_from_slice(&m);
    rec.send(io, content::HANDSHAKE, &flight)?;
    let (c_ap, s_ap) = sched.application(&tr.hash());
    rec.write = Some(Keys::new(suite, &s_ap));

    let (typ, body, msg) = rec.handshake_msg(io)?;
    if typ != hs::FINISHED {
        return Err(proto(alert::UNEXPECTED_MESSAGE, "expected the client's Finished").into());
    }
    let want = finished(suite.hash(), &sched.client_hs, &tr.hash());
    if !crate::crypto::ct::eq(&want, &body) {
        return Err(proto(alert::DECRYPT_ERROR, "the client's Finished message does not verify").into());
    }
    let _ = msg;
    rec.check_boundary()?;
    rec.read = Some(Keys::new(suite, &c_ap));
    rec.allow_ccs = false;
    let _ = ch.early_data;
    let mut s = Session::new(std::mem::take(rec), suite, false);
    s.alpn = alpn;
    s.server_name = ch.sni;
    Ok(s)
}

fn tr_started(tr: &Transcript) -> bool {
    tr.started()
}
