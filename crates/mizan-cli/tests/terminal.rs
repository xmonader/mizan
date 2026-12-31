//! The terminal is put back however a program ends, and while it is stopped: each program runs on
//! a real pseudo terminal, driven by `terminal/drive.py`.

// Pseudo terminals and `Out.set_screen` are Unix's.
#![cfg(unix)]

#[path = "support/tmp.rs"]
mod tmp;

use std::path::Path;
use std::process::Command;

#[test]
fn the_terminal_is_given_back() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: python3 is not installed");
        return;
    }
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/terminal");
    let program = here.join("screen.mz");
    let dir = tmp::dir("terminal");
    let mut ways = vec![vec![mizan.to_string(), "run".to_string(), program.display().to_string()]];
    for (name, flags) in [("dev", &[][..]), ("release", &["--release"][..])] {
        let exe = dir.join(name);
        let built = Command::new(mizan).arg("build").args(flags).arg(&program).arg("-o").arg(&exe).output().unwrap();
        if built.status.success() {
            ways.push(vec![exe.display().to_string()]);
        } else {
            let err = String::from_utf8_lossy(&built.stderr);
            assert!(err.contains("cannot run the C compiler"), "{err}");
            eprintln!("skipped native: no C compiler");
        }
    }
    for way in ways {
        let o = Command::new("python3").arg("-I").arg(here.join("drive.py")).args(&way).output().unwrap();
        assert!(o.status.success(), "{way:?}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }
}

/// pkg/tui's log viewer, used as a person would at a terminal of 50 columns and then 100.
#[test]
fn the_log_viewer_works_on_a_terminal() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: python3 is not installed");
        return;
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let example = here.join("../../pkg/tui/example");
    let dir = tmp::dir("logview");
    let exe = dir.join("logview");
    let built = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&example).arg("-o").arg(&exe).output().unwrap();
    if !built.status.success() {
        let err = String::from_utf8_lossy(&built.stderr);
        assert!(err.contains("cannot run the C compiler"), "{err}");
        eprintln!("skipped: no C compiler");
        return;
    }
    let o = Command::new("python3").arg("-I").arg(here.join("tests/terminal/logview.py")).arg(&exe).arg(dir.join("app.log")).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}
