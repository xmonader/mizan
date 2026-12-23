//! std.toml and std.compress checked against Python's own implementations (tomllib, zlib and
//! gzip), when a `python3` that has them is installed. Each case runs in the interpreter and as
//! a native executable from the C backend; both must agree with Python.
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn python_has(module: &str) -> bool {
    Command::new("python3").args(["-c", &format!("import {module}")]).output().is_ok_and(|o| o.status.success())
}

fn run(cmd: &mut Command) -> String {
    let o = cmd.output().expect("run");
    assert!(o.status.success(), "{:?} failed: {}{}", cmd, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).expect("utf-8 output")
}

/// The outputs of `prog` with `args` in the interpreter and, with a C compiler, natively.
fn mizan_outputs(prog: &Path, args: &[String], dir: &Path) -> Vec<(&'static str, String)> {
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let mut outs = vec![("interpreter", run(Command::new(mizan).arg("run").arg(prog).args(args).current_dir(dir)))];
    if Command::new("cc").arg("--version").output().is_ok_and(|o| o.status.success()) {
        let exe = std::env::temp_dir().join(format!("mizan-formats-{}-{}", std::process::id(), prog.file_stem().unwrap().to_string_lossy()));
        run(Command::new(mizan).arg("build").arg(prog).arg("-o").arg(&exe));
        outs.push(("C backend", run(Command::new(&exe).args(args).current_dir(dir))));
        let _ = std::fs::remove_file(&exe);
    }
    outs
}

#[test]
fn toml_matches_tomllib() {
    if !python_has("tomllib") {
        eprintln!("note: skipping: python3 with tomllib is not available");
        return;
    }
    let dir = root().join("tests/formats");
    let mut files: Vec<String> = std::fs::read_dir(dir.join("toml"))
        .unwrap()
        .map(|e| format!("toml/{}", e.unwrap().file_name().to_string_lossy()))
        .filter(|f| f.ends_with(".toml"))
        .collect();
    files.sort();
    let want = run(Command::new("python3").arg("-I").arg(dir.join("toml_canon.py")).args(&files).current_dir(&dir));
    assert!(want.lines().count() == files.len() && want.contains(" ERR") && want.contains("{"));
    for (who, got) in mizan_outputs(&dir.join("toml_canon.mz"), &files, &dir) {
        for (g, w) in got.lines().zip(want.lines()) {
            assert_eq!(g, w, "std.toml ({who}) and tomllib disagree");
        }
        assert_eq!(got.lines().count(), files.len(), "{who}");
    }
}

#[test]
fn time_zones_match_zoneinfo() {
    if !Path::new("/usr/share/zoneinfo/Europe/Berlin").exists() || !python_has("zoneinfo") {
        eprintln!("note: skipping: /usr/share/zoneinfo or python3's zoneinfo is not available");
        return;
    }
    let dir = root().join("tests/formats");
    let want = run(Command::new("python3").arg("-I").arg(dir.join("tz_offsets.py")).current_dir(&dir));
    assert!(want.lines().count() > 100);
    for (who, got) in mizan_outputs(&dir.join("tz_offsets.mz"), &[], &dir) {
        assert_eq!(got, want, "std.time ({who}) and zoneinfo disagree");
    }
}
