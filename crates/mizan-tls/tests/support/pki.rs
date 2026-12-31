//! A throw-away certificate hierarchy made with the `openssl` command, for interop tests.
//! `Pki::new()` returns `None` (and the tests skip) when `openssl` is not installed.
#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Pki {
    pub dir: PathBuf,
}

pub fn openssl_bin() -> Option<PathBuf> {
    // `/usr/bin/openssl` of macOS is LibreSSL, so the OpenSSL of Homebrew goes first.
    for p in ["/opt/homebrew/opt/openssl@3/bin/openssl", "/usr/local/opt/openssl@3/bin/openssl", "/usr/bin/openssl", "/usr/local/bin/openssl"] {
        if Path::new(p).exists() {
            return Some(PathBuf::from(p));
        }
    }
    None
}

fn run(dir: &Path, args: &[&str]) {
    let bin = openssl_bin().expect("openssl");
    let o = Command::new(bin).args(args).current_dir(dir).output().expect("run openssl");
    assert!(o.status.success(), "openssl {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr));
}

const CNF: &str = "[ca]
default_ca = d
[d]
database = db/index.txt
serial = db/serial
new_certs_dir = db
default_md = sha256
policy = p
unique_subject = no
copy_extensions = none
[p]
commonName = supplied
[leaf]
subjectAltName = DNS:localhost,IP:127.0.0.1
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
[other_name]
subjectAltName = DNS:example.org,DNS:*.example.org
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
[client_only]
subjectAltName = DNS:localhost,IP:127.0.0.1
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = clientAuth
[inter]
basicConstraints = critical,CA:TRUE,pathlen:0
keyUsage = critical,keyCertSign,cRLSign
[req]
distinguished_name = dn
[dn]
[root]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
";

impl Pki {
    /// Build the hierarchy in a fresh directory named after `tag`.
    pub fn new(tag: &str) -> Option<Pki> {
        openssl_bin()?;
        let dir = std::env::temp_dir().join(format!("mizan-tls-pki-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("db")).ok()?;
        std::fs::write(dir.join("db/index.txt"), "").ok()?;
        std::fs::write(dir.join("db/serial"), "1000\n").ok()?;
        std::fs::write(dir.join("ca.cnf"), CNF).ok()?;
        let p = Pki { dir };
        p.root("ca", "Mizan Test Root", "ec");
        p.root("other", "Untrusted Root", "ec");
        // An RSA intermediate under the root.
        p.key("inter", "rsa");
        p.csr("inter", "Mizan Test RSA Intermediate");
        p.sign("inter", "ca", "inter", None);
        p.leaf("ec", "ec", "ca", "leaf", None);
        p.leaf("p384", "p384", "ca", "leaf", None);
        p.leaf("rsa", "rsa", "inter", "leaf", None);
        p.leaf("expired", "ec", "ca", "leaf", Some(("20200101000000Z", "20200201000000Z")));
        p.leaf("future", "ec", "ca", "leaf", Some(("20990101000000Z", "20990201000000Z")));
        p.leaf("wrongname", "ec", "ca", "other_name", None);
        p.leaf("clientonly", "ec", "ca", "client_only", None);
        p.leaf("untrusted", "ec", "other", "leaf", None);
        // Chains: leaf first, then the intermediate.
        let chain = format!("{}{}", p.read("rsa.pem"), p.read("inter.pem"));
        std::fs::write(p.dir.join("rsa-chain.pem"), chain).ok()?;
        Some(p)
    }

    // LibreSSL writes the parameters of a curve in place of its name unless told otherwise, and adds
    // the extensions of the system's configuration to those of `-addext`. Certificates may have
    // neither (RFC 5480, RFC 5280), so both are said here.
    fn key(&self, name: &str, kind: &str) {
        let out = format!("{name}.key");
        match kind {
            "rsa" => run(&self.dir, &["genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out", &out]),
            "p384" => run(&self.dir, &["genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-384", "-pkeyopt", "ec_param_enc:named_curve", "-out", &out]),
            _ => run(&self.dir, &["genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256", "-pkeyopt", "ec_param_enc:named_curve", "-out", &out]),
        }
    }

    fn csr(&self, name: &str, cn: &str) {
        run(&self.dir, &["req", "-new", "-config", "ca.cnf", "-key", &format!("{name}.key"), "-out", &format!("{name}.csr"), "-subj", &format!("/CN={cn}")]);
    }

    fn root(&self, name: &str, cn: &str, kind: &str) {
        self.key(name, kind);
        run(
            &self.dir,
            &[
                "req", "-x509", "-new", "-key", &format!("{name}.key"), "-out", &format!("{name}.pem"), "-days", "30", "-subj", &format!("/CN={cn}"),
                "-config", "ca.cnf", "-extensions", "root",
            ],
        );
    }

    fn sign(&self, name: &str, ca: &str, ext: &str, dates: Option<(&str, &str)>) {
        let mut args = vec![
            "ca".to_string(), "-batch".into(), "-config".into(), "ca.cnf".into(), "-cert".into(), format!("{ca}.pem"), "-keyfile".into(), format!("{ca}.key"),
            "-in".into(), format!("{name}.csr"), "-out".into(), format!("{name}.pem"), "-extensions".into(), ext.into(), "-notext".into(),
        ];
        match dates {
            Some((a, b)) => args.extend(["-startdate".to_string(), a.to_string(), "-enddate".to_string(), b.to_string()]),
            None => args.extend(["-days".to_string(), "30".to_string()]),
        }
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        run(&self.dir, &refs);
    }

    fn leaf(&self, name: &str, kind: &str, ca: &str, ext: &str, dates: Option<(&str, &str)>) {
        self.key(name, kind);
        self.csr(name, "localhost");
        self.sign(name, ca, ext, dates);
    }

    pub fn path(&self, f: &str) -> String {
        self.dir.join(f).to_string_lossy().into_owned()
    }

    pub fn read(&self, f: &str) -> String {
        std::fs::read_to_string(self.dir.join(f)).expect("read pki file")
    }
}

impl Drop for Pki {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
