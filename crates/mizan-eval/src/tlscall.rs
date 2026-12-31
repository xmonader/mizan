//! The interpreter side of `std.tls` (docs/tls.md): `net.tls_connect`, `net.tls_connect_with`,
//! `net.tls_listen`, `TlsListener.accept` and the TLS-only methods of `TlsStream`. Reads and
//! writes go through the same built-ins as `TcpStream` (see `netcall.rs`); the TLS engine is
//! `mizan-tls`, run over the non-blocking socket with the scheduler's I/O waits.
use super::netcall::{closed, io_err, other, timed_out, wrap, Poll, Step};
use super::*;
use crate::iowait;
use crate::net::{split_addr, NetObj, Obj, Policy, TlsConn};
use mizan_tls::verify::TrustStore;
use mizan_tls::{ClientConfig, Error as TErr, Io, ServerConfig, TlsError as TE};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};

type O<'a> = R<Option<Value<'a>>>;

/// The handshake must finish within this time.
const HANDSHAKE: Duration = Duration::from_secs(30);

pub(super) enum IoFail<'a> {
    /// A `Result.Err(NetError)` value.
    Net(Value<'a>),
    Ctrl(Ctrl),
}

/// The socket as the TLS engine sees it: blocking calls that park the task in the scheduler.
struct TaskIo<'i, 'a> {
    it: &'i mut Interp<'a>,
    s: &'i TcpStream,
    poll: &'i mut Poll,
    span: Span,
    what: &'static str,
}

impl<'a> Io for TaskIo<'_, 'a> {
    type Error = IoFail<'a>;

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoFail<'a>> {
        loop {
            if self.poll.expired() {
                return Err(IoFail::Net(timed_out(self.what)));
            }
            match (&*self.s).read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => match self.it.io_pause(self.what, iowait::fd(self.s), false, self.poll, self.span) {
                    Ok(true) => {}
                    Ok(false) => return Err(IoFail::Net(timed_out(self.what))),
                    Err(c) => return Err(IoFail::Ctrl(c)),
                },
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(IoFail::Net(io_err("read", &e))),
            }
        }
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), IoFail<'a>> {
        let mut at = 0;
        while at < data.len() {
            if self.poll.expired() {
                return Err(IoFail::Net(timed_out(self.what)));
            }
            match (&*self.s).write(&data[at..]) {
                Ok(0) => return Err(IoFail::Net(closed())),
                Ok(n) => at += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => match self.it.io_pause(self.what, iowait::fd(self.s), true, self.poll, self.span) {
                    Ok(true) => {}
                    Ok(false) => return Err(IoFail::Net(timed_out(self.what))),
                    Err(c) => return Err(IoFail::Ctrl(c)),
                },
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(IoFail::Net(io_err("write", &e))),
            }
        }
        Ok(())
    }
}

/// The socket as an established session sees it: reads that do not wait, and writes that are
/// kept to be sent afterwards (`tls_flush`), so that no engine call parks a task.
struct SessionIo<'s, 'a> {
    tcp: &'s TcpStream,
    out: &'s mut Vec<u8>,
    poll: &'s Poll,
    values: std::marker::PhantomData<Value<'a>>,
}

impl<'a> Io for SessionIo<'_, 'a> {
    /// `None`: the read would block.
    type Error = Option<Value<'a>>;

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Option<Value<'a>>> {
        loop {
            if self.poll.expired() {
                return Err(Some(timed_out("read from a TLS stream")));
            }
            match (&*self.tcp).read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Err(None),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(Some(io_err("read", &e))),
            }
        }
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), Option<Value<'a>>> {
        self.out.extend_from_slice(data);
        Ok(())
    }
}

/// Another task is in the same kind of operation on the stream.
fn busy<'a>() -> Value<'a> {
    other("the TLS stream is in use by another task")
}

/// The NetError inside a `Result.Err` value.
fn inner<'a>(v: Value<'a>) -> Value<'a> {
    match &v {
        Value::Variant(x) if x.name == "Err" => x.fields[0].1.clone(),
        _ => v,
    }
}

fn tls_err<'a>(kind: &'a str, fields: Vec<(&'a str, Value<'a>)>) -> Value<'a> {
    err(variant("TlsError", kind, fields))
}

fn config_err<'a>(m: impl Into<String>) -> Value<'a> {
    tls_err("TlsConfig", vec![("message", string(m.into()))])
}

/// A failed handshake as a `Result.Err(TlsError)` value.
fn handshake_err<'a>(e: TE) -> Value<'a> {
    match e {
        TE::Certificate(c) => tls_err("TlsCertificate", vec![("kind", string(c.kind())), ("detail", string(c.detail()))]),
        TE::Alert(a) => tls_err("TlsAlert", vec![("alert", string(mizan_tls::tls::alert_name(a)))]),
        TE::Protocol { alert, message } => tls_err("TlsProtocol", vec![("alert", string(mizan_tls::tls::alert_name(alert))), ("message", string(message))]),
        TE::Eof(_) | TE::Closed => tls_err("TlsNet", vec![("error", inner(closed()))]),
    }
}

/// A failure after the handshake, as a `Result.Err(NetError)` value.
fn stream_err<'a>(e: TE) -> Value<'a> {
    match e {
        TE::Closed => closed(),
        other_e => other(format!("tls: {other_e}")),
    }
}

fn field<'v, 'a>(v: &'v Value<'a>, name: &str) -> Option<&'v Value<'a>> {
    match v {
        Value::Record(r) => r.fields.iter().find(|(k, _)| &**k == name).map(|(_, x)| x),
        _ => None,
    }
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::Variant(x)) if x.name == "Some" => match &x.fields[0].1 {
            Value::Str(s) => Some(s.to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn str_list(v: Option<&Value>) -> Vec<Vec<u8>> {
    match v {
        Some(Value::List(l)) => l.iter().filter_map(|x| if let Value::Str(s) = x { Some(s.as_bytes().to_vec()) } else { None }).collect(),
        _ => Vec::new(),
    }
}

fn opt_bytes<'a>(b: Option<&[u8]>) -> Value<'a> {
    match b {
        Some(x) => some(string(String::from_utf8_lossy(x).into_owned())),
        None => none(),
    }
}

/// The socket in an `Ok` result.
fn opened<'v>(v: &'v Value) -> Option<&'v NetObj> {
    let Value::Variant(x) = v else { return None };
    match x.fields.first() {
        Some((_, Value::Net(n))) => Some(n),
        _ => None,
    }
}

/// The new stream of an upgrade keeps the old one's timeout, deadline and fake addresses.
fn keep_limits(v: &Value, old: &NetObj) {
    if let Some(n) = opened(v) {
        n.timeout.set(old.timeout.get());
        n.deadline.set(old.deadline.get());
        if let Some(a) = old.addrs.get() {
            let _ = n.addrs.set(a.clone());
        }
    }
}

/// The engine's configuration for a `TlsClientConfig` (none: the system's trust store), or a
/// `Result.Err(TlsError)`.
fn client_config<'a>(cfg: Option<&Value<'a>>) -> Result<ClientConfig, Value<'a>> {
    let trust = match cfg.and_then(|c| opt_str(field(c, "ca_pem"))) {
        Some(pem) => std::sync::Arc::new(TrustStore::from_pem(&pem).map_err(config_err)?),
        None => TrustStore::system().map_err(config_err)?,
    };
    let mut client = ClientConfig::new(trust);
    client.alpn = str_list(cfg.and_then(|c| field(c, "alpn")));
    Ok(client)
}

fn handshake_timeout(cfg: &Value) -> Option<Duration> {
    match field(cfg, "handshake_timeout") {
        Some(Value::Variant(x)) if x.name == "Some" => match x.fields[0].1 {
            Value::Duration(ms) => Some(Duration::from_millis(ms.max(1) as u64)),
            _ => None,
        },
        _ => None,
    }
}

impl<'a> Interp<'a> {
    pub(super) fn tls_method(&mut self, m: &str, o: &Rc<NetObj>, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> O<'a> {
        let v = match (&o.obj, m) {
            (Obj::Cap(p), "net_tls_connect") => self.tls_connect(p, &str_of(a0), None, span)?,
            (Obj::Cap(p), "net_tls_connect_with") => self.tls_connect(p, &str_of(a0), Some(a1), span)?,
            (Obj::Cap(p), "net_tls_listen") => {
                let a = str_of(a0);
                let Some((h, port)) = split_addr(&a) else { return Ok(Some(tls_err("TlsNet", vec![("error", inner(super::netcall::bad_addr(&a)))]))) };
                if !p.allows(&h, port) {
                    return Ok(Some(tls_err("TlsNet", vec![("error", inner(super::netcall::denied(&a, p)))])));
                }
                // `key_pem` is a `Secret[String]`.
                let key = field(a1, "key_pem").and_then(|k| field(k, "masked_secret"));
                let (Some(Value::Str(chain)), Some(Value::Str(key))) = (field(a1, "cert_chain_pem"), key) else {
                    return Ok(Some(config_err("expected a TlsServerConfig")));
                };
                let cfg = match ServerConfig::from_pem(chain, key, str_list(field(a1, "alpn"))) {
                    Ok(c) => c,
                    Err(e) => return Ok(Some(config_err(e))),
                };
                if p.fake.is_some() {
                    let e = super::netcall::other(format!("{a}: the fake network has no TLS listener; listen, then upgrade each connection"));
                    return Ok(Some(tls_err("TlsNet", vec![("error", inner(e))])));
                }
                match super::netcall::listen_default(&a) {
                    Ok(l) => {
                        let _ = l.set_nonblocking(true);
                        ok(wrap(Obj::TlsListener(RefCell::new(Some(l)), std::sync::Arc::new(cfg))))
                    }
                    Err(e) => tls_err("TlsNet", vec![("error", inner(io_err(&a, &e)))]),
                }
            }
            (Obj::TlsListener(l, cfg), "tlsl_accept") => {
                let tcp = match self.accept_tcp(l, o, span)? {
                    Ok(s) => s,
                    Err(e) => return Ok(Some(tls_err("TlsNet", vec![("error", inner(e))]))),
                };
                let _ = tcp.set_nonblocking(true);
                let _ = tcp.set_nodelay(true);
                let cfg = cfg.clone();
                self.tls_server(tcp, &cfg, Poll::until(Instant::now() + HANDSHAKE), span)?
            }
            (Obj::TlsListener(l, _), "tlsl_accept_tcp") => match self.accept_tcp(l, o, span)? {
                Ok(s) => ok(super::netcall::stream(s)),
                Err(e) => e,
            },
            // The server side of TLS on a connection that is already open, which it takes over.
            (Obj::TlsListener(_, cfg), "tlsl_upgrade") => {
                let Value::Net(c) = a0 else { return Ok(None) };
                let Obj::Stream(s, buf) = &c.obj else { return Ok(None) };
                if !buf.borrow().is_empty() {
                    return Ok(Some(config_err("the stream has been read from already")));
                }
                self.forget_socket(c);
                let Some(tcp) = s.borrow_mut().take() else { return Ok(Some(tls_err("TlsNet", vec![("error", inner(closed()))]))) };
                let end = c.deadline.get().unwrap_or_else(|| Instant::now() + HANDSHAKE);
                let cfg = cfg.clone();
                let v = self.tls_server(tcp, &cfg, Poll::until(end), span)?;
                keep_limits(&v, c);
                v
            }
            (Obj::TlsListener(l, _), "sock_close") => {
                self.forget_socket(o);
                l.borrow_mut().take();
                Value::Unit
            }
            (Obj::Tls(c, _), "sock_close") => {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if !g.as_ref().is_some_and(|conn| conn.busy()) {
                        g.take();
                    }
                }
                Value::Unit
            }
            (Obj::Tls(c, _), "tcp_peer_addr") if o.addrs.get().is_none() => string(c.try_borrow().ok().and_then(|c| c.as_ref().and_then(|x| x.tcp.peer_addr().ok())).map(|x| x.to_string()).unwrap_or_default()),
            (Obj::Tls(c, _), "tcp_shutdown") => {
                self.tls_shutdown(c, o, span)?;
                Value::Unit
            }
            (Obj::Tls(c, _), "tls_alpn" | "tls_server_name" | "tls_version" | "tls_cipher_suite") => {
                let g = c.try_borrow().ok();
                let s = g.as_ref().and_then(|g| g.as_ref()).map(|x| &x.sess);
                match m {
                    "tls_alpn" => opt_bytes(s.and_then(|s| s.alpn.as_deref())),
                    "tls_server_name" => opt_bytes(s.and_then(|s| s.server_name.as_deref().map(str::as_bytes))),
                    "tls_version" => string(s.map_or("", |s| s.version())),
                    _ => string(s.map_or("", |s| s.suite.name())),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(v))
    }

    /// The server handshake on `tcp`; a `Result[TlsStream, TlsError]`.
    fn tls_server(&mut self, tcp: TcpStream, cfg: &ServerConfig, mut poll: Poll, span: Span) -> R<Value<'a>> {
        let peer = tcp.peer_addr().map(|a| a.to_string()).unwrap_or_default();
        let r = {
            let mut io = TaskIo { it: self, s: &tcp, poll: &mut poll, span, what: "TLS handshake" };
            mizan_tls::accept(&mut io, cfg)
        };
        let failed = |m: String| tls_err("TlsClientFailed", vec![("peer", string(peer.clone())), ("message", string(m))]);
        Ok(match r {
            Ok(sess) => ok(wrap(Obj::Tls(RefCell::new(Some(Box::new(TlsConn::new(tcp, sess)))), RefCell::new(Vec::new())))),
            Err(TErr::Io(IoFail::Ctrl(c))) => return Err(c),
            Err(TErr::Io(IoFail::Net(v))) => failed(net_message(&inner(v))),
            Err(TErr::Tls(t)) => failed(t.to_string()),
        })
    }

    fn tls_connect(&mut self, p: &Policy, addr: &str, cfg: Option<&Value<'a>>, span: Span) -> R<Value<'a>> {
        let Some((host, port)) = split_addr(addr) else { return Ok(tls_err("TlsNet", vec![("error", inner(super::netcall::bad_addr(addr)))])) };
        // Before the configuration: what a `Net` does not allow is denied, whatever else is wrong.
        if !p.allows(&host, port) {
            return Ok(tls_err("TlsNet", vec![("error", inner(super::netcall::denied(addr, p)))]));
        }
        let client = match client_config(cfg) {
            Ok(c) => c,
            Err(e) => return Ok(e),
        };
        let name = cfg.and_then(|c| opt_str(field(c, "server_name"))).unwrap_or(host);
        // `handshake_timeout` bounds connecting and the handshake together.
        let limit = cfg.and_then(handshake_timeout);
        let end = limit.and_then(|d| Instant::now().checked_add(d));
        let (tcp, addrs) = match self.connect_tcp(p, addr, limit.unwrap_or(HANDSHAKE), span)? {
            Ok(s) => s,
            Err(e) => return Ok(tls_err("TlsNet", vec![("error", inner(e))])),
        };
        let _ = tcp.set_nonblocking(true);
        let _ = tcp.set_nodelay(true);
        let v = self.tls_client(tcp, &client, &name, Poll::until(end.unwrap_or_else(|| Instant::now() + HANDSHAKE)), span)?;
        if let (Some(n), Some(a)) = (opened(&v), addrs) {
            let _ = n.addrs.set(a);
        }
        Ok(v)
    }

    /// `net.tls_upgrade(stream, server_name, config)`: the client side of TLS on a connection
    /// that is already open. The stream is taken over whatever the result.
    pub(super) fn tls_upgrade(&mut self, stream: &Value<'a>, server_name: &Value<'a>, cfg: &Value<'a>, span: Span) -> R<Value<'a>> {
        let gone = || tls_err("TlsNet", vec![("error", inner(closed()))]);
        let Value::Net(c) = stream else { return Ok(gone()) };
        let Obj::Stream(s, buf) = &c.obj else { return Ok(gone()) };
        self.forget_socket(c);
        let Some(tcp) = s.borrow_mut().take() else { return Ok(gone()) };
        // What came before the handshake is not protected by it: whoever can write to the
        // connection could have put it there to pass for data from inside TLS.
        if !std::mem::take(&mut *buf.borrow_mut()).is_empty() {
            return Ok(config_err("the stream holds bytes that arrived before the handshake"));
        }
        let client = match client_config(Some(cfg)) {
            Ok(c) => c,
            Err(e) => return Ok(e),
        };
        let name = opt_str(field(cfg, "server_name")).unwrap_or_else(|| str_of(server_name).to_string());
        let end = Instant::now() + handshake_timeout(cfg).unwrap_or(HANDSHAKE);
        let end = c.deadline.get().map_or(end, |d| d.min(end));
        let v = self.tls_client(tcp, &client, &name, Poll::until(end), span)?;
        keep_limits(&v, c);
        Ok(v)
    }

    /// The client handshake on `tcp`; a `Result[TlsStream, TlsError]`.
    fn tls_client(&mut self, tcp: TcpStream, client: &ClientConfig, name: &str, mut poll: Poll, span: Span) -> R<Value<'a>> {
        let r = {
            let mut io = TaskIo { it: self, s: &tcp, poll: &mut poll, span, what: "TLS handshake" };
            mizan_tls::connect(&mut io, client, name)
        };
        Ok(match r {
            Ok(sess) => ok(wrap(Obj::Tls(RefCell::new(Some(Box::new(TlsConn::new(tcp, sess)))), RefCell::new(Vec::new())))),
            Err(TErr::Io(IoFail::Ctrl(c))) => return Err(c),
            Err(TErr::Io(IoFail::Net(v))) => tls_err("TlsNet", vec![("error", inner(v))]),
            Err(TErr::Tls(t)) => handshake_err(t),
        })
    }

    /// Read the next application data into the stream's buffer; `Ok(Ok(0))` after close_notify.
    /// One task reads at a time; another may write meanwhile.
    pub(super) fn tls_fill(&mut self, c: &RefCell<Option<Box<TlsConn>>>, buf: &RefCell<Vec<u8>>, p: &mut Poll, span: Span) -> Step<'a, usize> {
        match c.borrow_mut().as_mut() {
            None => return Ok(Err(closed())),
            Some(conn) if conn.reading => return Ok(Err(busy())),
            Some(conn) => conn.reading = true,
        }
        let r = self.tls_read_records(c, buf, p, span);
        if let Some(conn) = c.borrow_mut().as_mut() {
            conn.reading = false;
        }
        r
    }

    fn tls_read_records(&mut self, c: &RefCell<Option<Box<TlsConn>>>, buf: &RefCell<Vec<u8>>, p: &mut Poll, span: Span) -> Step<'a, usize> {
        loop {
            let (r, fd, answer) = {
                let mut g = c.borrow_mut();
                let Some(conn) = g.as_mut() else { return Ok(Err(closed())) };
                let TlsConn { tcp, sess, out, sent, .. } = &mut **conn;
                let r = sess.read(&mut SessionIo { tcp, out, poll: p, values: Default::default() });
                (r, iowait::fd(tcp), out.len() > *sent)
            };
            if let Ok(d) = &r {
                // Kept for the next reader even when this one is cancelled while answering.
                buf.borrow_mut().extend_from_slice(d);
            }
            // What the engine answered (a key update, an alert) goes out now; if it cannot,
            // the next write says why.
            if answer {
                let _ = self.tls_flush(c, p, span, false)?;
            }
            match r {
                Ok(d) => return Ok(Ok(d.len())),
                Err(TErr::Io(None)) => {
                    if !self.io_pause("read from a TLS stream", fd, false, p, span)? {
                        return Ok(Err(timed_out("read from a TLS stream")));
                    }
                }
                Err(TErr::Io(Some(v))) => return Ok(Err(v)),
                Err(TErr::Tls(t)) => return Ok(Err(stream_err(t))),
            }
        }
    }

    /// Send what the engine has written. One task sends at a time: another leaves its records
    /// to it, or with `must`, waits until they are on their way.
    fn tls_flush(&mut self, c: &RefCell<Option<Box<TlsConn>>>, p: &mut Poll, span: Span, must: bool) -> Step<'a, ()> {
        const WHAT: &str = "write to a TLS stream";
        loop {
            let fd = {
                let mut g = c.borrow_mut();
                let Some(conn) = g.as_mut() else { return Ok(Err(closed())) };
                if !conn.flushing {
                    conn.flushing = true;
                    break;
                }
                if !must {
                    return Ok(Ok(()));
                }
                iowait::fd(&conn.tcp)
            };
            if !self.io_pause(WHAT, fd, true, p, span)? {
                return Ok(Err(timed_out(WHAT)));
            }
        }
        let r = self.tls_send(c, p, span);
        if let Some(conn) = c.borrow_mut().as_mut() {
            conn.flushing = false;
        }
        r
    }

    fn tls_send(&mut self, c: &RefCell<Option<Box<TlsConn>>>, p: &mut Poll, span: Span) -> Step<'a, ()> {
        const WHAT: &str = "write to a TLS stream";
        loop {
            let fd = {
                let mut g = c.borrow_mut();
                let Some(conn) = g.as_mut() else { return Ok(Err(closed())) };
                if conn.sent == conn.out.len() {
                    conn.out = Vec::new();
                    conn.sent = 0;
                    return Ok(Ok(()));
                }
                if p.expired() {
                    return Ok(Err(timed_out(WHAT)));
                }
                match (&conn.tcp).write(&conn.out[conn.sent..]) {
                    Ok(0) => return Ok(Err(closed())),
                    Ok(n) => {
                        conn.sent += n;
                        continue;
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => iowait::fd(&conn.tcp),
                    Err(e) => return Ok(Err(io_err("write", &e))),
                }
            };
            if !self.io_pause(WHAT, fd, true, p, span)? {
                return Ok(Err(timed_out(WHAT)));
            }
        }
    }

    pub(super) fn tls_write(&mut self, c: &RefCell<Option<Box<TlsConn>>>, o: &NetObj, data: &[u8], span: Span) -> Step<'a, ()> {
        match c.borrow_mut().as_mut() {
            None => return Ok(Err(closed())),
            Some(conn) if conn.writing => return Ok(Err(busy())),
            Some(conn) => conn.writing = true,
        }
        let mut poll = Poll::new(o);
        let sealed = match c.borrow_mut().as_mut() {
            None => Err(closed()),
            Some(conn) => {
                let TlsConn { tcp, sess, out, .. } = &mut **conn;
                match sess.write(&mut SessionIo { tcp, out, poll: &poll, values: Default::default() }, data) {
                    Ok(()) => Ok(()),
                    Err(TErr::Io(v)) => Err(v.unwrap_or_else(closed)),
                    Err(TErr::Tls(t)) => Err(stream_err(t)),
                }
            }
        };
        let r = match sealed {
            Ok(()) => self.tls_flush(c, &mut poll, span, true),
            Err(v) => Ok(Err(v)),
        };
        if let Some(conn) = c.borrow_mut().as_mut() {
            conn.writing = false;
        }
        r
    }

    /// `shutdown()`: close_notify, then the write half of the socket. Nothing happens while
    /// another task writes.
    fn tls_shutdown(&mut self, c: &RefCell<Option<Box<TlsConn>>>, o: &NetObj, span: Span) -> R<()> {
        let mut poll = Poll::new(o);
        match c.borrow_mut().as_mut() {
            Some(conn) if !conn.writing => {
                let TlsConn { tcp, sess, out, .. } = &mut **conn;
                let _ = sess.close(&mut SessionIo { tcp, out, poll: &poll, values: Default::default() });
                conn.writing = true;
            }
            _ => return Ok(()),
        }
        let r = self.tls_flush(c, &mut poll, span, true);
        if let Some(conn) = c.borrow_mut().as_mut() {
            conn.writing = false;
            let _ = conn.tcp.shutdown(Shutdown::Write);
        }
        r.map(|_| ())
    }
}

/// The text of a NetError value, for `TlsClientFailed`.
fn net_message(v: &Value) -> String {
    match v {
        Value::Variant(x) => match x.fields.first() {
            Some((_, Value::Str(s))) => format!("{} ({s})", x.name),
            _ => x.name.to_string(),
        },
        _ => "network error".into(),
    }
}
