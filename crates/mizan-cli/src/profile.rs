//! The reports of `mizan profile`: a table on stderr and folded stacks for flame graphs.
use mizan_eval::profile::Profile;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The functions shown; the folded file has all of them.
const ROWS: usize = 25;

pub struct Run {
    pub profile: Profile,
    pub dir: PathBuf,
    pub started: Instant,
}

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1000.0)
}

fn percent(d: Duration, of: Duration) -> String {
    let p = if of.is_zero() { 0.0 } else { d.as_secs_f64() * 100.0 / of.as_secs_f64() };
    format!("{p:.1}%")
}

/// Print the table and write `profile.folded`. The interpreter must have been dropped.
pub fn report(run: &Run) {
    let wall = run.started.elapsed();
    let r = run.profile.report();
    let mut out = format!("\nprofile (interpreter): {} ms in Mizan functions, {} ms from start to end\n", ms(r.sum), ms(wall));
    let _ = writeln!(out, "{:>10} {:>7} {:>10} {:>7} {:>10}  function", "self ms", "self", "total ms", "total", "calls");
    for row in r.rows.iter().take(ROWS) {
        let _ = writeln!(out, "{:>10} {:>7} {:>10} {:>7} {:>10}  {}", ms(row.own), percent(row.own, r.sum), ms(row.total), percent(row.total, r.sum), row.calls, row.name);
    }
    if r.rows.len() > ROWS {
        let _ = writeln!(out, "({} more functions)", r.rows.len() - ROWS);
    }
    let path = run.dir.join("profile.folded");
    match std::fs::create_dir_all(&run.dir).and_then(|()| std::fs::write(&path, &r.folded)) {
        Ok(()) => {
            let _ = writeln!(out, "folded stacks (microseconds): {}", show(&path));
        }
        Err(e) => {
            let _ = writeln!(out, "error: cannot write {}: {e}", show(&path));
        }
    }
    eprint!("{out}");
}

fn show(p: &Path) -> String {
    p.display().to_string()
}
