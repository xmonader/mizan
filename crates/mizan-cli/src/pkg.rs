//! `mizan pkg`: dependency management (lock, add, tree, vendor) and API compatibility checks.
use mizan_check::pkg::{self, Graph, Mode};
use mizan_check::project::DepSource;
use mizan_syntax::{Diagnostic, SourceMap};
use std::path::Path;

fn report(diags: &[Diagnostic], sm: &SourceMap) -> u8 {
    for d in diags {
        eprint!("{}", d.render(sm));
    }
    eprintln!("{} error(s)", diags.len());
    1
}

fn resolve(dir: &Path, mode: Mode) -> Result<(SourceMap, Graph), u8> {
    let mut sm = SourceMap::default();
    match pkg::resolve(&mut sm, dir, mode) {
        Ok(g) => Ok((sm, g)),
        Err(d) => Err(report(&d, &sm)),
    }
}

fn write_lock(dir: &Path, g: &Graph) -> Result<(), u8> {
    std::fs::write(dir.join("mizan.lock"), pkg::render_lock(g)).map_err(|e| {
        eprintln!("error: cannot write `{}`: {e}", dir.join("mizan.lock").display());
        1
    })
}

fn lock(dir: &Path) -> u8 {
    let (_, g) = match resolve(dir, Mode::Declared) {
        Ok(x) => x,
        Err(c) => return c,
    };
    if let Err(c) = write_lock(dir, &g) {
        return c;
    }
    println!("locked {} package(s) in {}", g.packages.len() - 1, dir.join("mizan.lock").display());
    0
}

fn add(args: &[String]) -> u8 {
    let usage = "usage: mizan pkg add <name> (--path P | --git URL --rev R) [--allow K,..] [dir]";
    let Some(name) = args.first() else {
        eprintln!("{usage}");
        return 1;
    };
    let (mut path, mut git, mut rev, mut allow, mut dir) = (None, None, None, Vec::new(), ".".to_string());
    let mut i = 1;
    while i < args.len() {
        let val = args.get(i + 1).cloned();
        match (args[i].as_str(), val) {
            ("--path", Some(v)) => path = Some(v),
            ("--git", Some(v)) => git = Some(v),
            ("--rev", Some(v)) => rev = Some(v),
            ("--allow", Some(v)) => allow = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            (a, _) if !a.starts_with("--") && i + 1 == args.len() => {
                dir = a.to_string();
                i += 1;
                continue;
            }
            _ => {
                eprintln!("{usage}");
                return 1;
            }
        }
        i += 2;
    }
    let source = match (path, git, rev) {
        (Some(p), None, None) => DepSource::Path(p),
        (None, Some(url), Some(rev)) => DepSource::Git { url, rev },
        _ => {
            eprintln!("{usage}");
            return 1;
        }
    };
    let dir = Path::new(&dir);
    let mpath = dir.join("mizan.toml");
    let Ok(old) = std::fs::read_to_string(&mpath) else {
        eprintln!("error: `{}` is missing", mpath.display());
        return 1;
    };
    let mut sm = SourceMap::default();
    let f = sm.add(&mpath.display().to_string(), &old);
    match mizan_check::project::parse_manifest(f, &old) {
        Ok(m) if m.dependencies.iter().any(|d| d.name == *name) => {
            eprintln!("error: `{name}` is already a dependency in `{}`", mpath.display());
            return 1;
        }
        Ok(_) => {}
        Err(d) => return report(&[d], &sm),
    }
    let new = pkg::add_dependency(&old, name, &pkg::dependency_entry(&source, &allow));
    let f = sm.add(&mpath.display().to_string(), &new);
    if let Err(d) = mizan_check::project::parse_manifest(f, &new) {
        return report(&[d], &sm);
    }
    if let Err(e) = std::fs::write(&mpath, &new) {
        eprintln!("error: cannot write `{}`: {e}", mpath.display());
        return 1;
    }
    let g = match resolve(dir, Mode::Declared) {
        Ok((_, g)) => g,
        Err(c) => {
            let _ = std::fs::write(&mpath, &old);
            eprintln!("`{}` left unchanged", mpath.display());
            return c;
        }
    };
    if let Err(c) = write_lock(dir, &g) {
        return c;
    }
    let p = g.get(name).expect("added dependency is resolved");
    println!("added {} {} ({}) and locked {} package(s)", p.name, p.version, p.shown_source(), g.packages.len() - 1);
    0
}

fn vendor(dir: &Path) -> u8 {
    let (_, g) = match resolve(dir, Mode::Declared) {
        Ok(x) => x,
        Err(c) => return c,
    };
    if let Err(c) = write_lock(dir, &g) {
        return c;
    }
    match pkg::vendor(dir, &g) {
        Ok(n) => {
            println!("vendored {n} package(s) into {}; builds now use these copies (delete vendor/ to use the declared sources)", dir.join("vendor").display());
            0
        }
        Err(e) => {
            eprintln!("error: cannot vendor into `{}`: {e}", dir.join("vendor").display());
            1
        }
    }
}

fn api(check: bool, old_dir: &Path, new_dir: &Path) -> u8 {
    use mizan_check::api::{self, Change};
    let mut sm = SourceMap::default();
    let (old, new) = match (api::read(&mut sm, old_dir), api::read(&mut sm, new_dir)) {
        (Ok(o), Ok(n)) => (o, n),
        (Err(d), _) | (_, Err(d)) => return report(&d, &sm),
    };
    let changes = api::diff(&old, &new);
    if check {
        return match api::check_version(&mut sm, &old, &new, new_dir, &changes) {
            Ok(msg) => {
                println!("{msg}");
                0
            }
            Err(d) => report(&[d], &sm),
        };
    }
    for (c, what) in &changes {
        println!("{}: {what}", if *c == Change::Breaking { "breaking" } else { "compatible" });
    }
    let ov = mizan_check::project::parse_version(&old.manifest.version).unwrap_or_default();
    match api::level(&changes) {
        Change::None => println!("no public API changes; required bump: patch"),
        c => println!("required bump: {}", api::required_bump(ov, c)),
    }
    0
}

pub fn main(args: &[String]) -> u8 {
    let dir_arg = |i: usize| args.get(i).map(|s| s.as_str()).unwrap_or(".");
    match args.first().map(|s| s.as_str()) {
        Some("lock") if args.len() <= 2 => lock(Path::new(dir_arg(1))),
        Some("add") => add(&args[1..]),
        Some("tree") if args.len() <= 2 => match resolve(Path::new(dir_arg(1)), Mode::Declared) {
            Ok((_, g)) => {
                print!("{}", pkg::render_tree(&g));
                0
            }
            Err(c) => c,
        },
        Some("vendor") if args.len() <= 2 => vendor(Path::new(dir_arg(1))),
        Some(c @ ("diff-api" | "check-version")) if args.len() == 3 => api(c == "check-version", Path::new(&args[1]), Path::new(&args[2])),
        _ => {
            eprintln!("usage: mizan pkg lock|add|tree|vendor|diff-api|check-version ... (see `mizan --help`)");
            1
        }
    }
}
