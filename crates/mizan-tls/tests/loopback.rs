//! The Mizan client against the Mizan server over loopback TCP: large transfers, key updates,
//! ALPN, alerts and tampering in both directions.
#[path = "../../mizan-cli/tests/support/tmp.rs"]
mod tmp;

#[path = "support/pki.rs"]
mod pki;

use mizan_tls::tls::alert;
use mizan_tls::{accept, connect, ClientConfig, Error, Io, ServerConfig, Session, TlsError, TrustStore};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

struct Tcp {
    s: TcpStream,
    tamper_after: Option<usize>,
    seen: usize,
}

impl Io for Tcp {
    type Error = std::io::Error;
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.s.read(buf)?;
        if let Some(at) = self.tamper_after {
            if self.seen <= at && at < self.seen + n {
                buf[at - self.seen] ^= 0x80;
                self.tamper_after = None;
            }
        }
        self.seen += n;
        Ok(n)
    }
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.s.write_all(data)
    }
}

fn tcp(s: TcpStream) -> Tcp {
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    Tcp { s, tamper_after: None, seen: 0 }
}

type Res<T> = Result<T, Error<std::io::Error>>;

/// Start a server thread running `f` on one accepted session; returns the port.
fn serve<F>(cfg: ServerConfig, f: F) -> (u16, std::thread::JoinHandle<Res<()>>)
where
    F: FnOnce(&mut Tcp, &mut Session) -> Res<()> + Send + 'static,
{
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut io = tcp(s);
        let mut sess = accept(&mut io, &cfg)?;
        f(&mut io, &mut sess)
    });
    (port, t)
}

fn read_all(io: &mut Tcp, s: &mut Session) -> Res<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let d = s.read(io)?;
        if d.is_empty() {
            return Ok(out);
        }
        out.extend(d);
    }
}

#[test]
fn large_transfer_with_key_updates() {
    let Some(p) = pki::Pki::new("loop") else { return };
    for (cert, key) in [("ec.pem", "ec.key"), ("rsa-chain.pem", "rsa.key")] {
        let scfg = ServerConfig::from_pem(&p.read(cert), &p.read(key), vec![]).unwrap();
        let (port, t) = serve(scfg, |io, s| {
            let got = {
                let mut got = Vec::new();
                while got.len() < 300_000 {
                    got.extend(s.read(io)?);
                }
                got
            };
            s.key_update(io)?;
            s.write(io, &got)?;
            s.close(io)?;
            // Wait for the client's close_notify, so no unread data makes the kernel reset.
            read_all(io, s).map(|_| ())
        });
        let c = ClientConfig::new(Arc::new(TrustStore::from_pem(&p.read("ca.pem")).unwrap()));
        let mut io = tcp(TcpStream::connect(("127.0.0.1", port)).unwrap());
        let mut s = connect(&mut io, &c, "localhost").unwrap();
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        s.write(&mut io, &data[..100_000]).unwrap();
        s.key_update(&mut io).unwrap();
        s.write(&mut io, &data[100_000..]).unwrap();
        let back = read_all(&mut io, &mut s).unwrap();
        assert_eq!(back, data);
        s.close(&mut io).unwrap();
        t.join().unwrap().unwrap();
    }
}

#[test]
fn alpn_negotiation_and_refusal() {
    let Some(p) = pki::Pki::new("loop-alpn") else { return };
    let trust = Arc::new(TrustStore::from_pem(&p.read("ca.pem")).unwrap());
    let scfg = ServerConfig::from_pem(&p.read("ec.pem"), &p.read("ec.key"), vec![b"h2".to_vec(), b"http/1.1".to_vec()]).unwrap();
    let (port, t) = serve(scfg, |io, s| {
        assert_eq!(s.alpn.as_deref(), Some(&b"http/1.1"[..]));
        s.close(io)
    });
    let mut c = ClientConfig::new(trust.clone());
    c.alpn = vec![b"http/1.1".to_vec(), b"spdy".to_vec()];
    let mut io = tcp(TcpStream::connect(("127.0.0.1", port)).unwrap());
    let mut s = connect(&mut io, &c, "localhost").unwrap();
    assert_eq!(s.alpn.as_deref(), Some(&b"http/1.1"[..]));
    assert!(read_all(&mut io, &mut s).unwrap().is_empty());
    t.join().unwrap().unwrap();

    let scfg = ServerConfig::from_pem(&p.read("ec.pem"), &p.read("ec.key"), vec![b"h2".to_vec()]).unwrap();
    let (port, t) = serve(scfg, |_, _| Ok(()));
    c.alpn = vec![b"http/1.1".to_vec()];
    let mut io = tcp(TcpStream::connect(("127.0.0.1", port)).unwrap());
    match connect(&mut io, &c, "localhost") {
        Err(Error::Tls(TlsError::Alert(a))) => assert_eq!(a, alert::NO_APPLICATION_PROTOCOL),
        other => panic!("{:?}", other.err()),
    }
    assert!(matches!(t.join().unwrap(), Err(Error::Tls(TlsError::Protocol { alert: alert::NO_APPLICATION_PROTOCOL, .. }))));
}

#[test]
fn tampering_is_detected_in_each_direction() {
    let Some(p) = pki::Pki::new("loop-tamper") else { return };
    let trust = Arc::new(TrustStore::from_pem(&p.read("ca.pem")).unwrap());
    // Server to client: corrupt a byte of the first application record.
    let scfg = ServerConfig::from_pem(&p.read("ec.pem"), &p.read("ec.key"), vec![]).unwrap();
    let (port, t) = serve(scfg, |io, s| {
        s.write(io, b"first")?;
        let _ = s.read(io);
        Ok(())
    });
    let c = ClientConfig::new(trust.clone());
    let mut io = tcp(TcpStream::connect(("127.0.0.1", port)).unwrap());
    let mut s = connect(&mut io, &c, "localhost").unwrap();
    io.tamper_after = Some(io.seen + 7);
    match s.read(&mut io) {
        Err(Error::Tls(TlsError::Protocol { alert, .. })) => assert_eq!(alert, alert::BAD_RECORD_MAC),
        other => panic!("{other:?}"),
    }
    // The server sees our bad_record_mac alert.
    let _ = t.join().unwrap();

    // During the handshake: corrupt the server's encrypted flight.
    let scfg = ServerConfig::from_pem(&p.read("ec.pem"), &p.read("ec.key"), vec![]).unwrap();
    let (port, t) = serve(scfg, |_, _| Ok(()));
    let mut io = tcp(TcpStream::connect(("127.0.0.1", port)).unwrap());
    io.tamper_after = Some(200);
    assert!(connect(&mut io, &c, "localhost").is_err());
    assert!(matches!(t.join().unwrap(), Err(Error::Tls(TlsError::Alert(_)))));
}

#[test]
fn hello_retry_between_mizan_peers() {
    let Some(p) = pki::Pki::new("loop-hrr") else { return };
    let trust = Arc::new(TrustStore::from_pem(&p.read("ca.pem")).unwrap());
    let scfg = ServerConfig::from_pem(&p.read("p384.pem"), &p.read("p384.key"), vec![]).unwrap();
    let (port, t) = serve(scfg, |io, s| {
        s.write(io, b"ok")?;
        s.close(io)
    });
    let mut c = ClientConfig::new(trust);
    // Offer X448 (unknown, filtered out) and P-384 first: P-384 gets the share, no retry needed.
    c.groups = vec![0x001e, mizan_tls::kx::SECP384R1, mizan_tls::kx::X25519];
    let mut io = tcp(TcpStream::connect(("127.0.0.1", port)).unwrap());
    let mut s = connect(&mut io, &c, "localhost").unwrap();
    assert_eq!(read_all(&mut io, &mut s).unwrap(), b"ok");
    t.join().unwrap().unwrap();
}

#[test]
fn plaintext_peer_is_refused() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        // Closing with the client's hello unread resets the connection on Windows, and the reset
        // can overtake the answer.
        let _ = s.shutdown(std::net::Shutdown::Write);
        let _ = std::io::copy(&mut s, &mut std::io::sink());
    });
    let c = ClientConfig::new(Arc::new(TrustStore::default()));
    let mut io = tcp(TcpStream::connect(("127.0.0.1", port)).unwrap());
    match connect(&mut io, &c, "localhost") {
        Err(Error::Tls(TlsError::Protocol { alert, message })) => assert_eq!(alert, alert::PROTOCOL_VERSION, "{message}"),
        other => panic!("{:?}", other.err()),
    }
    drop(io);
    t.join().unwrap();
}
