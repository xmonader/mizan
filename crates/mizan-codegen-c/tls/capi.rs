//! The C interface of `mizan-tls` for native Mizan programs (docs/tls.md, "Backends").
//!
//! `build.rs` compiles this file with `mizan-tls` into a static library that `mizan build` links
//! into programs that use TLS; the C side is `src/tls.c`. Every function takes the transport as
//! an `MztIo`: two callbacks over the program's non-blocking socket that park the task in the
//! scheduler while the socket would block. A callback never unwinds through these frames: it
//! returns a non-zero code, the call returns, and the C side reports the failure.
#![allow(clippy::missing_safety_doc)]
extern crate mizan_tls;

use mizan_tls::verify::TrustStore;
use mizan_tls::{ClientConfig, Error as TErr, Io, ServerConfig, Session, TlsError as TE};
use std::ffi::{c_char, c_void, CString};
use std::sync::Arc;

#[repr(C)]
pub struct MztIo {
    ctx: *mut c_void,
    /// 0 with `*got` bytes (0 at end of stream), or a failure code the C side understands.
    read: extern "C" fn(*mut c_void, *mut u8, usize, *mut usize) -> i32,
    write: extern "C" fn(*mut c_void, *const u8, usize) -> i32,
}

#[repr(C)]
pub struct MztBytes {
    p: *const u8,
    n: usize,
}

/// A failure. `kind`: 1 transport (`io` is the callback's code), 2 certificate (`a` kind, `b`
/// detail), 3 alert (`a`), 4 protocol (`a` alert, `b` message), 5 closed, 6 configuration
/// (`a`), 7 other (`a`, a `Display` of the error). Strings are freed with `mzt_str_free`.
#[repr(C)]
pub struct MztErr {
    kind: i32,
    io: i32,
    a: *mut c_char,
    b: *mut c_char,
}

struct CIo<'a>(&'a MztIo);

impl Io for CIo<'_> {
    type Error = i32;
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, i32> {
        let mut got = 0usize;
        match (self.0.read)(self.0.ctx, buf.as_mut_ptr(), buf.len(), &mut got) {
            0 => Ok(got.min(buf.len())),
            c => Err(c),
        }
    }
    fn write_all(&mut self, data: &[u8]) -> Result<(), i32> {
        match (self.0.write)(self.0.ctx, data.as_ptr(), data.len()) {
            0 => Ok(()),
            c => Err(c),
        }
    }
}

fn cs(s: &str) -> *mut c_char {
    CString::new(s.replace('\0', "\u{fffd}")).map_or(std::ptr::null_mut(), CString::into_raw)
}

unsafe fn set(err: *mut MztErr, kind: i32, io: i32, a: Option<&str>, b: Option<&str>) {
    if let Some(e) = err.as_mut() {
        e.kind = kind;
        e.io = io;
        e.a = a.map_or(std::ptr::null_mut(), cs);
        e.b = b.map_or(std::ptr::null_mut(), cs);
    }
}

/// A handshake failure, as the interpreter's `handshake_err` sorts it.
unsafe fn handshake(err: *mut MztErr, e: TErr<i32>) {
    match e {
        TErr::Io(c) => set(err, 1, c, None, None),
        TErr::Tls(TE::Certificate(c)) => set(err, 2, 0, Some(&c.kind()), Some(&c.detail())),
        TErr::Tls(TE::Alert(a)) => set(err, 3, 0, Some(&mizan_tls::tls::alert_name(a)), None),
        TErr::Tls(TE::Protocol { alert, message }) => set(err, 4, 0, Some(&mizan_tls::tls::alert_name(alert)), Some(&message)),
        TErr::Tls(TE::Eof(_) | TE::Closed) => set(err, 5, 0, None, None),
    }
}

/// A failure after the handshake (`stream_err`), and for a server handshake the `Display` text.
unsafe fn stream(err: *mut MztErr, e: TErr<i32>) {
    match e {
        TErr::Io(c) => set(err, 1, c, None, None),
        TErr::Tls(TE::Closed) => set(err, 5, 0, None, None),
        TErr::Tls(t) => set(err, 7, 0, Some(&t.to_string()), None),
    }
}

unsafe fn text(p: *const u8, n: usize) -> String {
    if p.is_null() {
        return String::new();
    }
    String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).into_owned()
}

unsafe fn protocols(a: *const MztBytes, n: usize) -> Vec<Vec<u8>> {
    if a.is_null() {
        return Vec::new();
    }
    std::slice::from_raw_parts(a, n).iter().map(|b| std::slice::from_raw_parts(b.p, b.n).to_vec()).collect()
}

#[no_mangle]
pub extern "C" fn mzt_str_free(p: *mut c_char) {
    if !p.is_null() {
        drop(unsafe { CString::from_raw(p) });
    }
}

/// A client configuration: the system trust store, or exactly the CA certificates in `ca`.
#[no_mangle]
pub unsafe extern "C" fn mzt_client_new(has_ca: i32, ca: *const u8, ca_len: usize, alpn: *const MztBytes, nalpn: usize, err: *mut MztErr) -> *mut ClientConfig {
    let trust = if has_ca != 0 {
        match TrustStore::from_pem(&text(ca, ca_len)) {
            Ok(t) => Arc::new(t),
            Err(e) => {
                set(err, 6, 0, Some(&e.to_string()), None);
                return std::ptr::null_mut();
            }
        }
    } else {
        match TrustStore::system() {
            Ok(t) => t,
            Err(e) => {
                set(err, 6, 0, Some(&e.to_string()), None);
                return std::ptr::null_mut();
            }
        }
    };
    let mut c = ClientConfig::new(trust);
    c.alpn = protocols(alpn, nalpn);
    Box::into_raw(Box::new(c))
}

#[no_mangle]
pub unsafe extern "C" fn mzt_client_free(c: *mut ClientConfig) {
    if !c.is_null() {
        drop(Box::from_raw(c));
    }
}

/// Run a client handshake for the server `name`.
#[no_mangle]
pub unsafe extern "C" fn mzt_connect(c: *const ClientConfig, name: *const u8, name_len: usize, io: *const MztIo, err: *mut MztErr) -> *mut Session {
    let mut io = CIo(&*io);
    match mizan_tls::connect(&mut io, &*c, &text(name, name_len)) {
        Ok(s) => Box::into_raw(Box::new(s)),
        Err(e) => {
            handshake(err, e);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn mzt_server_new(chain: *const u8, chain_len: usize, key: *const u8, key_len: usize, alpn: *const MztBytes, nalpn: usize, err: *mut MztErr) -> *mut ServerConfig {
    match ServerConfig::from_pem(&text(chain, chain_len), &text(key, key_len), protocols(alpn, nalpn)) {
        Ok(c) => Box::into_raw(Box::new(c)),
        Err(e) => {
            set(err, 6, 0, Some(&e), None);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn mzt_server_free(c: *mut ServerConfig) {
    if !c.is_null() {
        drop(Box::from_raw(c));
    }
}

/// Run a server handshake; a failure is reported as kind 1 (transport) or 7 (its text).
#[no_mangle]
pub unsafe extern "C" fn mzt_accept(c: *const ServerConfig, io: *const MztIo, err: *mut MztErr) -> *mut Session {
    let mut io = CIo(&*io);
    match mizan_tls::accept(&mut io, &*c) {
        Ok(s) => Box::into_raw(Box::new(s)),
        Err(TErr::Io(code)) => {
            set(err, 1, code, None, None);
            std::ptr::null_mut()
        }
        Err(TErr::Tls(t)) => {
            set(err, 7, 0, Some(&t.to_string()), None);
            std::ptr::null_mut()
        }
    }
}

/// Application data from the next record(s) into `*out` / `*out_len` (free with
/// `mzt_bytes_free`); 0 bytes after the peer's close_notify. Returns 0, or -1 with `err` set.
#[no_mangle]
pub unsafe extern "C" fn mzt_read(s: *mut Session, io: *const MztIo, out: *mut *mut u8, out_len: *mut usize, err: *mut MztErr) -> i32 {
    let mut io = CIo(&*io);
    match (*s).read(&mut io) {
        Ok(d) => {
            let b = d.into_boxed_slice();
            *out_len = b.len();
            *out = Box::into_raw(b) as *mut u8;
            0
        }
        Err(e) => {
            stream(err, e);
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn mzt_bytes_free(p: *mut u8, n: usize) {
    if !p.is_null() {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n)));
    }
}

#[no_mangle]
pub unsafe extern "C" fn mzt_write(s: *mut Session, io: *const MztIo, data: *const u8, len: usize, err: *mut MztErr) -> i32 {
    let mut io = CIo(&*io);
    let d = if data.is_null() { &[][..] } else { std::slice::from_raw_parts(data, len) };
    match (*s).write(&mut io, d) {
        Ok(()) => 0,
        Err(e) => {
            stream(err, e);
            -1
        }
    }
}

/// Send close_notify. Returns the transport's failure code, or 0.
#[no_mangle]
pub unsafe extern "C" fn mzt_close(s: *mut Session, io: *const MztIo) -> i32 {
    let mut io = CIo(&*io);
    match (*s).close(&mut io) {
        Err(TErr::Io(c)) => c,
        _ => 0,
    }
}

/// Free a session, first sending close_notify through `io` (whose writes must not wait).
#[no_mangle]
pub unsafe extern "C" fn mzt_session_free(s: *mut Session, io: *const MztIo) {
    if s.is_null() {
        return;
    }
    let mut sess = Box::from_raw(s);
    if !io.is_null() {
        let mut io = CIo(&*io);
        let _ = sess.close(&mut io);
    }
}

/// 0 ALPN protocol, 1 server name, 2 version, 3 cipher suite: 1 with the text in `*out`
/// (free with `mzt_str_free`), 0 when there is none.
#[no_mangle]
pub unsafe extern "C" fn mzt_info(s: *const Session, which: i32, out: *mut *mut c_char) -> i32 {
    let s = &*s;
    let v: Option<String> = match which {
        0 => s.alpn.as_deref().map(|b| String::from_utf8_lossy(b).into_owned()),
        1 => s.server_name.clone(),
        2 => Some(s.version().to_string()),
        _ => Some(s.suite.name().to_string()),
    };
    match v {
        Some(t) => {
            *out = cs(&t);
            1
        }
        None => 0,
    }
}

/// `std.crypto`'s ciphers and private keys (primitives.rs). 1 with a result in `out`, to be given
/// back to `mzt_crypto_free`; 0 for a failure. Each pointer has as many bytes as said.
#[no_mangle]
pub unsafe extern "C" fn mzt_crypto(op: i64, a: *const u8, a_len: usize, b: *const u8, b_len: usize, c: *const u8, c_len: usize, out: *mut *mut u8, out_len: *mut usize) -> i32 {
    let bytes = |p: *const u8, n: usize| if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(p, n) } };
    let Some(result) = mizan_tls::primitives::run(op, bytes(a, a_len), bytes(b, b_len), bytes(c, c_len)) else { return 0 };
    let result = result.into_boxed_slice();
    unsafe {
        *out_len = result.len();
        *out = Box::into_raw(result).cast();
    }
    1
}

/// Gives back what `mzt_crypto` returned, cleared.
#[no_mangle]
pub unsafe extern "C" fn mzt_crypto_free(p: *mut u8, n: usize) {
    let mut result = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n)) };
    mizan_tls::crypto::ct::wipe(&mut result);
}

/// `std.crypto`'s signature verification (sigverify.rs). Each pointer has as many bytes as said.
#[no_mangle]
pub unsafe extern "C" fn mzt_sigverify(op: i64, key: *const u8, key_len: usize, msg: *const u8, msg_len: usize, sig: *const u8, sig_len: usize) -> i64 {
    let bytes = |p: *const u8, n: usize| if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(p, n) } };
    mizan_tls::sigverify::run(op, bytes(key, key_len), bytes(msg, msg_len), bytes(sig, sig_len))
}
