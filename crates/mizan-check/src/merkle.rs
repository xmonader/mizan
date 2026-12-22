//! An append-only Merkle tree log with RFC 6962 hashing: leaf hash `SHA-256(0x00 || data)`,
//! interior node `SHA-256(0x01 || left || right)`, the empty tree `SHA-256("")`. Inclusion
//! proofs (audit paths) and consistency proofs follow RFC 6962 section 2.1; verification follows
//! the algorithms of RFC 9162 sections 2.1.3.2 and 2.1.4.2.
use crate::sha256::digest;

pub type Hash = [u8; 32];

pub fn leaf_hash(data: &[u8]) -> Hash {
    let mut b = vec![0u8];
    b.extend_from_slice(data);
    digest(&b)
}

pub fn node_hash(l: &Hash, r: &Hash) -> Hash {
    let mut b = vec![1u8];
    b.extend_from_slice(l);
    b.extend_from_slice(r);
    digest(&b)
}

/// The largest power of two strictly less than `n` (n >= 2).
fn split(n: usize) -> usize {
    let mut k = 1;
    while k << 1 < n {
        k <<= 1;
    }
    k
}

/// Merkle tree hash of the leaf hashes `leaves`.
pub fn root(leaves: &[Hash]) -> Hash {
    match leaves.len() {
        0 => digest(b""),
        1 => leaves[0],
        n => {
            let k = split(n);
            node_hash(&root(&leaves[..k]), &root(&leaves[k..]))
        }
    }
}

/// Audit path of leaf `m` in the tree of `leaves`.
pub fn inclusion_proof(m: usize, leaves: &[Hash]) -> Vec<Hash> {
    let n = leaves.len();
    if n <= 1 {
        return Vec::new();
    }
    let k = split(n);
    if m < k {
        let mut p = inclusion_proof(m, &leaves[..k]);
        p.push(root(&leaves[k..]));
        p
    } else {
        let mut p = inclusion_proof(m - k, &leaves[k..]);
        p.push(root(&leaves[..k]));
        p
    }
}

fn subproof(m: usize, leaves: &[Hash], complete: bool) -> Vec<Hash> {
    let n = leaves.len();
    if m == n {
        return if complete { Vec::new() } else { vec![root(leaves)] };
    }
    let k = split(n);
    if m <= k {
        let mut p = subproof(m, &leaves[..k], complete);
        p.push(root(&leaves[k..]));
        p
    } else {
        let mut p = subproof(m - k, &leaves[k..], false);
        p.push(root(&leaves[..k]));
        p
    }
}

/// Consistency proof between the first `m` leaves and all of `leaves`.
pub fn consistency_proof(m: usize, leaves: &[Hash]) -> Vec<Hash> {
    if m == 0 || m >= leaves.len() {
        return Vec::new();
    }
    subproof(m, leaves, true)
}

/// Whether `proof` shows leaf `index` with hash `leaf` is in the tree of `size` with `root`.
pub fn verify_inclusion(index: usize, size: usize, leaf: &Hash, proof: &[Hash], root: &Hash) -> bool {
    if index >= size {
        return false;
    }
    let (mut fnode, mut snode) = (index, size - 1);
    let mut r = *leaf;
    for p in proof {
        if snode == 0 {
            return false;
        }
        if fnode & 1 == 1 || fnode == snode {
            r = node_hash(p, &r);
            if fnode & 1 == 0 {
                while fnode & 1 == 0 && fnode != 0 {
                    fnode >>= 1;
                    snode >>= 1;
                }
            }
        } else {
            r = node_hash(&r, p);
        }
        fnode >>= 1;
        snode >>= 1;
    }
    snode == 0 && r == *root
}

/// Whether `proof` shows the tree (`size1`, `root1`) is a prefix of (`size2`, `root2`).
pub fn verify_consistency(size1: usize, size2: usize, root1: &Hash, root2: &Hash, proof: &[Hash]) -> bool {
    if size1 > size2 {
        return false;
    }
    if size1 == size2 {
        return proof.is_empty() && root1 == root2;
    }
    if size1 == 0 {
        return proof.is_empty();
    }
    let mut path: Vec<Hash> = proof.to_vec();
    if size1.is_power_of_two() {
        path.insert(0, *root1);
    }
    if path.is_empty() {
        return false;
    }
    let (mut fnode, mut snode) = (size1 - 1, size2 - 1);
    while fnode & 1 == 1 {
        fnode >>= 1;
        snode >>= 1;
    }
    let (mut fr, mut sr) = (path[0], path[0]);
    for c in &path[1..] {
        if snode == 0 {
            return false;
        }
        if fnode & 1 == 1 || fnode == snode {
            fr = node_hash(c, &fr);
            sr = node_hash(c, &sr);
            if fnode & 1 == 0 {
                while fnode & 1 == 0 && fnode != 0 {
                    fnode >>= 1;
                    snode >>= 1;
                }
            }
        } else {
            sr = node_hash(&sr, c);
        }
        fnode >>= 1;
        snode >>= 1;
    }
    snode == 0 && fr == *root1 && sr == *root2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256::hex;

    fn leaves(n: usize) -> Vec<Hash> {
        (0..n).map(|i| leaf_hash(format!("leaf {i}").as_bytes())).collect()
    }

    #[test]
    fn known_roots() {
        assert_eq!(hex(&root(&[])), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        // RFC 6962 test vector: the empty leaf.
        assert_eq!(hex(&leaf_hash(b"")), "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d");
    }

    #[test]
    fn inclusion_all_sizes() {
        for n in 1..=17 {
            let ls = leaves(n);
            let r = root(&ls);
            for m in 0..n {
                let p = inclusion_proof(m, &ls);
                assert!(verify_inclusion(m, n, &ls[m], &p, &r), "n={n} m={m}");
                assert!(!verify_inclusion(m, n, &leaf_hash(b"other"), &p, &r));
                if n > 1 {
                    assert!(!verify_inclusion((m + 1) % n, n, &ls[m], &p, &r) || ls[(m + 1) % n] == ls[m]);
                }
            }
        }
    }

    #[test]
    fn consistency_all_sizes() {
        for n in 1..=17 {
            let ls = leaves(n);
            for m in 1..=n {
                let p = consistency_proof(m, &ls);
                assert!(verify_consistency(m, n, &root(&ls[..m]), &root(&ls), &p), "m={m} n={n}");
                if m < n {
                    let mut forked = ls.clone();
                    forked[m - 1] = leaf_hash(b"rewritten");
                    let fp = consistency_proof(m, &forked);
                    assert!(!verify_consistency(m, n, &root(&ls[..m]), &root(&forked), &fp), "fork m={m} n={n}");
                }
            }
        }
    }
}
