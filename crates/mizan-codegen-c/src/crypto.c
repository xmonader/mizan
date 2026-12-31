/* ---------- std.crypto: hashes, CRC-32 and constant-time comparison (docs/stdlib.md) ----------
 * The interpreter's are in mizan-eval/src/crypto.rs. A hash state is a `Bytes` value holding the
 * working words in big-endian order, so the state after the last block is the digest; std.crypto
 * does the buffering and padding. This code has not been independently audited. */

static uint32_t mz_load32(const unsigned char *p) {
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | (uint32_t)p[3];
}
static void mz_store32(unsigned char *p, uint32_t v) {
    p[0] = (unsigned char)(v >> 24); p[1] = (unsigned char)(v >> 16); p[2] = (unsigned char)(v >> 8); p[3] = (unsigned char)v;
}
static uint64_t mz_load64(const unsigned char *p) { return (uint64_t)mz_load32(p) << 32 | mz_load32(p + 4); }
static void mz_store64(unsigned char *p, uint64_t v) { mz_store32(p, (uint32_t)(v >> 32)); mz_store32(p + 4, (uint32_t)v); }
#define MZ_ROL32(x, n) ((x) << (n) | (x) >> (32 - (n)))
#define MZ_ROR32(x, n) ((x) >> (n) | (x) << (32 - (n)))
#define MZ_ROR64(x, n) ((x) >> (n) | (x) << (64 - (n)))

static const uint32_t mz_k256[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
    0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
    0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
    0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
    0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
    0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u
};
static const uint64_t mz_k512[80] = {
    0x428a2f98d728ae22ULL, 0x7137449123ef65cdULL, 0xb5c0fbcfec4d3b2fULL, 0xe9b5dba58189dbbcULL,
    0x3956c25bf348b538ULL, 0x59f111f1b605d019ULL, 0x923f82a4af194f9bULL, 0xab1c5ed5da6d8118ULL,
    0xd807aa98a3030242ULL, 0x12835b0145706fbeULL, 0x243185be4ee4b28cULL, 0x550c7dc3d5ffb4e2ULL,
    0x72be5d74f27b896fULL, 0x80deb1fe3b1696b1ULL, 0x9bdc06a725c71235ULL, 0xc19bf174cf692694ULL,
    0xe49b69c19ef14ad2ULL, 0xefbe4786384f25e3ULL, 0x0fc19dc68b8cd5b5ULL, 0x240ca1cc77ac9c65ULL,
    0x2de92c6f592b0275ULL, 0x4a7484aa6ea6e483ULL, 0x5cb0a9dcbd41fbd4ULL, 0x76f988da831153b5ULL,
    0x983e5152ee66dfabULL, 0xa831c66d2db43210ULL, 0xb00327c898fb213fULL, 0xbf597fc7beef0ee4ULL,
    0xc6e00bf33da88fc2ULL, 0xd5a79147930aa725ULL, 0x06ca6351e003826fULL, 0x142929670a0e6e70ULL,
    0x27b70a8546d22ffcULL, 0x2e1b21385c26c926ULL, 0x4d2c6dfc5ac42aedULL, 0x53380d139d95b3dfULL,
    0x650a73548baf63deULL, 0x766a0abb3c77b2a8ULL, 0x81c2c92e47edaee6ULL, 0x92722c851482353bULL,
    0xa2bfe8a14cf10364ULL, 0xa81a664bbc423001ULL, 0xc24b8b70d0f89791ULL, 0xc76c51a30654be30ULL,
    0xd192e819d6ef5218ULL, 0xd69906245565a910ULL, 0xf40e35855771202aULL, 0x106aa07032bbd1b8ULL,
    0x19a4c116b8d2d0c8ULL, 0x1e376c085141ab53ULL, 0x2748774cdf8eeb99ULL, 0x34b0bcb5e19b48a8ULL,
    0x391c0cb3c5c95a63ULL, 0x4ed8aa4ae3418acbULL, 0x5b9cca4f7763e373ULL, 0x682e6ff3d6b2b8a3ULL,
    0x748f82ee5defb2fcULL, 0x78a5636f43172f60ULL, 0x84c87814a1f0ab72ULL, 0x8cc702081a6439ecULL,
    0x90befffa23631e28ULL, 0xa4506cebde82bde9ULL, 0xbef9a3f7b2c67915ULL, 0xc67178f2e372532bULL,
    0xca273eceea26619cULL, 0xd186b8c721c0c207ULL, 0xeada7dd6cde0eb1eULL, 0xf57d4f7fee6ed178ULL,
    0x06f067aa72176fbaULL, 0x0a637dc5a2c898a6ULL, 0x113f9804bef90daeULL, 0x1b710b35131c471bULL,
    0x28db77f523047d84ULL, 0x32caab7b40c72493ULL, 0x3c9ebe0a15c9bebcULL, 0x431d67c49c100d4cULL,
    0x4cc5d4becb3e42b6ULL, 0x597f299cfc657e2aULL, 0x5fcb6fab3ad6faecULL, 0x6c44198c4a475817ULL
};

/* FIPS 180-4, 6.1.2; `st` is 20 bytes. */
static void mz_sha1_blocks(unsigned char *st, const unsigned char *p, int64_t blocks) {
    uint32_t h[5];
    for (int i = 0; i < 5; i++) h[i] = mz_load32(st + 4 * i);
    for (; blocks > 0; blocks--, p += 64) {
        uint32_t w[80], a = h[0], b = h[1], c = h[2], d = h[3], e = h[4];
        for (int i = 0; i < 16; i++) w[i] = mz_load32(p + 4 * i);
        for (int i = 16; i < 80; i++) { uint32_t t = w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]; w[i] = MZ_ROL32(t, 1); }
/* The caller rotates the names instead of moving five words. */
#define R(a, b, c, d, e, f, k, j) do { e += MZ_ROL32(a, 5) + (f) + (k) + w[j]; b = MZ_ROL32(b, 30); } while (0)
#define R5(F, k, i) \
        R(a, b, c, d, e, F(b, c, d), k, i); R(e, a, b, c, d, F(a, b, c), k, i + 1); R(d, e, a, b, c, F(e, a, b), k, i + 2); \
        R(c, d, e, a, b, F(d, e, a), k, i + 3); R(b, c, d, e, a, F(c, d, e), k, i + 4)
#define CH(x, y, z) ((z) ^ ((x) & ((y) ^ (z))))
#define PARITY(x, y, z) ((x) ^ (y) ^ (z))
#define MAJ(x, y, z) (((x) & (y)) | ((z) & ((x) | (y))))
        for (int i = 0; i < 20; i += 5) { R5(CH, 0x5a827999u, i); }
        for (int i = 20; i < 40; i += 5) { R5(PARITY, 0x6ed9eba1u, i); }
        for (int i = 40; i < 60; i += 5) { R5(MAJ, 0x8f1bbcdcu, i); }
        for (int i = 60; i < 80; i += 5) { R5(PARITY, 0xca62c1d6u, i); }
#undef R
#undef R5
#undef CH
#undef PARITY
#undef MAJ
        h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e;
    }
    for (int i = 0; i < 5; i++) mz_store32(st + 4 * i, h[i]);
}

/* One round; the caller rotates the names instead of moving eight words. */
#define MZ_ROUND(rot, a, b, c, d, e, f, g, h, k, w, s0a, s0b, s0c, s1a, s1b, s1c) \
    do { \
        h += (rot(e, s1a) ^ rot(e, s1b) ^ rot(e, s1c)) + (g ^ (e & (f ^ g))) + (k) + (w); \
        d += h; \
        h += (rot(a, s0a) ^ rot(a, s0b) ^ rot(a, s0c)) + ((a & b) | (c & (a | b))); \
    } while (0)

/* FIPS 180-4, 6.2.2; `st` is 32 bytes. */
static void mz_sha256_blocks(unsigned char *st, const unsigned char *p, int64_t blocks) {
    uint32_t h[8];
    for (int i = 0; i < 8; i++) h[i] = mz_load32(st + 4 * i);
    for (; blocks > 0; blocks--, p += 64) {
        uint32_t w[64], a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], k = h[7];
        for (int i = 0; i < 16; i++) w[i] = mz_load32(p + 4 * i);
        for (int i = 16; i < 64; i++) {
            uint32_t x = w[i - 15], y = w[i - 2];
            w[i] = w[i - 16] + (MZ_ROR32(x, 7) ^ MZ_ROR32(x, 18) ^ (x >> 3)) + w[i - 7] + (MZ_ROR32(y, 17) ^ MZ_ROR32(y, 19) ^ (y >> 10));
        }
#define R(a, b, c, d, e, f, g, h, j) MZ_ROUND(MZ_ROR32, a, b, c, d, e, f, g, h, mz_k256[i + j], w[i + j], 2, 13, 22, 6, 11, 25)
        for (int i = 0; i < 64; i += 8) {
            R(a, b, c, d, e, f, g, k, 0); R(k, a, b, c, d, e, f, g, 1); R(g, k, a, b, c, d, e, f, 2); R(f, g, k, a, b, c, d, e, 3);
            R(e, f, g, k, a, b, c, d, 4); R(d, e, f, g, k, a, b, c, 5); R(c, d, e, f, g, k, a, b, 6); R(b, c, d, e, f, g, k, a, 7);
        }
#undef R
        h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += k;
    }
    for (int i = 0; i < 8; i++) mz_store32(st + 4 * i, h[i]);
}

/* FIPS 180-4, 6.4.2; `st` is 64 bytes. */
static void mz_sha512_blocks(unsigned char *st, const unsigned char *p, int64_t blocks) {
    uint64_t h[8];
    for (int i = 0; i < 8; i++) h[i] = mz_load64(st + 8 * i);
    for (; blocks > 0; blocks--, p += 128) {
        uint64_t w[80], a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], k = h[7];
        for (int i = 0; i < 16; i++) w[i] = mz_load64(p + 8 * i);
        for (int i = 16; i < 80; i++) {
            uint64_t x = w[i - 15], y = w[i - 2];
            w[i] = w[i - 16] + (MZ_ROR64(x, 1) ^ MZ_ROR64(x, 8) ^ (x >> 7)) + w[i - 7] + (MZ_ROR64(y, 19) ^ MZ_ROR64(y, 61) ^ (y >> 6));
        }
#define R(a, b, c, d, e, f, g, h, j) MZ_ROUND(MZ_ROR64, a, b, c, d, e, f, g, h, mz_k512[i + j], w[i + j], 28, 34, 39, 14, 18, 41)
        for (int i = 0; i < 80; i += 8) {
            R(a, b, c, d, e, f, g, k, 0); R(k, a, b, c, d, e, f, g, 1); R(g, k, a, b, c, d, e, f, 2); R(f, g, k, a, b, c, d, e, 3);
            R(e, f, g, k, a, b, c, d, 4); R(d, e, f, g, k, a, b, c, 5); R(c, d, e, f, g, k, a, b, 6); R(b, c, d, e, f, g, k, a, 7);
        }
#undef R
        h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += k;
    }
    for (int i = 0; i < 8; i++) mz_store64(st + 8 * i, h[i]);
}
#undef MZ_ROUND

/* CRC-32 (reflected polynomial 0xEDB88320), eight bytes at a time. Each table is linear in its
 * index, so it is spelled as the entries for the eight single bits. */
#define MZ_CRC_ROW(i, a, b, c, d, e, f, g, h) \
    (((i) & 1 ? a : 0) ^ ((i) & 2 ? b : 0) ^ ((i) & 4 ? c : 0) ^ ((i) & 8 ? d : 0) ^ \
     ((i) & 16 ? e : 0) ^ ((i) & 32 ? f : 0) ^ ((i) & 64 ? g : 0) ^ ((i) & 128 ? h : 0))
#define MZ_CRC_T0(i) MZ_CRC_ROW(i, 0x77073096u, 0xee0e612cu, 0x076dc419u, 0x0edb8832u, 0x1db71064u, 0x3b6e20c8u, 0x76dc4190u, 0xedb88320u)
#define MZ_CRC_T1(i) MZ_CRC_ROW(i, 0x191b3141u, 0x32366282u, 0x646cc504u, 0xc8d98a08u, 0x4ac21251u, 0x958424a2u, 0xf0794f05u, 0x3b83984bu)
#define MZ_CRC_T2(i) MZ_CRC_ROW(i, 0x01c26a37u, 0x0384d46eu, 0x0709a8dcu, 0x0e1351b8u, 0x1c26a370u, 0x384d46e0u, 0x709a8dc0u, 0xe1351b80u)
#define MZ_CRC_T3(i) MZ_CRC_ROW(i, 0xb8bc6765u, 0xaa09c88bu, 0x8f629757u, 0xc5b428efu, 0x5019579fu, 0xa032af3eu, 0x9b14583du, 0xed59b63bu)
#define MZ_CRC_T4(i) MZ_CRC_ROW(i, 0x3d6029b0u, 0x7ac05360u, 0xf580a6c0u, 0x30704bc1u, 0x60e09782u, 0xc1c12f04u, 0x58f35849u, 0xb1e6b092u)
#define MZ_CRC_T5(i) MZ_CRC_ROW(i, 0xcb5cd3a5u, 0x4dc8a10bu, 0x9b914216u, 0xec53826du, 0x03d6029bu, 0x07ac0536u, 0x0f580a6cu, 0x1eb014d8u)
#define MZ_CRC_T6(i) MZ_CRC_ROW(i, 0xa6770bb4u, 0x979f1129u, 0xf44f2413u, 0x33ef4e67u, 0x67de9cceu, 0xcfbd399cu, 0x440b7579u, 0x8816eaf2u)
#define MZ_CRC_T7(i) MZ_CRC_ROW(i, 0xccaa009eu, 0x4225077du, 0x844a0efau, 0xd3e51bb5u, 0x7cbb312bu, 0xf9766256u, 0x299dc2edu, 0x533b85dau)
#define MZ_CRC_4(T, i) T(i), T(i + 1), T(i + 2), T(i + 3)
#define MZ_CRC_16(T, i) MZ_CRC_4(T, i), MZ_CRC_4(T, i + 4), MZ_CRC_4(T, i + 8), MZ_CRC_4(T, i + 12)
#define MZ_CRC_64(T, i) MZ_CRC_16(T, i), MZ_CRC_16(T, i + 16), MZ_CRC_16(T, i + 32), MZ_CRC_16(T, i + 48)
#define MZ_CRC_256(T) { MZ_CRC_64(T, 0), MZ_CRC_64(T, 64), MZ_CRC_64(T, 128), MZ_CRC_64(T, 192) }
static const uint32_t mz_crc_table[8][256] = {
    MZ_CRC_256(MZ_CRC_T0), MZ_CRC_256(MZ_CRC_T1), MZ_CRC_256(MZ_CRC_T2), MZ_CRC_256(MZ_CRC_T3),
    MZ_CRC_256(MZ_CRC_T4), MZ_CRC_256(MZ_CRC_T5), MZ_CRC_256(MZ_CRC_T6), MZ_CRC_256(MZ_CRC_T7),
};
static uint32_t mz_crc32(uint32_t crc, const unsigned char *p, int64_t n) {
    crc = ~crc;
    for (; n >= 8; n -= 8, p += 8) {
        uint32_t lo = crc ^ ((uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24);
        crc = mz_crc_table[7][lo & 255] ^ mz_crc_table[6][lo >> 8 & 255] ^ mz_crc_table[5][lo >> 16 & 255] ^ mz_crc_table[4][lo >> 24]
            ^ mz_crc_table[3][p[4]] ^ mz_crc_table[2][p[5]] ^ mz_crc_table[1][p[6]] ^ mz_crc_table[0][p[7]];
    }
    for (; n > 0; n--, p++) crc = crc >> 8 ^ mz_crc_table[0][(crc ^ *p) & 255];
    return ~crc;
}

/* Is `a[0..n]` equal to `b[0..n]`? The reads are volatile so that the compiler has to do all of
 * them: it cannot turn the loop into one that stops at the first difference. */
static int mz_ct_eq(const unsigned char *a, const unsigned char *b, int64_t n) {
    const volatile unsigned char *x = a, *y = b;
    uint32_t diff = 0;
    for (int64_t i = 0; i < n; i++) diff |= (uint32_t)(x[i] ^ y[i]);
    return (int)((diff - 1) >> 31);
}

/* `p` is the state, `data` and `from` are the arguments: every whole block of `data` from
 * offset `from` is compressed into the state; a shorter tail is left to the caller. */
static V mz_crypto_blocks(V *p, V data, V from, int64_t state, int64_t block, void (*f)(unsigned char *, const unsigned char *, int64_t), const char *site) {
    if (p->t != T_BYTES || data.t != T_BYTES || BYT(*p)->len != state) mz_panic(site, "internal error: bad hash state");
    int64_t at = mz_toi(from);
    if (at < 0 || at > BYT(data)->len) mz_panic(site, "internal error: bad hash offset");
    (void)mz_bytes_grow(p, 0);
    int64_t blocks = (BYT(data)->len - at) / block;
    if (blocks) f(BYT(*p)->p, BYT(data)->p + at, blocks);
    mz_drop(data);
    return MZ_UNIT;
}
static V mz_bm_crypto_sha1(V *p, V a0, V a1, const char *site) { return mz_crypto_blocks(p, a0, a1, 20, 64, mz_sha1_blocks, site); }
static V mz_bm_crypto_sha256(V *p, V a0, V a1, const char *site) { return mz_crypto_blocks(p, a0, a1, 32, 64, mz_sha256_blocks, site); }
static V mz_bm_crypto_sha512(V *p, V a0, V a1, const char *site) { return mz_crypto_blocks(p, a0, a1, 64, 128, mz_sha512_blocks, site); }
BI(crypto_crc32) {
    UNUSED; BYTES_RECV("crc32");
    return mz_int((int64_t)mz_crc32((uint32_t)mz_toi(a0), B->p, B->len));
}
BI(crypto_ct_eq) {
    UNUSED; BYTES_RECV("constant_time_eq"); NEED(a0.t == T_BYTES, "constant_time_eq");
    MzBytes *x = BYT(a0);
    return mz_bool(B->len == x->len && mz_ct_eq(B->p, x->p, B->len));
}
/* `PublicKey` of std.crypto: `mizan-tls` verifies (sigverify.rs), linked with the TLS library. */
#if defined(MZ_TLS) && !defined(__wasm__)
int64_t mzt_sigverify(int64_t, const unsigned char *, size_t, const unsigned char *, size_t, const unsigned char *, size_t);
int mzt_crypto(int64_t, const unsigned char *, size_t, const unsigned char *, size_t, const unsigned char *, size_t, unsigned char **, size_t *);
void mzt_crypto_free(unsigned char *, size_t);
static V mz_b_crypto_sigverify(V r, V a0, V a1, V a2, const char *site) {
    BYTES_RECV("sigverify"); NEED(a1.t == T_BYTES && a2.t == T_BYTES, "sigverify");
    MzBytes *m = BYT(a1), *s = BYT(a2);
    return mz_int(mzt_sigverify(mz_toi(a0), (const unsigned char *)B->p, B->len, (const unsigned char *)m->p, m->len, (const unsigned char *)s->p, s->len));
}
/* The ciphers and private keys of std.crypto (primitives.rs). */
static V mz_b_crypto_run(V r, V a0, V a1, V a2, const char *site) {
    BYTES_RECV("crypto"); NEED(a1.t == T_BYTES && a2.t == T_BYTES, "crypto");
    MzBytes *x = BYT(a1), *y = BYT(a2);
    unsigned char *out = NULL;
    size_t n = 0;
    if (!mzt_crypto(mz_toi(a0), (const unsigned char *)B->p, B->len, (const unsigned char *)x->p, x->len, (const unsigned char *)y->p, y->len, &out, &n)) return mz_none();
    V v = mz_bytes_from(out, (int64_t)n);
    mzt_crypto_free(out, n);
    return mz_some(v);
}
#endif
