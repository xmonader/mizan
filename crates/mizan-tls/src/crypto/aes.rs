//! AES-128 and AES-256 block encryption (FIPS 197) and AES-GCM (NIST SP 800-38D).
//!
//! With AES-NI (detected at run time on x86-64) the rounds use the CPU instructions. Without it,
//! the software rounds look the S-box up by scanning the whole table for every byte, so the
//! memory access pattern does not depend on the key or data (slow, but constant time). GHASH
//! is computed bit by bit with masks, also constant time.
use super::ct;
use std::sync::OnceLock;

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        p ^= a & 0u8.wrapping_sub(b & 1);
        let hi = a >> 7;
        a = (a << 1) ^ (0x1b & 0u8.wrapping_sub(hi));
        b >>= 1;
    }
    p
}

fn sbox_table() -> &'static [u8; 256] {
    static T: OnceLock<[u8; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u8; 256];
        for (x, slot) in t.iter_mut().enumerate() {
            // x^254 is the multiplicative inverse in GF(2^8) (0 maps to 0).
            let x = x as u8;
            let mut inv = 1u8;
            for _ in 0..254 {
                inv = gf_mul(inv, x);
            }
            let s = inv ^ inv.rotate_left(1) ^ inv.rotate_left(2) ^ inv.rotate_left(3) ^ inv.rotate_left(4) ^ 0x63;
            *slot = s;
        }
        t
    })
}

/// S-box lookup that touches every table entry.
#[inline]
fn sub(t: &[u8; 256], x: u8) -> u8 {
    let mut r = 0u8;
    for (i, v) in t.iter().enumerate() {
        r |= v & ct::mask_eq_u8(i as u8, x);
    }
    r
}

#[derive(Clone)]
pub struct Aes {
    rk: Vec<[u8; 16]>,
    ni: bool,
}

impl Aes {
    /// A 16- or 32-byte key.
    pub fn new(key: &[u8]) -> Aes {
        let nk = key.len() / 4;
        assert!(nk == 4 || nk == 8, "AES key must be 16 or 32 bytes");
        let nr = nk + 6;
        let t = sbox_table();
        let mut w: Vec<[u8; 4]> = key.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
        let mut rcon = 1u8;
        for i in nk..4 * (nr + 1) {
            let mut tmp = w[i - 1];
            if i % nk == 0 {
                tmp = [sub(t, tmp[1]) ^ rcon, sub(t, tmp[2]), sub(t, tmp[3]), sub(t, tmp[0])];
                rcon = gf_mul(rcon, 2);
            } else if nk > 6 && i % nk == 4 {
                tmp = [sub(t, tmp[0]), sub(t, tmp[1]), sub(t, tmp[2]), sub(t, tmp[3])];
            }
            let p = w[i - nk];
            w.push([p[0] ^ tmp[0], p[1] ^ tmp[1], p[2] ^ tmp[2], p[3] ^ tmp[3]]);
        }
        let rk = w
            .chunks(4)
            .map(|c| {
                let mut b = [0u8; 16];
                for (j, word) in c.iter().enumerate() {
                    b[4 * j..4 * j + 4].copy_from_slice(word);
                }
                b
            })
            .collect();
        Aes { rk, ni: has_aesni() }
    }

    /// The same cipher with the AES instructions turned off (to test the software rounds).
    pub fn software(mut self) -> Aes {
        self.ni = false;
        self
    }

    /// Encrypt one block in place.
    pub fn encrypt(&self, block: &mut [u8; 16]) {
        #[cfg(target_arch = "x86_64")]
        if self.ni {
            // SAFETY: `has_aesni` checked that the CPU supports the instructions.
            unsafe { ni::encrypt(&self.rk, block) };
            return;
        }
        self.encrypt_soft(block);
    }

    fn encrypt_soft(&self, s: &mut [u8; 16]) {
        let t = sbox_table();
        let nr = self.rk.len() - 1;
        xor16(s, &self.rk[0]);
        for r in 1..=nr {
            for b in s.iter_mut() {
                *b = sub(t, *b);
            }
            // ShiftRows: byte (row i, column c) sits at 4c + i.
            let o = *s;
            for c in 0..4 {
                for i in 0..4 {
                    s[4 * c + i] = o[4 * ((c + i) % 4) + i];
                }
            }
            if r != nr {
                for c in 0..4 {
                    let a = [s[4 * c], s[4 * c + 1], s[4 * c + 2], s[4 * c + 3]];
                    let x = |v: u8| (v << 1) ^ (0x1b & 0u8.wrapping_sub(v >> 7));
                    s[4 * c] = x(a[0]) ^ x(a[1]) ^ a[1] ^ a[2] ^ a[3];
                    s[4 * c + 1] = a[0] ^ x(a[1]) ^ x(a[2]) ^ a[2] ^ a[3];
                    s[4 * c + 2] = a[0] ^ a[1] ^ x(a[2]) ^ x(a[3]) ^ a[3];
                    s[4 * c + 3] = x(a[0]) ^ a[0] ^ a[1] ^ a[2] ^ x(a[3]);
                }
            }
            xor16(s, &self.rk[r]);
        }
    }
}

impl Drop for Aes {
    fn drop(&mut self) {
        for k in self.rk.iter_mut() {
            ct::wipe(k);
        }
    }
}

fn xor16(a: &mut [u8; 16], b: &[u8; 16]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x ^= y;
    }
}

/// Whether the AES instructions are available (and not disabled with `MIZAN_TLS_NO_AESNI=1`,
/// which the tests use to exercise the software path).
pub fn has_aesni() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        static NI: OnceLock<bool> = OnceLock::new();
        *NI.get_or_init(|| std::env::var("MIZAN_TLS_NO_AESNI").map_or(true, |v| v != "1") && std::arch::is_x86_feature_detected!("aes") && std::arch::is_x86_feature_detected!("sse2"))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

#[cfg(target_arch = "x86_64")]
mod ni {
    use std::arch::x86_64::*;

    #[target_feature(enable = "aes,sse2")]
    pub unsafe fn encrypt(rk: &[[u8; 16]], block: &mut [u8; 16]) {
        let nr = rk.len() - 1;
        let mut x = _mm_loadu_si128(block.as_ptr() as *const __m128i);
        x = _mm_xor_si128(x, _mm_loadu_si128(rk[0].as_ptr() as *const __m128i));
        for k in &rk[1..nr] {
            x = _mm_aesenc_si128(x, _mm_loadu_si128(k.as_ptr() as *const __m128i));
        }
        x = _mm_aesenclast_si128(x, _mm_loadu_si128(rk[nr].as_ptr() as *const __m128i));
        _mm_storeu_si128(block.as_mut_ptr() as *mut __m128i, x);
    }
}

/// Multiplication in GF(2^128) with the GCM bit order, in constant time.
fn gmul(x: u128, h: u128) -> u128 {
    const R: u128 = 0xe1 << 120;
    let mut z = 0u128;
    let mut v = h;
    let mut x = x;
    for _ in 0..128 {
        let bit = x >> 127;
        z ^= v & 0u128.wrapping_sub(bit);
        x <<= 1;
        let lsb = v & 1;
        v = (v >> 1) ^ (R & 0u128.wrapping_sub(lsb));
    }
    z
}

fn ghash_blocks(y: &mut u128, h: u128, data: &[u8]) {
    for c in data.chunks(16) {
        let mut b = [0u8; 16];
        b[..c.len()].copy_from_slice(c);
        *y = gmul(*y ^ u128::from_be_bytes(b), h);
    }
}

#[derive(Clone)]
pub struct AesGcm {
    aes: Aes,
    h: u128,
}

impl AesGcm {
    pub fn new(key: &[u8]) -> AesGcm {
        AesGcm::with(Aes::new(key))
    }

    pub fn with(aes: Aes) -> AesGcm {
        let mut h = [0u8; 16];
        aes.encrypt(&mut h);
        AesGcm { aes, h: u128::from_be_bytes(h) }
    }

    fn ctr(&self, nonce: &[u8; 12], data: &mut [u8]) {
        let mut ctr = 2u32;
        for chunk in data.chunks_mut(16) {
            let mut b = [0u8; 16];
            b[..12].copy_from_slice(nonce);
            b[12..].copy_from_slice(&ctr.to_be_bytes());
            self.aes.encrypt(&mut b);
            for (x, k) in chunk.iter_mut().zip(b.iter()) {
                *x ^= k;
            }
            ctr = ctr.wrapping_add(1);
        }
    }

    fn tag(&self, nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> [u8; 16] {
        let mut y = 0u128;
        ghash_blocks(&mut y, self.h, aad);
        ghash_blocks(&mut y, self.h, ct);
        let lens = (((aad.len() as u128) * 8) << 64) | ((ct.len() as u128) * 8);
        y = gmul(y ^ lens, self.h);
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(nonce);
        j0[15] = 1;
        self.aes.encrypt(&mut j0);
        (y ^ u128::from_be_bytes(j0)).to_be_bytes()
    }

    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let mut out = plaintext.to_vec();
        self.ctr(nonce, &mut out);
        let t = self.tag(nonce, aad, &out);
        out.extend_from_slice(&t);
        out
    }

    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        if sealed.len() < 16 {
            return None;
        }
        let (c, t) = sealed.split_at(sealed.len() - 16);
        let want = self.tag(nonce, aad, c);
        if !ct::eq(&want, t) {
            return None;
        }
        let mut out = c.to_vec();
        self.ctr(nonce, &mut out);
        Some(out)
    }
}
