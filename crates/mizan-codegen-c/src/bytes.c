/* ===== Bytes and digests (docs/stdlib.md, "Bytes", std.hash, std.crypto) =====
 * A `Bytes` value is a T_LIST of T_U8 values. The algorithms match mizan-eval's digest.rs. */
static uint8_t *mz_bytes_raw(V r, int64_t *n) {
    int64_t k = r.t == T_LIST ? VEC(r)->len : 0;
    uint8_t *p = mz_alloc((size_t)(k ? k : 1));
    for (int64_t i = 0; i < k; i++) p[i] = (uint8_t)VEC(r)->a[i].u.i;
    *n = k;
    return p;
}
static V mz_bytes_v(const uint8_t *p, int64_t n) {
    MzVec *o = mz_vec_new(n);
    for (int64_t i = 0; i < n; i++) mz_vec_push(o, mz_sized(T_U8, p[i]));
    return mz_obj(T_LIST, o);
}
static V mz_bytes_take(uint8_t *p, int64_t n) { V v = mz_bytes_v(p, n); free(p); return v; }

/* --- SHA-1, SHA-256, SHA-512/384, MD5 --- */
#define MZ_ROL32(x, k) (((x) << (k)) | ((x) >> (32 - (k))))
#define MZ_ROR32(x, k) (((x) >> (k)) | ((x) << (32 - (k))))
#define MZ_ROR64(x, k) (((x) >> (k)) | ((x) << (64 - (k))))
/* Pad `p` (n bytes) to whole blocks: 0x80, zeros, then the bit length (big-endian unless le). */
static uint8_t *mz_md_pad(const uint8_t *p, int64_t n, int blk, int lenbytes, int le, int64_t *out_n) {
    int64_t m = n + 1 + lenbytes;
    m = (m + blk - 1) / blk * blk;
    uint8_t *q = mz_alloc((size_t)m);
    memcpy(q, p, (size_t)n);
    memset(q + n, 0, (size_t)(m - n));
    q[n] = 0x80;
    uint64_t bits = (uint64_t)n * 8;
    for (int i = 0; i < 8; i++) {
        uint8_t b = (uint8_t)(bits >> (8 * i));
        if (le) q[m - lenbytes + i] = b; else q[m - 1 - i] = b;
    }
    *out_n = m;
    return q;
}
static void mz_sha1(const uint8_t *p, int64_t n, uint8_t out[20]) {
    uint32_t h[5] = {0x67452301u, 0xEFCDAB89u, 0x98BADCFEu, 0x10325476u, 0xC3D2E1F0u};
    int64_t m; uint8_t *q = mz_md_pad(p, n, 64, 8, 0, &m);
    for (int64_t o = 0; o < m; o += 64) {
        uint32_t w[80];
        for (int i = 0; i < 16; i++) w[i] = (uint32_t)q[o + 4 * i] << 24 | (uint32_t)q[o + 4 * i + 1] << 16 | (uint32_t)q[o + 4 * i + 2] << 8 | q[o + 4 * i + 3];
        for (int i = 16; i < 80; i++) { uint32_t x = w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]; w[i] = MZ_ROL32(x, 1); }
        uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4];
        for (int i = 0; i < 80; i++) {
            uint32_t f, k;
            if (i < 20) { f = (b & c) | (~b & d); k = 0x5A827999u; }
            else if (i < 40) { f = b ^ c ^ d; k = 0x6ED9EBA1u; }
            else if (i < 60) { f = (b & c) | (b & d) | (c & d); k = 0x8F1BBCDCu; }
            else { f = b ^ c ^ d; k = 0xCA62C1D6u; }
            uint32_t t = MZ_ROL32(a, 5) + f + e + k + w[i];
            e = d; d = c; c = MZ_ROL32(b, 30); b = a; a = t;
        }
        h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e;
    }
    free(q);
    for (int i = 0; i < 5; i++) for (int j = 0; j < 4; j++) out[4 * i + j] = (uint8_t)(h[i] >> (24 - 8 * j));
}
static const uint32_t MZ_K256[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2};
static void mz_sha256(const uint8_t *p, int64_t n, uint8_t out[32]) {
    uint32_t h[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
    int64_t m; uint8_t *q = mz_md_pad(p, n, 64, 8, 0, &m);
    for (int64_t o = 0; o < m; o += 64) {
        uint32_t w[64];
        for (int i = 0; i < 16; i++) w[i] = (uint32_t)q[o + 4 * i] << 24 | (uint32_t)q[o + 4 * i + 1] << 16 | (uint32_t)q[o + 4 * i + 2] << 8 | q[o + 4 * i + 3];
        for (int i = 16; i < 64; i++) {
            uint32_t s0 = MZ_ROR32(w[i - 15], 7) ^ MZ_ROR32(w[i - 15], 18) ^ (w[i - 15] >> 3);
            uint32_t s1 = MZ_ROR32(w[i - 2], 17) ^ MZ_ROR32(w[i - 2], 19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16] + s0 + w[i - 7] + s1;
        }
        uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
        for (int i = 0; i < 64; i++) {
            uint32_t t1 = hh + (MZ_ROR32(e, 6) ^ MZ_ROR32(e, 11) ^ MZ_ROR32(e, 25)) + ((e & f) ^ (~e & g)) + MZ_K256[i] + w[i];
            uint32_t t2 = (MZ_ROR32(a, 2) ^ MZ_ROR32(a, 13) ^ MZ_ROR32(a, 22)) + ((a & b) ^ (a & c) ^ (b & c));
            hh = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
        }
        h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
    }
    free(q);
    for (int i = 0; i < 8; i++) for (int j = 0; j < 4; j++) out[4 * i + j] = (uint8_t)(h[i] >> (24 - 8 * j));
}
static const uint64_t MZ_K512[80] = {
    0x428a2f98d728ae22ULL, 0x7137449123ef65cdULL, 0xb5c0fbcfec4d3b2fULL, 0xe9b5dba58189dbbcULL, 0x3956c25bf348b538ULL, 0x59f111f1b605d019ULL,
    0x923f82a4af194f9bULL, 0xab1c5ed5da6d8118ULL, 0xd807aa98a3030242ULL, 0x12835b0145706fbeULL, 0x243185be4ee4b28cULL, 0x550c7dc3d5ffb4e2ULL,
    0x72be5d74f27b896fULL, 0x80deb1fe3b1696b1ULL, 0x9bdc06a725c71235ULL, 0xc19bf174cf692694ULL, 0xe49b69c19ef14ad2ULL, 0xefbe4786384f25e3ULL,
    0x0fc19dc68b8cd5b5ULL, 0x240ca1cc77ac9c65ULL, 0x2de92c6f592b0275ULL, 0x4a7484aa6ea6e483ULL, 0x5cb0a9dcbd41fbd4ULL, 0x76f988da831153b5ULL,
    0x983e5152ee66dfabULL, 0xa831c66d2db43210ULL, 0xb00327c898fb213fULL, 0xbf597fc7beef0ee4ULL, 0xc6e00bf33da88fc2ULL, 0xd5a79147930aa725ULL,
    0x06ca6351e003826fULL, 0x142929670a0e6e70ULL, 0x27b70a8546d22ffcULL, 0x2e1b21385c26c926ULL, 0x4d2c6dfc5ac42aedULL, 0x53380d139d95b3dfULL,
    0x650a73548baf63deULL, 0x766a0abb3c77b2a8ULL, 0x81c2c92e47edaee6ULL, 0x92722c851482353bULL, 0xa2bfe8a14cf10364ULL, 0xa81a664bbc423001ULL,
    0xc24b8b70d0f89791ULL, 0xc76c51a30654be30ULL, 0xd192e819d6ef5218ULL, 0xd69906245565a910ULL, 0xf40e35855771202aULL, 0x106aa07032bbd1b8ULL,
    0x19a4c116b8d2d0c8ULL, 0x1e376c085141ab53ULL, 0x2748774cdf8eeb99ULL, 0x34b0bcb5e19b48a8ULL, 0x391c0cb3c5c95a63ULL, 0x4ed8aa4ae3418acbULL,
    0x5b9cca4f7763e373ULL, 0x682e6ff3d6b2b8a3ULL, 0x748f82ee5defb2fcULL, 0x78a5636f43172f60ULL, 0x84c87814a1f0ab72ULL, 0x8cc702081a6439ecULL,
    0x90befffa23631e28ULL, 0xa4506cebde82bde9ULL, 0xbef9a3f7b2c67915ULL, 0xc67178f2e372532bULL, 0xca273eceea26619cULL, 0xd186b8c721c0c207ULL,
    0xeada7dd6cde0eb1eULL, 0xf57d4f7fee6ed178ULL, 0x06f067aa72176fbaULL, 0x0a637dc5a2c898a6ULL, 0x113f9804bef90daeULL, 0x1b710b35131c471bULL,
    0x28db77f523047d84ULL, 0x32caab7b40c72493ULL, 0x3c9ebe0a15c9bebcULL, 0x431d67c49c100d4cULL, 0x4cc5d4becb3e42b6ULL, 0x597f299cfc657e2aULL,
    0x5fcb6fab3ad6faecULL, 0x6c44198c4a475817ULL};
static void mz_sha512(const uint8_t *p, int64_t n, uint8_t *out, int is384) {
    static const uint64_t I512[8] = {0x6a09e667f3bcc908ULL, 0xbb67ae8584caa73bULL, 0x3c6ef372fe94f82bULL, 0xa54ff53a5f1d36f1ULL, 0x510e527fade682d1ULL, 0x9b05688c2b3e6c1fULL, 0x1f83d9abfb41bd6bULL, 0x5be0cd19137e2179ULL};
    static const uint64_t I384[8] = {0xcbbb9d5dc1059ed8ULL, 0x629a292a367cd507ULL, 0x9159015a3070dd17ULL, 0x152fecd8f70e5939ULL, 0x67332667ffc00b31ULL, 0x8eb44a8768581511ULL, 0xdb0c2e0d64f98fa7ULL, 0x47b5481dbefa4fa4ULL};
    uint64_t h[8];
    memcpy(h, is384 ? I384 : I512, sizeof h);
    int64_t m; uint8_t *q = mz_md_pad(p, n, 128, 16, 0, &m);
    for (int64_t o = 0; o < m; o += 128) {
        uint64_t w[80];
        for (int i = 0; i < 16; i++) { uint64_t x = 0; for (int j = 0; j < 8; j++) x = x << 8 | q[o + 8 * i + j]; w[i] = x; }
        for (int i = 16; i < 80; i++) {
            uint64_t s0 = MZ_ROR64(w[i - 15], 1) ^ MZ_ROR64(w[i - 15], 8) ^ (w[i - 15] >> 7);
            uint64_t s1 = MZ_ROR64(w[i - 2], 19) ^ MZ_ROR64(w[i - 2], 61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16] + s0 + w[i - 7] + s1;
        }
        uint64_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
        for (int i = 0; i < 80; i++) {
            uint64_t t1 = hh + (MZ_ROR64(e, 14) ^ MZ_ROR64(e, 18) ^ MZ_ROR64(e, 41)) + ((e & f) ^ (~e & g)) + MZ_K512[i] + w[i];
            uint64_t t2 = (MZ_ROR64(a, 28) ^ MZ_ROR64(a, 34) ^ MZ_ROR64(a, 39)) + ((a & b) ^ (a & c) ^ (b & c));
            hh = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
        }
        h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
    }
    free(q);
    int words = is384 ? 6 : 8;
    for (int i = 0; i < words; i++) for (int j = 0; j < 8; j++) out[8 * i + j] = (uint8_t)(h[i] >> (56 - 8 * j));
}
static const uint32_t MZ_MD5K[64] = {
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be,
    0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
    0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1,
    0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391};
static void mz_md5(const uint8_t *p, int64_t n, uint8_t out[16]) {
    static const int S[64] = {7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
                              4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21};
    uint32_t h[4] = {0x67452301u, 0xefcdab89u, 0x98badcfeu, 0x10325476u};
    int64_t m; uint8_t *q = mz_md_pad(p, n, 64, 8, 1, &m);
    for (int64_t o = 0; o < m; o += 64) {
        uint32_t w[16];
        for (int i = 0; i < 16; i++) w[i] = (uint32_t)q[o + 4 * i] | (uint32_t)q[o + 4 * i + 1] << 8 | (uint32_t)q[o + 4 * i + 2] << 16 | (uint32_t)q[o + 4 * i + 3] << 24;
        uint32_t a = h[0], b = h[1], c = h[2], d = h[3];
        for (int i = 0; i < 64; i++) {
            uint32_t f; int g;
            if (i < 16) { f = (b & c) | (~b & d); g = i; }
            else if (i < 32) { f = (d & b) | (~d & c); g = (5 * i + 1) % 16; }
            else if (i < 48) { f = b ^ c ^ d; g = (3 * i + 5) % 16; }
            else { f = c ^ (b | ~d); g = (7 * i) % 16; }
            uint32_t f2 = f + a + MZ_MD5K[i] + w[g];
            a = d; d = c; c = b; b = b + MZ_ROL32(f2, S[i]);
        }
        h[0] += a; h[1] += b; h[2] += c; h[3] += d;
    }
    free(q);
    for (int i = 0; i < 4; i++) for (int j = 0; j < 4; j++) out[4 * i + j] = (uint8_t)(h[i] >> (8 * j));
}
/* A digest by name into `out` (64 bytes room); returns the length, or 0 for an unknown name. */
static int mz_digest(const char *alg, int64_t an, const uint8_t *p, int64_t n, uint8_t *out, int *block) {
    *block = 64;
    if (an == 6 && !memcmp(alg, "sha256", 6)) { mz_sha256(p, n, out); return 32; }
    if (an == 6 && !memcmp(alg, "sha512", 6)) { *block = 128; mz_sha512(p, n, out, 0); return 64; }
    if (an == 6 && !memcmp(alg, "sha384", 6)) { *block = 128; mz_sha512(p, n, out, 1); return 48; }
    if (an == 4 && !memcmp(alg, "sha1", 4)) { mz_sha1(p, n, out); return 20; }
    if (an == 3 && !memcmp(alg, "md5", 3)) { mz_md5(p, n, out); return 16; }
    return 0;
}
static MZ_NORET void mz_bad_digest(V a, const char *site) {
    mz_panicf(site, "unknown digest `%.*s` (sha1, sha256, sha384, sha512, md5)", a.t == T_STR ? (int)STR(a)->len : 0, a.t == T_STR ? STR(a)->s : "");
}
BI(bytes_digest) {
    UNUSED;
    int64_t n; uint8_t *p = mz_bytes_raw(r, &n);
    uint8_t out[64]; int blk;
    int k = a0.t == T_STR ? mz_digest(STR(a0)->s, STR(a0)->len, p, n, out, &blk) : 0;
    free(p);
    if (!k) mz_bad_digest(a0, site);
    return mz_bytes_v(out, k);
}
BI(bytes_hmac) {
    UNUSED;
    int64_t n, kn; uint8_t *msg = mz_bytes_raw(r, &n), *key = mz_bytes_raw(a1, &kn);
    uint8_t out[64], kb[128]; int blk;
    const char *alg = a0.t == T_STR ? STR(a0)->s : ""; int64_t an = a0.t == T_STR ? STR(a0)->len : 0;
    int k = mz_digest(alg, an, (const uint8_t *)"", 0, out, &blk);
    if (!k) { free(msg); free(key); mz_bad_digest(a0, site); }
    memset(kb, 0, sizeof kb);
    if (kn > blk) mz_digest(alg, an, key, kn, kb, &blk); else memcpy(kb, key, (size_t)kn);
    uint8_t *inner = mz_alloc((size_t)(blk + n));
    for (int i = 0; i < blk; i++) inner[i] = kb[i] ^ 0x36;
    memcpy(inner + blk, msg, (size_t)n);
    mz_digest(alg, an, inner, blk + n, out, &blk);
    uint8_t outer[128 + 64];
    for (int i = 0; i < blk; i++) outer[i] = kb[i] ^ 0x5c;
    memcpy(outer + blk, out, (size_t)k);
    mz_digest(alg, an, outer, blk + k, out, &blk);
    free(inner); free(msg); free(key);
    return mz_bytes_v(out, k);
}
static uint32_t mz_crc32(const uint8_t *p, int64_t n) {
    static uint32_t t[256]; static int init;
    if (!init) { for (uint32_t i = 0; i < 256; i++) { uint32_t c = i; for (int k = 0; k < 8; k++) c = c & 1 ? (c >> 1) ^ 0xEDB88320u : c >> 1; t[i] = c; } init = 1; }
    uint32_t c = 0xFFFFFFFFu;
    for (int64_t i = 0; i < n; i++) c = t[(c ^ p[i]) & 0xFF] ^ (c >> 8);
    return ~c;
}
BI(bytes_crc32) { UNUSED; int64_t n; uint8_t *p = mz_bytes_raw(r, &n); uint32_t c = mz_crc32(p, n); free(p); return mz_int((int64_t)c); }
BI(bytes_adler32) {
    UNUSED;
    uint32_t a = 1, b = 0;
    int64_t n = r.t == T_LIST ? VEC(r)->len : 0;
    for (int64_t i = 0; i < n; i++) { a = (a + (uint32_t)(VEC(r)->a[i].u.i & 0xFF)) % 65521; b = (b + a) % 65521; }
    return mz_int((int64_t)(b << 16 | a));
}
BI(bytes_fnv1a64) {
    UNUSED;
    uint64_t h = 0xcbf29ce484222325ULL;
    int64_t n = r.t == T_LIST ? VEC(r)->len : 0;
    for (int64_t i = 0; i < n; i++) h = (h ^ (uint64_t)(VEC(r)->a[i].u.i & 0xFF)) * 0x100000001b3ULL;
    return mz_sized(T_U64, (int64_t)h);
}
BI(bytes_ct_eq) {
    UNUSED;
    int64_t n = r.t == T_LIST ? VEC(r)->len : 0, m = a0.t == T_LIST ? VEC(a0)->len : 0;
    if (n != m) return mz_bool(0);
    volatile uint8_t d = 0;
    for (int64_t i = 0; i < n; i++) d |= (uint8_t)(VEC(r)->a[i].u.i ^ VEC(a0)->a[i].u.i);
    return mz_bool(d == 0);
}

/* --- views and encodings --- */
BI(bytes_get) {
    UNUSED;
    int64_t i = mz_toi(a0), n = r.t == T_LIST ? VEC(r)->len : 0;
    return i >= 0 && i < n ? mz_some(mz_dup(VEC(r)->a[i])) : mz_none();
}
static int mz_bytes_at(V r, int64_t off, V s) {
    int64_t n = VEC(s)->len;
    for (int64_t i = 0; i < n; i++) if (VEC(r)->a[off + i].u.i != VEC(s)->a[i].u.i) return 0;
    return 1;
}
BI(bytes_starts_with) { UNUSED; return mz_bool(VEC(a0)->len <= VEC(r)->len && mz_bytes_at(r, 0, a0)); }
BI(bytes_ends_with) { UNUSED; return mz_bool(VEC(a0)->len <= VEC(r)->len && mz_bytes_at(r, VEC(r)->len - VEC(a0)->len, a0)); }
BI(bytes_find) {
    UNUSED;
    int64_t n = VEC(r)->len, k = VEC(a0)->len;
    for (int64_t i = 0; i + k <= n; i++) if (mz_bytes_at(r, i, a0)) return mz_some(mz_int(i));
    return mz_none();
}
BI(bytes_to_list) { UNUSED; return mz_dup(r); }
BI(bytes_to_ints) {
    UNUSED;
    int64_t n = VEC(r)->len;
    MzVec *o = mz_vec_new(n);
    for (int64_t i = 0; i < n; i++) mz_vec_push(o, mz_int(VEC(r)->a[i].u.i & 0xFF));
    return mz_obj(T_LIST, o);
}
BI(bytes_to_hex) {
    UNUSED;
    static const char hx[] = "0123456789abcdef";
    MzSB b; sb_init(&b);
    for (int64_t i = 0; i < VEC(r)->len; i++) { int x = (int)(VEC(r)->a[i].u.i & 0xFF); sb_ch(&b, hx[x >> 4]); sb_ch(&b, hx[x & 15]); }
    return sb_done(&b);
}
static const char *mz_b64_alpha(int url) { return url ? "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_" : "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"; }
static V mz_b64_enc(V r, int url) {
    const char *a = mz_b64_alpha(url);
    int64_t n; uint8_t *p = mz_bytes_raw(r, &n);
    MzSB b; sb_init(&b);
    for (int64_t i = 0; i < n; i += 3) {
        int64_t k = n - i < 3 ? n - i : 3;
        uint32_t v = (uint32_t)p[i] << 16 | (k > 1 ? (uint32_t)p[i + 1] << 8 : 0) | (k > 2 ? p[i + 2] : 0);
        for (int j = 0; j < 4; j++) {
            if (j <= k) sb_ch(&b, a[(v >> (18 - 6 * j)) & 63]);
            else if (!url) sb_ch(&b, '=');
        }
    }
    free(p);
    return sb_done(&b);
}
BI(bytes_to_base64) { UNUSED; return mz_b64_enc(r, 0); }
BI(bytes_to_base64_url) { UNUSED; return mz_b64_enc(r, 1); }
BI(bytes_to_text_lossy) { UNUSED; return mz_s_str_from_utf8(r, MZ_UNIT, site); }
/* The offset of the first invalid UTF-8 sequence, or -1 (Rust's `valid_up_to`). */
static int64_t mz_utf8_bad(const uint8_t *s, int64_t n) {
    int64_t i = 0;
    while (i < n) {
        unsigned c = s[i];
        if (c < 0x80) { i++; continue; }
        int need; unsigned lo = 0x80, hi = 0xBF;
        if (c >= 0xC2 && c <= 0xDF) need = 1;
        else if (c == 0xE0) { need = 2; lo = 0xA0; }
        else if ((c >= 0xE1 && c <= 0xEC) || c == 0xEE || c == 0xEF) need = 2;
        else if (c == 0xED) { need = 2; hi = 0x9F; }
        else if (c == 0xF0) { need = 3; lo = 0x90; }
        else if (c >= 0xF1 && c <= 0xF3) need = 3;
        else if (c == 0xF4) { need = 3; hi = 0x8F; }
        else return i;
        for (int k = 1; k <= need; k++) {
            if (i + k >= n) return i;
            unsigned d = s[i + k];
            if (d < lo || d > hi) return i;
            lo = 0x80; hi = 0xBF;
        }
        i += need + 1;
    }
    return -1;
}
BI(bytes_to_text) {
    UNUSED;
    int64_t n; uint8_t *p = mz_bytes_raw(r, &n);
    int64_t bad = mz_utf8_bad(p, n);
    if (bad >= 0) { free(p); char m[64]; snprintf(m, sizeof m, "invalid UTF-8 at byte %lld", (long long)bad); return mz_err(mz_cstr(m)); }
    V s = mz_str((const char *)p, n);
    free(p);
    return mz_ok(s);
}
BI(str_to_bytes) { UNUSED; return mz_bytes_v((const uint8_t *)STR(r)->s, STR(r)->len); }

/* --- static functions --- */
static V mz_s_bytes_empty(V a0, V a1, const char *site) { (void)a0; (void)a1; (void)site; return mz_list_empty(); }
static V mz_s_bytes_from_ints(V a0, V a1, const char *site) {
    (void)a1;
    int64_t n = a0.t == T_LIST ? VEC(a0)->len : 0;
    MzVec *o = mz_vec_new(n);
    for (int64_t i = 0; i < n; i++) {
        int64_t x = VEC(a0)->a[i].u.i;
        if (x < 0 || x > 255) { mz_drop(mz_obj(T_LIST, o)); mz_panicf(site, "byte %lld is out of range 0..=255", (long long)x); }
        mz_vec_push(o, mz_sized(T_U8, x));
    }
    return mz_obj(T_LIST, o);
}
static V mz_bytes_errf(const char *fmt, int64_t a, uint32_t ch) {
    MzSB b; sb_init(&b);
    const char *p = fmt;
    while (*p) {
        if (*p == '%' && p[1] == 'c') { sb_u8(&b, ch); p += 2; }
        else if (*p == '%' && p[1] == 'd') { sb_i64(&b, a); p += 2; }
        else sb_ch(&b, *p++);
    }
    return mz_err(sb_done(&b));
}
static V mz_s_bytes_from_hex(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    int64_t cnt; uint32_t *cs = mz_u8_decode(a0, &cnt);
    if (cnt % 2) { free(cs); return mz_err(mz_cstr("hex text has an odd number of digits")); }
    uint8_t *o = mz_alloc((size_t)(cnt / 2 + 1));
    for (int64_t i = 0; i < cnt; i++) {
        uint32_t c = cs[i]; int d;
        if (c >= '0' && c <= '9') d = (int)c - '0';
        else if (c >= 'a' && c <= 'f') d = (int)c - 'a' + 10;
        else if (c >= 'A' && c <= 'F') d = (int)c - 'A' + 10;
        else { free(o); free(cs); return mz_bytes_errf("invalid hex digit `%c` at character %d", i, c); }
        if (i % 2 == 0) o[i / 2] = (uint8_t)(d << 4); else o[i / 2] |= (uint8_t)d;
    }
    free(cs);
    return mz_ok(mz_bytes_take(o, cnt / 2));
}
static V mz_b64_dec(V a0, int url) {
    const char *a = mz_b64_alpha(url);
    int64_t cnt; uint32_t *cs = mz_u8_decode(a0, &cnt);
    int64_t end = cnt;
    while (end > 0 && cs[end - 1] == '=') end--;
    int64_t pad = cnt - end;
    if (((!url || pad > 0) && (cnt % 4 != 0 || pad > 2)) || end % 4 == 1) { free(cs); return mz_err(mz_cstr("base64 text has an invalid length")); }
    uint8_t *o = mz_alloc((size_t)(end * 3 / 4 + 1));
    int64_t k = 0; uint32_t acc = 0; int bits = 0;
    for (int64_t i = 0; i < end; i++) {
        const char *q = cs[i] < 128 && cs[i] ? strchr(a, (int)cs[i]) : NULL;
        if (!q) { uint32_t c = cs[i]; free(o); free(cs); return mz_bytes_errf("invalid base64 character `%c` at character %d", i, c); }
        acc = acc << 6 | (uint32_t)(q - a); bits += 6;
        if (bits >= 8) { bits -= 8; o[k++] = (uint8_t)(acc >> bits); acc &= (1u << bits) - 1; }
    }
    free(cs);
    return mz_ok(mz_bytes_take(o, k));
}
static V mz_s_bytes_from_base64(V a0, V a1, const char *site) { (void)a1; (void)site; return mz_b64_dec(a0, 0); }
static V mz_s_bytes_from_base64_url(V a0, V a1, const char *site) { (void)a1; (void)site; return mz_b64_dec(a0, 1); }
