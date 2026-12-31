//! The interpreter side of `std.net` (docs/net.md): methods of `Net`, `TcpListener`,
//! `TcpStream` and `UdpSocket`.
//!
//! Every socket is non-blocking. An operation that would block parks its task in the
//! deterministic scheduler until the socket is ready (`Wait::io`) and then retries, so other
//! tasks run meanwhile. Tasks that wait on I/O are never reported as a deadlock. `connect`
//! (name resolution plus the TCP handshake) runs on a helper OS thread that raises a signal
//! the task waits for in the same way.
use super::*;
use crate::iowait::{self, Fd};
use crate::net::{split_addr, Addrs, FakeListener, FakeUdp, NetObj, Obj, Policy};
#[cfg(unix)]
use crate::net::UnixSock;
use crate::sched::Wait;
use std::io::{ErrorKind, Read};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};

type O<'a> = R<Option<Value<'a>>>;

/// How many connections a listener holds that nothing has accepted yet, unless the program says
/// otherwise. The system may hold fewer (`somaxconn`).
const BACKLOG: i64 = 1024;

/// A listening socket with the given backlog.
pub(super) fn listen(addr: &str, backlog: i64) -> std::io::Result<TcpListener> {
    let l = TcpListener::bind(addr)?;
    // The standard library chooses its own backlog; `listen` on a listening socket changes it.
    // Windows keeps the first.
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn listen(fd: i32, backlog: i32) -> i32;
        }
        // SAFETY: `l` owns a listening socket; the call takes no memory.
        if unsafe { listen(l.as_raw_fd(), backlog.min(i64::from(i32::MAX)) as i32) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(unix))]
    let _ = backlog;
    Ok(l)
}

/// The listener of `net.listen` and `net.tls_listen`.
pub(super) fn listen_default(addr: &str) -> std::io::Result<TcpListener> {
    listen(addr, BACKLOG)
}

fn net_err<'a>(kind: &'a str, field: &'a str, v: Value<'a>) -> Value<'a> {
    err(variant("NetError", kind, vec![(field, v)]))
}

pub(super) fn denied<'a>(target: &str, p: &Policy) -> Value<'a> {
    net_err("NetDenied", "target", string(format!("{target} (this Net allows {})", p.describe())))
}

pub(super) fn other<'a>(m: impl ToString) -> Value<'a> {
    net_err("NetOther", "message", string(m.to_string()))
}

pub(super) fn timed_out<'a>(op: &str) -> Value<'a> {
    net_err("NetTimeout", "op", string(op))
}

pub(super) fn closed<'a>() -> Value<'a> {
    err(variant("NetError", "NetClosed", vec![]))
}

pub(super) fn bad_addr<'a>(a: &str) -> Value<'a> {
    net_err("NetBadAddress", "addr", string(a))
}

fn too_large<'a>(n: usize) -> Value<'a> {
    net_err("NetTooLarge", "limit", Value::Int(n as i64))
}

pub(super) fn io_err<'a>(target: &str, e: &std::io::Error) -> Value<'a> {
    match e.kind() {
        ErrorKind::ConnectionRefused => net_err("NetRefused", "target", string(target)),
        ErrorKind::TimedOut => timed_out(target),
        _ => other(format!("{target}: {e}")),
    }
}

fn dur_ms(v: &Value) -> u64 {
    match v {
        Value::Duration(d) | Value::Int(d) => (*d).max(0) as u64,
        _ => 0,
    }
}

fn bytes<'a>(b: Vec<u8>) -> Value<'a> {
    Value::Bytes(Rc::new(b))
}

/// The buffer of a `Bytes` argument, shared, not copied.
fn bytes_arg(v: &Value) -> Rc<Vec<u8>> {
    match v {
        Value::Bytes(b) => b.clone(),
        _ => Rc::default(),
    }
}

pub(super) fn wrap<'a>(obj: Obj) -> Value<'a> {
    Value::Net(Rc::new(NetObj::new(obj)))
}

pub(super) fn stream<'a>(s: TcpStream) -> Value<'a> {
    let _ = s.set_nonblocking(true);
    let _ = s.set_nodelay(true);
    wrap(Obj::Stream(RefCell::new(Some(s)), RefCell::new(Vec::new())))
}

#[cfg(not(unix))]
const NO_UNIX: &str = "Unix domain sockets need a Unix system";

/// What a path given to `p` names: the key in a fake network, else the file. `None` when `p`
/// does not reach it.
fn unix_target(p: &Policy, path: &str) -> Option<String> {
    if !p.allows_unix() {
        return None;
    }
    if p.fake.is_some() {
        // As on a fake file system: there are no links, and a leading `/` means the root.
        let comps: Vec<&str> = path.split('/').filter(|x| !matches!(*x, "" | ".")).collect();
        let under = p.root.as_deref().unwrap_or("");
        return (!comps.contains(&"..")).then(|| [under].into_iter().chain(comps).filter(|x| !x.is_empty()).collect::<Vec<_>>().join("/"));
    }
    match &p.root {
        Some(root) => stdlib::confined(root, path).map(|f| f.display().to_string()),
        None => Some(path.to_string()),
    }
}

fn fake_stream<'a>(s: TcpStream, addrs: Option<Addrs>) -> Value<'a> {
    let v = stream(s);
    if let (Value::Net(n), Some(a)) = (&v, addrs) {
        let _ = n.addrs.set(a);
    }
    v
}

fn datagram<'a>(from: String, d: &[u8]) -> Value<'a> {
    let fields = vec![("from", string(from)), ("data", bytes(d.to_vec())), ("text", text(d))];
    ok(Value::Record(Rc::new(Rec { name: "Datagram", fields })))
}

fn text<'a>(b: &[u8]) -> Value<'a> {
    string(String::from_utf8_lossy(b).into_owned())
}

/// Retry state of one blocking operation.
pub(super) struct Poll {
    pub(super) deadline: Option<Instant>,
    /// The socket's deadline: it ends an operation even while the socket has data.
    pub(super) hard: Option<Instant>,
}

impl Poll {
    pub(super) fn new(o: &NetObj) -> Poll {
        let hard = o.deadline.get();
        let op = o.timeout.get().map(|d| Instant::now() + d);
        Poll { deadline: [op, hard].into_iter().flatten().min(), hard }
    }

    pub(super) fn until(end: Instant) -> Poll {
        Poll { deadline: Some(end), hard: Some(end) }
    }

    pub(super) fn expired(&self) -> bool {
        self.hard.is_some_and(|d| Instant::now() >= d)
    }
}

/// What an operation that may block produced: a value, or an error value for the program.
pub(super) type Step<'a, T> = R<Result<T, Value<'a>>>;

impl<'a> Interp<'a> {
    /// Park this task until `fd` is ready to be read (or written, with `write`). `Ok(false)`
    /// when the operation's timeout has passed.
    pub(super) fn io_pause(&mut self, what: &str, fd: Fd, write: bool, p: &mut Poll, span: Span) -> R<bool> {
        let now = Instant::now();
        let scope = self.io_until;
        if p.deadline.is_some_and(|d| now >= d && scope.is_none_or(|(end, _)| d <= end)) {
            return Ok(false);
        }
        if let Some((end, d)) = scope {
            if now >= end {
                return self.panic(span, format!("scope deadline of {} exceeded", show(&Value::Duration(d.as_millis() as i64), true)));
            }
        }
        let until = [p.deadline, scope.map(|(end, _)| end)].into_iter().flatten().min();
        self.block_for(Wait { what: format!("wait for {what} (I/O)"), keys: Vec::new(), until, io: Some((fd, write)) }, span)?;
        Ok(true)
    }

    /// Wake the tasks that wait for `o`'s socket, which is about to be closed or taken over.
    pub(super) fn forget_socket(&self, o: &NetObj) {
        let fd = match &o.obj {
            Obj::Listener(l) | Obj::TlsListener(l, _) => l.try_borrow().ok().and_then(|x| x.as_ref().map(iowait::fd)),
            Obj::Stream(s, _) => s.try_borrow().ok().and_then(|x| x.as_ref().map(iowait::fd)),
            Obj::Udp(u, _) => u.try_borrow().ok().and_then(|x| x.as_ref().map(iowait::fd)),
            Obj::Pipe(f, _) => f.try_borrow().ok().and_then(|x| x.as_ref().map(iowait::fd)),
            Obj::Proc(_) => None,
            Obj::FakeListener(l) => l.try_borrow().ok().and_then(|x| x.as_ref().map(|x| x.signal.fd())),
            #[cfg(unix)]
            Obj::UnixListener(l) => l.try_borrow().ok().and_then(|x| x.as_ref().map(|x| iowait::fd(&x.listener))),
            #[cfg(not(unix))]
            Obj::UnixListener(_) => None,
            Obj::FakeUdp(u, _) => u.try_borrow().ok().and_then(|x| x.as_ref().map(|x| x.signal.fd())),
            Obj::Tls(..) | Obj::Cap(_) => None,
        };
        if let Some(fd) = fd {
            self.sched.wake_fd(fd);
        }
    }

    fn count_arg(&self, v: &Value<'a>, span: Span) -> R<usize> {
        let n = int(v);
        if n < 0 {
            return self.panic(span, format!("byte count {n} is negative"));
        }
        Ok(n as usize)
    }

    pub(super) fn net_method(&mut self, m: &str, o: &Rc<NetObj>, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> O<'a> {
        let v = match (&o.obj, m) {
            (Obj::Cap(p), "net_only") => wrap(Obj::Cap(p.only_host(&str_of(a0)))),
            (Obj::Cap(p), "net_only_port") => {
                let n = int(a0);
                if !(1..=65535).contains(&n) {
                    return self.panic(span, format!("port {n} is out of range 1..=65535"));
                }
                wrap(Obj::Cap(p.only_port(n as u16)))
            }
            (Obj::Cap(p), "net_connect") => self.connect(p, &str_of(a0), Duration::from_secs(30), span)?,
            (Obj::Cap(p), "net_under") => {
                let path = str_of(a0);
                let root = match unix_target(p, &path) {
                    Some(t) if p.fake.is_some() => t,
                    Some(t) => {
                        let abs = std::fs::canonicalize(&t).unwrap_or_else(|_| std::env::current_dir().map(|d| d.join(&t)).unwrap_or_else(|_| t.clone().into()));
                        abs.display().to_string()
                    }
                    None => return self.panic(span, format!("`under({path})` escapes the root")),
                };
                let mut q = p.clone();
                q.root = Some(root);
                wrap(Obj::Cap(q))
            }
            (Obj::Cap(p), "net_lookup") => self.lookup(p, &str_of(a0), span)?,
            (Obj::Cap(p), "net_connect_unix") => self.connect_unix(p, &str_of(a0), span)?,
            (Obj::Cap(p), "net_listen_unix") => self.listen_unix(p, &str_of(a0))?,
            (Obj::UnixListener(l), "sock_close") => {
                self.forget_socket(o);
                l.borrow_mut().take();
                Value::Unit
            }
            (Obj::UnixListener(l), "sock_local_addr") => string(l.borrow().as_ref().map(|x| x.path.clone()).unwrap_or_default()),
            (Obj::UnixListener(_), "sock_port") => Value::Int(0),
            (Obj::Cap(p), "net_connect_timeout") => {
                let d = Duration::from_millis(dur_ms(a1).max(1));
                self.connect(p, &str_of(a0), d, span)?
            }
            (Obj::Cap(p), "net_listen" | "net_listen_backlog" | "net_udp") => {
                let backlog = if m == "net_listen_backlog" { int(a1) } else { BACKLOG };
                if backlog < 1 {
                    return self.panic(span, format!("backlog {backlog} is not positive"));
                }
                let a = str_of(a0);
                let Some((h, port)) = split_addr(&a) else { return Ok(Some(bad_addr(&a))) };
                if !p.allows(&h, port) {
                    return Ok(Some(denied(&a, p)));
                }
                if let Some(fake) = &p.fake {
                    let mut fake = fake.lock().unwrap_or_else(|e| e.into_inner());
                    let made = if m == "net_udp" {
                        fake.bind_udp(&h, port).map(|u| u.map(|u| Obj::FakeUdp(RefCell::new(Some(u)), p.clone())))
                    } else {
                        fake.listen(&h, port, backlog).map(|l| l.map(|l| Obj::FakeListener(RefCell::new(Some(l)))))
                    };
                    match made {
                        Ok(Some(x)) => ok(wrap(x)),
                        Ok(None) => other(format!("{a}: address already in use")),
                        Err(e) => io_err(&a, &e),
                    }
                } else if m != "net_udp" {
                    match listen(&a, backlog) {
                        Ok(l) => {
                            let _ = l.set_nonblocking(true);
                            ok(wrap(Obj::Listener(RefCell::new(Some(l)))))
                        }
                        Err(e) => io_err(&a, &e),
                    }
                } else {
                    match UdpSocket::bind(&*a) {
                        Ok(u) => {
                            let _ = u.set_nonblocking(true);
                            ok(wrap(Obj::Udp(RefCell::new(Some(u)), p.clone())))
                        }
                        Err(e) => io_err(&a, &e),
                    }
                }
            }
            (_, "sock_set_timeout") => {
                o.timeout.set(Some(Duration::from_millis(dur_ms(a0))));
                Value::Unit
            }
            (_, "sock_clear_timeout") => {
                o.timeout.set(None);
                Value::Unit
            }
            (_, "sock_set_deadline") => {
                o.deadline.set(Instant::now().checked_add(Duration::from_millis(dur_ms(a0))));
                Value::Unit
            }
            (_, "sock_clear_deadline") => {
                o.deadline.set(None);
                Value::Unit
            }
            (_, "sock_time_left") => match o.deadline.get() {
                Some(d) => {
                    let left = d.saturating_duration_since(Instant::now());
                    some(Value::Duration(left.as_micros().div_ceil(1000) as i64))
                }
                None => none(),
            },
            (Obj::Cap(_), "net_monotonic") => {
                static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
                Value::Duration(START.get_or_init(Instant::now).elapsed().as_millis() as i64)
            }
            (Obj::Listener(l), "sock_close") => {
                self.forget_socket(o);
                l.borrow_mut().take();
                Value::Unit
            }
            (Obj::FakeListener(l), "sock_close") => {
                self.forget_socket(o);
                l.borrow_mut().take();
                Value::Unit
            }
            (Obj::FakeUdp(u, _), "sock_close") => {
                self.forget_socket(o);
                u.borrow_mut().take();
                Value::Unit
            }
            (Obj::Pipe(f, _), "sock_close") => {
                self.forget_socket(o);
                f.borrow_mut().take();
                Value::Unit
            }
            (Obj::Proc(c), "proc_id") => Value::Int(c.borrow().id()),
            (Obj::Proc(c), "proc_signal") => {
                c.borrow().signal(int(a0));
                Value::Unit
            }
            (Obj::Proc(c), "proc_finish") => {
                c.borrow_mut().finish();
                Value::Unit
            }
            (Obj::Proc(c), "proc_pipe") => {
                let taken = c.borrow_mut().pipes.get_mut(int(a0) as usize).and_then(Option::take);
                match taken {
                    Some(f) => {
                        let pipe = wrap(Obj::Pipe(RefCell::new(Some(f)), RefCell::new(Vec::new())));
                        some(pipe)
                    }
                    None => none(),
                }
            }
            (Obj::Proc(c), "proc_wait") => {
                let block = matches!(a0, Value::Bool(true));
                let mut p = Poll::new(o);
                loop {
                    let status = c.borrow_mut().try_wait();
                    if let Some(n) = status {
                        break some(Value::Int(n));
                    }
                    if !block || p.expired() {
                        break none();
                    }
                    let watched = c.borrow_mut().watch();
                    match watched {
                        Ok(fd) => {
                            if !self.io_pause("wait for a child process", fd, false, &mut p, span)? {
                                break none();
                            }
                        }
                        Err(e) => return self.panic(span, format!("cannot wait for a child process: {e}")),
                    }
                }
            }
            (Obj::Stream(s, _), "sock_close") => {
                self.forget_socket(o);
                s.borrow_mut().take();
                Value::Unit
            }
            (Obj::Udp(u, _), "sock_close") => {
                self.forget_socket(o);
                u.borrow_mut().take();
                Value::Unit
            }
            (Obj::FakeListener(l), "sock_local_addr") => string(l.borrow().as_ref().map(|x| x.addr()).unwrap_or_default()),
            (Obj::FakeListener(l), "sock_port") => Value::Int(l.borrow().as_ref().map_or(0, |x| i64::from(x.port))),
            (Obj::FakeUdp(u, _), "sock_local_addr") => string(u.borrow().as_ref().map(|x| x.addr()).unwrap_or_default()),
            (Obj::FakeUdp(u, _), "sock_port") => Value::Int(u.borrow().as_ref().map_or(0, |x| i64::from(x.port))),
            (Obj::Stream(..) | Obj::Tls(..), "sock_local_addr" | "sock_port" | "tcp_peer_addr") if o.addrs.get().is_some() => {
                let open = match &o.obj {
                    Obj::Stream(s, _) => s.borrow().is_some(),
                    Obj::Tls(c, _) => c.try_borrow().map_or(true, |c| c.is_some()),
                    _ => false,
                };
                let a = o.addrs.get().filter(|_| open).cloned().unwrap_or_default();
                match m {
                    "sock_port" => Value::Int(i64::from(a.port)),
                    "tcp_peer_addr" => string(a.peer),
                    _ => string(a.local),
                }
            }
            (_, "sock_local_addr" | "sock_port") => {
                let a = match &o.obj {
                    Obj::Listener(l) => l.borrow().as_ref().and_then(|x| x.local_addr().ok()),
                    Obj::Stream(s, _) => s.borrow().as_ref().and_then(|x| x.local_addr().ok()),
                    Obj::Udp(u, _) => u.borrow().as_ref().and_then(|x| x.local_addr().ok()),
                    Obj::TlsListener(l, _) => l.borrow().as_ref().and_then(|x| x.local_addr().ok()),
                    Obj::Tls(c, _) => c.try_borrow().ok().and_then(|c| c.as_ref().and_then(|x| x.tcp.local_addr().ok())),
                    Obj::Cap(_) | Obj::FakeListener(_) | Obj::FakeUdp(..) | Obj::UnixListener(_) | Obj::Pipe(..) | Obj::Proc(_) => None,
                };
                if m == "sock_port" {
                    Value::Int(a.map_or(0, |x| i64::from(x.port())))
                } else {
                    string(a.map(|x| x.to_string()).unwrap_or_default())
                }
            }
            (Obj::Stream(s, _), "tcp_peer_addr") => string(s.borrow().as_ref().and_then(|x| x.peer_addr().ok()).map(|x| x.to_string()).unwrap_or_default()),
            (Obj::Stream(s, _), "tcp_shutdown") => {
                if let Some(x) = s.borrow().as_ref() {
                    let _ = x.shutdown(Shutdown::Write);
                }
                Value::Unit
            }
            (Obj::Listener(_) | Obj::UnixListener(_) | Obj::FakeListener(_), "tcpl_accept") => match self.accept(o, span)? {
                Ok(v) => ok(v),
                Err(e) => e,
            },
            (Obj::Stream(..) | Obj::Tls(..) | Obj::Pipe(..), "tcp_read") => {
                let n = self.count_arg(a0, span)?;
                let mut p = Poll::new(o);
                if Self::buffered(o) == 0 {
                    if let Err(e) = self.fill(o, &mut p, span)? {
                        return Ok(Some(e));
                    }
                }
                ok(bytes(Self::take(o, n)))
            }
            (Obj::Stream(..) | Obj::Tls(..) | Obj::Pipe(..), "tcp_read_exact") => {
                let n = self.count_arg(a0, span)?;
                let mut p = Poll::new(o);
                while Self::buffered(o) < n {
                    match self.fill(o, &mut p, span)? {
                        Ok(0) => return Ok(Some(closed())),
                        Ok(_) => {}
                        Err(e) => return Ok(Some(e)),
                    }
                }
                ok(bytes(Self::take(o, n)))
            }
            (Obj::Stream(..) | Obj::Tls(..) | Obj::Pipe(..), "tcp_read_line" | "tcp_read_line_max") => {
                let max = if m == "tcp_read_line" { 65536 } else { self.count_arg(a0, span)? };
                match self.read_line(o, max, span)? {
                    Ok(Some(l)) => ok(some(text(&l))),
                    Ok(None) => ok(none()),
                    Err(e) => e,
                }
            }
            (Obj::Stream(..) | Obj::Tls(..) | Obj::Pipe(..), "tcp_read_rest") => {
                let max = self.count_arg(a0, span)?;
                let mut p = Poll::new(o);
                loop {
                    if Self::buffered(o) > max {
                        return Ok(Some(too_large(max)));
                    }
                    match self.fill(o, &mut p, span)? {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(e) => return Ok(Some(e)),
                    }
                }
                ok(Value::Bytes(Rc::new(Self::take(o, usize::MAX))))
            }
            (Obj::Stream(..) | Obj::Tls(..) | Obj::Pipe(..), "tcp_write" | "tcp_write_text") => {
                let data = if m == "tcp_write" { bytes_arg(a0) } else { Rc::new(str_of(a0).as_bytes().to_vec()) };
                match self.write_all(o, &data, span)? {
                    Ok(()) => ok(Value::Unit),
                    Err(e) => e,
                }
            }
            (Obj::Udp(_, p) | Obj::FakeUdp(_, p), "udp_send_to" | "udp_send_text_to") => {
                let data = if m == "udp_send_to" { bytes_arg(a0) } else { Rc::new(str_of(a0).as_bytes().to_vec()) };
                let to = str_of(a1);
                let Some((h, port)) = split_addr(&to) else { return Ok(Some(bad_addr(&to))) };
                if !p.allows(&h, port) {
                    return Ok(Some(denied(&to, p)));
                }
                self.udp_send(o, &data, &to, span)?
            }
            (Obj::Udp(..) | Obj::FakeUdp(..), "udp_recv_from") => {
                let n = self.count_arg(a0, span)?.max(1);
                self.udp_recv(o, n, span)?
            }
            _ => return self.tls_method(m, o, a0, a1, span),
        };
        Ok(Some(v))
    }

    fn connect(&mut self, p: &Policy, addr: &str, limit: Duration, span: Span) -> R<Value<'a>> {
        Ok(match self.connect_tcp(p, addr, limit, span)? {
            Ok((s, addrs)) => ok(fake_stream(s, addrs)),
            Err(e) => e,
        })
    }

    /// Check the policy, resolve and connect; the error is a `Result.Err(NetError)` value.
    pub(super) fn connect_tcp(&mut self, p: &Policy, addr: &str, limit: Duration, span: Span) -> Step<'a, (TcpStream, Option<Addrs>)> {
        let Some((h, port)) = split_addr(addr) else { return Ok(Err(bad_addr(addr))) };
        if !p.allows(&h, port) {
            return Ok(Err(denied(addr, p)));
        }
        if let Some(fake) = &p.fake {
            let made = fake.lock().unwrap_or_else(|e| e.into_inner()).connect(&h, port);
            return Ok(match made {
                Ok(Some((s, addrs))) => Ok((s, Some(addrs))),
                Ok(None) => Err(net_err("NetRefused", "target", string(addr))),
                Err(e) => Err(io_err(addr, &e)),
            });
        }
        let a = addr.to_string();
        let tcp = move || {
            let mut last = std::io::Error::new(ErrorKind::NotFound, "the name resolved to no address");
            for sa in a.to_socket_addrs()? {
                match TcpStream::connect_timeout(&sa, limit) {
                    Ok(s) => return Ok(s),
                    Err(e) => last = e,
                }
            }
            Err(last)
        };
        Ok(self.connect_thread(addr, limit, tcp, span)?.map(|s| (s, None)))
    }

    /// `net.lookup(name)`: a `Result[List[String], NetError]`.
    fn lookup(&mut self, p: &Policy, name: &str, span: Span) -> R<Value<'a>> {
        if name.is_empty() || name.len() > 253 || name.contains('\0') {
            return Ok(other(format!("`{name}` is not a host name")));
        }
        // A `Net` for one host looks up that one; one under a directory has no names.
        if p.nothing || p.root.is_some() || p.host.as_ref().is_some_and(|h| !h.eq_ignore_ascii_case(name)) {
            return Ok(denied(name, p));
        }
        let list = |found: Vec<String>| {
            let mut all: Vec<Value<'a>> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for a in found {
                if seen.insert(a.clone()) {
                    all.push(string(a));
                }
            }
            ok(Value::List(Rc::new(all)))
        };
        if p.fake.is_some() {
            return Ok(if name.parse::<std::net::IpAddr>().is_ok() {
                list(vec![name.to_string()])
            } else if name.eq_ignore_ascii_case("localhost") {
                list(vec!["127.0.0.1".into(), "::1".into()])
            } else {
                other(format!("{name}: failed to lookup address information: Name or service not known"))
            });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (done, signal) = match iowait::signal() {
            Ok(x) => x,
            Err(e) => return Ok(io_err(name, &e)),
        };
        let host = name.to_string();
        std::thread::spawn(move || {
            let _ = tx.send((host.as_str(), 0).to_socket_addrs().map(|all| all.map(|a| a.ip().to_string()).collect::<Vec<_>>()));
            done.raise();
        });
        let mut poll = Poll { deadline: Instant::now().checked_add(Duration::from_secs(30)), hard: None };
        loop {
            match rx.try_recv() {
                Ok(Ok(found)) => return Ok(list(found)),
                Ok(Err(e)) => return Ok(io_err(name, &e)),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if !self.io_pause(&format!("look up {name}"), signal.fd(), false, &mut poll, span)? {
                        return Ok(timed_out(name));
                    }
                }
                Err(_) => return Ok(other(format!("{name}: the looking-up thread failed"))),
            }
        }
    }

    /// Run the blocking `connect` on a thread of its own and wait for it, for `limit` at most.
    fn connect_thread(&mut self, addr: &str, limit: Duration, connect: impl FnOnce() -> std::io::Result<TcpStream> + Send + 'static, span: Span) -> Step<'a, TcpStream> {
        let (tx, rx) = std::sync::mpsc::channel();
        let (done, signal) = match iowait::signal() {
            Ok(x) => x,
            Err(e) => return Ok(Err(io_err(addr, &e))),
        };
        std::thread::spawn(move || {
            let _ = tx.send(connect());
            done.raise();
        });
        // The limit bounds the whole of it, name resolution included.
        let mut poll = Poll { deadline: Instant::now().checked_add(limit), hard: None };
        loop {
            match rx.try_recv() {
                Ok(Ok(s)) => return Ok(Ok(s)),
                Ok(Err(e)) => return Ok(Err(io_err(addr, &e))),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if !self.io_pause(&format!("connect to {addr}"), signal.fd(), false, &mut poll, span)? {
                        return Ok(Err(timed_out(addr)));
                    }
                }
                Err(_) => return Ok(Err(other(format!("{addr}: the connecting thread failed")))),
            }
        }
    }

    /// `net.connect_unix(path)`: a `Result[TcpStream, NetError]`.
    fn connect_unix(&mut self, p: &Policy, path: &str, span: Span) -> R<Value<'a>> {
        if path.is_empty() || path.contains('\0') {
            return Ok(bad_addr(path));
        }
        let Some(target) = unix_target(p, path) else { return Ok(denied(path, p)) };
        let addrs = Addrs { peer: path.to_string(), ..Addrs::default() };
        if let Some(fake) = &p.fake {
            let made = fake.lock().unwrap_or_else(|e| e.into_inner()).connect_unix(&target);
            return Ok(match made {
                Ok(Some((s, a))) => ok(fake_stream(s, Some(Addrs { peer: path.to_string(), ..a }))),
                Ok(None) => net_err("NetRefused", "target", string(path)),
                Err(e) => io_err(path, &e),
            });
        }
        #[cfg(unix)]
        {
            let connect = move || std::os::unix::net::UnixStream::connect(target).map(|s| TcpStream::from(std::os::fd::OwnedFd::from(s)));
            Ok(match self.connect_thread(path, Duration::from_secs(30), connect, span)? {
                Ok(s) => ok(fake_stream(s, Some(addrs))),
                Err(e) => e,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (target, addrs, span);
            Ok(other(NO_UNIX))
        }
    }

    /// `net.listen_unix(path)`: a `Result[TcpListener, NetError]`.
    fn listen_unix(&mut self, p: &Policy, path: &str) -> R<Value<'a>> {
        if path.is_empty() || path.contains('\0') {
            return Ok(bad_addr(path));
        }
        let Some(target) = unix_target(p, path) else { return Ok(denied(path, p)) };
        if let Some(fake) = &p.fake {
            let made = fake.lock().unwrap_or_else(|e| e.into_inner()).listen_unix(&target);
            return Ok(match made {
                Ok(Some(l)) => ok(wrap(Obj::FakeListener(RefCell::new(Some(l))))),
                Ok(None) => other(format!("{path}: address already in use")),
                Err(e) => io_err(path, &e),
            });
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            extern "C" {
                fn listen(fd: i32, backlog: i32) -> i32;
            }
            Ok(match std::os::unix::net::UnixListener::bind(&target) {
                // SAFETY: `l` owns a listening socket; the call takes no memory.
                Ok(l) if unsafe { listen(l.as_raw_fd(), BACKLOG as i32) } == 0 => {
                    let _ = l.set_nonblocking(true);
                    let file = std::env::current_dir().map(|d| d.join(&target)).unwrap_or_else(|_| target.clone().into());
                    ok(wrap(Obj::UnixListener(RefCell::new(Some(UnixSock { listener: l, path: path.to_string(), file })))))
                }
                Ok(_) => io_err(path, &std::io::Error::last_os_error()),
                Err(e) => io_err(path, &e),
            })
        }
        #[cfg(not(unix))]
        {
            let _ = target;
            Ok(other(NO_UNIX))
        }
    }

    #[cfg(unix)]
    fn accept_unix(&mut self, l: &RefCell<Option<UnixSock>>, o: &NetObj, span: Span) -> Step<'a, Value<'a>> {
        let mut p = Poll::new(o);
        loop {
            if p.expired() {
                return Ok(Err(timed_out("accept")));
            }
            let (r, fd) = match l.borrow().as_ref() {
                None => return Ok(Err(closed())),
                Some(x) => (x.listener.accept().map(|(s, _)| (s, x.path.clone())), iowait::fd(&x.listener)),
            };
            match r {
                Ok((s, local)) => {
                    let s = TcpStream::from(std::os::fd::OwnedFd::from(s));
                    return Ok(Ok(fake_stream(s, Some(Addrs { local, ..Addrs::default() }))));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !self.io_pause("accept a TCP connection", fd, false, &mut p, span)? {
                        return Ok(Err(timed_out("accept")));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Ok(Err(io_err("accept", &e))),
            }
        }
    }

    fn accept_fake(&mut self, l: &RefCell<Option<std::sync::Arc<FakeListener>>>, o: &NetObj, span: Span) -> Step<'a, Value<'a>> {
        let mut p = Poll::new(o);
        loop {
            if p.expired() {
                return Ok(Err(timed_out("accept")));
            }
            let Some(x) = l.borrow().clone() else { return Ok(Err(closed())) };
            if let Some((s, addrs)) = x.take() {
                return Ok(Ok(fake_stream(s, Some(addrs))));
            }
            let fd = x.signal.fd();
            drop(x);
            if !self.io_pause("accept a TCP connection", fd, false, &mut p, span)? {
                return Ok(Err(timed_out("accept")));
            }
        }
    }

    fn accept(&mut self, o: &NetObj, span: Span) -> Step<'a, Value<'a>> {
        if let Obj::FakeListener(l) = &o.obj {
            return self.accept_fake(l, o, span);
        }
        #[cfg(unix)]
        if let Obj::UnixListener(l) = &o.obj {
            return self.accept_unix(l, o, span);
        }
        let Obj::Listener(l) = &o.obj else { return Ok(Err(closed())) };
        Ok(self.accept_tcp(l, o, span)?.map(stream))
    }

    pub(super) fn accept_tcp(&mut self, l: &RefCell<Option<TcpListener>>, o: &NetObj, span: Span) -> Step<'a, TcpStream> {
        let mut p = Poll::new(o);
        loop {
            if p.expired() {
                return Ok(Err(timed_out("accept")));
            }
            let (r, fd) = match l.borrow().as_ref() {
                None => return Ok(Err(closed())),
                Some(x) => (x.accept(), iowait::fd(x)),
            };
            match r {
                Ok((s, _)) => return Ok(Ok(s)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !self.io_pause("accept a TCP connection", fd, false, &mut p, span)? {
                        return Ok(Err(timed_out("accept")));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Ok(Err(io_err("accept", &e))),
            }
        }
    }

    fn buffered(o: &NetObj) -> usize {
        match &o.obj {
            Obj::Stream(_, b) | Obj::Tls(_, b) | Obj::Pipe(_, b) => b.borrow().len(),
            _ => 0,
        }
    }

    fn take(o: &NetObj, n: usize) -> Vec<u8> {
        let (Obj::Stream(_, b) | Obj::Tls(_, b) | Obj::Pipe(_, b)) = &o.obj else { return Vec::new() };
        let mut b = b.borrow_mut();
        if n >= b.len() {
            return std::mem::take(&mut *b);
        }
        b.drain(..n).collect()
    }

    /// Read more bytes into the stream's buffer; `Ok(Ok(0))` at the end of the stream.
    fn fill(&mut self, o: &NetObj, p: &mut Poll, span: Span) -> Step<'a, usize> {
        if let Obj::Tls(c, buf) = &o.obj {
            return self.tls_fill(c, buf, p, span);
        }
        if let Obj::Pipe(f, buf) = &o.obj {
            let mut tmp = [0u8; 8192];
            loop {
                if p.expired() {
                    return Ok(Err(timed_out("read")));
                }
                let (r, fd) = match f.borrow_mut().as_mut() {
                    None => return Ok(Err(closed())),
                    Some(x) => (x.read(&mut tmp), iowait::fd(x)),
                };
                match r {
                    Ok(n) => {
                        buf.borrow_mut().extend_from_slice(&tmp[..n]);
                        return Ok(Ok(n));
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if !self.io_pause("read from a pipe", fd, false, p, span)? {
                            return Ok(Err(timed_out("read")));
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) => return Ok(Err(io_err("read", &e))),
                }
            }
        }
        let Obj::Stream(s, buf) = &o.obj else { return Ok(Err(closed())) };
        let mut tmp = [0u8; 8192];
        loop {
            if p.expired() {
                return Ok(Err(timed_out("read")));
            }
            let (r, fd) = match s.borrow_mut().as_mut() {
                None => return Ok(Err(closed())),
                Some(x) => (x.read(&mut tmp), iowait::fd(x)),
            };
            match r {
                Ok(n) => {
                    buf.borrow_mut().extend_from_slice(&tmp[..n]);
                    return Ok(Ok(n));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !self.io_pause("read from a TCP stream", fd, false, p, span)? {
                        return Ok(Err(timed_out("read")));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Ok(Err(io_err("read", &e))),
            }
        }
    }

    /// One line without its `\n` or `\r\n`; `max` bounds the line's bytes, newline included.
    fn read_line(&mut self, o: &NetObj, max: usize, span: Span) -> Step<'a, Option<Vec<u8>>> {
        let (Obj::Stream(_, buf) | Obj::Tls(_, buf) | Obj::Pipe(_, buf)) = &o.obj else { return Ok(Err(closed())) };
        let mut p = Poll::new(o);
        let mut seen = 0;
        loop {
            let pos = buf.borrow()[seen..].iter().position(|b| *b == b'\n').map(|i| i + seen);
            if let Some(i) = pos {
                if i + 1 > max {
                    return Ok(Err(too_large(max)));
                }
                let mut line = Self::take(o, i + 1);
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Ok(Some(line)));
            }
            seen = Self::buffered(o);
            if seen >= max {
                return Ok(Err(too_large(max)));
            }
            match self.fill(o, &mut p, span)? {
                Ok(0) => {
                    let rest = Self::take(o, usize::MAX);
                    return Ok(Ok(if rest.is_empty() { None } else { Some(rest) }));
                }
                Ok(_) => {}
                Err(e) => return Ok(Err(e)),
            }
        }
    }

    fn write_all(&mut self, o: &NetObj, data: &[u8], span: Span) -> Step<'a, ()> {
        if let Obj::Tls(c, _) = &o.obj {
            return self.tls_write(c, o, data, span);
        }
        if let Obj::Pipe(f, _) = &o.obj {
            let mut p = Poll::new(o);
            let mut at = 0;
            while at < data.len() {
                if p.expired() {
                    return Ok(Err(timed_out("write")));
                }
                let (r, fd) = match f.borrow_mut().as_mut() {
                    None => return Ok(Err(closed())),
                    Some(x) => (std::io::Write::write(x, &data[at..]), iowait::fd(x)),
                };
                match r {
                    Ok(0) => return Ok(Err(closed())),
                    Ok(n) => at += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if !self.io_pause("write to a pipe", fd, true, &mut p, span)? {
                            return Ok(Err(timed_out("write")));
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) => return Ok(Err(io_err("write", &e))),
                }
            }
            return Ok(Ok(()));
        }
        let Obj::Stream(s, _) = &o.obj else { return Ok(Err(closed())) };
        let mut p = Poll::new(o);
        let mut at = 0;
        while at < data.len() {
            if p.expired() {
                return Ok(Err(timed_out("write")));
            }
            let (r, fd) = match s.borrow_mut().as_mut() {
                None => return Ok(Err(closed())),
                Some(x) => (x.write(&data[at..]), iowait::fd(x)),
            };
            match r {
                Ok(0) => return Ok(Err(closed())),
                Ok(n) => at += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !self.io_pause("write to a TCP stream", fd, true, &mut p, span)? {
                        return Ok(Err(timed_out("write")));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Ok(Err(io_err("write", &e))),
            }
        }
        Ok(Ok(()))
    }

    fn udp_send(&mut self, o: &NetObj, data: &[u8], to: &str, span: Span) -> R<Value<'a>> {
        if let Obj::FakeUdp(u, p) = &o.obj {
            let Some(from) = u.borrow().clone() else { return Ok(closed()) };
            let (Some(fake), Some((h, port))) = (&p.fake, split_addr(to)) else { return Ok(bad_addr(to)) };
            if data.len() > 65507 {
                return Ok(other(format!("{to}: the datagram is larger than 65507 bytes")));
            }
            fake.lock().unwrap_or_else(|e| e.into_inner()).send(&from, &h, port, data);
            return Ok(ok(Value::Int(data.len() as i64)));
        }
        let Obj::Udp(u, _) = &o.obj else { return Ok(closed()) };
        let mut p = Poll::new(o);
        loop {
            let (r, fd) = match u.borrow().as_ref() {
                None => return Ok(closed()),
                Some(x) => (x.send_to(data, to), iowait::fd(x)),
            };
            match r {
                Ok(n) => return Ok(ok(Value::Int(n as i64))),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !self.io_pause("send a UDP datagram", fd, true, &mut p, span)? {
                        return Ok(timed_out("send_to"));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Ok(io_err(to, &e)),
            }
        }
    }

    fn fake_recv(&mut self, u: &RefCell<Option<std::sync::Arc<FakeUdp>>>, o: &NetObj, n: usize, span: Span) -> R<Value<'a>> {
        let mut p = Poll::new(o);
        loop {
            let Some(x) = u.borrow().clone() else { return Ok(closed()) };
            if let Some((from, d)) = x.take() {
                return Ok(datagram(from, &d[..d.len().min(n)]));
            }
            let fd = x.signal.fd();
            drop(x);
            if !self.io_pause("receive a UDP datagram", fd, false, &mut p, span)? {
                return Ok(timed_out("recv_from"));
            }
        }
    }

    fn udp_recv(&mut self, o: &NetObj, n: usize, span: Span) -> R<Value<'a>> {
        if let Obj::FakeUdp(u, _) = &o.obj {
            return self.fake_recv(u, o, n, span);
        }
        let Obj::Udp(u, _) = &o.obj else { return Ok(closed()) };
        let mut p = Poll::new(o);
        // Windows fails a receive that is shorter than the datagram (`WSAEMSGSIZE`) where Unix
        // truncates it, so there the buffer holds any datagram and the excess is cut off here.
        let mut buf = vec![0u8; if cfg!(windows) { n.max(1 << 16) } else { n }];
        loop {
            let (r, fd) = match u.borrow().as_ref() {
                None => return Ok(closed()),
                Some(x) => (x.recv_from(&mut buf), iowait::fd(x)),
            };
            match r {
                Ok((k, from)) => return Ok(datagram(from.to_string(), &buf[..k.min(n)])),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !self.io_pause("receive a UDP datagram", fd, false, &mut p, span)? {
                        return Ok(timed_out("recv_from"));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // Windows reports an ICMP "port unreachable" for an earlier send on the next
                // receive; Unix does not for an unconnected socket.
                Err(e) if cfg!(windows) && e.kind() == ErrorKind::ConnectionReset => {}
                Err(e) => return Ok(io_err("recv_from", &e)),
            }
        }
    }
}
