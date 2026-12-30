//! Match exhaustiveness and reachability, using the usefulness algorithm of
//! Maranget ("Warnings for pattern matching", 2007). Integer and string literals are
//! constructors of an infinite type, so a match on them needs a wildcard to be exhaustive.

#[derive(Clone, Debug, PartialEq)]
pub enum Lit {
    Int(i64),
    /// Inclusive range.
    Range(i64, i64),
    Str(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum SPat {
    Wild,
    /// Constructor of a family (enum name, `Bool`, `Option`, `Result`, `#n` for n-tuples).
    Ctor(String, String, Vec<SPat>),
    Lit(Lit),
    /// `p | q | ...`
    Or(Vec<SPat>),
}

pub trait Ctors {
    /// All constructors of a family with their arities.
    fn ctors(&self, family: &str) -> Vec<(String, usize)>;
}

fn covers(row: &Lit, q: &Lit) -> bool {
    match (row, q) {
        (Lit::Int(a), Lit::Int(b)) => a == b,
        (Lit::Range(lo, hi), Lit::Int(b)) => lo <= b && b <= hi,
        (Lit::Range(lo, hi), Lit::Range(a, b)) => lo <= a && b <= hi,
        (Lit::Int(a), Lit::Range(x, y)) => x == y && a == x,
        (Lit::Str(a), Lit::Str(b)) => a == b,
        _ => false,
    }
}

fn specialize(row: &[SPat], name: &str, arity: usize) -> Option<Vec<SPat>> {
    match &row[0] {
        SPat::Ctor(_, n, args) if n == name => {
            let mut v = args.clone();
            v.extend_from_slice(&row[1..]);
            Some(v)
        }
        SPat::Wild => {
            let mut v = vec![SPat::Wild; arity];
            v.extend_from_slice(&row[1..]);
            Some(v)
        }
        _ => None,
    }
}

/// A row whose first pattern is an or-pattern is one row per alternative.
fn split(row: &[SPat], out: &mut Vec<Vec<SPat>>) {
    match &row[0] {
        SPat::Or(alts) => {
            for a in alts {
                let mut r = vec![a.clone()];
                r.extend_from_slice(&row[1..]);
                split(&r, out);
            }
        }
        _ => out.push(row.to_vec()),
    }
}

/// Is the pattern vector `q` useful with respect to the matrix `rows`, i.e. does it match
/// some value that no row matches?
pub fn useful(rows: &[Vec<SPat>], q: &[SPat], cx: &dyn Ctors) -> bool {
    if q.is_empty() {
        return rows.is_empty();
    }
    if rows.iter().any(|r| matches!(r[0], SPat::Or(_))) {
        let mut flat = Vec::new();
        rows.iter().for_each(|r| split(r, &mut flat));
        return useful(&flat, q, cx);
    }
    match &q[0] {
        SPat::Or(alts) => alts.iter().any(|a| {
            let mut nq = vec![a.clone()];
            nq.extend_from_slice(&q[1..]);
            useful(rows, &nq, cx)
        }),
        SPat::Ctor(_, name, args) => {
            let spec: Vec<Vec<SPat>> = rows.iter().filter_map(|r| specialize(r, name, args.len())).collect();
            let mut nq = args.clone();
            nq.extend_from_slice(&q[1..]);
            useful(&spec, &nq, cx)
        }
        SPat::Lit(l) => {
            let spec: Vec<Vec<SPat>> = rows
                .iter()
                .filter_map(|r| match &r[0] {
                    SPat::Wild => Some(r[1..].to_vec()),
                    SPat::Lit(m) if covers(m, l) => Some(r[1..].to_vec()),
                    _ => None,
                })
                .collect();
            useful(&spec, &q[1..], cx)
        }
        SPat::Wild => {
            let family = rows.iter().find_map(|r| match &r[0] {
                SPat::Ctor(f, _, _) => Some(f.clone()),
                _ => None,
            });
            if let Some(fam) = family {
                let all = cx.ctors(&fam);
                let complete = !all.is_empty()
                    && all.iter().all(|(n, _)| rows.iter().any(|r| matches!(&r[0], SPat::Ctor(_, m, _) if m == n)));
                if complete {
                    return all.iter().any(|(n, ar)| {
                        let spec: Vec<Vec<SPat>> = rows.iter().filter_map(|r| specialize(r, n, *ar)).collect();
                        let mut nq = vec![SPat::Wild; *ar];
                        nq.extend_from_slice(&q[1..]);
                        useful(&spec, &nq, cx)
                    });
                }
            }
            let default: Vec<Vec<SPat>> =
                rows.iter().filter(|r| matches!(r[0], SPat::Wild)).map(|r| r[1..].to_vec()).collect();
            useful(&default, &q[1..], cx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct C;
    impl Ctors for C {
        fn ctors(&self, f: &str) -> Vec<(String, usize)> {
            match f {
                "Bool" => vec![("true".into(), 0), ("false".into(), 0)],
                "Option" => vec![("Some".into(), 1), ("None".into(), 0)],
                _ => vec![],
            }
        }
    }
    fn c(f: &str, n: &str, a: Vec<SPat>) -> SPat {
        SPat::Ctor(f.into(), n.into(), a)
    }

    #[test]
    fn option_of_bool() {
        let t = c("Bool", "true", vec![]);
        let f = c("Bool", "false", vec![]);
        let rows = vec![vec![c("Option", "Some", vec![t.clone()])], vec![c("Option", "None", vec![])]];
        assert!(useful(&rows, &[SPat::Wild], &C), "Some(false) is missing");
        let mut rows2 = rows.clone();
        rows2.push(vec![c("Option", "Some", vec![f])]);
        assert!(!useful(&rows2, &[SPat::Wild], &C));
        assert!(!useful(&rows2, &[c("Option", "Some", vec![t])], &C), "redundant arm");
    }

    #[test]
    fn literals_need_wildcard() {
        let rows = vec![vec![SPat::Lit(Lit::Int(0))], vec![SPat::Lit(Lit::Range(1, 9))]];
        assert!(useful(&rows, &[SPat::Wild], &C));
        assert!(!useful(&rows, &[SPat::Lit(Lit::Int(5))], &C));
        assert!(useful(&rows, &[SPat::Lit(Lit::Int(10))], &C));
    }
}
