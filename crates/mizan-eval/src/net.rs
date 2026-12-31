//! Sockets behind the `Net` capability (docs/net.md). A `Net` value carries a policy that
//! `only(host)` and `only_port(p)` narrow; sockets are reference counted and closed when the
//! last copy is dropped (or at once by `close()`).
use crate::iowait::{self, Raise, Signal};
use std::cell::{Cell, OnceCell, RefCell};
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
    /// `under(dir)`: only Unix sockets below this directory, named relative to it.
    pub root: Option<String>,
    /// Narrowed to two different hosts or ports: nothing is allowed.
    pub nothing: bool,
    /// `Net.fake()`: the in-memory network that this capability reaches instead of the real one.
    pub fake: Option<Arc<Mutex<Fake>>>,
}

/// The network of `Net.fake()`: its listeners and UDP sockets. A connection is a connected pair
/// of streams, so that everything done with a stream works as on the real network.
#[derive(Default)]
pub struct Fake {
    listeners: Vec<Weak<FakeListener>>,
    udp: Vec<Weak<FakeUdp>>,
    ports: u16,
    clients: u16,
}

/// The addresses of one end of a fake connection or of a Unix socket, which the socket itself
/// does not have. A Unix socket has port 0.
#[derive(Clone, Default)]
pub struct Addrs {
    pub local: String,
    pub peer: String,
    pub port: u16,
}

impl std::fmt::Debug for Fake {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Fake")
    }
}

/// How many connections a listener of a fake network holds that nothing has accepted yet, and
/// how many datagrams a UDP socket of one holds, at most.
const FAKE_BACKLOG: i64 = 128;

pub struct FakeListener {
    /// The path of a Unix socket.
    pub unix: bool,
    pub host: String,
    pub port: u16,
    room: usize,
    queue: Mutex<VecDeque<(TcpStream, Addrs)>>,
    /// Raised once for each connection in the queue.
    raise: Raise,
    pub signal: Signal,
}

pub struct FakeUdp {
    pub host: String,
    pub port: u16,
    /// The datagrams and where they came from.
    queue: Mutex<VecDeque<(String, Vec<u8>)>>,
    /// Raised once for each datagram in the queue.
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

fn show_addr(host: &str, port: u16) -> String {
    match host.contains(':') {
        true => format!("[{host}]:{port}"),
        false => format!("{host}:{port}"),
    }
}

/// The address a peer sees for `host`: there is one machine, so a wildcard and `localhost` are
/// its loopback address.
fn seen(host: &str, port: u16) -> String {
    let host = if wild(host) || host.eq_ignore_ascii_case("localhost") { "127.0.0.1" } else { host };
    show_addr(host, port)
}

/// `port`, or for 0 a free one; `None` when it is taken.
fn free_port(port: u16, next: &mut u16, taken: impl Fn(u16) -> bool) -> Option<u16> {
    if port != 0 {
        return (!taken(port)).then_some(port);
    }
    loop {
        let p = 49152 + *next % 16000;
        *next = next.wrapping_add(1);
        if !taken(p) {
            return Some(p);
        }
    }
}

impl Fake {
    fn find(&self, port: u16, takes: impl Fn(&FakeListener) -> bool) -> Option<Arc<FakeListener>> {
        self.listeners.iter().filter_map(Weak::upgrade).find(|l| !l.unix && l.port == port && takes(l))
    }

    /// `None` when another listener has the address.
    pub fn listen(&mut self, host: &str, port: u16, backlog: i64) -> std::io::Result<Option<Arc<FakeListener>>> {
        self.listeners.retain(|l| l.strong_count() > 0);
        let mut next = self.ports;
        let free = free_port(port, &mut next, |p| self.find(p, |l| wild(host) || serves(&l.host, host)).is_some());
        self.ports = next;
        let Some(port) = free else { return Ok(None) };
        self.add(false, host, port, backlog.min(FAKE_BACKLOG) as usize).map(Some)
    }

    fn add(&mut self, unix: bool, host: &str, port: u16, room: usize) -> std::io::Result<Arc<FakeListener>> {
        let (raise, signal) = iowait::signal()?;
        let l = Arc::new(FakeListener { unix, host: host.to_string(), port, room, queue: Mutex::default(), raise, signal });
        self.listeners.push(Arc::downgrade(&l));
        Ok(l)
    }

    fn find_unix(&self, path: &str) -> Option<Arc<FakeListener>> {
        self.listeners.iter().filter_map(Weak::upgrade).find(|l| l.unix && l.host == path)
    }

    /// A Unix socket of the fake network; `None` when another listener has the path.
    pub fn listen_unix(&mut self, path: &str) -> std::io::Result<Option<Arc<FakeListener>>> {
        self.listeners.retain(|l| l.strong_count() > 0);
        if self.find_unix(path).is_some() {
            return Ok(None);
        }
        self.add(true, path, 0, FAKE_BACKLOG as usize).map(Some)
    }

    fn find_udp(&self, port: u16, takes: impl Fn(&FakeUdp) -> bool) -> Option<Arc<FakeUdp>> {
        self.udp.iter().filter_map(Weak::upgrade).find(|u| u.port == port && takes(u))
    }

    /// `None` when another socket has the address.
    pub fn bind_udp(&mut self, host: &str, port: u16) -> std::io::Result<Option<Arc<FakeUdp>>> {
        self.udp.retain(|u| u.strong_count() > 0);
        let mut next = self.ports;
        let free = free_port(port, &mut next, |p| self.find_udp(p, |u| wild(host) || serves(&u.host, host)).is_some());
        self.ports = next;
        let Some(port) = free else { return Ok(None) };
        let (raise, signal) = iowait::signal()?;
        let u = Arc::new(FakeUdp { host: host.to_string(), port, queue: Mutex::default(), raise, signal });
        self.udp.push(Arc::downgrade(&u));
        Ok(Some(u))
    }

    /// Like UDP, this does not say whether anything received the datagram: without a socket at
    /// the address, or with a full queue there, it is lost.
    pub fn send(&self, from: &FakeUdp, host: &str, port: u16, data: &[u8]) {
        let Some(to) = self.find_udp(port, |u| serves(&u.host, host)) else { return };
        let mut q = to.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() < FAKE_BACKLOG as usize {
            q.push_back((seen(if wild(&from.host) { host } else { &from.host }, from.port), data.to_vec()));
            to.raise.raise();
        }
    }

    /// The client's end of a new connection; `None` when nothing listens there or its queue is
    /// full.
    pub fn connect(&mut self, host: &str, port: u16) -> std::io::Result<Option<(TcpStream, Addrs)>> {
        let Some(l) = self.find(port, |l| serves(&l.host, host)) else { return Ok(None) };
        let from = 32768 + self.clients % 16000;
        let (mine, theirs) = (seen(host, from), seen(host, port));
        let client = l.queue(Addrs { local: theirs.clone(), peer: mine.clone(), port })?;
        if client.is_some() {
            self.clients = self.clients.wrapping_add(1);
        }
        Ok(client.map(|c| (c, Addrs { local: mine, peer: theirs, port: from })))
    }

    pub fn connect_unix(&self, path: &str) -> std::io::Result<Option<(TcpStream, Addrs)>> {
        let Some(l) = self.find_unix(path) else { return Ok(None) };
        let client = l.queue(Addrs { local: path.to_string(), ..Addrs::default() })?;
        Ok(client.map(|c| (c, Addrs { peer: path.to_string(), ..Addrs::default() })))
    }
}

impl FakeListener {
    /// Queue a new connection, whose accepting end has the addresses `server`, and give the other
    /// end; `None` when the queue is full.
    fn queue(&self, server: Addrs) -> std::io::Result<Option<TcpStream>> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= self.room {
            return Ok(None);
        }
        let (client, end) = stream_pair()?;
        end.set_nonblocking(true)?;
        q.push_back((end, server));
        self.raise.raise();
        Ok(Some(client))
    }

    pub fn take(&self) -> Option<(TcpStream, Addrs)> {
        let s = self.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        if s.is_some() {
            self.signal.clear();
        }
        s
    }

    pub fn addr(&self) -> String {
        match self.unix {
            true => self.host.clone(),
            false => show_addr(&self.host, self.port),
        }
    }
}

/// A listening Unix socket. Dropping it removes its file.
pub struct UnixSock {
    #[cfg(unix)]
    pub listener: std::os::unix::net::UnixListener,
    /// The path as the program gave it.
    pub path: String,
    pub file: std::path::PathBuf,
}

impl Drop for UnixSock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

impl FakeUdp {
    pub fn take(&self) -> Option<(String, Vec<u8>)> {
        let d = self.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        if d.is_some() {
            self.signal.clear();
        }
        d
    }

    pub fn addr(&self) -> String {
        show_addr(&self.host, self.port)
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
        !self.nothing && self.root.is_none() && self.host.as_ref().is_none_or(|h| h.eq_ignore_ascii_case(host)) && self.port.is_none_or(|p| p == port)
    }

    /// Whether Unix sockets are reachable at all: a `Net` narrowed to a host or a port reaches
    /// none, as one narrowed to a directory reaches no host.
    pub fn allows_unix(&self) -> bool {
        !self.nothing && self.host.is_none() && self.port.is_none()
    }

    pub fn describe(&self) -> String {
        if self.nothing || self.root.is_some() && (self.host.is_some() || self.port.is_some()) {
            return "nothing".into();
        }
        if let Some(r) = &self.root {
            return format!("sockets under {r}");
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
///
/// One task may read while another writes. So the session is never held while a task is
/// parked: the engine reads from the socket without waiting (it keeps what it has of a record),
/// and what it writes goes to `out`, which is sent to the socket afterwards.
pub struct TlsConn {
    pub tcp: TcpStream,
    pub sess: mizan_tls::Session,
    /// Records not yet sent; the first `sent` bytes of it have been.
    pub out: Vec<u8>,
    pub sent: usize,
    /// A task is in a read, in a write, or sending `out`.
    pub reading: bool,
    pub writing: bool,
    pub flushing: bool,
}

impl TlsConn {
    pub fn new(tcp: TcpStream, sess: mizan_tls::Session) -> TlsConn {
        TlsConn { tcp, sess, out: Vec::new(), sent: 0, reading: false, writing: false, flushing: false }
    }

    pub fn busy(&self) -> bool {
        self.reading || self.writing || self.flushing
    }
}

/// Keeps what the engine writes.
struct Keep<'s>(&'s mut Vec<u8>);

impl mizan_tls::Io for Keep<'_> {
    type Error = ();
    fn read(&mut self, _: &mut [u8]) -> Result<usize, ()> {
        Err(())
    }
    fn write_all(&mut self, data: &[u8]) -> Result<(), ()> {
        self.0.extend_from_slice(data);
        Ok(())
    }
}

impl Drop for TlsConn {
    fn drop(&mut self) {
        use std::io::Write;
        let _ = self.sess.close(&mut Keep(&mut self.out));
        let _ = (&self.tcp).write_all(&self.out[self.sent..]);
    }
}

pub enum Obj {
    Cap(Policy),
    Listener(RefCell<Option<TcpListener>>),
    UnixListener(RefCell<Option<UnixSock>>),
    FakeListener(RefCell<Option<Arc<FakeListener>>>),
    /// The stream and the bytes read but not yet consumed (`read_line` reads ahead).
    Stream(RefCell<Option<TcpStream>>, RefCell<Vec<u8>>),
    Udp(RefCell<Option<UdpSocket>>, Policy),
    FakeUdp(RefCell<Option<Arc<FakeUdp>>>, Policy),
    /// A pipe to a child process and the bytes read but not yet consumed.
    Pipe(RefCell<Option<crate::proc::End>>, RefCell<Vec<u8>>),
    /// A child process (`std.process`).
    Proc(RefCell<crate::proc::Proc>),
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
    /// The addresses of a stream of a fake network, which its socket does not have.
    pub addrs: OnceCell<Addrs>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl NetObj {
    pub fn new(obj: Obj) -> NetObj {
        NetObj { id: NEXT.fetch_add(1, Ordering::Relaxed), obj, timeout: Cell::new(None), deadline: Cell::new(None), addrs: OnceCell::new() }
    }

    pub fn show(&self) -> String {
        match &self.obj {
            Obj::Cap(p) => format!("<Net: {}>", p.describe()),
            Obj::Listener(_) | Obj::UnixListener(_) | Obj::FakeListener(_) => format!("<tcp listener #{}>", self.id),
            Obj::Stream(..) => format!("<tcp stream #{}>", self.id),
            Obj::Udp(..) | Obj::FakeUdp(..) => format!("<udp socket #{}>", self.id),
            Obj::TlsListener(..) => format!("<tls listener #{}>", self.id),
            Obj::Tls(..) => format!("<tls stream #{}>", self.id),
            Obj::Pipe(..) => format!("<pipe #{}>", self.id),
            Obj::Proc(_) => format!("<process #{}>", self.id),
        }
    }
}
