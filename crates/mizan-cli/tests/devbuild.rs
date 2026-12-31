//! Development builds (`mizan build` without `--release`): the cache of compiled objects never
//! changes what is built, survives builds that run at the same time and damage to its files, and
//! another C compiler than the default one can be named. Skipped without a C compiler.
use std::path::{Path, PathBuf};
use std::process::Command;

fn build(dir: &Path, cache: &str, extra: &[&str], out: &str) -> Vec<u8> {
    build_printing(dir, cache, extra, out, "12 [1, 2]\n")
}

fn build_printing(dir: &Path, cache: &str, extra: &[&str], out: &str, prints: &str) -> Vec<u8> {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["build", "p.mz", "-o", out]).args(extra).env("MIZAN_CACHE", cache).current_dir(dir).output().expect("run mizan");
    assert!(o.status.success(), "{extra:?}: {}", String::from_utf8_lossy(&o.stderr));
    let run = Command::new(dir.join(out)).output().expect("run the program");
    assert_eq!(String::from_utf8_lossy(&run.stdout), prints, "{extra:?}");
    // The linker of macOS writes the paths and times of the object files into the program, so only
    // what it prints can be compared there.
    if cfg!(target_os = "macos") {
        return run.stdout;
    }
    std::fs::read(dir.join(out)).unwrap()
}

fn entries(cache: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(cache).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "o")).collect()
}

fn with_compiler(cc: &str) -> bool {
    !cfg!(windows) && Command::new(cc).arg("--version").output().is_ok()
}

fn project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mizan-devbuild-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = "fn double(x: Int) -> Int = x * 2\n\nfn main(sys: System) -> Unit {\n  sys.out.print_line(\"${double(6)} ${[1, 2]}\")\n}\n";
    std::fs::write(dir.join("p.mz"), src).unwrap();
    dir
}

#[test]
fn the_cache_does_not_change_the_output() {
    if !with_compiler("cc") {
        eprintln!("note: skipping: no C compiler");
        return;
    }
    let dir = project("cache");
    let cache = dir.join("cache");
    let path = cache.to_str().unwrap();
    let without = build(&dir, "off", &[], "out");
    assert!(!cache.exists());
    // Builds that fill an empty cache at the same time.
    std::thread::scope(|s| {
        for i in 0..4 {
            let dir = &dir;
            s.spawn(move || {
                let sub = dir.join(format!("{i}"));
                std::fs::create_dir_all(&sub).unwrap();
                std::fs::copy(dir.join("p.mz"), sub.join("p.mz")).unwrap();
                // The debug information names the directory of the source, so both are built here.
                let without = build(&sub, "off", &[], "out");
                assert!(build(&sub, path, &[], "out") == without, "build {i} differs");
            });
        }
    });
    // The runtime, and the units of each place the program was built in.
    let filled = entries(&cache).len();
    assert!(filled > 1, "{filled}");
    assert!(build(&dir, path, &[], "out") == without, "first build here with a filled cache");
    let mine = entries(&cache).len();
    assert!(build(&dir, path, &[], "out") == without, "all from the cache");
    assert_eq!(entries(&cache).len(), mine, "an unchanged program was compiled again");
    for e in entries(&cache) {
        std::fs::write(e, "not an object").unwrap();
    }
    assert!(build(&dir, path, &[], "out") == without, "after damage");
    let whole = entries(&cache).iter().filter(|e| std::fs::metadata(e).unwrap().len() > 1000).count();
    assert!(whole > 1, "the entries were not rewritten");
    // A changed program is not given the objects of the old one.
    let changed = std::fs::read_to_string(dir.join("p.mz")).unwrap().replace("x * 2", "x * 3");
    std::fs::write(dir.join("p.mz"), changed).unwrap();
    let new = build_printing(&dir, "off", &[], "out", "18 [1, 2]\n");
    assert!(new != without);
    assert!(build_printing(&dir, path, &[], "out", "18 [1, 2]\n") == new, "after a change");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A development build renames the names of the runtime and compiles it in pieces: what tasks,
/// `par_map` and sockets use must still link.
#[test]
fn tasks_and_sockets_build() {
    let dir = project("tasks");
    let src = r#"fn double(x: Int) -> Int = x * 2

fn main(sys: System) -> Unit {
  let sum = scope(deadline: 5.seconds) { s =>
    let t = s.spawn(fn() => 1)
    let ys = s.par_map([1, 2, 3], double)
    t.join() + ys[0] + ys[1] + ys[2]
  }
  match sys.net.listen("127.0.0.1:0") {
    Ok(l) => {
      sys.out.print_line("${sum} ${l.port() > 0}")
      l.close()
    }
    Err(e) => sys.out.print_line("${e}")
  }
}
"#;
    std::fs::write(dir.join("p.mz"), src).unwrap();
    for cc in ["cc", "gcc", "clang"] {
        if with_compiler(cc) {
            build_printing(&dir, "off", &["--cc", cc], "out", "13 true\n");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_compiler_can_be_named() {
    let dir = project("cc");
    for cc in ["gcc", "clang"] {
        if with_compiler(cc) {
            build(&dir, "off", &["--cc", cc], "out");
            build(&dir, "off", &["--cc", cc, "-O2"], "out");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
