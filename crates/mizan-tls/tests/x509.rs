//! Certificate parsing and name matching without the network.
use mizan_tls::pem;
use mizan_tls::verify::{ServerName, TrustStore};
use mizan_tls::x509::{Cert, PublicKey};

#[test]
fn system_bundle_parses() {
    let Ok(text) = std::fs::read_to_string("/etc/ssl/certs/ca-certificates.crt") else { return };
    let blocks = pem::parse(&text).unwrap();
    let mut failed = Vec::new();
    let mut keys = (0, 0, 0);
    for (_, der) in &blocks {
        match Cert::parse(der) {
            Ok(c) => {
                match c.key {
                    PublicKey::Rsa { .. } => keys.0 += 1,
                    PublicKey::Ec { .. } => keys.1 += 1,
                    PublicKey::Other(_) => keys.2 += 1,
                }
                assert!(c.is_ca || c.dns_names.is_empty(), "a root without CA:TRUE");
            }
            Err(_) => failed.push(der.len()),
        }
    }
    assert!(blocks.len() > 50, "{}", blocks.len());
    assert!(failed.is_empty(), "{} of {} roots failed to parse", failed.len(), blocks.len());
    assert!(TrustStore::system().is_ok());
    eprintln!("{} roots: {} RSA, {} EC, {} other", blocks.len(), keys.0, keys.1, keys.2);
}

#[test]
fn server_names() {
    assert_eq!(ServerName::parse("Example.COM."), Some(ServerName::Dns("example.com".into())));
    assert_eq!(ServerName::parse("127.0.0.1"), Some(ServerName::Ip(vec![127, 0, 0, 1])));
    assert_eq!(ServerName::parse("[::1]").map(|n| n.show()), Some("::1".into()));
    assert_eq!(ServerName::parse("bad name"), None);
    assert_eq!(ServerName::parse("-x.com"), None);
    assert_eq!(ServerName::parse(""), None);
}

#[test]
fn der_is_strict() {
    use mizan_tls::der::Reader;
    // Long-form length for a short value, and an indefinite length.
    assert!(Reader::new(&[0x04, 0x81, 0x01, 0x00]).any().is_err());
    assert!(Reader::new(&[0x30, 0x80, 0x00, 0x00]).any().is_err());
    // Length past the end.
    assert!(Reader::new(&[0x04, 0x05, 0x00]).any().is_err());
    // Integers: no negative values, no redundant leading zero.
    assert!(mizan_tls::der::unsigned(&[0x80]).is_err());
    assert!(mizan_tls::der::unsigned(&[0x00, 0x7f]).is_err());
    assert_eq!(mizan_tls::der::unsigned(&[0x00, 0x80]).unwrap(), &[0x80]);
    assert!(pem::base64_decode("QUJD").is_some_and(|v| v == b"ABC"));
    assert!(pem::base64_decode("QU=D").is_none());
}
