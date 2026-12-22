//! Version requirements for registry dependencies: `^1.2` (and a bare `1.2`), `~1.2.3`,
//! `=1.2.3`, `>=1.2`, `>1.2`, `<2`, `<=1.4`, `*`, and comma-separated conjunctions such as
//! `>=1.2, <1.5`. Versions are `MAJOR.MINOR.PATCH` without pre-release tags.
pub type Version = (u64, u64, u64);

/// A requirement: the versions in every `[lo, hi)` bound pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Req {
    pub text: String,
    bounds: Vec<(Version, Option<Version>)>,
}

const MAX: Version = (u64::MAX, u64::MAX, u64::MAX);

fn partial(s: &str) -> Result<Vec<u64>, String> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return Err(format!("`{s}` is not a version"));
    }
    parts.iter().map(|p| p.parse::<u64>().map_err(|_| format!("`{s}` is not a version (expected numbers such as `1.2.3`)"))).collect()
}

fn fill(p: &[u64]) -> Version {
    (p[0], p.get(1).copied().unwrap_or(0), p.get(2).copied().unwrap_or(0))
}

/// The smallest version above everything matching the partial version `p`.
fn next(p: &[u64]) -> Version {
    match p.len() {
        1 => (p[0] + 1, 0, 0),
        2 => (p[0], p[1] + 1, 0),
        _ => (p[0], p[1], p[2] + 1),
    }
}

fn comparator(c: &str) -> Result<(Version, Option<Version>), String> {
    let c = c.trim();
    if c == "*" {
        return Ok(((0, 0, 0), None));
    }
    let (op, rest) = [">=", "<=", "^", "~", "=", ">", "<"].iter().find_map(|o| c.strip_prefix(o).map(|r| (*o, r.trim()))).unwrap_or(("^", c));
    let p = partial(rest)?;
    let v = fill(&p);
    Ok(match op {
        "^" => {
            let hi = if p[0] > 0 || p.len() == 1 {
                (p[0] + 1, 0, 0)
            } else if p[1] > 0 || p.len() == 2 {
                (0, p[1] + 1, 0)
            } else {
                (0, 0, p[2] + 1)
            };
            (v, Some(hi))
        }
        "~" => (v, Some(if p.len() == 1 { (p[0] + 1, 0, 0) } else { (p[0], p[1] + 1, 0) })),
        "=" => (v, Some(next(&p))),
        ">=" => (v, None),
        ">" => (next(&p), None),
        "<" => ((0, 0, 0), Some(v)),
        _ => ((0, 0, 0), Some(next(&p))),
    })
}

impl Req {
    pub fn parse(text: &str) -> Result<Req, String> {
        if text.trim().is_empty() {
            return Err("an empty version requirement".into());
        }
        let bounds = text.split(',').map(comparator).collect::<Result<Vec<_>, _>>().map_err(|e| format!("version requirement `{text}`: {e}"))?;
        Ok(Req { text: text.trim().to_string(), bounds })
    }

    pub fn matches(&self, v: Version) -> bool {
        self.bounds.iter().all(|(lo, hi)| v >= *lo && v < hi.unwrap_or(MAX))
    }

    /// The text without spaces, as signed and stored in the registry log.
    pub fn canonical(&self) -> String {
        self.text.chars().filter(|c| !c.is_whitespace()).collect()
    }
}

pub fn show(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

#[cfg(test)]
mod tests {
    use super::Req;

    fn m(r: &str, v: (u64, u64, u64)) -> bool {
        Req::parse(r).unwrap().matches(v)
    }

    #[test]
    fn operators() {
        assert!(m("^1.2", (1, 2, 0)) && m("^1.2", (1, 9, 3)) && !m("^1.2", (2, 0, 0)) && !m("^1.2", (1, 1, 9)));
        assert!(m("1.2", (1, 5, 0)) && !m("1.2", (2, 0, 0)));
        assert!(m("^0.3.1", (0, 3, 9)) && !m("^0.3.1", (0, 4, 0)) && !m("^0.0.3", (0, 0, 4)) && m("^0.0.3", (0, 0, 3)));
        assert!(m("^0", (0, 9, 9)) && !m("^0", (1, 0, 0)));
        assert!(m("~1.2.3", (1, 2, 9)) && !m("~1.2.3", (1, 3, 0)) && !m("~1.2.3", (1, 2, 2)) && m("~1", (1, 9, 0)));
        assert!(m("=1.2.3", (1, 2, 3)) && !m("=1.2.3", (1, 2, 4)));
        assert!(m(">=1.2", (1, 2, 0)) && m(">=1.2", (7, 0, 0)) && !m(">=1.2", (1, 1, 0)));
        assert!(m(">1.2", (1, 3, 0)) && !m(">1.2", (1, 2, 5)) && m(">1.2.3", (1, 2, 4)));
        assert!(m("<2", (1, 99, 0)) && !m("<2", (2, 0, 0)) && m("<=1.4", (1, 4, 7)) && !m("<=1.4", (1, 5, 0)));
        assert!(m(">=1.2, <1.5", (1, 4, 9)) && !m(">=1.2, <1.5", (1, 5, 0)) && !m(">=1.2, <1.5", (1, 1, 0)));
        assert!(m("*", (0, 0, 0)));
        assert!(Req::parse("^x").is_err() && Req::parse("").is_err() && Req::parse("1.2.3.4").is_err());
        assert_eq!(Req::parse(">= 1.2, < 1.5").unwrap().canonical(), ">=1.2,<1.5");
    }
}
