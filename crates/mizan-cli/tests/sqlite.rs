//! `pkg/sqlite` against Python's `sqlite3` on the same database files, with the C backend
//! (`pkg/sqlite/tests/compare.py`). `pkgs.rs` runs the package's own checks.
use std::path::Path;
use std::process::Command;

#[test]
fn sqlite_agrees_with_python() {
    let python = Command::new("python3").args(["-I", "-c", "import sqlite3"]).output().is_ok_and(|o| o.status.success());
    if !cfg!(target_os = "linux") || !python {
        eprintln!("note: needs Linux and python3 with sqlite3, skipped");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::temp_dir().join(format!("mizan-sqlite-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let project = root.join("pkg/sqlite/tests");
    let exe = dir.join("sqlite_tests");
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&project).arg("-o").arg(&exe).output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    if !o.status.success() && err.contains("-lsqlite3") {
        eprintln!("note: libsqlite3 is not installed, skipped");
        return;
    }
    assert!(o.status.success(), "{err}");
    let o = Command::new("python3").arg("-I").arg(project.join("compare.py")).arg(&exe).arg(dir.join("files")).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}
