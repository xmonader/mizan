//! ChaCha20, Poly1305 and the ChaCha20-Poly1305 AEAD (RFC 8439). All arithmetic, no tables.
use super::ct;

fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

/// One 64-byte ChaCha20 block.
pub fn block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut st = [0u32; 16];
    st[0] = 0x6170_7865;
    st[1] = 0x3320_646e;
    st[2] = 0x7962_2d32;
    st[3] = 0x6b20_6574;
    for i in 0..8 {
        st[4 + i] = u32::from_le_bytes([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
    }
    st[12] = counter;
    for i in 0..3 {
        st[13 + i] = u32::from_le_bytes([nonce[4 * i], nonce[4 * i + 1], nonce[4 * i + 2], nonce[4 * i + 3]]);
    }
    let mut w = st;
    for _ in 0..10 {
        qr(&mut w, 0, 4, 8, 12);
        qr(&mut w, 1, 5, 9, 13);
        qr(&mut w, 2, 6, 10, 14);
        qr(&mut w, 3, 7, 11, 15);
        qr(&mut w, 0, 5, 10, 15);
        qr(&mut w, 1, 6, 11, 12);
        qr(&mut w, 2, 7, 8, 13);
        qr(&mut w, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&w[i].wrapping_add(st[i]).to_le_bytes());
    }
    out
}

/// XOR `data` with the key stream starting at block `counter`.
pub fn xor(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    let mut ctr = counter;
    for chunk in data.chunks_mut(64) {
        let ks = block(key, ctr, nonce);
        for (x, k) in chunk.iter_mut().zip(ks.iter()) {
            *x ^= k;
        }
        ctr = ctr.wrapping_add(1);
    }
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Poly1305 over `msg` with a one-time 32-byte key (26-bit limbs).
pub fn poly1305(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let r0 = u64::from(le32(&key[0..]) & 0x3ff_ffff);
    let r1 = u64::from((le32(&key[3..]) >> 2) & 0x3ff_ff03);
    let r2 = u64::from((le32(&key[6..]) >> 4) & 0x3ff_c0ff);
    let r3 = u64::from((le32(&key[9..]) >> 6) & 0x3f0_3fff);
    let r4 = u64::from((le32(&key[12..]) >> 8) & 0x00f_ffff);
    let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for chunk in msg.chunks(16) {
        let mut b = [0u8; 17];
        b[..chunk.len()].copy_from_slice(chunk);
        b[chunk.len()] = 1;
        let hibit = u64::from(b[16]) << 24;
        h0 += u64::from(le32(&b[0..]) & 0x3ff_ffff);
        h1 += u64::from((le32(&b[3..]) >> 2) & 0x3ff_ffff);
        h2 += u64::from((le32(&b[6..]) >> 4) & 0x3ff_ffff);
        h3 += u64::from((le32(&b[9..]) >> 6) & 0x3ff_ffff);
        h4 += u64::from(le32(&b[12..]) >> 8) | hibit;
        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let mut d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let mut d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let mut d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let mut d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;
        let mut c = d0 >> 26;
        h0 = d0 & 0x3ff_ffff;
        d1 += c;
        c = d1 >> 26;
        h1 = d1 & 0x3ff_ffff;
        d2 += c;
        c = d2 >> 26;
        h2 = d2 & 0x3ff_ffff;
        d3 += c;
        c = d3 >> 26;
        h3 = d3 & 0x3ff_ffff;
        d4 += c;
        c = d4 >> 26;
        h4 = d4 & 0x3ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x3ff_ffff;
        h1 += c;
    }
    // Full carry, then h mod 2^130 - 5 by a constant-time conditional subtraction.
    let mut c = h1 >> 26;
    h1 &= 0x3ff_ffff;
    h2 += c;
    c = h2 >> 26;
    h2 &= 0x3ff_ffff;
    h3 += c;
    c = h3 >> 26;
    h3 &= 0x3ff_ffff;
    h4 += c;
    c = h4 >> 26;
    h4 &= 0x3ff_ffff;
    h0 += c * 5;
    c = h0 >> 26;
    h0 &= 0x3ff_ffff;
    h1 += c;
    let mut g0 = h0 + 5;
    c = g0 >> 26;
    g0 &= 0x3ff_ffff;
    let mut g1 = h1 + c;
    c = g1 >> 26;
    g1 &= 0x3ff_ffff;
    let mut g2 = h2 + c;
    c = g2 >> 26;
    g2 &= 0x3ff_ffff;
    let mut g3 = h3 + c;
    c = g3 >> 26;
    g3 &= 0x3ff_ffff;
    let g4 = (h4 + c).wrapping_sub(1 << 26);
    // g4's top bit is set when h < p: keep h then.
    let keep_h = ct::mask64(g4 >> 63);
    let take_g = !keep_h;
    h0 = (h0 & keep_h) | (g0 & take_g);
    h1 = (h1 & keep_h) | (g1 & take_g);
    h2 = (h2 & keep_h) | (g2 & take_g);
    h3 = (h3 & keep_h) | (g3 & take_g);
    h4 = (h4 & keep_h) | (g4 & take_g & 0x3ff_ffff);
    // h = h % 2^128, as four 32-bit words.
    let w0 = (h0 | (h1 << 26)) & 0xffff_ffff;
    let w1 = ((h1 >> 6) | (h2 << 20)) & 0xffff_ffff;
    let w2 = ((h2 >> 12) | (h3 << 14)) & 0xffff_ffff;
    let w3 = ((h3 >> 18) | (h4 << 8)) & 0xffff_ffff;
    let mut f = w0 + u64::from(le32(&key[16..]));
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&(f as u32).to_le_bytes());
    f = w1 + u64::from(le32(&key[20..])) + (f >> 32);
    out[4..8].copy_from_slice(&(f as u32).to_le_bytes());
    f = w2 + u64::from(le32(&key[24..])) + (f >> 32);
    out[8..12].copy_from_slice(&(f as u32).to_le_bytes());
    f = w3 + u64::from(le32(&key[28..])) + (f >> 32);
    out[12..16].copy_from_slice(&(f as u32).to_le_bytes());
    out
}

fn mac_data(aad: &[u8], ct: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(aad.len() + ct.len() + 32);
    m.extend_from_slice(aad);
    m.resize(m.len().div_ceil(16) * 16, 0);
    m.extend_from_slice(ct);
    m.resize(m.len().div_ceil(16) * 16, 0);
    m.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    m.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    m
}

#[derive(Clone)]
pub struct ChaCha20Poly1305 {
    key: [u8; 32],
}

impl ChaCha20Poly1305 {
    pub fn new(key: &[u8]) -> ChaCha20Poly1305 {
        let mut k = [0u8; 32];
        k.copy_from_slice(key);
        ChaCha20Poly1305 { key: k }
    }

    fn otk(&self, nonce: &[u8; 12]) -> [u8; 32] {
        let b = block(&self.key, 0, nonce);
        let mut k = [0u8; 32];
        k.copy_from_slice(&b[..32]);
        k
    }

    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let mut out = plaintext.to_vec();
        xor(&self.key, 1, nonce, &mut out);
        let t = poly1305(&self.otk(nonce), &mac_data(aad, &out));
        out.extend_from_slice(&t);
        out
    }

    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        if sealed.len() < 16 {
            return None;
        }
        let (c, t) = sealed.split_at(sealed.len() - 16);
        let want = poly1305(&self.otk(nonce), &mac_data(aad, c));
        if !ct::eq(&want, t) {
            return None;
        }
        let mut out = c.to_vec();
        xor(&self.key, 1, nonce, &mut out);
        Some(out)
    }
}

impl Drop for ChaCha20Poly1305 {
    fn drop(&mut self) {
        ct::wipe(&mut self.key);
    }
}
