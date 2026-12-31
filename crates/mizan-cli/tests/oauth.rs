//! `pkg/oauth` against an authorization server in Python on this machine (`pkg/oauth/tests/compare.py`),
//! with the C backend. `pkgs.rs` runs the package's own checks.
#[path = "support/tmp.rs"]
mod tmp;

use std::path::Path;
use std::process::Command;

#[test]
fn oauth_agrees_with_python() {
    let python = Command::new("python3").args(["-I", "-c", "import cryptography, jwt"]).output().is_ok_and(|o| o.status.success());
    if !cfg!(unix) || !python {
        eprintln!("note: needs Unix and python3 with the cryptography package, skipped");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tmp::dir("oauth");
    let project = root.join("pkg/oauth/tests");
    let exe = dir.join("oauth_tests");
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&project).arg("-o").arg(&exe).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = Command::new("python3").arg("-I").arg(project.join("compare.py")).arg(&exe).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}
