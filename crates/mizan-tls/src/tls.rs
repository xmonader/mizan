//! The TLS 1.3 record layer, key schedule and established session (RFC 8446).
use crate::codec;
use crate::crypto::aead::{Aead, AeadAlg};
use crate::crypto::sha2::{hkdf_expand, hkdf_extract, hmac, HashAlg, Hasher};
use crate::verify::CertError;
use std::fmt;

/// The byte stream TLS runs over. `read` returns 0 at end of stream.
pub trait Io {
    type Error;
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error>;
    fn write_all(&mut self, data: &[u8]) -> Result<(), Self::Error>;
}

/// Why TLS failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsError {
    /// The peer's certificate was not accepted.
    Certificate(CertError),
    /// The peer sent a fatal alert.
    Alert(u8),
    /// We found a protocol violation (and sent this alert).
    Protocol { alert: u8, message: String },
    /// The connection ended in the middle of the handshake, or without close_notify.
    Eof(String),
    /// The session already failed or was closed.
    Closed,
}

impl fmt::Display for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            TlsError::Certificate(e) => write!(f, "{e}"),
            TlsError::Alert(a) => write!(f, "the peer sent the alert {}", alert_name(*a)),
            TlsError::Protocol { message, .. } => write!(f, "{message}"),
            TlsError::Eof(m) => write!(f, "{m}"),
            TlsError::Closed => write!(f, "the TLS session is closed"),
        }
    }
}

#[derive(Debug)]
pub enum Error<E> {
    Io(E),
    Tls(TlsError),
}

impl<E> From<TlsError> for Error<E> {
    fn from(e: TlsError) -> Error<E> {
        Error::Tls(e)
    }
}

pub mod alert {
    pub const CLOSE_NOTIFY: u8 = 0;
    pub const UNEXPECTED_MESSAGE: u8 = 10;
    pub const BAD_RECORD_MAC: u8 = 20;
    pub const RECORD_OVERFLOW: u8 = 22;
    pub const HANDSHAKE_FAILURE: u8 = 40;
    pub const BAD_CERTIFICATE: u8 = 42;
    pub const ILLEGAL_PARAMETER: u8 = 47;
    pub const DECODE_ERROR: u8 = 50;
    pub const DECRYPT_ERROR: u8 = 51;
    pub const PROTOCOL_VERSION: u8 = 70;
    pub const INTERNAL_ERROR: u8 = 80;
    pub const USER_CANCELED: u8 = 90;
    pub const MISSING_EXTENSION: u8 = 109;
    pub const UNSUPPORTED_EXTENSION: u8 = 110;
    pub const NO_APPLICATION_PROTOCOL: u8 = 120;
}

pub fn alert_name(a: u8) -> String {
    match a {
        0 => "close_notify",
        10 => "unexpected_message",
        20 => "bad_record_mac",
        22 => "record_overflow",
        40 => "handshake_failure",
        42 => "bad_certificate",
        43 => "unsupported_certificate",
        44 => "certificate_revoked",
        45 => "certificate_expired",
        46 => "certificate_unknown",
        47 => "illegal_parameter",
        48 => "unknown_ca",
        49 => "access_denied",
        50 => "decode_error",
        51 => "decrypt_error",
        70 => "protocol_version",
        71 => "insufficient_security",
        80 => "internal_error",
        86 => "inappropriate_fallback",
        90 => "user_canceled",
        109 => "missing_extension",
        110 => "unsupported_extension",
        112 => "unrecognized_name",
        113 => "bad_certificate_status_response",
        115 => "unknown_psk_identity",
        116 => "certificate_required",
        120 => "no_application_protocol",
        _ => return format!("alert {a}"),
    }
    .to_string()
}

pub fn proto(alert: u8, message: impl Into<String>) -> TlsError {
    TlsError::Protocol { alert, message: message.into() }
}

pub fn decode_err(what: &str) -> TlsError {
    proto(alert::DECODE_ERROR, format!("malformed {what}"))
}

impl<E> From<codec::Short> for Error<E> {
    fn from(_: codec::Short) -> Error<E> {
        Error::Tls(decode_err("message"))
    }
}

impl From<codec::Short> for TlsError {
    fn from(_: codec::Short) -> TlsError {
        decode_err("message")
    }
}

pub mod content {
    pub const CHANGE_CIPHER_SPEC: u8 = 20;
    pub const ALERT: u8 = 21;
    pub const HANDSHAKE: u8 = 22;
    pub const APPLICATION_DATA: u8 = 23;
}

pub mod hs {
    pub const CLIENT_HELLO: u8 = 1;
    pub const SERVER_HELLO: u8 = 2;
    pub const NEW_SESSION_TICKET: u8 = 4;
    pub const ENCRYPTED_EXTENSIONS: u8 = 8;
    pub const CERTIFICATE: u8 = 11;
    pub const CERTIFICATE_REQUEST: u8 = 13;
    pub const CERTIFICATE_VERIFY: u8 = 15;
    pub const FINISHED: u8 = 20;
    pub const KEY_UPDATE: u8 = 24;
    pub const MESSAGE_HASH: u8 = 254;
}

/// The cipher suites we implement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suite {
    Aes128GcmSha256,
    Aes256GcmSha384,
    ChaCha20Poly1305Sha256,
}

impl Suite {
    pub fn id(self) -> u16 {
        match self {
            Suite::Aes128GcmSha256 => 0x1301,
            Suite::Aes256GcmSha384 => 0x1302,
            Suite::ChaCha20Poly1305Sha256 => 0x1303,
        }
    }

    pub fn from_id(id: u16) -> Option<Suite> {
        match id {
            0x1301 => Some(Suite::Aes128GcmSha256),
            0x1302 => Some(Suite::Aes256GcmSha384),
            0x1303 => Some(Suite::ChaCha20Poly1305Sha256),
            _ => None,
        }
    }

    pub fn hash(self) -> HashAlg {
        match self {
            Suite::Aes256GcmSha384 => HashAlg::Sha384,
            _ => HashAlg::Sha256,
        }
    }

    pub fn aead(self) -> AeadAlg {
        match self {
            Suite::Aes128GcmSha256 => AeadAlg::Aes128Gcm,
            Suite::Aes256GcmSha384 => AeadAlg::Aes256Gcm,
            Suite::ChaCha20Poly1305Sha256 => AeadAlg::ChaCha20Poly1305,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Suite::Aes128GcmSha256 => "TLS_AES_128_GCM_SHA256",
            Suite::Aes256GcmSha384 => "TLS_AES_256_GCM_SHA384",
            Suite::ChaCha20Poly1305Sha256 => "TLS_CHACHA20_POLY1305_SHA256",
        }
    }

    /// Our order of preference: AES-GCM first when the CPU has AES instructions, else ChaCha20.
    pub fn preferred() -> Vec<Suite> {
        if crate::crypto::aes::has_aesni() {
            vec![Suite::Aes128GcmSha256, Suite::Aes256GcmSha384, Suite::ChaCha20Poly1305Sha256]
        } else {
            vec![Suite::ChaCha20Poly1305Sha256, Suite::Aes128GcmSha256, Suite::Aes256GcmSha384]
        }
    }
}

/// HKDF-Expand-Label (RFC 8446 section 7.1).
pub fn expand_label(h: HashAlg, secret: &[u8], label: &str, ctx: &[u8], len: usize) -> Vec<u8> {
    let full = format!("tls13 {label}");
    let mut info = Vec::with_capacity(4 + full.len() + ctx.len());
    codec::put16(&mut info, len as u16);
    codec::vec8(&mut info, full.as_bytes());
    codec::vec8(&mut info, ctx);
    hkdf_expand(h, secret, &info, len)
}

/// The secrets of one connection, from the ECDHE shared secret on.
pub struct Schedule {
    pub h: HashAlg,
    hs_secret: Vec<u8>,
    pub client_hs: Vec<u8>,
    pub server_hs: Vec<u8>,
}

impl Schedule {
    pub fn new(h: HashAlg, shared: &[u8], hello_hash: &[u8]) -> Schedule {
        let zeros = vec![0u8; h.len()];
        let early = hkdf_extract(h, &zeros, &zeros);
        let derived = expand_label(h, &early, "derived", &h.hash(b""), h.len());
        let hs_secret = hkdf_extract(h, &derived, shared);
        let client_hs = expand_label(h, &hs_secret, "c hs traffic", hello_hash, h.len());
        let server_hs = expand_label(h, &hs_secret, "s hs traffic", hello_hash, h.len());
        Schedule { h, hs_secret, client_hs, server_hs }
    }

    /// (client, server) application traffic secrets for the transcript through server Finished.
    pub fn application(&self, th: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let h = self.h;
        let derived = expand_label(h, &self.hs_secret, "derived", &h.hash(b""), h.len());
        let master = hkdf_extract(h, &derived, &vec![0u8; h.len()]);
        (expand_label(h, &master, "c ap traffic", th, h.len()), expand_label(h, &master, "s ap traffic", th, h.len()))
    }
}

/// The Finished verify_data for `base_key` over the transcript hash `th`.
pub fn finished(h: HashAlg, base_key: &[u8], th: &[u8]) -> Vec<u8> {
    let fk = expand_label(h, base_key, "finished", &[], h.len());
    hmac(h, &fk, &[th])
}

/// Keys for one direction.
pub struct Keys {
    suite: Suite,
    aead: Aead,
    iv: [u8; 12],
    seq: u64,
    secret: Vec<u8>,
}

impl Keys {
    pub fn new(suite: Suite, secret: &[u8]) -> Keys {
        let h = suite.hash();
        let key = expand_label(h, secret, "key", &[], suite.aead().key_len());
        let ivv = expand_label(h, secret, "iv", &[], 12);
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&ivv);
        Keys { suite, aead: Aead::new(suite.aead(), &key), iv, seq: 0, secret: secret.to_vec() }
    }

    fn nonce(&self) -> [u8; 12] {
        let mut n = self.iv;
        for (i, b) in self.seq.to_be_bytes().iter().enumerate() {
            n[4 + i] ^= b;
        }
        n
    }

    /// The next generation of these keys (KeyUpdate).
    pub fn updated(&self) -> Keys {
        let h = self.suite.hash();
        Keys::new(self.suite, &expand_label(h, &self.secret, "traffic upd", &[], h.len()))
    }
}

const MAX_PLAIN: usize = 1 << 14;
/// Rotate our write keys well before the AES-GCM record limit.
const UPDATE_AFTER: u64 = 1 << 23;

/// A handshake message: its type, its body and its whole encoding (for the transcript).
pub type HandshakeMsg = (u8, Vec<u8>, Vec<u8>);

/// Records over an `Io`: buffered reads, optional protection in each direction.
pub struct Records {
    rbuf: Vec<u8>,
    pub read: Option<Keys>,
    pub write: Option<Keys>,
    /// Handshake bytes not yet consumed as whole messages.
    pub hsbuf: Vec<u8>,
    /// Whether a ChangeCipherSpec record may still arrive (and is ignored).
    pub allow_ccs: bool,
    pub first_record_version: u16,
}

impl Default for Records {
    fn default() -> Self {
        Records { rbuf: Vec::new(), read: None, write: None, hsbuf: Vec::new(), allow_ccs: false, first_record_version: 0x0303 }
    }
}

impl Records {
    fn fill<I: Io>(&mut self, io: &mut I, need: usize, during_handshake: bool) -> Result<(), Error<I::Error>> {
        let mut tmp = [0u8; 16 * 1024 + 512];
        while self.rbuf.len() < need {
            let n = io.read(&mut tmp).map_err(Error::Io)?;
            if n == 0 {
                return Err(TlsError::Eof(if during_handshake {
                    "the connection closed during the TLS handshake".into()
                } else {
                    "the connection closed without a TLS close_notify (the data may be truncated)".into()
                })
                .into());
            }
            self.rbuf.extend_from_slice(&tmp[..n]);
        }
        Ok(())
    }

    /// The next record's content type and plaintext. Alerts are returned as content type 21.
    pub fn recv<I: Io>(&mut self, io: &mut I, during_handshake: bool) -> Result<(u8, Vec<u8>), Error<I::Error>> {
        loop {
            self.fill(io, 5, during_handshake)?;
            let typ = self.rbuf[0];
            let len = usize::from(u16::from_be_bytes([self.rbuf[3], self.rbuf[4]]));
            if self.rbuf[1] != 3 {
                return Err(proto(alert::PROTOCOL_VERSION, "not a TLS record (the peer may not speak TLS)").into());
            }
            if len > MAX_PLAIN + 256 {
                return Err(proto(alert::RECORD_OVERFLOW, "a record is too large").into());
            }
            self.fill(io, 5 + len, during_handshake)?;
            let rec: Vec<u8> = self.rbuf.drain(..5 + len).collect();
            let (hdr, body) = rec.split_at(5);
            if typ == content::CHANGE_CIPHER_SPEC {
                if self.allow_ccs && body == [1] {
                    continue;
                }
                return Err(proto(alert::UNEXPECTED_MESSAGE, "unexpected ChangeCipherSpec record").into());
            }
            let Some(k) = self.read.as_mut() else {
                if (typ != content::HANDSHAKE && typ != content::ALERT) || body.is_empty() {
                    return Err(proto(alert::UNEXPECTED_MESSAGE, "unexpected record before the keys were set").into());
                }
                return Ok((typ, body.to_vec()));
            };
            if typ != content::APPLICATION_DATA {
                return Err(proto(alert::UNEXPECTED_MESSAGE, "an unprotected record after the keys were set").into());
            }
            let nonce = k.nonce();
            let Some(mut plain) = k.aead.open(&nonce, hdr, body) else {
                return Err(proto(alert::BAD_RECORD_MAC, "a TLS record failed authentication (bad_record_mac)").into());
            };
            k.seq += 1;
            if plain.len() > MAX_PLAIN + 1 {
                return Err(proto(alert::RECORD_OVERFLOW, "a decrypted record is too large").into());
            }
            while plain.last() == Some(&0) {
                plain.pop();
            }
            let Some(inner) = plain.pop() else { return Err(proto(alert::UNEXPECTED_MESSAGE, "a record with no content type").into()) };
            if inner == content::CHANGE_CIPHER_SPEC || !(20..=23).contains(&inner) {
                return Err(proto(alert::UNEXPECTED_MESSAGE, "unexpected inner content type").into());
            }
            if plain.is_empty() && inner != content::APPLICATION_DATA {
                return Err(proto(alert::UNEXPECTED_MESSAGE, "an empty handshake or alert record").into());
            }
            return Ok((inner, plain));
        }
    }

    /// Send `data` as records of `typ`, protected when write keys are set.
    pub fn send<I: Io>(&mut self, io: &mut I, typ: u8, data: &[u8]) -> Result<(), Error<I::Error>> {
        let mut out = Vec::new();
        let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(MAX_PLAIN).collect() };
        for c in chunks {
            match self.write.as_mut() {
                None => {
                    out.push(typ);
                    let v = std::mem::replace(&mut self.first_record_version, 0x0303);
                    codec::put16(&mut out, v);
                    codec::vec16(&mut out, c);
                }
                Some(k) => {
                    let mut inner = c.to_vec();
                    inner.push(typ);
                    let hdr = [content::APPLICATION_DATA, 3, 3, ((inner.len() + 16) >> 8) as u8, (inner.len() + 16) as u8];
                    let sealed = k.aead.seal(&k.nonce(), &hdr, &inner);
                    k.seq += 1;
                    out.extend_from_slice(&hdr);
                    out.extend_from_slice(&sealed);
                }
            }
        }
        io.write_all(&out).map_err(Error::Io)
    }

    pub fn send_ccs<I: Io>(&mut self, io: &mut I) -> Result<(), Error<I::Error>> {
        io.write_all(&[content::CHANGE_CIPHER_SPEC, 3, 3, 0, 1, 1]).map_err(Error::Io)
    }

    /// Send a fatal alert, ignoring errors (the connection is failing anyway).
    pub fn send_alert<I: Io>(&mut self, io: &mut I, a: u8) {
        let level = if a == alert::CLOSE_NOTIFY || a == alert::USER_CANCELED { 1 } else { 2 };
        let _ = self.send(io, content::ALERT, &[level, a]);
    }

    /// The next whole handshake message (type, body, whole encoding).
    pub fn handshake_msg<I: Io>(&mut self, io: &mut I) -> Result<HandshakeMsg, Error<I::Error>> {
        loop {
            if self.hsbuf.len() >= 4 {
                let len = (usize::from(self.hsbuf[1]) << 16) | (usize::from(self.hsbuf[2]) << 8) | usize::from(self.hsbuf[3]);
                if len > 1 << 18 {
                    return Err(proto(alert::DECODE_ERROR, "a handshake message is too large").into());
                }
                if self.hsbuf.len() >= 4 + len {
                    let msg: Vec<u8> = self.hsbuf.drain(..4 + len).collect();
                    return Ok((msg[0], msg[4..].to_vec(), msg));
                }
            }
            let (typ, data) = self.recv(io, true)?;
            match typ {
                content::HANDSHAKE => self.hsbuf.extend_from_slice(&data),
                content::ALERT => return Err(alert_record(&data).into()),
                _ => return Err(proto(alert::UNEXPECTED_MESSAGE, "application data during the handshake").into()),
            }
        }
    }

    /// A key change must fall on a record boundary.
    pub fn check_boundary(&self) -> Result<(), TlsError> {
        if self.hsbuf.is_empty() {
            Ok(())
        } else {
            Err(proto(alert::UNEXPECTED_MESSAGE, "handshake data crosses a key change"))
        }
    }
}

/// The error an alert record stands for.
pub fn alert_record(data: &[u8]) -> TlsError {
    if data.len() != 2 {
        return decode_err("alert");
    }
    if data[1] == alert::CLOSE_NOTIFY {
        return TlsError::Eof("the peer closed the connection during the TLS handshake".into());
    }
    TlsError::Alert(data[1])
}

/// The running transcript hash. Before the hash function is known, messages are kept whole.
#[derive(Default)]
pub struct Transcript {
    pending: Vec<u8>,
    h: Option<Hasher>,
}


impl Transcript {
    pub fn add(&mut self, msg: &[u8]) {
        match self.h.as_mut() {
            Some(h) => h.update(msg),
            None => self.pending.extend_from_slice(msg),
        }
    }

    pub fn start(&mut self, alg: HashAlg) {
        let mut h = Hasher::new(alg);
        h.update(&std::mem::take(&mut self.pending));
        self.h = Some(h);
    }

    pub fn started(&self) -> bool {
        self.h.is_some()
    }

    pub fn hash(&self) -> Vec<u8> {
        self.h.as_ref().expect("the transcript hash is chosen").clone().finish()
    }

    /// After a HelloRetryRequest: replace ClientHello1 with its message_hash.
    pub fn restart_for_retry(&mut self, alg: HashAlg) {
        let ch1 = std::mem::take(&mut self.pending);
        let hh = alg.hash(&ch1);
        let mut h = Hasher::new(alg);
        h.update(&codec::handshake(hs::MESSAGE_HASH, &hh));
        self.h = Some(h);
    }
}

/// An established TLS 1.3 session.
pub struct Session {
    pub rec: Records,
    pub suite: Suite,
    pub alpn: Option<Vec<u8>>,
    /// The SNI name the client asked for (server side) or used (client side).
    pub server_name: Option<String>,
    /// The peer's certificate chain (client side).
    pub peer_certs: Vec<Vec<u8>>,
    pub is_client: bool,
    peer_closed: bool,
    sent_close: bool,
    failed: Option<TlsError>,
}

impl Session {
    pub fn new(rec: Records, suite: Suite, is_client: bool) -> Session {
        Session { rec, suite, alpn: None, server_name: None, peer_certs: Vec::new(), is_client, peer_closed: false, sent_close: false, failed: None }
    }

    fn fail<I: Io>(&mut self, io: &mut I, e: Error<I::Error>) -> Error<I::Error> {
        if let Error::Tls(t) = &e {
            if let TlsError::Protocol { alert, .. } = t {
                self.rec.send_alert(io, *alert);
            }
            self.failed = Some(t.clone());
        }
        e
    }

    /// Application data from the next record(s); empty after the peer's close_notify.
    pub fn read<I: Io>(&mut self, io: &mut I) -> Result<Vec<u8>, Error<I::Error>> {
        if let Some(e) = &self.failed {
            return Err(e.clone().into());
        }
        loop {
            if self.peer_closed {
                return Ok(Vec::new());
            }
            let r = self.rec.recv(io, false);
            let (typ, data) = match r {
                Ok(x) => x,
                Err(e) => return Err(self.fail(io, e)),
            };
            match typ {
                content::APPLICATION_DATA if !data.is_empty() => return Ok(data),
                content::APPLICATION_DATA => {}
                content::ALERT => {
                    if data.len() != 2 {
                        let e = decode_err("alert");
                        return Err(self.fail(io, e.into()));
                    }
                    match data[1] {
                        alert::CLOSE_NOTIFY => {
                            self.peer_closed = true;
                            return Ok(Vec::new());
                        }
                        alert::USER_CANCELED if data[0] == 1 => {}
                        a => {
                            self.failed = Some(TlsError::Alert(a));
                            return Err(TlsError::Alert(a).into());
                        }
                    }
                }
                content::HANDSHAKE => {
                    if let Err(e) = self.post_handshake(io, &data) {
                        return Err(self.fail(io, e));
                    }
                }
                _ => {
                    let e = proto(alert::UNEXPECTED_MESSAGE, "unexpected record");
                    return Err(self.fail(io, e.into()));
                }
            }
        }
    }

    fn post_handshake<I: Io>(&mut self, io: &mut I, data: &[u8]) -> Result<(), Error<I::Error>> {
        self.rec.hsbuf.extend_from_slice(data);
        while self.rec.hsbuf.len() >= 4 {
            let b = &self.rec.hsbuf;
            let len = (usize::from(b[1]) << 16) | (usize::from(b[2]) << 8) | usize::from(b[3]);
            if len > 1 << 16 {
                return Err(proto(alert::DECODE_ERROR, "a post-handshake message is too large").into());
            }
            if b.len() < 4 + len {
                break;
            }
            let msg: Vec<u8> = self.rec.hsbuf.drain(..4 + len).collect();
            match msg[0] {
                hs::NEW_SESSION_TICKET if self.is_client => {}
                hs::KEY_UPDATE => {
                    if len != 1 || msg[4] > 1 {
                        return Err(decode_err("KeyUpdate").into());
                    }
                    self.rec.check_boundary()?;
                    let k = self.rec.read.as_ref().expect("keys").updated();
                    self.rec.read = Some(k);
                    if msg[4] == 1 && !self.sent_close {
                        self.update_write(io, false)?;
                    }
                }
                _ => return Err(proto(alert::UNEXPECTED_MESSAGE, "unexpected handshake message after the handshake").into()),
            }
        }
        Ok(())
    }

    fn update_write<I: Io>(&mut self, io: &mut I, request: bool) -> Result<(), Error<I::Error>> {
        self.rec.send(io, content::HANDSHAKE, &codec::handshake(hs::KEY_UPDATE, &[u8::from(request)]))?;
        let k = self.rec.write.as_ref().expect("keys").updated();
        self.rec.write = Some(k);
        Ok(())
    }

    pub fn write<I: Io>(&mut self, io: &mut I, data: &[u8]) -> Result<(), Error<I::Error>> {
        if let Some(e) = &self.failed {
            return Err(e.clone().into());
        }
        if self.sent_close {
            return Err(TlsError::Closed.into());
        }
        if self.rec.write.as_ref().is_some_and(|k| k.seq >= UPDATE_AFTER) {
            self.update_write(io, false)?;
        }
        self.rec.send(io, content::APPLICATION_DATA, data)
    }

    /// Send close_notify (once).
    pub fn close<I: Io>(&mut self, io: &mut I) -> Result<(), Error<I::Error>> {
        if self.sent_close || self.failed.is_some() {
            return Ok(());
        }
        self.sent_close = true;
        self.rec.send(io, content::ALERT, &[1, alert::CLOSE_NOTIFY])
    }

    /// Request a key update in both directions (for tests and long-lived connections).
    pub fn key_update<I: Io>(&mut self, io: &mut I) -> Result<(), Error<I::Error>> {
        self.update_write(io, true)
    }

    pub fn version(&self) -> &'static str {
        "TLSv1.3"
    }
}
