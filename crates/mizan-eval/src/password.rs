//! The memory-filling loop of Argon2id for the interpreter: what `pw_fill` in `std.password`
//! does (RFC 9106, 3.2 to 3.4). Native builds compile the Mizan version; the interpreter would
//! take a minute a hash over it, so it runs this one. `tests/password.rs` in `mizan-cli`
//! requires the same bytes from both.

use super::Value;

type Block = [u64; 128];

fn mix(v: &mut Block, [a, b, c, d]: [usize; 4]) {
    let f = |x: u64, y: u64| x.wrapping_add(y).wrapping_add((x & 0xffff_ffff).wrapping_mul(y & 0xffff_ffff).wrapping_mul(2));
    v[a] = f(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = f(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = f(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = f(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

fn permute(z: &mut Block, base: usize, s: usize) {
    let at: [usize; 16] = std::array::from_fn(|i| base + (i / 2) * s + i % 2);
    for q in [[0, 4, 8, 12], [1, 5, 9, 13], [2, 6, 10, 14], [3, 7, 11, 15], [0, 5, 10, 15], [1, 6, 11, 12], [2, 7, 8, 13], [3, 4, 9, 14]] {
        mix(z, q.map(|i| at[i]));
    }
}

fn compress(x: &Block, y: &Block) -> Block {
    let r: Block = std::array::from_fn(|i| x[i] ^ y[i]);
    let mut z = r;
    (0..8).for_each(|i| permute(&mut z, 16 * i, 2));
    (0..8).for_each(|i| permute(&mut z, 2 * i, 16));
    std::array::from_fn(|i| z[i] ^ r[i])
}

fn fill(b: &mut [Block], passes: usize, lanes: usize) {
    let columns = b.len() / lanes;
    let segment = columns / 4;
    let zero = [0u64; 128];
    for pass in 0..passes {
        for slice in 0..4 {
            for lane in 0..lanes {
                let independent = pass == 0 && slice < 2;
                let (mut input, mut addresses) = (zero, zero);
                if independent {
                    input[..6].copy_from_slice(&[pass as u64, lane as u64, slice as u64, b.len() as u64, passes as u64, 2]);
                }
                for index in 0..segment {
                    if independent && index % 128 == 0 {
                        input[6] += 1;
                        addresses = compress(&zero, &compress(&zero, &input));
                    }
                    if pass == 0 && slice == 0 && index < 2 {
                        continue;
                    }
                    let column = slice * segment + index;
                    let current = lane * columns + column;
                    let previous = if column == 0 { current + columns - 1 } else { current - 1 };
                    let random = if independent { addresses[index % 128] } else { b[previous][0] };
                    let other = if pass == 0 && slice == 0 { lane } else { (random >> 32) as usize % lanes };
                    let done = if pass == 0 { slice * segment } else { columns - segment };
                    let area = if other == lane { done + index - 1 } else if index == 0 { done - 1 } else { done };
                    let low = random & 0xffff_ffff;
                    let back = (area as u64 * (low.wrapping_mul(low) >> 32)) >> 32;
                    let start = if pass == 0 || slice == 3 { 0 } else { (slice + 1) * segment };
                    let reference = other * columns + (start + area - 1 - back as usize) % columns;
                    let mut next = compress(&b[previous], &b[reference]);
                    if pass > 0 {
                        next.iter_mut().zip(&b[current]).for_each(|(n, old)| *n ^= old);
                    }
                    b[current] = next;
                }
            }
        }
    }
}

/// `pw_fill` on a `List[Int]` of whole blocks. `false` when the list or a count is not what
/// `std.password` passes.
pub(crate) fn fill_list(words: &mut [Value<'_>], passes: i64, lanes: i64) -> bool {
    let (Ok(passes), Ok(lanes)) = (usize::try_from(passes), usize::try_from(lanes)) else { return false };
    if lanes == 0 || !words.len().is_multiple_of(128) || !(words.len() / 128).is_multiple_of(4 * lanes) || words.len() / 128 < 8 * lanes {
        return false;
    }
    let mut blocks = vec![[0u64; 128]; words.len() / 128];
    for (w, v) in blocks.as_flattened_mut().iter_mut().zip(words.iter()) {
        let Value::Int(x) = v else { return false };
        *w = *x as u64;
    }
    fill(&mut blocks, passes, lanes);
    for (w, v) in blocks.as_flattened().iter().zip(words.iter_mut()) {
        *v = Value::Int(*w as i64);
    }
    true
}
