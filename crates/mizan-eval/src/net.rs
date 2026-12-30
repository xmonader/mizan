//! Sockets behind the `Net` capability (docs/net.md). A `Net` value carries a policy that
//! `only(host)` and `only_port(p)` narrow; sockets are reference counted and closed when the
//! last copy is dropped (or at once by `close()`).
use crate::iowait::{self, Raise, Signal};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// What a `Net` capability may reach. Hosts are compared as written (ASCII case-insensitive),
/// not after name resolution.
#[derive(Clone, Default, Debug)]
pub struct Policy {
    pub host: Option<String>,
    pub port: Option<u16>,
    /// Narrowed to two different hosts or ports: nothing is allowed.
    pub nothing: bool,
    /// `Net.fake()`: the in-memory network that this capability reaches instead of the real one.
    pub fake: Option<Arc<Mutex<Fake>>>,
}

/// The network of `Net.fake()`: its listeners. A connection is a connected pair of streams, so
/// that everything done with a stream works as on the real network.
#[derive(Default)]
pub struct Fake {
    listeners: Vec<Weak<FakeListener>>,
    ports: u16,
}

impl std::fmt::Debug for Fake {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Fake")
    }
}

/// How many connections a listener of a fake network holds that nothing has accepted yet, at
/// most.
const FAKE_BACKLOG: i64 = 128;

pub struct FakeListener {
    pub host: String,
    pub port: u16,
    room: usize,
    queue: Mutex<VecDeque<TcpStream>>,
    /// Raised once for each connection in the queue.
    raise: Raise,
    pub signal: Signal,
}

fn wild(host: &str) -> bool {
    host == "0.0.0.0" || host == "::"
}

fn loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

/// Whether a listener on `bound` takes connections to `host`.
fn serves(bound: &str, host: &str) -> bool {
    wild(bound) || bound.eq_ignore_ascii_case(host) || loopback(bound) && loopback(host)
}

impl Fake {
    fn find(&self, port: u16, takes: impl Fn(&FakeListener) -> bool) -> Option<Arc<FakeListener>> {
        self.listeners.iter().filter_map(Weak::upgrade).find(|l| l.port == port && takes(l))
    }

    /// `None` when another listener has the address.
    pub fn listen(&mut self, host: &str, port: u16, backlog: i64) -> std::io::Result<Option<Arc<FakeListener>>> {
        self.listeners.retain(|l| l.strong_count() > 0);
        let taken = |f: &Fake, p: u16| f.find(p, |l| wild(host) || serves(&l.host, host)).is_some();
        let port = if port != 0 {
            if taken(self, port) {
                return Ok(None);
            }
            port
        } else {
            loop {
                let p = 49152 + self.ports % 16000;
                self.ports = self.ports.wrapping_add(1);
                if !taken(self, p) {
                    break p;
                }
            }
        };
        let (raise, signal) = iowait::signal()?;
        let room = backlog.min(FAKE_BACKLOG) as usize;
        let l = Arc::new(FakeListener { host: host.to_string(), port, room, queue: Mutex::default(), raise, signal });
        self.listeners.push(Arc::downgrade(&l));
        Ok(Some(l))
    }

    /// The client's end of a new connection; `None` when nothing listens there or its queue is
    /// full.
    pub fn connect(&self, host: &str, port: u16) -> std::io::Result<Option<TcpStream>> {
        let Some(l) = self.find(port, |l| serves(&l.host, host)) else { return Ok(None) };
        let mut q = l.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= l.room {
            return Ok(None);
        }
        let (client, server) = stream_pair()?;
        server.set_nonblocking(true)?;
        q.push_back(server);
        l.raise.raise();
        Ok(Some(client))
    }
}

impl FakeListener {
    pub fn take(&self) -> Option<TcpStream> {
        let s = self.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        if s.is_some() {
            self.signal.clear();
        }
        s
    }

    pub fn addr(&self) -> String {
        match self.host.contains(':') {
            true => format!("[{}]:{}", self.host, self.port),
            false => format!("{}:{}", self.host, self.port),
        }
    }
}

/// Two connected streams that no network is involved in. They are not TCP sockets, though the
/// type says so: reading, writing and shutting down are the same calls.
#[cfg(unix)]
fn stream_pair() -> std::io::Result<(TcpStream, TcpStream)> {
    use std::os::fd::OwnedFd;
    let (a, b) = std::os::unix::net::UnixStream::pair()?;
    Ok((TcpStream::from(OwnedFd::from(a)), TcpStream::from(OwnedFd::from(b))))
}

/// Windows has no socket pairs: a connection over the loopback address.
#[cfg(not(unix))]
fn stream_pair() -> std::io::Result<(TcpStream, TcpStream)> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let a = TcpStream::connect(l.local_addr()?)?;
    let (b, _) = l.accept()?;
    Ok((a, b))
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
    FakeListener(RefCell<Option<Arc<FakeListener>>>),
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
    /// No operation on the socket may go on after this, whatever `timeout` says.
    pub deadline: Cell<Option<Instant>>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl NetObj {
    pub fn new(obj: Obj) -> NetObj {
        NetObj { id: NEXT.fetch_add(1, Ordering::Relaxed), obj, timeout: Cell::new(None), deadline: Cell::new(None) }
    }

    pub fn show(&self) -> String {
        match &self.obj {
            Obj::Cap(p) => format!("<Net: {}>", p.describe()),
            Obj::Listener(_) | Obj::FakeListener(_) => format!("<tcp listener #{}>", self.id),
            Obj::Stream(..) => format!("<tcp stream #{}>", self.id),
            Obj::Udp(..) => format!("<udp socket #{}>", self.id),
            Obj::TlsListener(..) => format!("<tls listener #{}>", self.id),
            Obj::Tls(..) => format!("<tls stream #{}>", self.id),
        }
    }
}
