//! std.postgres against a real PostgreSQL server (docs/db.md): a throw-away cluster made with
//! `initdb` in a temporary directory, SCRAM-SHA-256 authentication, listening on 127.0.0.1 on a
//! free port. The same program runs in the interpreter and, when a C compiler is present, as a
//! native build from both backends. Returns early with a note when `initdb`/`pg_ctl` are not
//! installed (PATH or /usr/lib/postgresql/*/bin). As root the server runs as the `postgres` user.
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn pg_bin() -> Option<PathBuf> {
    if let Ok(o) = Command::new("pg_config").arg("--bindir").output() {
        let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
        if p.join("initdb").exists() {
            return Some(p);
        }
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir("/usr/lib/postgresql").ok()?.filter_map(|e| e.ok().map(|e| e.path().join("bin"))).collect();
    dirs.sort();
    dirs.into_iter().rev().find(|d| d.join("initdb").exists() && d.join("pg_ctl").exists())
}

fn is_root() -> bool {
    Command::new("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0").unwrap_or(false)
}

/// Runs `bin` as the `postgres` user when we are root (initdb refuses to run as root).
fn as_pg(bin: &Path, args: &[&str]) -> std::process::Output {
    let mut c = if is_root() {
        let mut c = Command::new("runuser");
        c.args(["-u", "postgres", "--"]).arg(bin);
        c
    } else {
        Command::new(bin)
    };
    c.args(args).output().expect("run a PostgreSQL tool")
}

struct Cluster {
    bin: PathBuf,
    dir: PathBuf,
    port: u16,
}

impl Cluster {
    fn start() -> Option<Cluster> {
        let bin = pg_bin()?;
        let dir = std::env::temp_dir().join(format!("mizan-pg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pw"), "s3cret pass\n").unwrap();
        if is_root() && Command::new("chown").args(["-R", "postgres"]).arg(&dir).status().map(|s| !s.success()).unwrap_or(true) {
            return None;
        }
        let d = dir.display().to_string();
        let o = as_pg(&bin.join("initdb"), &["-D", &format!("{d}/data"), "-U", "mizan", "--auth=scram-sha-256", &format!("--pwfile={d}/pw"), "-E", "UTF8", "--no-sync"]);
        if !o.status.success() {
            eprintln!("note: initdb failed: {}", String::from_utf8_lossy(&o.stderr));
            return None;
        }
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let opts = format!("-p {port} -k {d} -c listen_addresses=127.0.0.1 -c fsync=off");
        let o = as_pg(&bin.join("pg_ctl"), &["-D", &format!("{d}/data"), "-l", &format!("{d}/log"), "-o", &opts, "-w", "start"]);
        if !o.status.success() {
            eprintln!("note: pg_ctl start failed: {}", String::from_utf8_lossy(&o.stderr));
            return None;
        }
        Some(Cluster { bin, dir, port })
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let d = self.dir.display().to_string();
        let _ = as_pg(&self.bin.join("pg_ctl"), &["-D", &format!("{d}/data"), "-m", "immediate", "stop"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const EXPECT: &str = "inserted 1
inserted 2
inserted 3
duplicate: 23505
updated 2
1 pen 1.5 None qty=0 ok=true
2 ink'; DROP TABLE item;-- 12.25 Some(\"naïve ✓\") qty=5 ok=true
3 pad 3.0 Some(\"paper\") qty=5 ok=true
3 items, last pad
transaction: Err(DbError(code: \"app\", message: \"changed my mind after Some(0)\"))
after rollback: 3 q=10 json={\"n\":3,\"q\":10,\"z\":null,\"d\":\"1.5\"}
bad query: 42703: column \"nope\" does not exist
Some(42) Some(\"still usable\")
wrong password: 28P01
pool: total 56, count Some(4), idle true
";

#[test]
fn postgres_live() {
    let Some(pg) = Cluster::start() else {
        eprintln!("note: skipping the PostgreSQL test: no usable initdb/pg_ctl");
        return;
    };
    let prog = root().join("crates/mizan-cli/tests/db/postgres_live.mz");
    let port = pg.port.to_string();
    let args = ["--port", port.as_str(), "--password", "s3cret pass"];
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&prog).arg("--").args(args).output().unwrap();
    let (so, se) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert_eq!(so, EXPECT, "interpreter\n{se}");
    // The schema is dropped and recreated at the start, so each run sees the same database.
    if Command::new("cc").arg("--version").output().is_err() {
        return;
    }
    let has_llvm = Command::new("clang").arg("--version").output().is_ok() && Command::new("llvm-link").arg("--version").output().is_ok();
    for backend in ["c", "llvm"] {
        if backend == "llvm" && !has_llvm {
            continue;
        }
        let exe = pg.dir.join(format!("pg_{backend}"));
        let b = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&prog).arg("-o").arg(&exe).args(["--backend", backend]).output().unwrap();
        assert!(b.status.success(), "{backend} build: {}", String::from_utf8_lossy(&b.stderr));
        let o = Command::new(&exe).args(args).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), EXPECT, "{backend} backend\n{}", String::from_utf8_lossy(&o.stderr));
    }
}
