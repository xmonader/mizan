//! The `// only:` directive of the test programs, for every driver that runs them.

/// Whether the program `src` is meant to run on this system (`// only: linux`, `unix`, `windows`).
pub fn runs_here(src: &str) -> bool {
    src.lines().all(|l| match l.strip_prefix("// only:") {
        None => true,
        Some(v) => match v.trim() {
            "linux" => cfg!(target_os = "linux"),
            "unix" => cfg!(unix),
            "windows" => cfg!(windows),
            other => panic!("unknown directive `// only: {other}`"),
        },
    })
}
