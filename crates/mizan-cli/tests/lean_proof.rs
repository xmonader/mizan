//! The Lean 4 type-safety proof of Mizan Core (`proof/`): builds it and checks that it has
//! no `sorry`, `admit` or custom axioms. Skipped when `lake` is not on PATH.
use std::path::Path;
use std::process::Command;

#[test]
fn lean_core_proof_is_complete() {
    if !Command::new("lake").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("note: skipping the Lean proof check: lake is not on PATH");
        return;
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../proof/check.sh");
    let o = Command::new("sh").arg(&script).output().expect("run proof/check.sh");
    assert!(
        o.status.success(),
        "proof/check.sh failed:\n{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}
