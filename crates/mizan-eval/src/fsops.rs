//! The `Fs` and `FsRead` capabilities (docs/stdlib.md, "std.fs"): the real file system, narrowed
//! with `under`, and the in-memory one of `Fs.fake()`. The C runtime (`fs.c`) implements the real
//! file system with the same results and messages.
use super::*;

fn file_info<'a>(size: i64, is_dir: bool, mtime_ms: i64) -> Value<'a> {
    rec("FileInfo", vec![("size", Value::Int(size)), ("is_dir", Value::Bool(is_dir)), ("modified", rec("Instant", vec![("unix_millis", Value::Int(mtime_ms))]))])
}

fn mtime_ms(md: &std::fs::Metadata) -> i64 {
    match md.modified().map(|t| t.duration_since(std::time::UNIX_EPOCH)) {
        Ok(Ok(d)) => d.as_millis() as i64,
        Ok(Err(e)) => -(e.duration().as_millis() as i64),
        Err(_) => 0,
    }
}

/// `*`, `?`, `[...]` (with `!` or `^` to negate, `a-z` ranges) within one path component.
pub(crate) fn glob_component(pat: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0usize, 0usize);
    let (mut star_p, mut star_n) = (usize::MAX, 0usize);
    while n < name.len() {
        if p < pat.len() && pat[p] == '*' {
            star_p = p;
            star_n = n;
            p += 1;
            continue;
        }
        if p < pat.len() {
            if let Some((ok, len)) = class_or_char(&pat[p..], name[n]) {
                if ok {
                    p += len;
                    n += 1;
                    continue;
                }
            }
        }
        if star_p != usize::MAX {
            p = star_p + 1;
            star_n += 1;
            n = star_n;
            continue;
        }
        return false;
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

/// Does the pattern element at the start of `pat` match `c`? Returns (matched, length).
fn class_or_char(pat: &[char], c: char) -> Option<(bool, usize)> {
    match pat[0] {
        '?' => Some((true, 1)),
        '[' => {
            let mut i = 1;
            let neg = i < pat.len() && (pat[i] == '!' || pat[i] == '^');
            if neg {
                i += 1;
            }
            let start = i;
            let mut hit = false;
            while i < pat.len() && (pat[i] != ']' || i == start) {
                if i + 2 < pat.len() && pat[i + 1] == '-' && pat[i + 2] != ']' {
                    if pat[i] <= c && c <= pat[i + 2] {
                        hit = true;
                    }
                    i += 3;
                } else {
                    if pat[i] == c {
                        hit = true;
                    }
                    i += 1;
                }
            }
            if i >= pat.len() {
                // no closing `]`: a literal `[`
                return Some((c == '[', 1));
            }
            Some((hit != neg, i + 1))
        }
        x => Some((x == c, 1)),
    }
}

/// Match a whole `/`-separated path; a `**` component matches any number of components.
pub(crate) fn glob_match(pat: &[&str], path: &[&str]) -> bool {
    match pat.first() {
        None => path.is_empty(),
        Some(&"**") => (0..=path.len()).any(|k| glob_match(&pat[1..], &path[k..])),
        Some(p) => {
            !path.is_empty() && glob_component(&p.chars().collect::<Vec<_>>(), &path[0].chars().collect::<Vec<_>>()) && glob_match(&pat[1..], &path[1..])
        }
    }
}

fn has_magic(s: &str) -> bool {
    s.contains(['*', '?', '['])
}

fn temp_name(prefix: &str) -> String {
    let r = mizan_tls::crypto::random::bytes(10);
    let alpha = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let tail: String = r.iter().map(|b| char::from(alpha[usize::from(*b) % alpha.len()])).collect();
    format!("{prefix}{tail}")
}

/// Join a directory prefix as the program wrote it and a child name.
fn under_dir(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir == "." {
        name.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

impl<'a> Interp<'a> {
    fn fs_target(&self, c: Cap, p: &str) -> Result<Target, Value<'a>> {
        let Cap::FsAt { id, .. } = c else { return Ok(Target::Real(PathBuf::from(p))) };
        let (store, root) = &self.std.roots[id];
        let mut comps = Vec::new();
        for part in p.split('/') {
            match part {
                "" | "." => {}
                ".." => return Err(fs_err("FsEscapes", p, None)),
                x => comps.push(x),
            }
        }
        let rel = comps.join("/");
        match store {
            Some(s) => Ok(Target::Fake(*s, if root.is_empty() { rel } else if rel.is_empty() { root.clone() } else { format!("{root}/{rel}") })),
            None => {
                if p.starts_with('/') {
                    return Err(fs_err("FsEscapes", p, None));
                }
                let full = if rel.is_empty() { PathBuf::from(root) } else { FsPath::new(root).join(&rel) };
                // The deepest existing ancestor, symlinks resolved, must stay under the root.
                let mut probe = full.clone();
                loop {
                    if std::fs::symlink_metadata(&probe).is_ok() {
                        match std::fs::canonicalize(&probe) {
                            Ok(cp) if cp.starts_with(root) => break,
                            _ => return Err(fs_err("FsEscapes", p, None)),
                        }
                    }
                    if !probe.pop() {
                        break;
                    }
                }
                Ok(Target::Real(full))
            }
        }
    }

    pub(super) fn fs_op(&mut self, m: &str, c: Cap, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<'a, Value<'a>> {
        let p = str_of(a0).to_string();
        let write = matches!(c, Cap::Fs | Cap::FsAt { write: true, .. });
        if m == "fs_glob" {
            return Ok(self.fs_glob(c, &p));
        }
        if m == "fs_temp_dir" || m == "fs_temp_file" {
            return Ok(self.fs_temp(c, m == "fs_temp_dir", &p));
        }
        let t = match self.fs_target(c, &p) {
            Ok(t) => t,
            Err(e) => {
                return Ok(match m {
                    "fs_exists" => Value::Bool(false),
                    "read_text" | "fs_read_text" => err(io_error(format!("{p}: path escapes the root"))),
                    "fs_under" => return self.panic(span, format!("`under({p})` escapes the root")),
                    _ => e,
                })
            }
        };
        if m == "fs_under" {
            let entry = match t {
                Target::Fake(s, k) => (Some(s), k),
                Target::Real(pb) => {
                    let abs = std::fs::canonicalize(&pb).unwrap_or_else(|_| std::env::current_dir().map(|d| d.join(&pb)).unwrap_or(pb));
                    (None, abs.display().to_string())
                }
            };
            self.std.roots.push(entry);
            return Ok(Value::Cap(Cap::FsAt { write, id: self.std.roots.len() - 1 }));
        }
        let t2 = if m == "fs_rename" || m == "fs_copy" {
            match self.fs_target(c, &str_of(a1)) {
                Ok(t) => Some(t),
                Err(e) => return Ok(e),
            }
        } else {
            None
        };
        Ok(match t {
            Target::Real(pb) => real_op(m, &p, &pb, a1, t2),
            Target::Fake(s, k) => fake_op(&mut self.std.stores[s], m, &p, k, a1, t2),
        })
    }

    fn fs_glob(&mut self, c: Cap, pattern: &str) -> Value<'a> {
        let abs = pattern.starts_with('/');
        let parts: Vec<&str> = pattern.split('/').filter(|x| !x.is_empty() && *x != ".").collect();
        let lit = parts.iter().take_while(|x| !has_magic(x)).count();
        if lit == parts.len() {
            // no wildcard: the path itself, when it exists
            let here = self.fs_op("fs_exists", c, &string(pattern), &Value::Unit, Span::default());
            return ok(mk(if matches!(here, Ok(Value::Bool(true))) && !parts.is_empty() { vec![string(pattern)] } else { vec![] }));
        }
        let mut base = format!("{}{}", if abs { "/" } else { "" }, parts[..lit].join("/"));
        if base.is_empty() && !matches!(c, Cap::FsAt { .. }) {
            base = ".".into();
        }
        let listed = match self.fs_op("fs_walk", c, &string(base.clone()), &Value::Unit, Span::default()) {
            Ok(v) => v,
            Err(_) => return ok(mk(vec![])),
        };
        let all = match &listed {
            Value::Variant(v) if &*v.name == "Ok" => list_of(&v.fields[0].1),
            Value::Variant(v) if matches!(&v.fields.first(), Some((_, Value::Variant(e))) if &*e.name == "FsNotFound") => return ok(mk(vec![])),
            _ => return listed,
        };
        let rest = &parts[lit..];
        let skip = parts[..lit].len();
        let mut out: Vec<Value<'a>> = Vec::new();
        for x in all.iter() {
            let s = str_of(x);
            let comps: Vec<&str> = s.split('/').filter(|x| !x.is_empty()).collect();
            if comps.len() >= skip && glob_match(rest, &comps[skip..]) {
                out.push(x.clone());
            }
        }
        ok(mk(out))
    }

    fn fs_temp(&mut self, c: Cap, dir: bool, prefix: &str) -> Value<'a> {
        if prefix.contains('/') || prefix == "." || prefix == ".." {
            return fs_err("FsOther", prefix, Some("a temporary name prefix cannot contain `/`".into()));
        }
        for _ in 0..16 {
            let name = temp_name(prefix);
            let (shown, target) = match c {
                Cap::FsAt { .. } => (name.clone(), self.fs_target(c, &name)),
                _ => {
                    let full = std::env::temp_dir().join(&name);
                    (full.display().to_string(), Ok(Target::Real(full)))
                }
            };
            let t = match target {
                Ok(t) => t,
                Err(e) => return e,
            };
            let made = match t {
                Target::Real(pb) => {
                    let r = if dir { std::fs::create_dir(&pb) } else { std::fs::OpenOptions::new().write(true).create_new(true).open(&pb).map(|_| ()) };
                    match r {
                        Ok(()) => Ok(()),
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(e) => Err(io_fs(&shown, &e)),
                    }
                }
                Target::Fake(s, k) => {
                    let st = &mut self.std.stores[s];
                    if st.files.contains_key(&k) || st.dirs.contains(&k) {
                        continue;
                    }
                    if dir {
                        st.dirs.insert(k);
                    } else {
                        st.files.insert(k, Vec::new());
                    }
                    Ok(())
                }
            };
            if let Err(e) = made {
                return e;
            }
            if !dir {
                return ok(string(shown));
            }
            let sub = match self.fs_op("fs_under", c, &string(shown.clone()), &Value::Unit, Span::default()) {
                Ok(v) => v,
                Err(_) => return fs_err("FsOther", &shown, Some("internal error: temp_dir".into())),
            };
            return ok(rec("TempDir", vec![("path", string(shown)), ("fs", sub)]));
        }
        fs_err("FsExists", prefix, None)
    }
}

fn walk_real(dir: &FsPath, shown: &str, out: &mut Vec<String>) -> std::io::Result<()> {
    let mut names: Vec<String> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for n in names {
        let child = dir.join(&n);
        let s = under_dir(shown, &n);
        out.push(s.clone());
        if std::fs::symlink_metadata(&child).map(|m| m.is_dir()).unwrap_or(false) {
            walk_real(&child, &s, out)?;
        }
    }
    Ok(())
}

fn remove_all_real(p: &FsPath) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(p)?;
    if md.is_dir() {
        for e in std::fs::read_dir(p)? {
            remove_all_real(&e?.path())?;
        }
        std::fs::remove_dir(p)
    } else {
        std::fs::remove_file(p)
    }
}

fn create_dir_all_real(p: &FsPath) -> std::io::Result<()> {
    if p.as_os_str().is_empty() {
        return Ok(());
    }
    match std::fs::create_dir(p) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) if p.is_dir() => return Ok(()),
        Err(e) => return Err(e),
    }
    if let Some(par) = p.parent() {
        create_dir_all_real(par)?;
    }
    match std::fs::create_dir(p) {
        Ok(()) => Ok(()),
        Err(_) if p.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

fn data_of(m: &str, a1: &Value) -> Vec<u8> {
    if m.ends_with("_bytes") {
        super::bytescall::bytes_of(a1)
    } else {
        str_of(a1).as_bytes().to_vec()
    }
}

/// `read_lines`: the file's text split like `String.lines` (`\n` or `\r\n`, no final empty line).
fn lines_of<'a>(p: &str, b: &[u8]) -> Value<'a> {
    match std::str::from_utf8(b) {
        Ok(t) => ok(mk(t.lines().map(|l| string(l.to_string())).collect())),
        Err(_) => fs_err("FsOther", p, Some("stream did not contain valid UTF-8".into())),
    }
}

fn real_op<'a>(m: &str, p: &str, pb: &FsPath, a1: &Value<'a>, t2: Option<Target>) -> Value<'a> {
    use std::io::Write as _;
    let unit = |r: std::io::Result<()>| match r {
        Ok(()) => ok(Value::Unit),
        Err(e) => io_fs(p, &e),
    };
    match m {
        "read_text" | "fs_read_text" => match std::fs::read_to_string(pb) {
            Ok(s) => ok(string(s)),
            Err(e) => err(io_error(format!("{p}: {e}"))),
        },
        "fs_read_bytes" => match std::fs::read(pb) {
            Ok(b) => ok(super::bytescall::mk_bytes(&b)),
            Err(e) => io_fs(p, &e),
        },
        "fs_read_lines" => match std::fs::read(pb) {
            Ok(b) => lines_of(p, &b),
            Err(e) => io_fs(p, &e),
        },
        "fs_exists" => Value::Bool(pb.exists()),
        "fs_list_dir" => match std::fs::read_dir(pb) {
            Ok(rd) => {
                let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                ok(mk(names.into_iter().map(string).collect()))
            }
            Err(e) => io_fs(p, &e),
        },
        "fs_walk" => {
            let mut out = Vec::new();
            match walk_real(pb, p, &mut out) {
                Ok(()) => ok(mk(out.into_iter().map(string).collect())),
                Err(e) => io_fs(p, &e),
            }
        }
        "fs_metadata" => match std::fs::metadata(pb) {
            Ok(md) => ok(file_info(md.len() as i64, md.is_dir(), mtime_ms(&md))),
            Err(e) => io_fs(p, &e),
        },
        "fs_write_text" | "fs_write_bytes" => unit(std::fs::write(pb, data_of(m, a1))),
        "fs_append_text" | "fs_append_bytes" => unit(std::fs::OpenOptions::new().append(true).create(true).open(pb).and_then(|mut f| f.write_all(&data_of(m, a1)))),
        "fs_create_dir" => unit(std::fs::create_dir(pb)),
        "fs_create_dir_all" => unit(create_dir_all_real(pb)),
        "fs_remove_file" => unit(std::fs::remove_file(pb)),
        "fs_remove_dir" => unit(std::fs::remove_dir(pb)),
        "fs_remove_all" => unit(remove_all_real(pb)),
        "fs_rename" | "fs_copy" => match t2 {
            Some(Target::Real(to)) => {
                if m == "fs_rename" {
                    unit(std::fs::rename(pb, &to))
                } else {
                    match std::fs::read(pb) {
                        Ok(b) => match std::fs::write(&to, b) {
                            Ok(()) => ok(Value::Unit),
                            Err(e) => io_fs(&str_of(a1), &e),
                        },
                        Err(e) => io_fs(p, &e),
                    }
                }
            }
            _ => fs_err("FsOther", p, Some("internal error: rename".into())),
        },
        _ => fs_err("FsOther", p, Some(format!("internal error: {m}"))),
    }
}

fn fake_op<'a>(st: &mut Store, m: &str, p: &str, k: String, a1: &Value<'a>, t2: Option<Target>) -> Value<'a> {
    let parent_ok = |st: &Store, k: &str| k.rsplit_once('/').is_none_or(|(par, _)| st.dirs.contains(par));
    let is_dir = |st: &Store, k: &str| k.is_empty() || st.dirs.contains(k);
    let children = |st: &Store, k: &str| -> Vec<String> {
        let pre = if k.is_empty() { String::new() } else { format!("{k}/") };
        let names: BTreeSet<String> = st.files.keys().chain(st.dirs.iter()).filter_map(|x| x.strip_prefix(&pre)).filter(|r| !r.is_empty() && !r.contains('/')).map(String::from).collect();
        names.into_iter().collect()
    };
    let unit = || ok(Value::Unit);
    match m {
        "read_text" | "fs_read_text" => match st.files.get(&k) {
            Some(b) => ok(string(String::from_utf8_lossy(b).into_owned())),
            None => err(io_error(format!("{p}: not found"))),
        },
        "fs_read_lines" => match st.files.get(&k) {
            Some(b) => lines_of(p, b),
            None if is_dir(st, &k) => fs_err("FsOther", p, Some("is a directory".into())),
            None => fs_err("FsNotFound", p, None),
        },
        "fs_read_bytes" => match st.files.get(&k) {
            Some(b) => ok(super::bytescall::mk_bytes(b)),
            None if is_dir(st, &k) => fs_err("FsOther", p, Some("is a directory".into())),
            None => fs_err("FsNotFound", p, None),
        },
        "fs_exists" => Value::Bool(st.files.contains_key(&k) || is_dir(st, &k)),
        "fs_list_dir" => {
            if !is_dir(st, &k) {
                fs_err("FsNotFound", p, None)
            } else {
                ok(mk(children(st, &k).into_iter().map(string).collect()))
            }
        }
        "fs_walk" => {
            if !is_dir(st, &k) {
                return fs_err("FsNotFound", p, None);
            }
            let mut out = Vec::new();
            let mut stack = vec![(k.clone(), p.to_string())];
            // depth first, children sorted, like the real walk
            fn go(st: &Store, k: &str, shown: &str, out: &mut Vec<String>, children: &dyn Fn(&Store, &str) -> Vec<String>) {
                for n in children(st, k) {
                    let ck = if k.is_empty() { n.clone() } else { format!("{k}/{n}") };
                    let s = under_dir(shown, &n);
                    out.push(s.clone());
                    if st.dirs.contains(&ck) {
                        go(st, &ck, &s, out, children);
                    }
                }
            }
            if let Some((k0, s0)) = stack.pop() {
                go(st, &k0, &s0, &mut out, &children);
            }
            ok(mk(out.into_iter().map(string).collect()))
        }
        "fs_metadata" => match st.files.get(&k) {
            Some(b) => ok(file_info(b.len() as i64, false, 0)),
            None if is_dir(st, &k) => ok(file_info(0, true, 0)),
            None => fs_err("FsNotFound", p, None),
        },
        "fs_write_text" | "fs_append_text" | "fs_write_bytes" | "fs_append_bytes" => {
            if !parent_ok(st, &k) {
                fs_err("FsNotFound", p, None)
            } else if is_dir(st, &k) {
                fs_err("FsOther", p, Some("is a directory".into()))
            } else {
                let f = st.files.entry(k).or_default();
                if m.starts_with("fs_write") {
                    f.clear();
                }
                f.extend_from_slice(&data_of(m, a1));
                unit()
            }
        }
        "fs_create_dir" => {
            if st.files.contains_key(&k) || is_dir(st, &k) {
                fs_err("FsExists", p, None)
            } else if !parent_ok(st, &k) {
                fs_err("FsNotFound", p, None)
            } else {
                st.dirs.insert(k);
                unit()
            }
        }
        "fs_create_dir_all" => {
            let mut acc = String::new();
            for part in k.split('/').filter(|x| !x.is_empty()) {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(part);
                if st.files.contains_key(&acc) {
                    return fs_err("FsExists", p, None);
                }
                st.dirs.insert(acc.clone());
            }
            unit()
        }
        "fs_remove_file" => match st.files.remove(&k) {
            Some(_) => unit(),
            None if is_dir(st, &k) => fs_err("FsOther", p, Some("is a directory".into())),
            None => fs_err("FsNotFound", p, None),
        },
        "fs_remove_dir" => {
            if !st.dirs.contains(&k) {
                if st.files.contains_key(&k) {
                    fs_err("FsOther", p, Some("not a directory".into()))
                } else {
                    fs_err("FsNotFound", p, None)
                }
            } else if !children(st, &k).is_empty() {
                fs_err("FsOther", p, Some("directory not empty".into()))
            } else {
                st.dirs.remove(&k);
                unit()
            }
        }
        "fs_remove_all" => {
            if st.files.remove(&k).is_some() {
                return unit();
            }
            if !st.dirs.contains(&k) {
                return fs_err("FsNotFound", p, None);
            }
            let pre = format!("{k}/");
            st.files.retain(|x, _| !x.starts_with(&pre));
            st.dirs.retain(|x| !x.starts_with(&pre) && *x != k);
            unit()
        }
        "fs_rename" | "fs_copy" => match t2 {
            Some(Target::Fake(_, to)) => {
                if !parent_ok(st, &to) {
                    fs_err("FsNotFound", &str_of(a1), None)
                } else {
                    let b = if m == "fs_rename" { st.files.remove(&k) } else { st.files.get(&k).cloned() };
                    match b {
                        Some(b) => {
                            st.files.insert(to, b);
                            unit()
                        }
                        None => fs_err("FsNotFound", p, None),
                    }
                }
            }
            _ => fs_err("FsOther", p, Some("internal error: rename".into())),
        },
        _ => fs_err("FsOther", p, Some(format!("internal error: {m}"))),
    }
}
