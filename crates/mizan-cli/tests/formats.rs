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

/// The output of `prog` with `args` as a native executable from the C backend, if there is a C
/// compiler.
fn native_output(prog: &Path, args: &[String], dir: &Path) -> Option<String> {
    let mizan = env!("CARGO_BIN_EXE_mizan");
    if !Command::new("cc").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return None;
    }
    let exe = std::env::temp_dir().join(format!("mizan-formats-{}-{}", std::process::id(), prog.file_stem().unwrap().to_string_lossy()));
    run(Command::new(mizan).arg("build").arg(prog).arg("-o").arg(&exe));
    let out = run(Command::new(&exe).args(args).current_dir(dir));
    let _ = std::fs::remove_file(&exe);
    Some(out)
}

/// The outputs of `prog` with `args` in the interpreter and, with a C compiler, natively.
fn mizan_outputs(prog: &Path, args: &[String], dir: &Path) -> Vec<(&'static str, String)> {
    let mizan = env!("CARGO_BIN_EXE_mizan");
    let mut outs = vec![("interpreter", run(Command::new(mizan).arg("run").arg(prog).args(args).current_dir(dir)))];
    outs.extend(native_output(prog, args, dir).map(|o| ("C backend", o)));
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

#[test]
fn compress_matches_zlib_and_gzip() {
    if !python_has("zlib") || !python_has("gzip") {
        eprintln!("note: skipping: python3 with zlib and gzip is not available");
        return;
    }
    let src = root().join("tests/formats");
    let py = src.join("compress_check.py");
    let prog = src.join("compress_check.mz");
    let base = std::env::temp_dir().join(format!("mizan-compress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    // The interpreter is slow on large inputs, so it gets the small ones and the native
    // executable gets all of them.
    let (all, small) = (base.join("all"), base.join("small"));
    for d in [&all, &small] {
        std::fs::create_dir_all(d).unwrap();
        run(Command::new("python3").arg("-I").arg(&py).arg("make").arg(d));
    }
    for e in std::fs::read_dir(&small).unwrap() {
        let p = e.unwrap().path();
        let stem = p.file_name().unwrap().to_string_lossy().split('.').next().unwrap().to_string();
        if !["empty", "one", "bytes", "random"].contains(&stem.as_str()) {
            std::fs::remove_file(&p).unwrap();
        }
    }
    let mut runs = mizan_outputs(&prog, &[small.to_string_lossy().into_owned()], &small).into_iter().map(|(w, o)| (w, o, &small, 4)).collect::<Vec<_>>();
    runs.extend(native_output(&prog, &[all.to_string_lossy().into_owned()], &all).map(|o| ("C backend", o, &all, 7)));
    for (who, got, dir, want) in runs {
        assert_eq!(got.lines().count(), want, "{who}: {got}");
        assert!(got.lines().all(|l| l.ends_with(" ok ok ok")), "std.compress ({who}) could not read Python's output: {got}");
        let verdict = run(Command::new("python3").arg("-I").arg(&py).arg("verify").arg(dir));
        assert!(verdict.lines().count() == want && verdict.lines().all(|l| l.contains(" ok ")), "Python could not read std.compress ({who}) output: {verdict}");
    }
    let _ = std::fs::remove_dir_all(&base);
}
