//! Malformed input never panics: mutated certificates, mutated and truncated handshake flights
//! replayed to a client and to a server, and random bytes.
#[path = "../../mizan-cli/tests/support/tmp.rs"]
mod tmp;

#[path = "support/pki.rs"]
mod pki;

use mizan_tls::verify::{verify_server, ServerName, TrustStore};
use mizan_tls::x509::Cert;
use mizan_tls::{accept, connect, ClientConfig, Io, ServerConfig};
use std::sync::Arc;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn mutate(r: &mut Rng, data: &[u8]) -> Vec<u8> {
    let mut d = data.to_vec();
    match r.below(4) {
        0 => {
            let i = r.below(d.len());
            d[i] ^= 1 << r.below(8);
        }
        1 => d.truncate(r.below(d.len())),
        2 => {
            let i = r.below(d.len());
            d[i] = r.next() as u8;
            let j = r.below(d.len());
            d[j] = 0xff;
        }
        _ => {
            let i = r.below(d.len());
            d.insert(i, r.next() as u8);
        }
    }
    d
}

/// Replays fixed input and discards output.
struct Replay {
    input: Vec<u8>,
    at: usize,
    out: Vec<u8>,
}

impl Io for Replay {
    type Error = ();
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        let n = buf.len().min(self.input.len() - self.at).min(700);
        buf[..n].copy_from_slice(&self.input[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
    fn write_all(&mut self, data: &[u8]) -> Result<(), ()> {
        self.out.extend_from_slice(data);
        Ok(())
    }
}

/// A pair of in-memory pipes for one handshake, recording what each side sent.
fn record(p: &pki::Pki) -> (Vec<u8>, Vec<u8>) {
    use std::net::{TcpListener, TcpStream};
    use std::io::{Read, Write};
    struct Rec {
        s: TcpStream,
        sent: Vec<u8>,
    }
    impl Io for Rec {
        type Error = std::io::Error;
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.s.read(buf)
        }
        fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
            self.sent.extend_from_slice(data);
            self.s.write_all(data)
        }
    }
    let cfg = ServerConfig::from_pem(&p.read("rsa-chain.pem"), &p.read("rsa.key"), vec![]).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut io = Rec { s, sent: Vec::new() };
        let mut sess = accept(&mut io, &cfg).unwrap();
        let _ = sess.read(&mut io);
        io.sent
    });
    let mut io = Rec { s: TcpStream::connect(("127.0.0.1", port)).unwrap(), sent: Vec::new() };
    let c = ClientConfig::new(Arc::new(TrustStore::from_pem(&p.read("ca.pem")).unwrap()));
    let mut s = connect(&mut io, &c, "localhost").unwrap();
    s.write(&mut io, b"x").unwrap();
    s.close(&mut io).unwrap();
    let server_sent = t.join().unwrap();
    (io.sent, server_sent)
}

#[test]
fn mutated_inputs_do_not_panic() {
    let Some(p) = pki::Pki::new("robust") else { return };
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let trust = TrustStore::from_pem(&p.read("ca.pem")).unwrap();
    let chain: Vec<Vec<u8>> = mizan_tls::pem::parse(&p.read("rsa-chain.pem")).unwrap().into_iter().map(|(_, d)| d).collect();
    assert!(verify_server(&chain, &ServerName::parse("localhost").unwrap(), &trust, mizan_tls::verify::now()).is_ok());
    for _ in 0..1500 {
        let i = r.below(chain.len());
        let mut c = chain.clone();
        c[i] = mutate(&mut r, &c[i]);
        let _ = Cert::parse(&c[i]);
        let _ = verify_server(&c, &ServerName::parse("localhost").unwrap(), &trust, mizan_tls::verify::now());
    }
    let (client_sent, server_sent) = record(&p);
    let ccfg = ClientConfig::new(Arc::new(trust));
    let scfg = ServerConfig::from_pem(&p.read("ec.pem"), &p.read("ec.key"), vec![b"h2".to_vec()]).unwrap();
    for _ in 0..800 {
        let mut io = Replay { input: mutate(&mut r, &server_sent), at: 0, out: Vec::new() };
        assert!(connect(&mut io, &ccfg, "localhost").is_err());
        let mut io = Replay { input: mutate(&mut r, &client_sent), at: 0, out: Vec::new() };
        assert!(accept(&mut io, &scfg).is_err());
    }
    for _ in 0..300 {
        let n = r.below(3000);
        let junk: Vec<u8> = (0..n).map(|_| r.next() as u8).collect();
        let _ = mizan_tls::pem::parse(&String::from_utf8_lossy(&junk));
        let _ = Cert::parse(&junk);
        let mut io = Replay { input: junk.clone(), at: 0, out: Vec::new() };
        let _ = connect(&mut io, &ccfg, "localhost");
        let mut io = Replay { input: junk, at: 0, out: Vec::new() };
        let _ = accept(&mut io, &scfg);
    }
}
