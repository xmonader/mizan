//! `mizan pkg`: dependency management (lock, update, add, tree, vendor), API compatibility
//! checks, signing keys and publishing to a registry; `mizan registry serve`.
use mizan_check::pkg::{self, Graph, Mode, Opts};
use mizan_check::project::{parse_version, DepSource};
use mizan_check::registry::{self, Client, Record};
use mizan_check::sha256;
use mizan_syntax::{Diagnostic, SourceMap};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `--flag value` options, boolean `--flag`s and positional arguments.
struct Flags {
    vals: HashMap<String, String>,
    bools: Vec<String>,
    pos: Vec<String>,
}

impl Flags {
    fn parse(args: &[String], with_value: &[&str], boolean: &[&str]) -> Option<Flags> {
        let mut f = Flags { vals: HashMap::new(), bools: Vec::new(), pos: Vec::new() };
        let mut i = 0;
        while i < args.len() {
            let a = args[i].as_str();
            if with_value.contains(&a) {
                f.vals.insert(a.to_string(), args.get(i + 1)?.clone());
                i += 2;
                continue;
            }
            if boolean.contains(&a) {
                f.bools.push(a.to_string());
            } else if a.starts_with("--") {
                return None;
            } else {
                f.pos.push(a.to_string());
            }
            i += 1;
        }
        Some(f)
    }

    fn get(&self, k: &str) -> Option<&str> {
        self.vals.get(k).map(String::as_str)
    }

    fn has(&self, k: &str) -> bool {
        self.bools.iter().any(|b| b == k)
    }

    fn key_dir(&self) -> PathBuf {
        self.get("--key-dir").map(PathBuf::from).unwrap_or_else(registry::default_key_dir)
    }

    fn registry(&self) -> Result<String, u8> {
        match self.get("--registry").map(str::to_string).or_else(|| std::env::var("MIZAN_REGISTRY").ok()) {
            Some(u) => Ok(u),
            None => {
                eprintln!("error: name the registry with `--registry http://HOST:PORT` (or set MIZAN_REGISTRY)");
                Err(1)
            }
        }
    }
}

fn report(diags: &[Diagnostic], sm: &SourceMap) -> u8 {
    for d in diags {
        eprint!("{}", d.render(sm));
    }
    eprintln!("{} error(s)", diags.len());
    1
}

fn resolve(dir: &Path, mode: Mode) -> Result<(SourceMap, Graph), u8> {
    resolve_opts(dir, mode, Opts::default())
}

fn resolve_opts(dir: &Path, mode: Mode, opts: Opts) -> Result<(SourceMap, Graph), u8> {
    let mut sm = SourceMap::default();
    match pkg::resolve_opts(&mut sm, dir, mode, opts) {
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

fn lock(args: &[String], update: bool) -> u8 {
    let Some(f) = Flags::parse(args, &[], &["--accept-new-key"]).filter(|f| f.pos.len() <= 1) else {
        eprintln!("usage: mizan pkg {} [dir] [--accept-new-key]", if update { "update" } else { "lock" });
        return 1;
    };
    let dir = Path::new(f.pos.first().map(String::as_str).unwrap_or("."));
    let (_, g) = match resolve_opts(dir, Mode::Declared, Opts { accept_new_key: f.has("--accept-new-key"), update }) {
        Ok(x) => x,
        Err(c) => return c,
    };
    if let Err(c) = write_lock(dir, &g) {
        return c;
    }
    for p in g.packages.iter().filter(|p| p.source.starts_with("registry+")) {
        println!("using {} {} from {}", p.name, p.version, &p.source["registry+".len()..]);
    }
    println!("locked {} package(s) in {}", g.packages.len() - 1, dir.join("mizan.lock").display());
    0
}

fn keygen(args: &[String]) -> u8 {
    let Some(f) = Flags::parse(args, &["--key-dir"], &[]).filter(|f| f.pos.is_empty()) else {
        eprintln!("usage: mizan pkg keygen [--key-dir D]");
        return 1;
    };
    let dir = f.key_dir();
    match registry::keygen(&dir) {
        Ok(pk) => {
            println!("wrote the signing key {}\npublic key ed25519:{pk}", dir.join("ed25519.key").display());
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// `mizan pkg yank <name> <version>` and `mizan pkg transfer <name> (--to KEY | --new-key-dir D)`.
fn signed_change(args: &[String], yank: bool) -> u8 {
    let usage = if yank { "usage: mizan pkg yank <name> <version> [--registry URL] [--key-dir D]" } else { "usage: mizan pkg transfer <name> (--to ed25519:HEX | --new-key-dir D) [--registry URL] [--key-dir D]" };
    let Some(f) = Flags::parse(args, &["--registry", "--key-dir", "--to", "--new-key-dir"], &[]).filter(|f| f.pos.len() == if yank { 2 } else { 1 }) else {
        eprintln!("{usage}");
        return 1;
    };
    let url = match f.registry() {
        Ok(u) => u,
        Err(c) => return c,
    };
    let (seed, key) = match registry::load_key(&f.key_dir()) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let name = f.pos[0].clone();
    let rec = if yank {
        Record::Yank { name: name.clone(), version: f.pos[1].clone(), key, sig: String::new() }
    } else {
        let to = match (f.get("--to"), f.get("--new-key-dir")) {
            (Some(k), None) => Ok(k.trim_start_matches("ed25519:").to_string()),
            (None, Some(d)) => registry::load_public(Path::new(d)),
            _ => {
                eprintln!("{usage}");
                return 1;
            }
        };
        match to {
            Ok(to) => Record::Transfer { name: name.clone(), to, key, sig: String::new() },
            Err(e) => {
                eprintln!("error: {e}");
                return 1;
            }
        }
    }
    .signed(&seed);
    match Client::new(&url).post(if yank { "/yank" } else { "/transfer" }, rec.line().as_bytes()) {
        Ok(t) => {
            match &rec {
                Record::Transfer { to, .. } => println!("transferred {name} to ed25519:{to} ({t})"),
                _ => println!("yanked {name} {} ({t})", f.pos[1]),
            }
            0
        }
        Err(e) => {
            eprintln!("error[M0158]: {e}");
            1
        }
    }
}

fn copy_package(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut files = pkg::package_files(from);
    if from.join("mizan.lock").is_file() {
        files.push("mizan.lock".into());
    }
    for f in files {
        let t = to.join(&f);
        if let Some(p) = t.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(from.join(&f), t)?;
    }
    if !to.join("src/main.mz").is_file() {
        std::fs::create_dir_all(to.join("src"))?;
        std::fs::write(to.join("src/main.mz"), "module main\n\npub fn main(sys: System) -> Unit {\n  sys.out.print_line(\"\")\n}\n")?;
    }
    Ok(())
}

/// Run `mizan check` and `mizan test` on a scratch copy of the package (a library gets a stub
/// `src/main.mz` so it can be checked as a project).
fn check_and_test(dir: &Path, work: &Path) -> Result<(), String> {
    let copy = work.join("pkg");
    copy_package(dir, &copy).map_err(|e| format!("cannot copy the package to `{}`: {e}", copy.display()))?;
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the mizan executable: {e}"))?;
    for cmd in ["check", "test"] {
        let o = Command::new(&exe).arg(cmd).arg(&copy).output().map_err(|e| format!("cannot run `mizan {cmd}`: {e}"))?;
        if !o.status.success() {
            eprint!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            return Err(format!("`mizan {cmd}` failed"));
        }
    }
    Ok(())
}

fn publish(args: &[String]) -> u8 {
    let Some(f) = Flags::parse(args, &["--registry", "--key-dir"], &[]).filter(|f| f.pos.len() <= 1) else {
        eprintln!("usage: mizan pkg publish [dir] [--registry URL] [--key-dir D]");
        return 1;
    };
    let dir = PathBuf::from(f.pos.first().map(String::as_str).unwrap_or("."));
    let url = match f.registry() {
        Ok(u) => u,
        Err(c) => return c,
    };
    let (seed, key) = match registry::load_key(&f.key_dir()) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let mpath = dir.join("mizan.toml");
    let mut sm = SourceMap::default();
    let Ok(mtext) = std::fs::read_to_string(&mpath) else {
        eprintln!("error: `{}` is missing", mpath.display());
        return 1;
    };
    let mf = sm.add(&mpath.display().to_string(), &mtext);
    let m = match mizan_check::project::parse_manifest(mf, &mtext) {
        Ok(m) => m,
        Err(d) => return report(&[d], &sm),
    };
    let refuse = |why: String| {
        eprintln!("error[M0158]: cannot publish {} {}: {why}", m.name, m.version);
        1
    };
    let deps = match registry::manifest_deps(&m) {
        Ok(d) => d,
        Err(e) => return refuse(e),
    };
    let work = std::env::temp_dir().join(format!("mizan-publish-{}-{}", m.name, std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let code = (|| {
        if let Err(e) = check_and_test(&dir, &work) {
            return refuse(e);
        }
        println!("check and tests pass");
        let client = Client::new(&url);
        let ix = match client.index(&m.name) {
            Ok(ix) => ix.unwrap_or_default(),
            Err(e) => {
                eprintln!("error[M0150]: {e}");
                return 1;
            }
        };
        if ix.versions.iter().any(|e| e.version == m.version) {
            return refuse(format!("it is already published at {url}"));
        }
        let new_v = parse_version(&m.version).unwrap_or_default();
        if let Some(prev) = ix.versions.iter().filter(|e| e.v() < new_v).max_by_key(|e| e.v()) {
            let data = match client.blob(&prev.sha) {
                Ok(d) if sha256::hex(&sha256::digest(&d)) == prev.sha => d,
                Ok(_) => return refuse(format!("the archive of the previous version {} does not match its checksum", prev.version)),
                Err(e) => return refuse(e),
            };
            let old = work.join("previous");
            if let Err(e) = registry::read_archive(&data).map_err(|e| e.to_string()).and_then(|fs| registry::unpack(&fs, &old).map_err(|e| e.to_string())) {
                return refuse(format!("cannot unpack the previous version {}: {e}", prev.version));
            }
            use mizan_check::api;
            let (oa, na) = match (api::read(&mut sm, &old), api::read(&mut sm, &dir)) {
                (Ok(o), Ok(n)) => (o, n),
                (Err(d), _) | (_, Err(d)) => return report(&d, &sm),
            };
            let changes = api::diff(&oa, &na);
            match api::check_version(&mut sm, &oa, &na, &dir, &changes) {
                Ok(msg) => println!("{msg}"),
                Err(d) => {
                    eprint!("{}", d.render(&sm));
                    eprintln!("not publishing {} {}: the version does not fit the API change since {}", m.name, m.version, prev.version);
                    return 1;
                }
            }
        }
        let archive = match registry::pack_dir(&dir) {
            Ok(a) => a,
            Err(e) => return refuse(format!("cannot read the package: {e}")),
        };
        let sha = sha256::hex(&sha256::digest(&archive));
        let rec = Record::Publish { name: m.name.clone(), version: m.version.clone(), sha: sha.clone(), deps, key: key.clone(), sig: String::new() }.signed(&seed);
        let mut body = (rec.line() + "\n").into_bytes();
        body.extend_from_slice(&archive);
        match client.post("/publish", &body) {
            Ok(t) => {
                println!("published {} {} (sha256:{sha}, signed by ed25519:{key}, log {t}) to {url}", m.name, m.version);
                0
            }
            Err(e) => refuse(e),
        }
    })();
    let _ = std::fs::remove_dir_all(&work);
    code
}

/// `mizan registry serve --root DIR [--addr HOST:PORT]`.
pub fn registry_main(args: &[String]) -> u8 {
    let usage = "usage: mizan registry serve --root DIR [--addr 127.0.0.1:PORT]";
    let Some(f) = Flags::parse(args, &["--root", "--addr"], &[]).filter(|f| f.pos == ["serve"]) else {
        eprintln!("{usage}");
        return 1;
    };
    let Some(root) = f.get("--root") else {
        eprintln!("{usage}");
        return 1;
    };
    let addr = f.get("--addr").unwrap_or("127.0.0.1:7878");
    let r = registry::serve(Path::new(root), addr, |a| {
        use std::io::Write;
        println!("mizan registry listening on http://{a}");
        let _ = std::io::stdout().flush();
    });
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: cannot serve on {addr}: {e}");
            1
        }
    }
}

fn add(args: &[String]) -> u8 {
    let usage = "usage: mizan pkg add <name> (--path P | --git URL --rev R [--dir D] | --registry URL --version REQ) [--allow K,..] [dir]";
    let Some(name) = args.first() else {
        eprintln!("{usage}");
        return 1;
    };
    let (mut path, mut git, mut rev, mut allow, mut dir) = (None, None, None, Vec::new(), ".".to_string());
    let (mut reg, mut version, mut folder) = (None, None, None);
    let mut i = 1;
    while i < args.len() {
        let val = args.get(i + 1).cloned();
        match (args[i].as_str(), val) {
            ("--path", Some(v)) => path = Some(v),
            ("--git", Some(v)) => git = Some(v),
            ("--rev", Some(v)) => rev = Some(v),
            ("--dir", Some(v)) => folder = Some(v),
            ("--registry", Some(v)) => reg = Some(v),
            ("--version", Some(v)) => version = Some(v),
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
    let source = match (path, git, rev, reg, version) {
        (Some(p), None, None, None, None) if folder.is_none() => DepSource::Path(p),
        (None, Some(url), Some(rev), None, None) => DepSource::Git { url, rev, dir: folder },
        (None, None, None, Some(url), Some(req)) if folder.is_none() => DepSource::Registry { url, req },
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
        Some("lock") => lock(&args[1..], false),
        Some("update") => lock(&args[1..], true),
        Some("keygen") => keygen(&args[1..]),
        Some("publish") => publish(&args[1..]),
        Some("yank") => signed_change(&args[1..], true),
        Some("transfer") => signed_change(&args[1..], false),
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
            eprintln!("usage: mizan pkg lock|update|add|tree|vendor|diff-api|check-version|keygen|publish|yank|transfer ... (see `mizan --help`)");
            1
        }
    }
}
