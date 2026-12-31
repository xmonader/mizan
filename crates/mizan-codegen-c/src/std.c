/* ===== standard library built-ins (docs/stdlib.md); appended after runtime.c ===== */
static uint32_t mz_u8_next(const char *s, int64_t n, int64_t *i) {
    unsigned char c = (unsigned char)s[*i];
    uint32_t cp; int len;
    if (c < 0x80) { cp = c; len = 1; }
    else if ((c & 0xE0) == 0xC0) { cp = c & 0x1F; len = 2; }
    else if ((c & 0xF0) == 0xE0) { cp = c & 0x0F; len = 3; }
    else { cp = c & 0x07; len = 4; }
    for (int k = 1; k < len && *i + k < n; k++) cp = (cp << 6) | ((unsigned char)s[*i + k] & 0x3F);
    *i += len;
    if (*i > n) *i = n;
    return cp;
}
static void sb_u8(MzSB *b, uint32_t c) {
    char t[4]; size_t n;
    if (c < 0x80) { t[0] = (char)c; n = 1; }
    else if (c < 0x800) { t[0] = (char)(0xC0 | (c >> 6)); t[1] = (char)(0x80 | (c & 0x3F)); n = 2; }
    else if (c < 0x10000) { t[0] = (char)(0xE0 | (c >> 12)); t[1] = (char)(0x80 | ((c >> 6) & 0x3F)); t[2] = (char)(0x80 | (c & 0x3F)); n = 3; }
    else { t[0] = (char)(0xF0 | (c >> 18)); t[1] = (char)(0x80 | ((c >> 12) & 0x3F)); t[2] = (char)(0x80 | ((c >> 6) & 0x3F)); t[3] = (char)(0x80 | (c & 0x3F)); n = 4; }
    sb_put(b, t, n);
}
static uint32_t *mz_u8_decode(V r, int64_t *cnt) {
    const char *s = STR(r)->s; int64_t n = STR(r)->len, i = 0, k = 0;
    uint32_t *cs = malloc(sizeof(uint32_t) * (size_t)(n + 1));
    if (!cs) abort();
    while (i < n) cs[k++] = mz_u8_next(s, n, &i);
    *cnt = k;
    return cs;
}
static int mz_scalar(int64_t c) { return c >= 0 && c <= 0x10FFFF && !(c >= 0xD800 && c <= 0xDFFF); }

static uint32_t mz_uc_map(uint32_t c, const int32_t (*t)[4], int n) {
    int lo = 0, hi = n - 1, best = -1;
    while (lo <= hi) { int m = (lo + hi) / 2; if ((uint32_t)t[m][0] <= c) { best = m; lo = m + 1; } else hi = m - 1; }
    if (best >= 0 && c <= (uint32_t)t[best][1] && (c - (uint32_t)t[best][0]) % (uint32_t)t[best][3] == 0) return (uint32_t)((int64_t)c + t[best][2]);
    return c;
}
static int mz_uc_multi(uint32_t c, const uint32_t (*t)[4], int n) { for (int i = 0; i < n; i++) if (t[i][0] == c) return i; return -1; }
static int mz_uc_cased_p(uint32_t c) {
    int lo = 0, hi = mz_uc_cased_n - 1;
    while (lo <= hi) { int m = (lo + hi) / 2; if (c < mz_uc_cased[m][0]) hi = m - 1; else if (c > mz_uc_cased[m][1]) lo = m + 1; else return 1; }
    return 0;
}
static int mz_uc_ignorable(uint32_t c) {
    return c == 0x27 || c == 0x2E || c == 0x3A || c == 0x5E || c == 0x60 || c == 0xA8 || c == 0xAD || c == 0xAF || c == 0xB4 || c == 0xB7 || c == 0xB8 || c == 0x2019 || (c >= 0x300 && c <= 0x36F);
}
static V mz_ucase_str(V r, int up) {
    int64_t cnt; uint32_t *cs = mz_u8_decode(r, &cnt);
    MzSB b; sb_init(&b);
    for (int64_t k = 0; k < cnt; k++) {
        uint32_t c = cs[k];
        if (up) {
            int m = mz_uc_multi(c, mz_uc_up_multi, mz_uc_up_multi_n);
            if (m >= 0) { for (int j = 1; j < 4; j++) if (mz_uc_up_multi[m][j]) sb_u8(&b, mz_uc_up_multi[m][j]); }
            else sb_u8(&b, mz_uc_map(c, mz_uc_up, mz_uc_up_n));
        } else if (c == 0x3A3) {
            int64_t j = k - 1; while (j >= 0 && mz_uc_ignorable(cs[j])) j--;
            int before = j >= 0 && mz_uc_cased_p(cs[j]);
            j = k + 1; while (j < cnt && mz_uc_ignorable(cs[j])) j++;
            int after = j < cnt && mz_uc_cased_p(cs[j]);
            sb_u8(&b, before && !after ? 0x3C2 : 0x3C3);
        } else {
            int m = mz_uc_multi(c, mz_uc_lo_multi, mz_uc_lo_multi_n);
            if (m >= 0) { for (int j = 1; j < 4; j++) if (mz_uc_lo_multi[m][j]) sb_u8(&b, mz_uc_lo_multi[m][j]); }
            else sb_u8(&b, mz_uc_map(c, mz_uc_lo, mz_uc_lo_n));
        }
    }
    free(cs);
    return sb_done(&b);
}

#define NEED(c, what) if (!(c)) mz_panicf(site, "internal error: bad receiver for `%s`", what)
BI(core_panic) { UNUSED; NEED(r.t == T_STR, "core_panic"); mz_panic(site, STR(r)->s); }
BI(chars) {
    UNUSED; NEED(r.t == T_STR, "chars");
    MzVec *o = mz_vec_new(0); const char *s = STR(r)->s; int64_t n = STR(r)->len, i = 0;
    while (i < n) { int64_t st = i; mz_u8_next(s, n, &i); mz_vec_push(o, mz_str(s + st, i - st)); }
    return mz_obj(T_LIST, o);
}
BI(codes) {
    UNUSED; NEED(r.t == T_STR, "codes");
    MzVec *o = mz_vec_new(0); const char *s = STR(r)->s; int64_t n = STR(r)->len, i = 0;
    while (i < n) mz_vec_push(o, mz_int(mz_u8_next(s, n, &i)));
    return mz_obj(T_LIST, o);
}
BI(to_char) {
    UNUSED; NEED(r.t == T_INT, "to_char");
    if (!mz_scalar(r.u.i)) mz_panicf(site, "%lld is not a Unicode scalar value", (long long)r.u.i);
    MzSB b; sb_init(&b); sb_u8(&b, (uint32_t)r.u.i); return sb_done(&b);
}
BI(str_find) {
    UNUSED; NEED(r.t == T_STR && a0.t == T_STR, "find");
    int64_t sn = STR(a0)->len;
    const char *p = mz_memmem(STR(r)->s, STR(r)->len, sn ? STR(a0)->s : "", sn);
    return p ? mz_some(mz_int(mz_str_position(STR(r), p - STR(r)->s))) : mz_none();
}
BI(replace) {
    UNUSED; NEED(r.t == T_STR && a0.t == T_STR && a1.t == T_STR, "replace");
    int64_t pn = STR(a0)->len;
    if (!pn) return mz_dup(r);
    MzSB b; sb_init(&b);
    const char *s = STR(r)->s; int64_t n = STR(r)->len, i = 0;
    while (i <= n) {
        const char *p = mz_memmem(s + i, n - i, STR(a0)->s, pn);
        if (!p) { sb_put(&b, s + i, (size_t)(n - i)); break; }
        sb_put(&b, s + i, (size_t)(p - (s + i)));
        sb_put(&b, STR(a1)->s, (size_t)STR(a1)->len);
        i = (p - s) + pn;
    }
    return sb_done(&b);
}
BI(str_slice) {
    UNUSED; NEED(r.t == T_STR, "slice");
    int64_t lo = mz_toi(a0), hi = mz_toi(a1), n = mz_str_count(STR(r));
    if (lo < 0 || hi < lo || hi > n) mz_panicf(site, "slice %lld..<%lld is out of range for length %lld", (long long)lo, (long long)hi, (long long)n);
    int64_t a = mz_str_offset(STR(r), lo, n), z = mz_str_offset(STR(r), hi, n);
    return mz_str(STR(r)->s + a, z - a);
}
BI(repeat) {
    UNUSED; NEED(r.t == T_STR, "repeat");
    int64_t k = mz_toi(a0), n = STR(r)->len;
    if (k < 0) mz_panicf(site, "repeat count %lld is negative", (long long)k);
    if (n && k > (INT64_C(1) << 30) / n) mz_panicf(site, "repeat result is too long");
    MzSB b; sb_init(&b);
    for (int64_t i = 0; i < k; i++) sb_put(&b, STR(r)->s, (size_t)n);
    return sb_done(&b);
}
BI(format_float) {
    UNUSED; NEED(r.t == T_FLOAT, "format");
    int64_t p = mz_toi(a0);
    if (p < 0 || p > 30) mz_panicf(site, "format precision %lld is out of range 0..30", (long long)p);
    double f = r.u.f;
    if (isnan(f)) return mz_str("NaN", 3);
    if (isinf(f)) return f > 0 ? mz_str("inf", 3) : mz_str("-inf", 4);
    char buf[400];
    int k = snprintf(buf, sizeof buf, "%.*f", (int)p, f);
    return mz_str(buf, k);
}
/* `pow`: our own, so that every system and backend gives the same last digit. The interpreter
 * has the same steps in pow.rs; change both together. Within 0.52 units in the last place.
 * ln x is computed as a sum of two doubles from a table and a short series, multiplied by y,
 * and the exponential of that from a second table. Needs -ffp-contract=off. */
#define MZ_POW_LN2_HI 0x3fe62e42fefa3800ULL /* 0.6931471805598903 */
#define MZ_POW_LN2_LO 0x3d2ef35793c76730ULL /* 5.497923018708371e-14 */
#define MZ_POW_INV_LN2N 0x40671547652b82feULL /* 184.6649652337873 */
#define MZ_POW_LN2N_HI 0x3f762e42fef80000ULL /* 0.005415212347998022 */
#define MZ_POW_LN2N_LO 0x3d41cf79abc9e3b4ULL /* 1.2655086083325438e-13 */
/* 1/c, -ln(1/c) and the rest of it, for the 128 parts of [0x1.6955p-1, 0x1.6955p0) */
static const uint64_t mz_pow_log[384] = {
    0x3ff6980000000000, 0xbfd615ddb4bec000, 0xbd13c7ca90bc04b2,
    0x3ff6800000000000, 0xbfd5d1bdbf581000, 0x3d38d6bdc9c7c238,
    0x3ff6600000000000, 0xbfd5767717456000, 0x3d364ead9524d7ca,
    0x3ff6400000000000, 0xbfd51aad872e0000, 0x3d3f4bd8db0a7cc1,
    0x3ff6200000000000, 0xbfd4be5f95778000, 0x3d3d7c92cd9ad824,
    0x3ff6000000000000, 0xbfd4618bc21c6000, 0x3d13d82f484c84cc,
    0x3ff5e00000000000, 0xbfd404308686a000, 0xbd3f8ef43049f7d3,
    0x3ff5c80000000000, 0xbfd3bdd24eb15000, 0x3d3257b4970e6ed9,
    0x3ff5a80000000000, 0xbfd35f865c933000, 0x3d3b07de4ea1a54a,
    0x3ff5880000000000, 0xbfd300aead063000, 0xbd342f568b75fcac,
    0x3ff5700000000000, 0xbfd2b9303ab8a000, 0x3d26db12d6bfb0a5,
    0x3ff5500000000000, 0xbfd2596010df7000, 0xbd38e7bc224ea3e3,
    0x3ff5380000000000, 0xbfd2112559861000, 0xbd382e78ba2950c4,
    0x3ff5180000000000, 0xbfd1b05791f08000, 0x3d32dd466dc55e2d,
    0x3ff5000000000000, 0xbfd1675cababa000, 0xbd38380e731f55c4,
    0x3ff4e00000000000, 0xbfd1058bf9ae5000, 0x3d34ab9d817d52cd,
    0x3ff4c80000000000, 0xbfd0bbccdb0d2000, 0xbd32f32ccc5dcdfb,
    0x3ff4a80000000000, 0xbfd058f3c703f000, 0x3d30e866bcd236ad,
    0x3ff4900000000000, 0xbfd00e6c45ad5000, 0xbcdcc68d52e01203,
    0x3ff4780000000000, 0xbfcf871b28956000, 0x3d3f75fd6a526efe,
    0x3ff4600000000000, 0xbfcef0adcbdc6000, 0x3d2b26b79c86af24,
    0x3ff4400000000000, 0xbfce27076e2b0000, 0x3d3a342c2af0003c,
    0x3ff4280000000000, 0xbfcd8ef91af32000, 0x3d15105fc364c784,
    0x3ff4100000000000, 0xbfccf6354e09c000, 0xbd2771239a07d55b,
    0x3ff3f80000000000, 0xbfcc5cba543ae000, 0xbd20929decb454fc,
    0x3ff3e00000000000, 0xbfcbc286742d8000, 0xbd39ac53f39d121c,
    0x3ff3c80000000000, 0xbfcb2797ee464000, 0x3d3be88a906d00a9,
    0x3ff3b00000000000, 0xbfca8becfc882000, 0xbd3e3185cf21b9cf,
    0x3ff3980000000000, 0xbfc9ef83d276a000, 0x3d2730b7b3f9ce00,
    0x3ff3800000000000, 0xbfc9525a9cf46000, 0x3d3297137d9f158f,
    0x3ff3680000000000, 0xbfc8b46f82236000, 0xbd12d9f2102dd7c9,
    0x3ff3500000000000, 0xbfc815c0a1436000, 0x3d302a52f9201ce8,
    0x3ff3380000000000, 0xbfc7764c128f2000, 0xbd0274903479e3d1,
    0x3ff3200000000000, 0xbfc6d60fe719e000, 0x3d3bc6e557134767,
    0x3ff3080000000000, 0xbfc6350a28aaa000, 0xbd2d5ec0ab8163af,
    0x3ff2f00000000000, 0xbfc59338d9982000, 0xbcf0ba68b7555d4a,
    0x3ff2e00000000000, 0xbfc526e5e3a1c000, 0x3d3790ba37fc5238,
    0x3ff2c80000000000, 0xbfc483bccce6e000, 0xbd1eea52723f6369,
    0x3ff2b00000000000, 0xbfc3dfc2b0ecc000, 0xbd28a72a62b8c13f,
    0x3ff2980000000000, 0xbfc33af575770000, 0xbd3c9ecca2fe72a5,
    0x3ff2880000000000, 0xbfc2cca0f5f60000, 0x3d3b5ef191aff120,
    0x3ff2700000000000, 0xbfc2266f190a6000, 0x3d24d20ab840e7f6,
    0x3ff2580000000000, 0xbfc17f6458fca000, 0xbd2843fad093c8dc,
    0x3ff2480000000000, 0xbfc10f8e42254000, 0x3d293b3843396307,
    0x3ff2300000000000, 0xbfc0671512ca6000, 0x3d2a47579cdc0a3d,
    0x3ff2200000000000, 0xbfbfec9131dc0000, 0x3d354555d1ae6607,
    0x3ff2080000000000, 0xbfbe98b549670000, 0xbd34677489c50e97,
    0x3ff1f00000000000, 0xbfbd4313d66cc000, 0x3d29454379135713,
    0x3ff1e00000000000, 0xbfbc5e548f5bc000, 0xbd1d0c57585fbe06,
    0x3ff1c80000000000, 0xbfbb05b49bee4000, 0xbd0ff22c18f84a5e,
    0x3ff1b80000000000, 0xbfba1ef1d8060000, 0xbd3cd4176df97bcb,
    0x3ff1a80000000000, 0xbfb9375e55594000, 0xbd3eddc37380c364,
    0x3ff1900000000000, 0xbfb7da766d7b0000, 0xbd32cc844480c89b,
    0x3ff1800000000000, 0xbfb6f0d28ae58000, 0x3d34b4641b664613,
    0x3ff1680000000000, 0xbfb590cafdf00000, 0xbd3c284f5722abaa,
    0x3ff1580000000000, 0xbfb4a50d3aa1c000, 0x3d2f7fe1308973e2,
    0x3ff1480000000000, 0xbfb3b87598b1c000, 0x3d22241594aca313,
    0x3ff1300000000000, 0xbfb253f62f0a0000, 0xbd3416f8fb69a701,
    0x3ff1200000000000, 0xbfb16536eea38000, 0x3d147c5e768fa309,
    0x3ff1100000000000, 0xbfb0759835990000, 0x3d3b8ecfe4b59987,
    0x3ff0f80000000000, 0xbfae19070c278000, 0x3d2fea4664629e86,
    0x3ff0e80000000000, 0xbfac355dd0920000, 0xbd2f2ccc9abf8388,
    0x3ff0d80000000000, 0xbfaa4fe9ffa40000, 0x3d36e584a0402925,
    0x3ff0c80000000000, 0xbfa868a830840000, 0x3d12623a134ac693,
    0x3ff0b80000000000, 0xbfa67f94f0948000, 0xbd3ecc1f3e7e4ed7,
    0x3ff0a00000000000, 0xbfa39e87b9fe8000, 0xbd3eafd480ad9015,
    0x3ff0900000000000, 0xbfa1b0d989240000, 0x3d33401e9ae889bb,
    0x3ff0800000000000, 0xbf9f829b0e780000, 0xbd2980267c7e09e4,
    0x3ff0700000000000, 0xbf9b9fc027b00000, 0x3d3b9a010ae6922a,
    0x3ff0600000000000, 0xbf97b91b07d60000, 0x3d33b955b602ace4,
    0x3ff0500000000000, 0xbf93cea443470000, 0x3d36a2c432d6a40b,
    0x3ff0400000000000, 0xbf8fc0a8b0fc0000, 0xbcdf1e7cf6d3a69c,
    0x3ff0300000000000, 0xbf87dc475f820000, 0x3d3eb1245b5da1f5,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3fef700000000000, 0x3f9228fb1fea0000, 0x3d2713e3284991fe,
    0x3fef400000000000, 0x3f98492528c90000, 0xbd2aa0ba325a0c34,
    0x3fef000000000000, 0x3fa0415d89e78000, 0xbd3dddc7f461c516,
    0x3feec00000000000, 0x3fa466aed42e0000, 0xbd2c167375bdfd28,
    0x3fee800000000000, 0x3fa894aa149f8000, 0x3d39a19a8be97661,
    0x3fee500000000000, 0x3fabbcebfc690000, 0xbd17bf868c317c2a,
    0x3fee100000000000, 0x3faffa6911ab8000, 0x3d23008c98381a8f,
    0x3fede00000000000, 0x3fb1973bd1464000, 0x3d3566d154f930b3,
    0x3feda00000000000, 0x3fb3bdf5a7d20000, 0xbd319bd0ad125895,
    0x3fed700000000000, 0x3fb55e10050e0000, 0x3d0c1d740c53c72e,
    0x3fed400000000000, 0x3fb700d30aeac000, 0x3cec1e8da99ded32,
    0x3fed000000000000, 0x3fb9335e5d594000, 0x3d23115c3abd47da,
    0x3fecd00000000000, 0x3fbadc77ee5b0000, 0xbd3573b209c31904,
    0x3feca00000000000, 0x3fbc885801bc4000, 0x3d2646d1c65aacd3,
    0x3fec700000000000, 0x3fbe3707ee304000, 0x3d20f684e6766abd,
    0x3fec300000000000, 0x3fc03cdc0a51e000, 0x3d381a9cf169fc5c,
    0x3fec000000000000, 0x3fc1178e8227e000, 0x3d21ef78ce2d07f2,
    0x3febd00000000000, 0x3fc1f3b925f26000, 0xbd15f74e9b083633,
    0x3feba00000000000, 0x3fc2d1610c868000, 0x3d039d6ccb81b4a1,
    0x3feb700000000000, 0x3fc3b08b67580000, 0xbd3aade8f29320fb,
    0x3feb400000000000, 0x3fc4913d8333c000, 0xbd353e43558124c4,
    0x3feb200000000000, 0x3fc527e5e4a1c000, 0xbd34e60b8d4b411d,
    0x3feaf00000000000, 0x3fc60b3100b0a000, 0xbd371456c988f814,
    0x3feac00000000000, 0x3fc6f0128b756000, 0x3d3577390d31ef0f,
    0x3fea900000000000, 0x3fc7d6903caf6000, 0xbd24c06b17c301d7,
    0x3fea600000000000, 0x3fc8beafeb390000, 0xbd073d54aae92cd1,
    0x3fea400000000000, 0x3fc95a5adcf70000, 0x3d07f22858a0ff6f,
    0x3fea100000000000, 0x3fca454082e6a000, 0x3d360a77c81f7171,
    0x3fe9e00000000000, 0x3fcb31d8575bc000, 0x3d3c794e562a63cb,
    0x3fe9c00000000000, 0x3fcbd087383be000, 0xbd2d4bc4595412b6,
    0x3fe9900000000000, 0x3fccc000c9db4000, 0xbd1d6d585d57aff9,
    0x3fe9700000000000, 0x3fcd60a17f904000, 0xbd35d6e06fc20d39,
    0x3fe9400000000000, 0x3fce530effe72000, 0xbd3fdbdbb13f7c18,
    0x3fe9200000000000, 0x3fcef5ade4dd0000, 0xbcca211565bb8e11,
    0x3fe8f00000000000, 0x3fcfeb2233ea0000, 0x3d2f3418de00938b,
    0x3fe8d00000000000, 0x3fd047e60cde8000, 0x3d2dbdf10d397f3c,
    0x3fe8a00000000000, 0x3fd0c42d67616000, 0x3d27188b163ceae9,
    0x3fe8800000000000, 0x3fd1178e8227e000, 0x3d31ef78ce2d07f2,
    0x3fe8600000000000, 0x3fd16b5ccbad0000, 0xbd323299042d74bf,
    0x3fe8300000000000, 0x3fd1e9e16788a000, 0xbd382eaed3c8b65e,
    0x3fe8100000000000, 0x3fd23ec5991ec000, 0xbd36dbe448a2e522,
    0x3fe7f00000000000, 0x3fd2941afb187000, 0xbd3210c2b730e28b,
    0x3fe7d00000000000, 0x3fd2e9e2bce12000, 0x3d24300c128d1dc2,
    0x3fe7a00000000000, 0x3fd36b6776be1000, 0x3d116ecdb0f177c8,
    0x3fe7800000000000, 0x3fd3c25277333000, 0x3d183b54b606bd5c,
    0x3fe7600000000000, 0x3fd419b423d5f000, 0xbd3ce379226de3ec,
    0x3fe7400000000000, 0x3fd4718dc271c000, 0x3d306c18fb4c14c5,
    0x3fe7200000000000, 0x3fd4c9e09e173000, 0xbd2e20891b0ad8a4,
    0x3fe7000000000000, 0x3fd522ae0738a000, 0x3d2ebe708164c759,
    0x3fe6e00000000000, 0x3fd57bf753c8d000, 0x3d1fadedee5d40ef,
    0x3fe6c00000000000, 0x3fd5d5bddf596000, 0xbd0a0b2a08a465dc,
};
/* 2^(j/128) and the rest of it */
static const uint64_t mz_pow_exp[256] = {
    0x3ff0000000000000, 0x0000000000000000, 0x3ff0163da9fb3335, 0x3c9b61299ab8cdb7,
    0x3ff02c9a3e778061, 0xbc719083535b085d, 0x3ff04315e86e7f85, 0xbc90a31c1977c96e,
    0x3ff059b0d3158574, 0x3c8d73e2a475b465, 0x3ff0706b29ddf6de, 0xbc8c91dfe2b13c27,
    0x3ff0874518759bc8, 0x3c6186be4bb284ff, 0x3ff09e3ecac6f383, 0x3c91487818316136,
    0x3ff0b5586cf9890f, 0x3c98a62e4adc610b, 0x3ff0cc922b7247f7, 0x3c901edc16e24f71,
    0x3ff0e3ec32d3d1a2, 0x3c403a1727c57b53, 0x3ff0fb66affed31b, 0xbc6b9bedc44ebd7b,
    0x3ff11301d0125b51, 0xbc96c51039449b3a, 0x3ff12abdc06c31cc, 0xbc51b514b36ca5c7,
    0x3ff1429aaea92de0, 0xbc932fbf9af1369e, 0x3ff15a98c8a58e51, 0x3c82406ab9eeab0a,
    0x3ff172b83c7d517b, 0xbc819041b9d78a76, 0x3ff18af9388c8dea, 0xbc911023d1970f6c,
    0x3ff1a35beb6fcb75, 0x3c8e5b4c7b4968e4, 0x3ff1bbe084045cd4, 0xbc995386352ef607,
    0x3ff1d4873168b9aa, 0x3c9e016e00a2643c, 0x3ff1ed5022fcd91d, 0xbc91df98027bb78c,
    0x3ff2063b88628cd6, 0x3c8dc775814a8495, 0x3ff21f49917ddc96, 0x3c82a97e9494a5ee,
    0x3ff2387a6e756238, 0x3c99b07eb6c70573, 0x3ff251ce4fb2a63f, 0x3c8ac155bef4f4a4,
    0x3ff26b4565e27cdd, 0x3c82bd339940e9d9, 0x3ff284dfe1f56381, 0xbc9a4c3a8c3f0d7e,
    0x3ff29e9df51fdee1, 0x3c8612e8afad1255, 0x3ff2b87fd0dad990, 0xbc410adcd6381aa4,
    0x3ff2d285a6e4030b, 0x3c90024754db41d5, 0x3ff2ecafa93e2f56, 0x3c71ca0f45d52383,
    0x3ff306fe0a31b715, 0x3c86f46ad23182e4, 0x3ff32170fc4cd831, 0x3c8a9ce78e18047c,
    0x3ff33c08b26416ff, 0x3c932721843659a6, 0x3ff356c55f929ff1, 0xbc8b5cee5c4e4628,
    0x3ff371a7373aa9cb, 0xbc963aeabf42eae2, 0x3ff38cae6d05d866, 0xbc9e958d3c9904bd,
    0x3ff3a7db34e59ff7, 0xbc75e436d661f5e3, 0x3ff3c32dc313a8e5, 0xbc9efff8375d29c3,
    0x3ff3dea64c123422, 0x3c8ada0911f09ebc, 0x3ff3fa4504ac801c, 0xbc97d023f956f9f3,
    0x3ff4160a21f72e2a, 0xbc5ef3691c309278, 0x3ff431f5d950a897, 0xbc81c7dde35f7999,
    0x3ff44e086061892d, 0x3c489b7a04ef80d0, 0x3ff46a41ed1d0057, 0x3c9c944bd1648a76,
    0x3ff486a2b5c13cd0, 0x3c73c1a3b69062f0, 0x3ff4a32af0d7d3de, 0x3c99cb62f3d1be56,
    0x3ff4bfdad5362a27, 0x3c7d4397afec42e2, 0x3ff4dcb299fddd0d, 0x3c98ecdbbc6a7833,
    0x3ff4f9b2769d2ca7, 0xbc94b309d25957e3, 0x3ff516daa2cf6642, 0xbc8f768569bd93ef,
    0x3ff5342b569d4f82, 0xbc807abe1db13cad, 0x3ff551a4ca5d920f, 0xbc8d689cefede59b,
    0x3ff56f4736b527da, 0x3c99bb2c011d93ad, 0x3ff58d12d497c7fd, 0x3c8295e15b9a1de8,
    0x3ff5ab07dd485429, 0x3c96324c054647ad, 0x3ff5c9268a5946b7, 0x3c3c4b1b816986a2,
    0x3ff5e76f15ad2148, 0x3c9ba6f93080e65e, 0x3ff605e1b976dc09, 0xbc93e2429b56de47,
    0x3ff6247eb03a5585, 0xbc9383c17e40b497, 0x3ff6434634ccc320, 0xbc8c483c759d8933,
    0x3ff6623882552225, 0xbc9bb60987591c34, 0x3ff68155d44ca973, 0x3c6038ae44f73e65,
    0x3ff6a09e667f3bcd, 0xbc9bdd3413b26456, 0x3ff6c012750bdabf, 0xbc72895667ff0b0d,
    0x3ff6dfb23c651a2f, 0xbc6bbe3a683c88ab, 0x3ff6ff7df9519484, 0xbc883c0f25860ef6,
    0x3ff71f75e8ec5f74, 0xbc816e4786887a99, 0x3ff73f9a48a58174, 0xbc90a8d96c65d53c,
    0x3ff75feb564267c9, 0xbc90245957316dd3, 0x3ff780694fde5d3f, 0x3c9866b80a02162d,
    0x3ff7a11473eb0187, 0xbc841577ee04992f, 0x3ff7c1ed0130c132, 0x3c9f124cd1164dd6,
    0x3ff7e2f336cf4e62, 0x3c705d02ba15797e, 0x3ff80427543e1a12, 0xbc927c86626d972b,
    0x3ff82589994cce13, 0xbc9d4c1dd41532d8, 0x3ff8471a4623c7ad, 0xbc88d684a341cdfb,
    0x3ff868d99b4492ed, 0xbc9fc6f89bd4f6ba, 0x3ff88ac7d98a6699, 0x3c9994c2f37cb53a,
    0x3ff8ace5422aa0db, 0x3c96e9f156864b27, 0x3ff8cf3216b5448c, 0xbc70d55e32e9e3aa,
    0x3ff8f1ae99157736, 0x3c85cc13a2e3976c, 0x3ff9145b0b91ffc6, 0xbc9dd6792e582524,
    0x3ff93737b0cdc5e5, 0xbc675fc781b57ebc, 0x3ff95a44cbc8520f, 0xbc764b7c96a5f039,
    0x3ff97d829fde4e50, 0xbc9d185b7c1b85d1, 0x3ff9a0f170ca07ba, 0xbc9173bd91cee632,
    0x3ff9c49182a3f090, 0x3c7c7c46b071f2be, 0x3ff9e86319e32323, 0x3c7824ca78e64c6e,
    0x3ffa0c667b5de565, 0xbc9359495d1cd533, 0x3ffa309bec4a2d33, 0x3c96305c7ddc36ab,
    0x3ffa5503b23e255d, 0xbc9d2f6edb8d41e1, 0x3ffa799e1330b358, 0x3c9bcb7ecac563c7,
    0x3ffa9e6b5579fdbf, 0x3c90fac90ef7fd31, 0x3ffac36bbfd3f37a, 0xbc8f9234cae76cd0,
    0x3ffae89f995ad3ad, 0x3c97a1cd345dcc81, 0x3ffb0e07298db666, 0xbc9bdef54c80e425,
    0x3ffb33a2b84f15fb, 0xbc62805e3084d708, 0x3ffb59728de5593a, 0xbc9c71dfbbba6de3,
    0x3ffb7f76f2fb5e47, 0xbc75584f7e54ac3b, 0x3ffba5b030a1064a, 0xbc9efcd30e54292e,
    0x3ffbcc1e904bc1d2, 0x3c823dd07a2d9e84, 0x3ffbf2c25bd71e09, 0xbc9efdca3f6b9c73,
    0x3ffc199bdd85529c, 0x3c811065895048dd, 0x3ffc40ab5fffd07a, 0x3c9b4537e083c60a,
    0x3ffc67f12e57d14b, 0x3c92884dff483cad, 0x3ffc8f6d9406e7b5, 0x3c71acbc48805c44,
    0x3ffcb720dcef9069, 0x3c7503cbd1e949db, 0x3ffcdf0b555dc3fa, 0xbc8dd83b53829d72,
    0x3ffd072d4a07897c, 0xbc9cbc3743797a9c, 0x3ffd2f87080d89f2, 0xbc9d487b719d8578,
    0x3ffd5818dcfba487, 0x3c82ed02d75b3707, 0x3ffd80e316c98398, 0xbc911ec18beddfe8,
    0x3ffda9e603db3285, 0x3c9c2300696db532, 0x3ffdd321f301b460, 0x3c92da5778f018c3,
    0x3ffdfc97337b9b5f, 0xbc91a5cd4f184b5c, 0x3ffe264614f5a129, 0xbc97b627817a1496,
    0x3ffe502ee78b3ff6, 0x3c839e8980a9cc8f, 0x3ffe7a51fbc74c83, 0x3c92d522ca0c8de2,
    0x3ffea4afa2a490da, 0xbc9e9c23179c2893, 0x3ffecf482d8e67f1, 0xbc9c93f3b411ad8c,
    0x3ffefa1bee615a27, 0x3c9dc7f486a4b6b0, 0x3fff252b376bba97, 0x3c93a1a5bf0d8e43,
    0x3fff50765b6e4540, 0x3c99d3e12dd8a18b, 0x3fff7bfdad9cbe14, 0xbc9dbb12d006350a,
    0x3fffa7c1819e90d8, 0x3c874853f3a5931e, 0x3fffd3c22b8f71f1, 0x3c62eb74966579e7,
};
static double mz_pow_bits(uint64_t u) { double d; memcpy(&d, &u, 8); return d; }
static uint64_t mz_pow_u(double d) { uint64_t u; memcpy(&u, &d, 8); return u; }
/* a + b = s + *e exactly (Knuth). */
static double mz_two_sum(double a, double b, double *e) {
    double s = a + b, bb = s - a;
    *e = (a - (s - bb)) + (b - bb);
    return s;
}
/* ln of the finite positive number with the bits `ix` (subnormals included), as *hi + *lo. */
static void mz_pow_ln(uint64_t ix, double *hi, double *lo) {
    int64_t k0 = 0;
    if (ix < 0x0010000000000000ULL) { ix = mz_pow_u(mz_pow_bits(ix) * 4503599627370496.0); k0 = -52; }
    uint64_t tmp = ix - 0x3fe6955500000000ULL;
    int i = (int)((tmp >> 45) & 127);
    int64_t k = ((int64_t)tmp >> 52) + k0;
    uint64_t iz = ix - (tmp & 0xfff0000000000000ULL);
    double z = mz_pow_bits(iz), kd = (double)k;
    double invc = mz_pow_bits(mz_pow_log[3 * i]), logc = mz_pow_bits(mz_pow_log[3 * i + 1]), tail = mz_pow_bits(mz_pow_log[3 * i + 2]);
    /* r = z / c - 1, exactly, as rh + rl */
    double zh = mz_pow_bits(iz & 0xffffffff00000000ULL), zl = z - zh;
    double rl, rh = mz_two_sum(zh * invc - 1.0, zl * invc, &rl);
    double t1 = kd * mz_pow_bits(MZ_POW_LN2_HI) + logc;
    double e1, s = mz_two_sum(t1, rh, &e1);
    /* rh^2 = p + pe: the square of the upper half of rh is exact */
    double rhh = mz_pow_bits(mz_pow_u(rh) & 0xfffffffff8000000ULL);
    double p = rhh * rhh, pe = (rh - rhh) * (rh + rhh);
    double e2, s2 = mz_two_sum(s, -0.5 * p, &e2);
    /* r^3/3 - r^4/4 + ... + r^11/11, in pairs so that they are computed side by side */
    double r = rh, r2 = r * r, r4 = r2 * r2;
    double poly = r2 * r * ((1.0 / 3 - r * (1.0 / 4)) + r2 * (1.0 / 5 - r * (1.0 / 6)) + r4 * ((1.0 / 7 - r * (1.0 / 8)) + r2 * (1.0 / 9 - r * (1.0 / 10)) + r4 * (1.0 / 11)));
    double low = kd * mz_pow_bits(MZ_POW_LN2_LO) + tail + rl + e1 + e2 - 0.5 * pe - rh * rl + r2 * rl + poly;
    *hi = s2 + low;
    *lo = s2 - *hi + low;
}
/* (+-) e^(x + xtail), for |x| <= 746. */
static double mz_pow_exp_of(double x, double xtail, uint64_t sign) {
    /* n = round(x * 128 / ln 2), and r = x - n * ln 2 / 128 */
    double shift = 6755399441055744.0, kd = x * mz_pow_bits(MZ_POW_INV_LN2N) + shift;
    int64_t n = (int64_t)(mz_pow_u(kd) - mz_pow_u(shift));
    kd -= shift;
    double rr = x - kd * mz_pow_bits(MZ_POW_LN2N_HI);
    double tail = xtail - kd * mz_pow_bits(MZ_POW_LN2N_LO);
    double r = rr + tail;
    double tmp = rr + (tail + r * r * ((0.5 + r * (1.0 / 6)) + r * r * (1.0 / 24 + r * (1.0 / 120))));
    int j = (int)(n & 127);
    int64_t e = (n - j) / 128;
    double th = mz_pow_bits(mz_pow_exp[2 * j]), tl = mz_pow_bits(mz_pow_exp[2 * j + 1]);
    double corr = tl + th * tmp;
    double v;
    if (e < -1021) {
        /* the result may be subnormal: round once, at its precision (ARM's way) */
        double scale = mz_pow_bits((uint64_t)(e + 1022 + 1023) << 52);
        double sh = scale * th, sc = scale * corr, y = sh + sc;
        if (y < 1.0) {
            double l = sh - y + sc, h = 1.0 + y;
            l = 1.0 - h + y + l;
            y = (h + l) - 1.0;
        }
        v = y * mz_pow_bits(0x0010000000000000ULL);
    } else if (e > 1022) {
        v = (th + corr) * mz_pow_bits((uint64_t)(e - 2 + 1023) << 52) * 4.0;
    } else {
        v = (th + corr) * mz_pow_bits((uint64_t)(e + 1023) << 52);
    }
    return mz_pow_bits(mz_pow_u(v) | sign);
}
/* 0: not an integer; 1: odd; 2: even. `u` is finite and not zero. */
static int mz_pow_int(uint64_t u) {
    int e = (int)((u >> 52) & 0x7ff);
    if (e < 1023) return 0;
    if (e > 1023 + 52) return 2;
    if (u & ((1ULL << (1023 + 52 - e)) - 1)) return 0;
    return (u & (1ULL << (1023 + 52 - e))) ? 1 : 2;
}
/* The special cases are those of C99 Annex F; every NaN that comes out is the same one. */
static double mz_pow(double x, double y) {
    const uint64_t inf = 0x7ff0000000000000ULL, one = 0x3ff0000000000000ULL, top = 0x8000000000000000ULL;
    uint64_t ix = mz_pow_u(x), iy = mz_pow_u(y), ax = ix & ~top, ay = iy & ~top;
    if (ay == 0 || ix == one) return 1.0;
    if (ax > inf || ay > inf) return mz_pow_bits(0x7ff8000000000000ULL);
    if (ay == inf) {
        if (ax == one) return 1.0;
        return (ax < one) == (int)(iy >> 63) ? mz_pow_bits(inf) : 0.0;
    }
    uint64_t sign = 0;
    if (ax == 0 || ax == inf) {
        uint64_t mag = (ax == 0) == (int)(iy >> 63) ? inf : 0;
        return mz_pow_bits(mag | (mz_pow_int(iy) == 1 ? ix & top : 0));
    }
    if (ix >> 63) {
        int kind = mz_pow_int(iy);
        if (kind == 0) return mz_pow_bits(0x7ff8000000000000ULL);
        if (kind == 1) sign = top;
        ix = ax;
    }
    /* |y| so small that x^y rounds to 1, or so large that it overflows or vanishes */
    if (ay < 0x3be0000000000000ULL) return mz_pow_bits(one | sign);
    if (ay > 0x43f0000000000000ULL) {
        if (ix == one) return mz_pow_bits(one | sign);
        return mz_pow_bits(((ix > one) == !(iy >> 63) ? inf : 0) | sign);
    }
    double hi, lo;
    mz_pow_ln(ix, &hi, &lo);
    double yh = mz_pow_bits(iy & 0xfffffffff8000000ULL), yl = y - yh;
    double hh = mz_pow_bits(mz_pow_u(hi) & 0xfffffffff8000000ULL), hl = hi - hh;
    double p = y * hi;
    double tail = ((yh * hh - p) + yh * hl + yl * hh) + yl * hl + y * lo;
    if (p > 709.79) return mz_pow_bits(inf | sign);
    if (p < -745.2) return mz_pow_bits(sign);
    return mz_pow_exp_of(p, tail, sign);
}
BI(powf) { UNUSED; return mz_float(mz_pow(r.u.f, a0.u.f)); }
BI(is_nan) { UNUSED; return mz_bool(isnan(r.u.f)); }
/* On a sized integer the result keeps the receiver's type, reduced to its width. */
MZ_INLINE V mz_bits(V r, uint64_t x) { return MZ_ISSIZED(r.t) ? mz_sized(r.t, mz_sz_wrap(r.t, x)) : mz_int((int64_t)x); }
BI(bit_and) { UNUSED; return mz_bits(r, (uint64_t)r.u.i & (uint64_t)a0.u.i); }
BI(bit_or) { UNUSED; return mz_bits(r, (uint64_t)r.u.i | (uint64_t)a0.u.i); }
BI(bit_xor) { UNUSED; return mz_bits(r, (uint64_t)r.u.i ^ (uint64_t)a0.u.i); }
BI(bit_not) { UNUSED; return mz_bits(r, ~(uint64_t)r.u.i); }
MZ_INLINE V mz_shift(V r, V a0, const char *site, int left) {
    int64_t k = mz_toi(a0);
    if (MZ_ISSIZED(r.t)) {
        int bits = mz_szbits[MZ_SZK(r.t)];
        if (k < 0 || k >= bits) mz_panicf(site, "shift amount %lld is out of range 0..%d (%s)", (long long)k, bits - 1, mz_szname[MZ_SZK(r.t)]);
        if (left) return mz_bits(r, (uint64_t)r.u.i << k);
        /* arithmetic on the signed types (the value is sign-extended), logical on the unsigned ones */
        return r.t <= T_I64 ? mz_sized(r.t, r.u.i < 0 ? ~(~r.u.i >> k) : r.u.i >> k) : mz_sized(r.t, (int64_t)((uint64_t)r.u.i >> k));
    }
    if (k < 0 || k > 63) mz_panicf(site, "shift amount %lld is out of range 0..63", (long long)k);
    uint64_t x = (uint64_t)r.u.i;
    return mz_int((int64_t)(left ? x << k : x >> k));
}
BI(shift_left) { (void)a1; return mz_shift(r, a0, site, 1); }
BI(shift_right) { (void)a1; return mz_shift(r, a0, site, 0); }
BI(wrapping_add) { UNUSED; return mz_bits(r, (uint64_t)r.u.i + (uint64_t)a0.u.i); }
BI(wrapping_sub) { UNUSED; return mz_bits(r, (uint64_t)r.u.i - (uint64_t)a0.u.i); }
BI(wrapping_mul) { UNUSED; return mz_bits(r, (uint64_t)r.u.i * (uint64_t)a0.u.i); }
BI(to_millis) { UNUSED; return mz_int(r.u.i); }
BI(dur_add) { UNUSED; int64_t v; if (__builtin_add_overflow(r.u.i, a0.u.i, &v)) mz_panicf(site, "duration overflow"); return mz_dur(v); }
BI(dur_sub) { UNUSED; int64_t v; if (__builtin_sub_overflow(r.u.i, a0.u.i, &v)) mz_panicf(site, "duration overflow"); return mz_dur(v); }

#define LIST_RECV(what) NEED(r.t == T_LIST, what); MzVec *L = VEC(r)
BI(binary_search) {
    UNUSED; LIST_RECV("binary_search");
    int64_t lo = 0, hi = L->len;
    V want = mz_order_form(a0, site);
    while (lo < hi) {
        int64_t mid = lo + (hi - lo) / 2;
        V x = mz_order_form(L->a[mid], site);
        int c = mz_cmp(x, want);
        mz_drop(x);
        if (c < 0) lo = mid + 1; else if (c > 0) hi = mid; else { mz_drop(want); return mz_ok(mz_int(mid)); }
    }
    mz_drop(want);
    return mz_err(mz_int(lo));
}
BI(list_slice) {
    UNUSED; LIST_RECV("slice");
    int64_t lo = mz_toi(a0), hi = mz_toi(a1);
    if (lo < 0 || hi < lo || hi > L->len) mz_panicf(site, "slice %lld..<%lld is out of range for length %lld", (long long)lo, (long long)hi, (long long)L->len);
    MzVec *o = mz_vec_new(hi - lo);
    for (int64_t i = lo; i < hi; i++) mz_vec_push(o, mz_dup(L->a[i]));
    return mz_obj(T_LIST, o);
}
BI(index_of) {
    UNUSED; LIST_RECV("index_of");
    for (int64_t i = 0; i < L->len; i++) if (mz_eq(L->a[i], a0)) return mz_some(mz_int(i));
    return mz_none();
}
static V mz_extreme(V r, int want, const char *site) {
    MzVec *L = VEC(r); int64_t best = -1;
    V bf = MZ_UNIT; /* the best element's order form */
    for (int64_t i = 0; i < L->len; i++) {
        V f = mz_order_form(L->a[i], site);
        if (best < 0 || mz_cmp(f, bf) == want) { best = i; mz_drop(bf); bf = f; } else mz_drop(f);
    }
    mz_drop(bf);
    return best < 0 ? mz_none() : mz_some(mz_dup(L->a[best]));
}
BI(list_min) { UNUSED; NEED(r.t == T_LIST, "min"); return mz_extreme(r, -1, site); }
BI(list_max) { UNUSED; NEED(r.t == T_LIST, "max"); return mz_extreme(r, 1, site); }
static int mz_sum(MzVec *l, int64_t *acc) {
    *acc = 0;
    for (int64_t i = 0; i < l->len; i++) if (__builtin_add_overflow(*acc, mz_toi(l->a[i]), acc)) return 0;
    return 1;
}
BI(list_sum) {
    UNUSED; LIST_RECV("sum");
    int64_t acc;
    if (!mz_sum(L, &acc)) mz_panic(site, "integer overflow: the sum of the list");
    return mz_int(acc);
}
BI(list_sum_float) {
    UNUSED; LIST_RECV("sum");
    double acc = 0.0;
    for (int64_t i = 0; i < L->len; i++) acc += L->a[i].u.f;
    return mz_float(acc);
}

/* Static functions of built-in types (`mz_s_<name>`). */
static V mz_s_parse_float(V a0, V a1, const char *site) {
    UNUSED; (void)a1;
    const char *s = STR(a0)->s; int64_t n = STR(a0)->len, i = 0;
    int ok = 1;
    if (i < n && (s[i] == '+' || s[i] == '-')) i++;
    int64_t d = i; while (i < n && s[i] >= '0' && s[i] <= '9') i++; if (i == d) ok = 0;
    if (ok && i < n && s[i] == '.') { i++; d = i; while (i < n && s[i] >= '0' && s[i] <= '9') i++; if (i == d) ok = 0; }
    if (ok && i < n && (s[i] == 'e' || s[i] == 'E')) { i++; if (i < n && (s[i] == '+' || s[i] == '-')) i++; d = i; while (i < n && s[i] >= '0' && s[i] <= '9') i++; if (i == d) ok = 0; }
    if (ok && i == n) {
        char *tmp = malloc((size_t)n + 1); if (!tmp) abort();
        memcpy(tmp, s, (size_t)n); tmp[n] = 0;
        double f = strtod(tmp, NULL); free(tmp);
        return mz_ok(mz_float(f));
    }
    MzSB b; sb_init(&b); sb_puts(&b, "`"); sb_put(&b, s, (size_t)n); sb_puts(&b, "` is not a Float64");
    return mz_err(sb_done(&b));
}
static V mz_s_parse_bool(V a0, V a1, const char *site) {
    UNUSED; (void)a1;
    const char *s = STR(a0)->s; int64_t n = STR(a0)->len;
    if (n == 4 && !memcmp(s, "true", 4)) return mz_ok(mz_bool(1));
    if (n == 5 && !memcmp(s, "false", 5)) return mz_ok(mz_bool(0));
    MzSB b; sb_init(&b); sb_puts(&b, "`"); sb_put(&b, s, (size_t)n); sb_puts(&b, "` is not a Bool");
    return mz_err(sb_done(&b));
}
static V mz_s_from_codes(V a0, V a1, const char *site) {
    (void)a1;
    MzSB b; sb_init(&b);
    for (int64_t i = 0; i < VEC(a0)->len; i++) {
        int64_t c = mz_toi(VEC(a0)->a[i]);
        if (!mz_scalar(c)) mz_panicf(site, "%lld is not a Unicode scalar value", (long long)c);
        sb_u8(&b, (uint32_t)c);
    }
    return sb_done(&b);
}

/* ---------- sets (maps whose values are Unit), Map.from/get_or/merge/update, list insert/remove ---------- */
static V mz_set_of_list(V l) {
    MzMap *m = mz_map_new();
    V r = mz_obj(T_MAP, m);
    for (int64_t i = 0; i < VEC(l)->len; i++)
        if (!mz_map_find(m, VEC(l)->a[i])) mz_map_put(m, mz_dup(VEC(l)->a[i]), MZ_UNIT);
    return r;
}
static V mz_s_set_empty(V a0, V a1, const char *site) { (void)a0; (void)a1; (void)site; return mz_map_empty(); }
static V mz_s_set_from(V a0, V a1, const char *site) {
    (void)a1;
    if (a0.t != T_LIST) mz_panic(site, "internal error: bad `Set.from`");
    return mz_set_of_list(a0);
}
static V mz_s_map_from(V a0, V a1, const char *site) {
    (void)a1;
    if (a0.t != T_LIST) mz_panic(site, "internal error: bad `Map.from`");
    MzMap *m = mz_map_new();
    V r = mz_obj(T_MAP, m);
    for (int64_t i = 0; i < VEC(a0)->len; i++) {
        MzVec *t = VEC(VEC(a0)->a[i]);
        mz_map_put(m, mz_dup(t->a[0]), mz_dup(t->a[1]));
    }
    return r;
}
BI(to_set) { UNUSED; if (r.t != T_LIST) mz_nomethod("to_set", r, site); return mz_set_of_list(r); }
BI(set_contains) { UNUSED; if (r.t != T_MAP) mz_nomethod("contains", r, site); return mz_bool(mz_map_find(MAP(r), a0) != NULL); }
BI(set_len) { UNUSED; if (r.t != T_MAP) mz_nomethod("len", r, site); return (V){T_INT, {.i = MAP(r)->len}}; }
BI(set_is_empty) { UNUSED; if (r.t != T_MAP) mz_nomethod("is_empty", r, site); return mz_bool(MAP(r)->len == 0); }
BI(set_to_list) {
    UNUSED;
    if (r.t != T_MAP) mz_nomethod("to_list", r, site);
    MzVec *o = mz_vec_new(MAP(r)->len);
    MzCur c = mz_cur(MAP(r)); V *k, *v;
    while (mz_step(&c, &k, &v)) mz_vec_push(o, mz_dup(*k));
    return mz_obj(T_LIST, o);
}
/* keep the keys of r that are (keep = 1) or are not (keep = 0) in s */
static V mz_set_filter(V r, V s, int keep) {
    MzMap *m = mz_map_new();
    V out = mz_obj(T_MAP, m);
    MzCur c = mz_cur(MAP(r)); V *k, *v;
    while (mz_step(&c, &k, &v))
        if ((mz_map_find(MAP(s), *k) != NULL) == keep) mz_map_add_last(m, mz_dup(*k), MZ_UNIT);
    return out;
}
BI(set_intersection) { UNUSED; if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("intersection", r, site); return mz_set_filter(r, a0, 1); }
BI(set_difference) { UNUSED; if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("difference", r, site); return mz_set_filter(r, a0, 0); }
static V mz_bm_set_insert(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_MAP) mz_panic(site, "internal error: bad mutating method `insert`");
    if (mz_map_find(MAP(*p), a0)) { mz_drop(a0); return mz_bool(0); }
    mz_map_put(mz_map_uniq(p), a0, MZ_UNIT);
    return mz_bool(1);
}
static V mz_bm_set_remove(V *p, V a0, V a1, const char *site) {
    V r = mz_bm_remove(p, a0, a1, site);
    int had = mz_try_good(r, site);
    mz_drop(r);
    return mz_bool(had);
}
static V mz_bm_list_insert(V *p, V a0, V a1, const char *site) {
    if (p->t != T_LIST) mz_panic(site, "internal error: bad mutating method `insert`");
    int64_t i = a0.u.i, n = VEC(*p)->len;
    if (i < 0 || i > n) {
        char buf[128];
        mz_drop(a1);
        snprintf(buf, sizeof buf, "insert index %lld is out of range for length %lld", (long long)i, (long long)n);
        mz_panic(site, buf);
    }
    MzVec *o = mz_vec_uniq(p);
    mz_vec_push(o, a1);
    memmove(o->a + i + 1, o->a + i, (size_t)(n - i) * sizeof(V));
    o->a[i] = a1;
    return MZ_UNIT;
}
static V mz_bm_list_sort(V *p, V a0, V a1, const char *site) {
    mz_drop(a0); mz_drop(a1);
    MzVec *o = mz_vec_uniq(p);
    mz_sort_to(*p, MZ_UNIT, 0, o->a, site);
    return MZ_UNIT;
}
static V mz_bm_list_sort_by(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    MzVec *o = mz_vec_uniq(p);
    mz_sort_to(*p, a0, 1, o->a, site);
    mz_drop(a0);
    return MZ_UNIT;
}
static V mz_bm_list_reverse(V *p, V a0, V a1, const char *site) {
    (void)site; mz_drop(a0); mz_drop(a1);
    MzVec *o = mz_vec_uniq(p);
    for (int64_t i = 0, j = o->len - 1; i < j; i++, j--) { V t = o->a[i]; o->a[i] = o->a[j]; o->a[j] = t; }
    return MZ_UNIT;
}
/* `a0` holds its own reference, so `xs.append(xs)` copies before it writes. */
static V mz_bm_list_append(V *p, V a0, V a1, const char *site) {
    (void)site; mz_drop(a1);
    MzVec *o = mz_vec_uniq(p);
    for (int64_t i = 0, n = VEC(a0)->len; i < n; i++) mz_vec_push(o, mz_dup(VEC(a0)->a[i]));
    mz_drop(a0);
    return MZ_UNIT;
}
static V mz_bm_list_remove(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_LIST) mz_panic(site, "internal error: bad mutating method `remove`");
    int64_t i = a0.u.i, n = VEC(*p)->len;
    if (i < 0 || i >= n) {
        char buf[128];
        snprintf(buf, sizeof buf, "remove index %lld is out of range for length %lld", (long long)i, (long long)n);
        mz_panic(site, buf);
    }
    MzVec *o = mz_vec_uniq(p);
    V v = o->a[i];
    memmove(o->a + i, o->a + i + 1, (size_t)(n - i - 1) * sizeof(V));
    o->len--;
    return v;
}
static V mz_bm_map_update(V *p, V a0, V a1, V a2, const char *site) {
    if (p->t != T_MAP) mz_panic(site, "internal error: bad mutating method `update`");
    V *v = mz_map_find(MAP(*p), a0);
    V old = a1;
    if (v) { mz_drop(a1); old = mz_dup(*v); }
    V args[1] = {old};
    V nv = mz_call(a2, args, site);
    mz_drop(a2);
    mz_map_put(mz_map_uniq(p), a0, nv);
    return MZ_UNIT;
}

/* ---------- Bytes (docs/stdlib.md; the interpreter's are in mizan-eval/src/bytes.rs) ---------- */
#define BYTES_RECV(what) NEED(r.t == T_BYTES, what); MzBytes *B = BYT(r)
static V mz_s_bytes_empty(V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    return mz_obj(T_BYTES, mz_bytes_new(0, 0));
}
static V mz_s_bytes_from_text(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    return mz_bytes_from(STR(a0)->s, STR(a0)->len);
}
static V mz_s_bytes_from_latin1(V a0, V a1, const char *site) {
    (void)a1;
    const unsigned char *s = (const unsigned char *)STR(a0)->s;
    int64_t n = STR(a0)->len, m = 0;
    MzBytes *o = mz_bytes_new(n, n);
    for (int64_t i = 0; i < n; i++) {
        if (s[i] < 0x80) o->p[m++] = s[i];
        else if (s[i] <= 0xc3) { o->p[m++] = (unsigned char)((s[i] & 3) << 6 | (s[i + 1] & 63)); i++; }
        else mz_panic(site, "Bytes.from_latin1: a character past U+00FF");
    }
    o->len = m;
    return mz_obj(T_BYTES, o);
}
/* The bytes of a literal: they stay where the program has them, are never freed, and are copied
 * by whoever changes them. */
static V mz_bytes_imm(const char *p, int64_t n) {
    MzBytes *o = mz_bytes_new(0, 0);
    o->h.rc = -1;
    o->len = o->cap = n;
    o->p = (unsigned char *)p;
    return mz_obj(T_BYTES, o);
}
static V mz_s_bytes_from_list(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    int64_t n = VEC(a0)->len;
    MzBytes *b = mz_bytes_new(n, n);
    for (int64_t i = 0; i < n; i++) {
        int64_t x = mz_toi(VEC(a0)->a[i]);
        if (x < 0 || x > 255) {
            char msg[96];
            snprintf(msg, sizeof msg, "byte %lld at index %lld is out of range 0..=255", (long long)x, (long long)i);
            mz_drop(mz_obj(T_BYTES, b));
            return mz_err(mz_cstr(msg));
        }
        b->p[i] = (unsigned char)x;
    }
    return mz_ok(mz_obj(T_BYTES, b));
}
static V mz_s_bytes_zeros(V a0, V a1, const char *site) {
    (void)a1;
    int64_t n = mz_toi(a0);
    if (n < 0) mz_panicf(site, "Bytes.zeros: length %lld is negative", (long long)n);
    unsigned char *p = NULL;
    if (n && (uint64_t)n <= (uint64_t)PTRDIFF_MAX) {
        if (mz_reg) { p = mz_try_alloc((size_t)n); if (p) memset(p, 0, (size_t)n); }
        else p = calloc((size_t)n, 1);
    }
    if (n && !p) mz_panicf(site, "Bytes.zeros: cannot allocate %lld bytes", (long long)n);
    MzBytes *b = mz_bytes_new(n, 0);
    b->p = p; b->cap = n;
    return mz_obj(T_BYTES, b);
}
BI(bytes_len) { UNUSED; BYTES_RECV("len"); return mz_int(B->len); }
BI(bytes_is_empty) { UNUSED; BYTES_RECV("is_empty"); return mz_bool(B->len == 0); }
BI(bytes_get) {
    UNUSED; BYTES_RECV("get");
    int64_t i = mz_toi(a0);
    return i < 0 || i >= B->len ? mz_none() : mz_some(mz_int(B->p[i]));
}
/* The `width` bytes at `at` as a number (`u16_le`, ..., `i64_be`), or `None` outside. */
MZ_INLINE V mz_bytes_word(V r, int64_t at, int width, int big) {
    const MzBytes *b = BYT(r);
    if (at < 0 || at > b->len - width) return mz_none();
    uint64_t x = 0;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
    memcpy(&x, b->p + at, (size_t)width);
    if (big) x = __builtin_bswap64(x) >> (64 - 8 * width);
#else
    for (int i = 0; i < width; i++) x |= (uint64_t)b->p[at + i] << (8 * (big ? width - 1 - i : i));
#endif
    return mz_some(mz_int((int64_t)x));
}
BI(bytes_u16_le) { UNUSED; BYTES_RECV("u16_le"); return mz_bytes_word(r, mz_toi(a0), 2, 0); }
BI(bytes_u16_be) { UNUSED; BYTES_RECV("u16_be"); return mz_bytes_word(r, mz_toi(a0), 2, 1); }
BI(bytes_u32_le) { UNUSED; BYTES_RECV("u32_le"); return mz_bytes_word(r, mz_toi(a0), 4, 0); }
BI(bytes_u32_be) { UNUSED; BYTES_RECV("u32_be"); return mz_bytes_word(r, mz_toi(a0), 4, 1); }
BI(bytes_i64_le) { UNUSED; BYTES_RECV("i64_le"); return mz_bytes_word(r, mz_toi(a0), 8, 0); }
BI(bytes_i64_be) { UNUSED; BYTES_RECV("i64_be"); return mz_bytes_word(r, mz_toi(a0), 8, 1); }
static V mz_b_bytes_match_length(V r, V a0, V a1, V a2, const char *site) {
    if (r.t != T_BYTES) mz_nomethod("match_length", r, site);
    const MzBytes *b = BYT(r);
    int64_t i = mz_toi(a0), j = mz_toi(a1), limit = mz_toi(a2);
    if (i < 0 || i > b->len || j < 0 || j > b->len || limit < 0) mz_panicf(site, "match_length(%lld, %lld, %lld) is out of range for length %lld", (long long)i, (long long)j, (long long)limit, (long long)b->len);
    int64_t far = i > j ? i : j, max = b->len - far < limit ? b->len - far : limit, n = 0;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
    while (max - n >= 8) {
        uint64_t x, y;
        memcpy(&x, b->p + i + n, 8);
        memcpy(&y, b->p + j + n, 8);
        if (x != y) return mz_int(n + (__builtin_ctzll(x ^ y) >> 3));
        n += 8;
    }
#endif
    while (n < max && b->p[i + n] == b->p[j + n]) n++;
    return mz_int(n);
}
static V mz_bytes_part(const MzBytes *b, int64_t lo, int64_t hi) { return mz_bytes_from(b->p ? b->p + lo : NULL, hi - lo); }
BI(bytes_slice) {
    UNUSED; BYTES_RECV("slice");
    int64_t lo = mz_toi(a0), hi = mz_toi(a1);
    if (lo < 0 || hi < lo || hi > B->len) mz_panicf(site, "slice %lld..<%lld is out of range for length %lld", (long long)lo, (long long)hi, (long long)B->len);
    return mz_bytes_part(B, lo, hi);
}
static int64_t mz_bytes_clamp(const MzBytes *b, V k) { int64_t i = mz_toi(k); return i < 0 ? 0 : i > b->len ? b->len : i; }
BI(bytes_take) { UNUSED; BYTES_RECV("take"); return mz_bytes_part(B, 0, mz_bytes_clamp(B, a0)); }
BI(bytes_skip) { UNUSED; BYTES_RECV("skip"); return mz_bytes_part(B, mz_bytes_clamp(B, a0), B->len); }
BI(bytes_concat) {
    UNUSED; BYTES_RECV("concat"); NEED(a0.t == T_BYTES, "concat");
    MzBytes *x = BYT(a0), *o = mz_bytes_new(B->len + x->len, B->len + x->len);
    if (B->len) memcpy(o->p, B->p, (size_t)B->len);
    if (x->len) memcpy(o->p + B->len, x->p, (size_t)x->len);
    return mz_obj(T_BYTES, o);
}
BI(bytes_index_of) {
    UNUSED; BYTES_RECV("index_of"); NEED(a0.t == T_BYTES, "index_of");
    const unsigned char *sub = BYT(a0)->p;
    int64_t m = BYT(a0)->len, k = 0, at = -1;
    if (m == 0) return mz_some(mz_int(0));
    if (m > B->len) return mz_none();
    /* Knuth-Morris-Pratt: linear in both lengths. */
    int64_t *back = mz_alloc(mz_size(m, sizeof *back));
    back[0] = 0;
    for (int64_t i = 1; i < m; i++) {
        while (k > 0 && sub[i] != sub[k]) k = back[k - 1];
        if (sub[i] == sub[k]) k++;
        back[i] = k;
    }
    k = 0;
    for (int64_t i = 0; i < B->len; i++) {
        while (k > 0 && B->p[i] != sub[k]) k = back[k - 1];
        if (B->p[i] == sub[k]) k++;
        if (k == m) { at = i + 1 - m; break; }
    }
    free(back);
    return at < 0 ? mz_none() : mz_some(mz_int(at));
}
BI(bytes_starts_with) {
    UNUSED; BYTES_RECV("starts_with"); NEED(a0.t == T_BYTES, "starts_with");
    int64_t m = BYT(a0)->len;
    return mz_bool(m <= B->len && (!m || !memcmp(B->p, BYT(a0)->p, (size_t)m)));
}
BI(bytes_ends_with) {
    UNUSED; BYTES_RECV("ends_with"); NEED(a0.t == T_BYTES, "ends_with");
    int64_t m = BYT(a0)->len;
    return mz_bool(m <= B->len && (!m || !memcmp(B->p + (B->len - m), BYT(a0)->p, (size_t)m)));
}
BI(bytes_to_list) {
    UNUSED; BYTES_RECV("to_list");
    (void)mz_size(B->len, sizeof(V));
    MzVec *o = mz_vec_new(B->len);
    for (int64_t i = 0; i < B->len; i++) o->a[i] = mz_int(B->p[i]);
    o->len = B->len;
    return mz_obj(T_LIST, o);
}
BI(bytes_to_text) {
    UNUSED; BYTES_RECV("to_text");
    int64_t k = B->len ? mz_utf8_prefix(B->p, B->len) : 0;
    if (k == B->len) return mz_ok(mz_str((const char *)B->p, B->len));
    char msg[64];
    snprintf(msg, sizeof msg, "invalid UTF-8 at byte offset %lld", (long long)k);
    return mz_err(mz_cstr(msg));
}
/* mutating: `p` is the variable, the arguments are owned */
static V mz_bm_bytes_push(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_BYTES) mz_panic(site, "internal error: bad mutating method `push`");
    unsigned char x = mz_to_byte(a0, site);
    *mz_bytes_grow(p, 1) = x;
    return MZ_UNIT;
}
MZ_INLINE void mz_bytes_set_word(V *p, int64_t at, int64_t x, const char *site) {
    int64_t len = BYT(*p)->len;
    if (at < 0 || at > len - 4) mz_panicf(site, "set_u32_le at %lld is out of range for length %lld", (long long)at, (long long)len);
    if ((uint64_t)x > 0xffffffffu) mz_panicf(site, "value %lld is out of range for u32 (0..=4294967295)", (long long)x);
    if (MZ_RC_LOAD(p->u.o) != 1) *p = mz_bytes_grow_slow(*p, 0);
    unsigned char *to = BYT(*p)->p + at;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
    uint32_t word = (uint32_t)x;
    memcpy(to, &word, 4);
#else
    for (int i = 0; i < 4; i++) to[i] = (unsigned char)(x >> (8 * i));
#endif
}
static V mz_bm_bytes_set_u32_le(V *p, V a0, V a1, const char *site) {
    mz_bytes_set_word(p, mz_toi(a0), mz_toi(a1), site);
    return MZ_UNIT;
}
static V mz_bm_bytes_append_slice(V *p, V a0, V a1, V a2, const char *site) {
    if (p->t != T_BYTES || a0.t != T_BYTES) mz_panic(site, "internal error: bad mutating method `append_slice`");
    int64_t lo = mz_toi(a1), hi = mz_toi(a2), len = BYT(a0)->len;
    if (lo < 0 || hi < lo || hi > len) mz_panicf(site, "slice %lld..<%lld is out of range for length %lld", (long long)lo, (long long)hi, (long long)len);
    /* `a0` holds its own reference, so appending a part of itself copies before it writes. */
    unsigned char *to = mz_bytes_grow(p, hi - lo);
    if (hi > lo) memcpy(to, BYT(a0)->p + lo, (size_t)(hi - lo));
    mz_drop(a0);
    return MZ_UNIT;
}
static V mz_bm_bytes_append_text(V *p, V a0, V a1, const char *site) {
    (void)a1;
    if (p->t != T_BYTES || a0.t != T_STR) mz_panic(site, "internal error: bad mutating method `append_text`");
    int64_t n = STR(a0)->len;
    unsigned char *to = mz_bytes_grow(p, n);
    if (n) memcpy(to, STR(a0)->s, (size_t)n);
    mz_drop(a0);
    return MZ_UNIT;
}
static V mz_bm_bytes_append_back(V *p, V a0, V a1, const char *site) {
    if (p->t != T_BYTES) mz_panic(site, "internal error: bad mutating method `append_back`");
    int64_t distance = mz_toi(a0), length = mz_toi(a1), len = BYT(*p)->len;
    if (distance < 1 || distance > len || length < 0) mz_panicf(site, "append_back(%lld, %lld) is out of range for length %lld", (long long)distance, (long long)length, (long long)len);
    if (length > INT64_MAX / 2 - len) mz_panic(site, "out of memory");
    unsigned char *to = mz_bytes_grow(p, length);
    if (!length) return MZ_UNIT;
    const unsigned char *from = to - distance;
    if (distance >= length) memcpy(to, from, (size_t)length);
    else if (distance == 1) memset(to, *from, (size_t)length);
    else
        for (int64_t i = 0; i < length; i++) to[i] = from[i];
    return MZ_UNIT;
}
static V mz_bm_bytes_append(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_BYTES || a0.t != T_BYTES) mz_panic(site, "internal error: bad mutating method `append`");
    int64_t m = BYT(a0)->len;
    /* `a0` holds its own reference, so `b.append(b)` copies before it writes. */
    unsigned char *to = mz_bytes_grow(p, m);
    if (m) memcpy(to, BYT(a0)->p, (size_t)m);
    mz_drop(a0);
    return MZ_UNIT;
}
