//! Interop with OpenSSL: the Mizan client against `openssl s_server`, `openssl s_client`
//! against the Mizan server, and the negative cases (wrong host, untrusted CA, expired
//! certificate, wrong key usage, tampered record). Offline, on 127.0.0.1. Every test returns
//! early when `openssl` is not installed.
#[path = "../../mizan-cli/tests/support/tmp.rs"]
mod tmp;

#[path = "support/pki.rs"]
mod pki;

use mizan_tls::{accept, connect, CertError, ClientConfig, Error, Io, ServerConfig, TlsError, TrustStore};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use pki::{openssl_bin, Pki};

struct Tcp {
    s: TcpStream,
    /// Flip one bit of the next bytes read (to simulate tampering in transit).
    tamper: bool,
}

impl Io for Tcp {
    type Error = std::io::Error;
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.s.read(buf)?;
        if self.tamper && n > 0 {
            buf[n - 1] ^= 0x01;
            self.tamper = false;
        }
        Ok(n)
    }
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.s.write_all(data)
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Server {
    child: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn s_server(pki: &Pki, cert: &str, key: &str, extra: &[&str]) -> Server {
    let port = free_port();
    let mut args = vec!["s_server".to_string(), "-accept".into(), format!("127.0.0.1:{port}"), "-cert".into(), pki.path(cert), "-key".into(), pki.path(key), "-tls1_3".into(), "-www".into(), "-quiet".into()];
    args.extend(extra.iter().map(|s| s.to_string()));
    let child = Command::new(openssl_bin().unwrap()).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("start s_server");
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "s_server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    Server { child, port }
}

fn trust(pki: &Pki) -> Arc<TrustStore> {
    Arc::new(TrustStore::from_pem(&pki.read("ca.pem")).unwrap())
}

fn cfg(pki: &Pki) -> ClientConfig {
    ClientConfig { trust: trust(pki), alpn: Vec::new(), now: None, groups: Vec::new() }
}

fn tcp(port: u16) -> Tcp {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    Tcp { s, tamper: false }
}

/// GET / from s_server -www over TLS; returns the session description and the reply.
fn get(srv: &Server, c: &ClientConfig, host: &str) -> Result<(String, String), Error<std::io::Error>> {
    let mut io = tcp(srv.port);
    let mut s = connect(&mut io, c, host)?;
    s.write(&mut io, b"GET / HTTP/1.0\r\n\r\n")?;
    let mut body = Vec::new();
    loop {
        let d = s.read(&mut io)?;
        if d.is_empty() {
            break;
        }
        body.extend(d);
    }
    Ok((format!("{} {} alpn={:?}", s.version(), s.suite.name(), s.alpn.as_ref().map(|a| String::from_utf8_lossy(a).into_owned())), String::from_utf8_lossy(&body).into_owned()))
}

#[test]
fn client_against_s_server() {
    let Some(pki) = Pki::new("client") else { return };
    let c = cfg(&pki);
    for (cert, key, extra) in [
        ("ec.pem", "ec.key", vec![]),
        ("p384.pem", "p384.key", vec![]),
        ("rsa.pem", "rsa.key", vec!["-cert_chain".to_string(), pki.path("inter.pem")]),
        ("ec.pem", "ec.key", vec!["-ciphersuites".to_string(), "TLS_CHACHA20_POLY1305_SHA256".into()]),
        ("ec.pem", "ec.key", vec!["-ciphersuites".to_string(), "TLS_AES_256_GCM_SHA384".into()]),
        // The server wants P-256 or P-384: our X25519 share draws a HelloRetryRequest.
        ("ec.pem", "ec.key", vec!["-groups".to_string(), "P-256".into()]),
        ("rsa.pem", "rsa.key", vec!["-groups".to_string(), "P-384".into(), "-cert_chain".into(), pki.path("inter.pem")]),
    ] {
        let extra: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
        let srv = s_server(&pki, cert, key, &extra);
        for host in ["localhost", "127.0.0.1"] {
            let (info, reply) = get(&srv, &c, host).unwrap_or_else(|e| panic!("{cert} {extra:?} {host}: {e:?}"));
            assert!(reply.starts_with("HTTP/1.0 200 ok"), "{info}: {reply}");
            assert!(info.starts_with("TLSv1.3"), "{info}");
            if let Some(i) = extra.iter().position(|a| *a == "-ciphersuites") {
                assert!(info.contains(extra[i + 1]), "{info}");
            }
        }
    }
}

#[test]
fn client_alpn_with_s_server() {
    let Some(pki) = Pki::new("alpn") else { return };
    let srv = s_server(&pki, "ec.pem", "ec.key", &["-alpn", "h2,http/1.1"]);
    let mut c = cfg(&pki);
    c.alpn = vec![b"http/1.1".to_vec()];
    let (info, _) = get(&srv, &c, "localhost").unwrap();
    assert!(info.contains("alpn=Some(\"http/1.1\")"), "{info}");
}

fn cert_err(r: Result<(String, String), Error<std::io::Error>>) -> CertError {
    match r {
        Err(Error::Tls(TlsError::Certificate(e))) => e,
        other => panic!("expected a certificate error, got {other:?}"),
    }
}

#[test]
fn client_rejects_bad_certificates() {
    let Some(pki) = Pki::new("neg") else { return };
    let c = cfg(&pki);
    let srv = s_server(&pki, "wrongname.pem", "wrongname.key", &[]);
    let e = cert_err(get(&srv, &c, "localhost"));
    assert_eq!(e.kind(), "name_mismatch", "{e}");
    assert!(e.detail().contains("example.org"), "{e}");
    // The wildcard covers one label only.
    assert_eq!(cert_err(get(&srv, &c, "a.b.example.org")).kind(), "name_mismatch");
    // `*.example.org` covers `www.example.org` (and the bare name is listed too).
    assert!(get(&srv, &c, "www.example.org").is_ok());
    assert!(get(&srv, &c, "EXAMPLE.org.").is_ok());
    drop(srv);
    let srv = s_server(&pki, "untrusted.pem", "untrusted.key", &[]);
    assert_eq!(cert_err(get(&srv, &c, "localhost")).kind(), "unknown_issuer");
    drop(srv);
    let srv = s_server(&pki, "expired.pem", "expired.key", &[]);
    assert_eq!(cert_err(get(&srv, &c, "localhost")).kind(), "expired");
    drop(srv);
    let srv = s_server(&pki, "future.pem", "future.key", &[]);
    assert_eq!(cert_err(get(&srv, &c, "localhost")).kind(), "not_yet_valid");
    drop(srv);
    let srv = s_server(&pki, "clientonly.pem", "clientonly.key", &[]);
    assert_eq!(cert_err(get(&srv, &c, "localhost")).kind(), "not_allowed");
    drop(srv);
    // The RSA leaf without its intermediate: no path to the root.
    let srv = s_server(&pki, "rsa.pem", "rsa.key", &[]);
    assert_eq!(cert_err(get(&srv, &c, "localhost")).kind(), "unknown_issuer");
    // Trusting the other root does not help a chain from ours.
    let mut other = cfg(&pki);
    other.trust = Arc::new(TrustStore::from_pem(&pki.read("other.pem")).unwrap());
    drop(srv);
    let srv = s_server(&pki, "ec.pem", "ec.key", &[]);
    assert_eq!(cert_err(get(&srv, &other, "localhost")).kind(), "unknown_issuer");
    // A clock past the certificate's end.
    let mut late = cfg(&pki);
    late.now = Some(4_102_444_800); // 2100-01-01
    assert_eq!(cert_err(get(&srv, &late, "localhost")).kind(), "expired");
}

#[test]
fn client_detects_a_tampered_record() {
    let Some(pki) = Pki::new("tamper") else { return };
    let srv = s_server(&pki, "ec.pem", "ec.key", &[]);
    let c = cfg(&pki);
    let mut io = tcp(srv.port);
    let mut s = connect(&mut io, &c, "localhost").unwrap();
    s.write(&mut io, b"GET / HTTP/1.0\r\n\r\n").unwrap();
    io.tamper = true;
    let mut seen = Vec::new();
    let err = loop {
        match s.read(&mut io) {
            Ok(d) if d.is_empty() => panic!("the tampered stream ended normally"),
            Ok(d) => seen.extend(d),
            Err(e) => break e,
        }
    };
    match err {
        Error::Tls(TlsError::Protocol { alert, message }) => {
            assert_eq!(alert, 20, "{message}");
            assert!(message.contains("bad_record_mac"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // The session stays failed.
    assert!(s.read(&mut io).is_err());
}

/// Run `openssl s_client` against a Mizan server that answers one line and closes.
fn s_client_run(pki: &Pki, cert: &str, key: &str, extra: &[&str]) -> (String, Option<String>) {
    let chain = pki.read(cert);
    let cfgs = ServerConfig::from_pem(&chain, &pki.read(key), vec![b"http/1.1".to_vec()]).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut io = Tcp { s, tamper: false };
        let mut sess = match accept(&mut io, &cfgs) {
            Ok(x) => x,
            Err(e) => return Err(format!("{e:?}")),
        };
        let mut line = Vec::new();
        while !line.contains(&b'\n') {
            let d = sess.read(&mut io).map_err(|e| format!("{e:?}"))?;
            if d.is_empty() {
                break;
            }
            line.extend(d);
        }
        let reply = format!("echo: {}", String::from_utf8_lossy(&line));
        sess.write(&mut io, reply.as_bytes()).map_err(|e| format!("{e:?}"))?;
        sess.close(&mut io).map_err(|e| format!("{e:?}"))?;
        Ok(sess.server_name.clone().unwrap_or_default())
    });
    let mut args = vec!["s_client".to_string(), "-connect".into(), format!("127.0.0.1:{port}"), "-CAfile".into(), pki.path("ca.pem"), "-verify_return_error".into(), "-ign_eof".into()];
    args.extend(extra.iter().map(|s| s.to_string()));
    let mut child = Command::new(openssl_bin().unwrap()).args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"hello mizan\n").unwrap();
    let out = child.wait_with_output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let sni = t.join().unwrap().ok();
    (text, sni)
}

#[test]
fn s_client_against_mizan_server() {
    let Some(pki) = Pki::new("server") else { return };
    for (cert, key, extra) in [
        ("ec.pem", "ec.key", vec!["-servername", "localhost", "-verify_hostname", "localhost"]),
        ("p384.pem", "p384.key", vec!["-servername", "localhost", "-groups", "P-256"]),
        ("rsa-chain.pem", "rsa.key", vec!["-servername", "localhost", "-alpn", "http/1.1", "-sigalgs", "rsa_pss_rsae_sha384"]),
        ("ec.pem", "ec.key", vec!["-servername", "localhost", "-ciphersuites", "TLS_CHACHA20_POLY1305_SHA256"]),
        ("ec.pem", "ec.key", vec!["-servername", "localhost", "-ciphersuites", "TLS_AES_256_GCM_SHA384", "-groups", "P-384"]),
        // s_client sends an X448 share, which we lack: the server answers HelloRetryRequest.
        ("ec.pem", "ec.key", vec!["-servername", "localhost", "-groups", "X448:P-256"]),
    ] {
        let (text, sni) = s_client_run(&pki, cert, key, &extra);
        assert!(text.contains("Verify return code: 0 (ok)"), "{cert} {extra:?}:\n{text}");
        assert!(text.contains("TLSv1.3"), "{text}");
        assert!(text.contains("echo: hello mizan"), "{cert} {extra:?}:\n{text}");
        assert_eq!(sni.as_deref(), Some("localhost"), "{text}");
        if let Some(i) = extra.iter().position(|a| *a == "-ciphersuites") {
            assert!(text.contains(extra[i + 1]), "{text}");
        }
        if extra.contains(&"-alpn") {
            assert!(text.contains("ALPN protocol: http/1.1"), "{text}");
        }
    }
}

#[test]
fn s_client_refuses_a_mizan_server_for_another_name() {
    let Some(pki) = Pki::new("server-neg") else { return };
    let (text, _) = s_client_run(&pki, "wrongname.pem", "wrongname.key", &["-servername", "localhost", "-verify_hostname", "localhost"]);
    assert!(!text.contains("Verify return code: 0 (ok)") && !text.contains("echo:"), "{text}");
}

#[test]
fn server_config_checks_its_inputs() {
    let Some(pki) = Pki::new("cfg") else { return };
    let e = ServerConfig::from_pem(&pki.read("ec.pem"), &pki.read("rsa.key"), vec![]).err().unwrap();
    assert!(e.contains("does not belong"), "{e}");
    let e = ServerConfig::from_pem("nothing", &pki.read("ec.key"), vec![]).err().unwrap();
    assert!(e.contains("no CERTIFICATE"), "{e}");
    let e = ServerConfig::from_pem(&pki.read("ec.pem"), &pki.read("ec.pem"), vec![]).err().unwrap();
    assert!(e.contains("expected a private key"), "{e}");
    assert!(ServerConfig::from_pem(&pki.read("rsa-chain.pem"), &pki.read("rsa.key"), vec![]).is_ok());
}
