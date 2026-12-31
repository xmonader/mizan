//! `primitives::run` (behind Mizan's `std.crypto`) against the `cryptography` package of Python
//! and the `openssl` program. A tool that is not installed is skipped with a note. Keys and data
//! go through arguments and pipes: no files.
use std::io::Write;
use std::process::{Command, Stdio};

use mizan_tls::primitives::*;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn tool(program: &str, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    child.stdin.take().expect("piped").write_all(input).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

const PYTHON: &str = r#"
import sys
from cryptography.hazmat.primitives import hashes, serialization as s
from cryptography.hazmat.primitives.asymmetric import ec, ed25519, padding, rsa, x25519
from cryptography.hazmat.primitives.ciphers import aead

what = sys.argv[1]
a = [bytes.fromhex(x) for x in sys.argv[2:]]
if what == "open":
    key, aad, box, which = a
    cipher = aead.AESGCM if which == b"\x01" else aead.ChaCha20Poly1305
    print(cipher(key).decrypt(box[:12], box[12:], aad).hex())
elif what == "x25519":
    mine, theirs = a
    k = x25519.X25519PrivateKey.from_private_bytes(mine)
    print(k.public_key().public_bytes_raw().hex(), k.exchange(x25519.X25519PublicKey.from_public_bytes(theirs)).hex())
elif what == "verify":
    spki, sig, msg, alg = a
    key = s.load_der_public_key(spki)
    alg = alg[0]
    h = {1: hashes.SHA256(), 2: hashes.SHA384(), 3: hashes.SHA512()}.get(alg) or {4: hashes.SHA256(), 5: hashes.SHA384(), 6: hashes.SHA512()}.get(alg)
    if alg <= 3:
        key.verify(sig, msg, padding.PKCS1v15(), h)
    elif alg <= 6:
        key.verify(sig, msg, padding.PSS(padding.MGF1(h), h.digest_size), h)
    elif alg == 7:
        key.verify(sig, msg, ec.ECDSA(hashes.SHA256()))
    else:
        key.verify(sig, msg)
    print("ok")
elif what == "make":
    kind = a[0][0]
    key = [lambda: rsa.generate_private_key(65537, 2048), lambda: ec.generate_private_key(ec.SECP256R1()), lambda: ed25519.Ed25519PrivateKey.generate()][kind]()
    for format in ([s.PrivateFormat.PKCS8] if kind == 2 else [s.PrivateFormat.PKCS8, s.PrivateFormat.TraditionalOpenSSL]):
        print(key.private_bytes(s.Encoding.PEM, format, s.NoEncryption()).hex(), key.public_key().public_bytes(s.Encoding.DER, s.PublicFormat.SubjectPublicKeyInfo).hex())
"#;

fn python(args: &[&str]) -> Result<String, String> {
    let all: Vec<&str> = ["-I", "-c", PYTHON].iter().chain(args).copied().collect();
    tool("python3", &all, b"").map(|o| String::from_utf8_lossy(&o).trim().to_string())
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("hex")).collect()
}

fn have_python() -> bool {
    let found = tool("python3", &["-I", "-c", "import cryptography.hazmat.primitives.ciphers.aead"], b"").is_ok();
    if !found {
        eprintln!("note: python3 with `cryptography` is not installed; skipped");
    }
    found
}

/// A generated key: its kind byte and PKCS#8.
fn generate(op: i64) -> Vec<u8> {
    let seed = mizan_tls::crypto::random::bytes(48);
    let (a, b): (&[u8], &[u8]) = match op {
        GENERATE_RSA => (&seed, &[8, 0]),
        _ => (&seed[..32], &[]),
    };
    run(op, a, b, &[]).expect("a key")
}

#[test]
fn ciphers_open_elsewhere() {
    if !have_python() {
        return;
    }
    let key = mizan_tls::crypto::random::bytes(32);
    for (op, which, open) in [(SEAL_AES256_GCM, "01", OPEN_AES256_GCM), (SEAL_CHACHA20_POLY1305, "02", OPEN_CHACHA20_POLY1305)] {
        for len in [0, 1, 16, 63, 64, 65, 1000] {
            let nonce = mizan_tls::crypto::random::bytes(12);
            let plain = mizan_tls::crypto::random::bytes(len);
            let sealed = run(op, &key, b"about", &[&nonce[..], &plain].concat()).expect("sealed");
            assert_eq!(python(&["open", &hex(&key), &hex(b"about"), &hex(&sealed), which]).expect("python"), hex(&plain));
            assert_eq!(run(open, &key, b"about", &sealed), Some(plain));
            assert_eq!(run(open, &key, b"abouT", &sealed), None);
            let mut bad = sealed;
            *bad.last_mut().expect("a tag") ^= 1;
            assert_eq!(run(open, &key, b"about", &bad), None);
        }
    }
}

#[test]
fn x25519_agrees() {
    if !have_python() {
        return;
    }
    for _ in 0..5 {
        let (mine, theirs) = (mizan_tls::crypto::random::bytes(32), mizan_tls::crypto::random::bytes(32));
        let their_public = run(X25519_PUBLIC, &theirs, &[], &[]).expect("public");
        let public = run(X25519_PUBLIC, &mine, &[], &[]).expect("public");
        let shared = run(X25519_SHARED, &mine, &their_public, &[]).expect("shared");
        assert_eq!(python(&["x25519", &hex(&mine), &hex(&their_public)]).expect("python"), format!("{} {}", hex(&public), hex(&shared)));
    }
}

#[test]
fn signatures_verify_elsewhere() {
    if !have_python() {
        return;
    }
    for (op, algorithms) in [(GENERATE_RSA, &[1u8, 2, 3, 4, 5, 6][..]), (GENERATE_P256, &[7]), (GENERATE_ED25519, &[11])] {
        for _ in 0..3 {
            let key = generate(op);
            let spki = run(PUBLIC_KEY, &key[1..], &[], &[]).expect("public");
            for &alg in algorithms {
                let msg = mizan_tls::crypto::random::bytes(100);
                let sig = run(SIGN, &key[1..], &[alg], &msg).expect("signature");
                assert_eq!(mizan_tls::sigverify::run(i64::from(alg), &spki, &msg, &sig), 1, "{alg}");
                assert_eq!(python(&["verify", &hex(&spki), &hex(&sig), &hex(&msg), &hex(&[alg])]).expect("python"), "ok", "{alg}");
            }
        }
    }
}

#[test]
fn keys_of_others_are_read() {
    if !have_python() {
        return;
    }
    for kind in ["00", "01", "02"] {
        for line in python(&["make", kind]).expect("python").lines() {
            let (pem, spki) = line.split_once(' ').expect("two");
            let key = run(IMPORT_KEY, &unhex(pem), &[1], &[]).expect("read");
            assert_eq!(hex(&run(PUBLIC_KEY, &key[1..], &[], &[]).expect("public")), spki);
            // What is exported is read again as the same.
            assert_eq!(run(IMPORT_KEY, &key[1..], &[0], &[]), Some(key));
        }
    }
}

#[test]
fn openssl_accepts_generated_keys() {
    if tool("openssl", &["version"], b"").is_err() {
        eprintln!("note: openssl is not installed; skipped");
        return;
    }
    for op in [GENERATE_RSA, GENERATE_P256, GENERATE_ED25519] {
        let key = generate(op);
        // `-check` tests the numbers of the key against each other.
        let checked = tool("openssl", &["pkey", "-inform", "DER", "-check", "-noout"], &key[1..]);
        if op == GENERATE_ED25519 {
            tool("openssl", &["pkey", "-inform", "DER", "-noout"], &key[1..]).expect("openssl reads it");
        } else {
            checked.expect("openssl checks it");
        }
        let public = tool("openssl", &["pkey", "-inform", "DER", "-pubout", "-outform", "DER"], &key[1..]).expect("openssl");
        assert_eq!(run(PUBLIC_KEY, &key[1..], &[], &[]), Some(public));
    }
}

#[test]
fn what_is_not_a_key_is_refused() {
    for input in [&b""[..], b"hello", &[0x30, 0x03, 0x02, 0x01, 0x00]] {
        assert_eq!(run(IMPORT_KEY, input, &[0], &[]), None);
        assert_eq!(run(IMPORT_KEY, input, &[1], &[]), None);
    }
    let key = generate(GENERATE_P256);
    assert_eq!(run(SIGN, &key[1..], &[11], b"m"), None);
    assert_eq!(run(SIGN, &key[1..], &[1], b"m"), None);
    assert_eq!(run(SIGN, &key[1..], &[9], b"m"), None);
    assert_eq!(run(X25519_SHARED, &[1; 32], &[0; 32], &[]), None);
    assert_eq!(run(SEAL_AES256_GCM, &[1; 16], &[], &[0; 12]), None);
}
