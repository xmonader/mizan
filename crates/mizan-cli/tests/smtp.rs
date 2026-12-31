//! `pkg/smtp` against a mail server in Python on this machine (`pkg/smtp/tests/compare.py`),
//! with the C backend. `pkgs.rs` runs the package's own checks.
use std::path::Path;
use std::process::Command;

#[test]
fn smtp_agrees_with_python() {
    let python = Command::new("python3").args(["-I", "-c", "import ssl, cryptography"]).output().is_ok_and(|o| o.status.success());
    let openssl = Command::new("openssl").arg("version").output().is_ok_and(|o| o.status.success());
    if !cfg!(unix) || !python || !openssl {
        eprintln!("note: needs Unix, python3 with ssl and cryptography, and openssl, skipped");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::temp_dir().join(format!("mizan-smtp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let project = root.join("pkg/smtp/tests");
    let exe = dir.join("smtp_tests");
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&project).arg("-o").arg(&exe).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = Command::new("python3").arg("-I").arg(project.join("compare.py")).arg(&exe).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}
