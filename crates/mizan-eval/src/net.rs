//! Sockets behind the `Net` capability (docs/net.md). A `Net` value carries a policy that
//! `only(host)` and `only_port(p)` narrow; sockets are reference counted and closed when the
//! last copy is dropped (or at once by `close()`).
use std::cell::{Cell, RefCell};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// What a `Net` capability may reach. Hosts are compared as written (ASCII case-insensitive),
/// not after name resolution.
#[derive(Clone, Default, Debug)]
pub struct Policy {
    pub host: Option<String>,
    pub port: Option<u16>,
    /// Narrowed to two different hosts or ports: nothing is allowed.
    pub nothing: bool,
}

impl Policy {
    pub fn only_host(&self, h: &str) -> Policy {
        let mut p = self.clone();
        match &self.host {
            Some(x) if !x.eq_ignore_ascii_case(h) => p.nothing = true,
            _ => p.host = Some(h.to_ascii_lowercase()),
        }
        p
    }

    pub fn only_port(&self, port: u16) -> Policy {
        let mut p = self.clone();
        match self.port {
            Some(x) if x != port => p.nothing = true,
            _ => p.port = Some(port),
        }
        p
    }

    pub fn allows(&self, host: &str, port: u16) -> bool {
        !self.nothing && self.host.as_ref().is_none_or(|h| h.eq_ignore_ascii_case(host)) && self.port.is_none_or(|p| p == port)
    }

    pub fn describe(&self) -> String {
        if self.nothing {
            return "nothing".into();
        }
        match (&self.host, self.port) {
            (None, None) => "any host".into(),
            (Some(h), None) => format!("host {h}"),
            (None, Some(p)) => format!("port {p}"),
            (Some(h), Some(p)) => format!("{h}:{p}"),
        }
    }
}

/// `host:port` or `[v6]:port`.
pub fn split_addr(a: &str) -> Option<(String, u16)> {
    let (h, p) = a.rsplit_once(':')?;
    let port = p.parse::<u16>().ok()?;
    let h = h.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(h);
    if h.is_empty() {
        return None;
    }
    Some((h.to_string(), port))
}

/// An established TLS session and its socket. Dropping it sends close_notify if the socket
/// takes it at once.
pub struct TlsConn {
    pub tcp: TcpStream,
    pub sess: mizan_tls::Session,
}

/// Writes without waiting: for the close_notify sent when a stream is dropped.
struct NoWait<'s>(&'s TcpStream);

impl mizan_tls::Io for NoWait<'_> {
    type Error = ();
    fn read(&mut self, _: &mut [u8]) -> Result<usize, ()> {
        Err(())
    }
    fn write_all(&mut self, data: &[u8]) -> Result<(), ()> {
        use std::io::Write;
        let mut s = self.0;
        s.write_all(data).map_err(|_| ())
    }
}

impl Drop for TlsConn {
    fn drop(&mut self) {
        let _ = self.sess.close(&mut NoWait(&self.tcp));
    }
}

pub enum Obj {
    Cap(Policy),
    Listener(RefCell<Option<TcpListener>>),
    /// The stream and the bytes read but not yet consumed (`read_line` reads ahead).
    Stream(RefCell<Option<TcpStream>>, RefCell<Vec<u8>>),
    Udp(RefCell<Option<UdpSocket>>, Policy),
    /// A TCP listener whose connections are TLS servers with this configuration.
    TlsListener(RefCell<Option<TcpListener>>, std::sync::Arc<mizan_tls::ServerConfig>),
    /// A TLS session and the plaintext read but not yet consumed.
    Tls(RefCell<Option<Box<TlsConn>>>, RefCell<Vec<u8>>),
}

pub struct NetObj {
    pub id: u64,
    pub obj: Obj,
    /// Applies to each blocking operation on the socket; `None` waits for ever.
    pub timeout: Cell<Option<Duration>>,
    /// A number shared by every copy of the socket (`tag`, `cas_tag`).
    pub tag: Cell<i64>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl NetObj {
    pub fn new(obj: Obj) -> NetObj {
        NetObj { id: NEXT.fetch_add(1, Ordering::Relaxed), obj, timeout: Cell::new(None), tag: Cell::new(0) }
    }

    /// `close()` was called (or the socket was never opened).
    pub fn is_closed(&self) -> bool {
        match &self.obj {
            Obj::Cap(_) => false,
            Obj::Listener(l) | Obj::TlsListener(l, _) => l.borrow().is_none(),
            Obj::Stream(s, _) => s.borrow().is_none(),
            Obj::Udp(u, _) => u.borrow().is_none(),
            Obj::Tls(c, _) => c.try_borrow().map(|c| c.is_none()).unwrap_or(false),
        }
    }

    pub fn show(&self) -> String {
        match &self.obj {
            Obj::Cap(p) => format!("<Net: {}>", p.describe()),
            Obj::Listener(_) => format!("<tcp listener #{}>", self.id),
            Obj::Stream(..) => format!("<tcp stream #{}>", self.id),
            Obj::Udp(..) => format!("<udp socket #{}>", self.id),
            Obj::TlsListener(..) => format!("<tls listener #{}>", self.id),
            Obj::Tls(..) => format!("<tls stream #{}>", self.id),
        }
    }
}
