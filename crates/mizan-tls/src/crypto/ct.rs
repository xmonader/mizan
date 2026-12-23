//! Constant-time helpers.

/// `a == b` without an early exit on the first difference (lengths are public).
pub fn eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    // Keep the optimiser from turning the loop into an early exit.
    std::hint::black_box(d) == 0
}

/// All ones when `x == y`, else zero.
#[inline]
pub fn mask_eq_u8(x: u8, y: u8) -> u8 {
    let d = u32::from(x ^ y);
    (d.wrapping_sub(1) >> 8) as u8
}

/// All ones when `bit` is 1 (bit must be 0 or 1).
#[inline]
pub fn mask64(bit: u64) -> u64 {
    0u64.wrapping_sub(bit)
}

/// Overwrite a secret buffer (best effort; the compiler may still have copies).
pub fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        // SAFETY: `x` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(x, 0) };
    }
}
