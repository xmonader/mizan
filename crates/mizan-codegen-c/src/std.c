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
static int64_t mz_u8_count(const char *s, int64_t n) { int64_t c = 0; for (int64_t i = 0; i < n; i++) if (((unsigned char)s[i] & 0xC0) != 0x80) c++; return c; }
static int64_t mz_u8_off(const char *s, int64_t n, int64_t k) { int64_t i = 0; while (k > 0 && i < n) { mz_u8_next(s, n, &i); k--; } return i; }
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
    return p ? mz_some(mz_int(mz_u8_count(STR(r)->s, p - STR(r)->s))) : mz_none();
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
    int64_t lo = mz_toi(a0), hi = mz_toi(a1), n = mz_u8_count(STR(r)->s, STR(r)->len);
    if (lo < 0 || hi < lo || hi > n) mz_panicf(site, "slice %lld..<%lld is out of range for length %lld", (long long)lo, (long long)hi, (long long)n);
    int64_t a = mz_u8_off(STR(r)->s, STR(r)->len, lo), z = mz_u8_off(STR(r)->s, STR(r)->len, hi);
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
static V mz_pad(V r, V a0, V a1, const char *site, int left) {
    NEED(r.t == T_STR && a1.t == T_STR, "pad");
    int64_t w = mz_toi(a0);
    if (mz_u8_count(STR(a1)->s, STR(a1)->len) != 1) mz_panicf(site, "pad fill must be one character");
    int64_t n = mz_u8_count(STR(r)->s, STR(r)->len);
    if (n >= w) return mz_dup(r);
    if (w > (INT64_C(1) << 30)) mz_panicf(site, "pad width is too large");
    MzSB b; sb_init(&b);
    if (!left) sb_put(&b, STR(r)->s, (size_t)STR(r)->len);
    for (int64_t i = n; i < w; i++) sb_put(&b, STR(a1)->s, (size_t)STR(a1)->len);
    if (left) sb_put(&b, STR(r)->s, (size_t)STR(r)->len);
    return sb_done(&b);
}
BI(pad_left) { return mz_pad(r, a0, a1, site, 1); }
BI(pad_right) { return mz_pad(r, a0, a1, site, 0); }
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
static int mz_ipow(int64_t b, int64_t e, int64_t *out) {
    int64_t r = 1;
    while (e > 0) {
        if (e & 1) { if (__builtin_mul_overflow(r, b, &r)) return 0; }
        e >>= 1;
        if (e > 0 && __builtin_mul_overflow(b, b, &b)) return 0;
    }
    *out = r; return 1;
}
BI(pow) {
    UNUSED; NEED(r.t == T_INT, "pow");
    int64_t e = mz_toi(a0), v;
    if (e < 0) mz_panicf(site, "negative exponent: %lld.pow(%lld)", (long long)r.u.i, (long long)e);
    if (!mz_ipow(r.u.i, e, &v)) mz_panicf(site, "integer overflow: %lld.pow(%lld)", (long long)r.u.i, (long long)e);
    return mz_int(v);
}
BI(checked_pow) { UNUSED; int64_t e = mz_toi(a0), v; return e >= 0 && mz_ipow(r.u.i, e, &v) ? mz_some(mz_int(v)) : mz_none(); }
BI(gcd) {
    UNUSED;
    uint64_t a = r.u.i < 0 ? -(uint64_t)r.u.i : (uint64_t)r.u.i, b = mz_toi(a0) < 0 ? -(uint64_t)mz_toi(a0) : (uint64_t)mz_toi(a0);
    while (b) { uint64_t t = a % b; a = b; b = t; }
    if (a > (uint64_t)INT64_MAX) mz_panicf(site, "integer overflow: gcd");
    return mz_int((int64_t)a);
}
BI(isqrt) {
    UNUSED; int64_t x = r.u.i;
    if (x < 0) mz_panicf(site, "isqrt of a negative number: %lld", (long long)x);
    int64_t s = (int64_t)sqrt((double)x);
    while ((__int128)s * s > x) s--;
    while ((__int128)(s + 1) * (s + 1) <= x) s++;
    return mz_int(s);
}
BI(clamp) {
    UNUSED;
    if (r.t == T_FLOAT) {
        double lo = a0.u.f, hi = a1.u.f, f = r.u.f;
        if (!(lo <= hi)) mz_panicf(site, "clamp: the lower bound is above the upper bound");
        return mz_float(f < lo ? lo : f > hi ? hi : f);
    }
    if (MZ_ISSIZED(r.t)) {
        char x[24], y[24];
        if (mz_cmp(a0, a1) > 0) mz_panicf(site, "clamp: the lower bound %s is above the upper bound %s", mz_sz_text(a0, x), mz_sz_text(a1, y));
        return mz_cmp(r, a0) < 0 ? a0 : mz_cmp(r, a1) > 0 ? a1 : r;
    }
    int64_t lo = mz_toi(a0), hi = mz_toi(a1), x = r.u.i;
    if (lo > hi) mz_panicf(site, "clamp: the lower bound %lld is above the upper bound %lld", (long long)lo, (long long)hi);
    return mz_int(x < lo ? lo : x > hi ? hi : x);
}
BI(powf) { UNUSED; return mz_float(pow(r.u.f, a0.u.f)); }
BI(is_nan) { UNUSED; return mz_bool(isnan(r.u.f)); }
/* On a sized integer the result keeps the receiver's type, reduced to its width. */
static V mz_bits(V r, uint64_t x) { return MZ_ISSIZED(r.t) ? mz_sized(r.t, mz_sz_wrap(r.t, x)) : mz_int((int64_t)x); }
BI(bit_and) { UNUSED; return mz_bits(r, (uint64_t)r.u.i & (uint64_t)a0.u.i); }
BI(bit_or) { UNUSED; return mz_bits(r, (uint64_t)r.u.i | (uint64_t)a0.u.i); }
BI(bit_xor) { UNUSED; return mz_bits(r, (uint64_t)r.u.i ^ (uint64_t)a0.u.i); }
BI(bit_not) { UNUSED; return mz_bits(r, ~(uint64_t)r.u.i); }
static V mz_shift(V r, V a0, const char *site, int left) {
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
BI(deduped) {
    UNUSED; LIST_RECV("deduped");
    MzVec *o = mz_vec_new(L->len);
    for (int64_t i = 0; i < L->len; i++) if (!o->len || !mz_eq(o->a[o->len - 1], L->a[i])) mz_vec_push(o, mz_dup(L->a[i]));
    return mz_obj(T_LIST, o);
}
BI(zip) {
    UNUSED; LIST_RECV("zip"); NEED(a0.t == T_LIST, "zip");
    int64_t n = L->len < VEC(a0)->len ? L->len : VEC(a0)->len;
    MzVec *o = mz_vec_new(n);
    for (int64_t i = 0; i < n; i++) mz_vec_push(o, mz_tuple2(mz_dup(L->a[i]), mz_dup(VEC(a0)->a[i])));
    return mz_obj(T_LIST, o);
}
BI(enumerate) {
    UNUSED; LIST_RECV("enumerate");
    MzVec *o = mz_vec_new(L->len);
    for (int64_t i = 0; i < L->len; i++) mz_vec_push(o, mz_tuple2(mz_int(i), mz_dup(L->a[i])));
    return mz_obj(T_LIST, o);
}
BI(flat_map) {
    UNUSED; LIST_RECV("flat_map");
    MzVec *o = mz_vec_new(0);
    for (int64_t i = 0; i < L->len; i++) {
        V args[1] = {mz_dup(L->a[i])};
        V x = mz_call(a0, args, site);
        for (int64_t j = 0; j < VEC(x)->len; j++) mz_vec_push(o, mz_dup(VEC(x)->a[j]));
        mz_drop(x);
    }
    return mz_obj(T_LIST, o);
}
BI(list_find) {
    UNUSED; LIST_RECV("find");
    for (int64_t i = 0; i < L->len; i++) { V args[1] = {mz_dup(L->a[i])}; V b = mz_call(a0, args, site); if (b.u.i) return mz_some(mz_dup(L->a[i])); }
    return mz_none();
}
BI(index_where) {
    UNUSED; LIST_RECV("index_where");
    for (int64_t i = 0; i < L->len; i++) { V args[1] = {mz_dup(L->a[i])}; V b = mz_call(a0, args, site); if (b.u.i) return mz_some(mz_int(i)); }
    return mz_none();
}
BI(count) {
    UNUSED; LIST_RECV("count");
    int64_t c = 0;
    for (int64_t i = 0; i < L->len; i++) { V args[1] = {mz_dup(L->a[i])}; V b = mz_call(a0, args, site); if (b.u.i) c++; }
    return mz_int(c);
}
static V mz_groups(V r, V a0, const char *site, int win) {
    MzVec *L = VEC(r); int64_t k = mz_toi(a0);
    if (k <= 0) mz_panicf(site, "%s size must be positive, found %lld", win ? "windows" : "chunks", (long long)k);
    MzVec *o = mz_vec_new(0);
    for (int64_t i = 0; win ? i + k <= L->len : i < L->len; i += win ? 1 : k) {
        int64_t end = i + k < L->len ? i + k : L->len;
        MzVec *g = mz_vec_new(end - i);
        for (int64_t j = i; j < end; j++) mz_vec_push(g, mz_dup(L->a[j]));
        mz_vec_push(o, mz_obj(T_LIST, g));
    }
    return mz_obj(T_LIST, o);
}
BI(chunks) { (void)a1; NEED(r.t == T_LIST, "chunks"); return mz_groups(r, a0, site, 0); }
BI(windows) { (void)a1; NEED(r.t == T_LIST, "windows"); return mz_groups(r, a0, site, 1); }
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
BI(list_checked_sum) {
    UNUSED; LIST_RECV("checked_sum");
    int64_t acc;
    return mz_sum(L, &acc) ? mz_some(mz_int(acc)) : mz_none();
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
    MzMap *m = mz_map_new(0);
    V r = mz_obj(T_MAP, m);
    for (int64_t i = 0; i < VEC(l)->len; i++)
        if (mz_map_find(m, VEC(l)->a[i]) < 0) mz_map_put(m, mz_dup(VEC(l)->a[i]), MZ_UNIT);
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
    MzMap *m = mz_map_new(0);
    V r = mz_obj(T_MAP, m);
    for (int64_t i = 0; i < VEC(a0)->len; i++) {
        MzVec *t = VEC(VEC(a0)->a[i]);
        mz_map_put(m, mz_dup(t->a[0]), mz_dup(t->a[1]));
    }
    return r;
}
static V mz_map_copy(V r) {
    MzMap *m = mz_map_new(MAP(r)->len);
    for (int64_t i = 0; i < MAP(r)->len; i++) { m->k[i] = mz_dup(MAP(r)->k[i]); m->v[i] = mz_dup(MAP(r)->v[i]); }
    m->len = MAP(r)->len;
    return mz_obj(T_MAP, m);
}
BI(to_set) { UNUSED; if (r.t != T_LIST) mz_nomethod("to_set", r, site); return mz_set_of_list(r); }
BI(map_get_or) {
    UNUSED;
    if (r.t != T_MAP) mz_nomethod("get_or", r, site);
    int64_t i = mz_map_find(MAP(r), a0);
    return mz_dup(i < 0 ? a1 : MAP(r)->v[i]);
}
BI(map_merged) {
    UNUSED;
    if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("merged", r, site);
    V out = mz_map_copy(r);
    for (int64_t i = 0; i < MAP(a0)->len; i++) mz_map_put(MAP(out), mz_dup(MAP(a0)->k[i]), mz_dup(MAP(a0)->v[i]));
    return out;
}
BI(set_contains) { UNUSED; if (r.t != T_MAP) mz_nomethod("contains", r, site); return mz_bool(mz_map_find(MAP(r), a0) >= 0); }
BI(set_len) { UNUSED; if (r.t != T_MAP) mz_nomethod("len", r, site); return (V){T_INT, {.i = MAP(r)->len}}; }
BI(set_is_empty) { UNUSED; if (r.t != T_MAP) mz_nomethod("is_empty", r, site); return mz_bool(MAP(r)->len == 0); }
BI(set_to_list) {
    UNUSED;
    if (r.t != T_MAP) mz_nomethod("to_list", r, site);
    MzVec *o = mz_vec_new(MAP(r)->len);
    for (int64_t i = 0; i < MAP(r)->len; i++) mz_vec_push(o, mz_dup(MAP(r)->k[i]));
    return mz_obj(T_LIST, o);
}
/* keep the keys of r that are (keep = 1) or are not (keep = 0) in s */
static V mz_set_filter(V r, V s, int keep) {
    MzMap *m = mz_map_new(0);
    V out = mz_obj(T_MAP, m);
    for (int64_t i = 0; i < MAP(r)->len; i++)
        if ((mz_map_find(MAP(s), MAP(r)->k[i]) >= 0) == keep) mz_map_put(m, mz_dup(MAP(r)->k[i]), MZ_UNIT);
    return out;
}
BI(set_union) {
    UNUSED;
    if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("union", r, site);
    V out = mz_map_copy(r);
    for (int64_t i = 0; i < MAP(a0)->len; i++) mz_map_put(MAP(out), mz_dup(MAP(a0)->k[i]), MZ_UNIT);
    return out;
}
BI(set_intersection) { UNUSED; if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("intersection", r, site); return mz_set_filter(r, a0, 1); }
BI(set_difference) { UNUSED; if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("difference", r, site); return mz_set_filter(r, a0, 0); }
BI(set_is_subset) {
    UNUSED;
    if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("is_subset", r, site);
    for (int64_t i = 0; i < MAP(r)->len; i++)
        if (mz_map_find(MAP(a0), MAP(r)->k[i]) < 0) return mz_bool(0);
    return mz_bool(1);
}
static V mz_bm_set_insert(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_MAP) mz_panic(site, "internal error: bad mutating method `insert`");
    if (mz_map_find(MAP(*p), a0) >= 0) { mz_drop(a0); return mz_bool(0); }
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
static V mz_bm_list_dedup(V *p, V a0, V a1, const char *site) {
    (void)site; mz_drop(a0); mz_drop(a1);
    MzVec *o = mz_vec_uniq(p);
    int64_t n = 0;
    for (int64_t i = 0; i < o->len; i++) if (n && mz_eq(o->a[n - 1], o->a[i])) mz_drop(o->a[i]); else o->a[n++] = o->a[i];
    o->len = n;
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
static V mz_bm_map_merge(V *p, V a0, V a1, const char *site) {
    (void)site; mz_drop(a1);
    MzMap *m = mz_map_uniq(p);
    for (int64_t i = 0; i < MAP(a0)->len; i++) mz_map_put(m, mz_dup(MAP(a0)->k[i]), mz_dup(MAP(a0)->v[i]));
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
    int64_t i = mz_map_find(MAP(*p), a0);
    V old = a1;
    if (i >= 0) { mz_drop(a1); old = mz_dup(MAP(*p)->v[i]); }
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
/* The `w`-byte integer at `i`, or None when it does not fit inside the bytes. */
static V mz_bytes_read(V r, V at, int w, int big, const char *site) {
    BYTES_RECV("read");
    int64_t i = mz_toi(at);
    if (i < 0 || i > B->len - w) return mz_none();
    uint64_t x = 0;
    for (int k = 0; k < w; k++) x = (x << 8) | B->p[i + (big ? k : w - 1 - k)];
    return mz_some(mz_int((int64_t)x));
}
BI(bytes_u16_le) { (void)a1; return mz_bytes_read(r, a0, 2, 0, site); }
BI(bytes_u16_be) { (void)a1; return mz_bytes_read(r, a0, 2, 1, site); }
BI(bytes_u32_le) { (void)a1; return mz_bytes_read(r, a0, 4, 0, site); }
BI(bytes_u32_be) { (void)a1; return mz_bytes_read(r, a0, 4, 1, site); }
BI(bytes_i64_le) { (void)a1; return mz_bytes_read(r, a0, 8, 0, site); }
BI(bytes_i64_be) { (void)a1; return mz_bytes_read(r, a0, 8, 1, site); }

/* mutating: `p` is the variable, the arguments are owned */
static V mz_bm_bytes_push(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_BYTES) mz_panic(site, "internal error: bad mutating method `push`");
    unsigned char x = mz_to_byte(a0, site);
    *mz_bytes_grow(p, 1) = x;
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
/* `max` is the largest value of an unsigned width, or -1 when every Int fits (i64). */
static V mz_bytes_push_int(V *p, V v, int w, int big, int64_t max, const char *ty, const char *site) {
    if (p->t != T_BYTES) mz_panic(site, "internal error: bad mutating method `push`");
    int64_t x = mz_toi(v);
    if (max >= 0 && (x < 0 || x > max)) mz_panicf(site, "value %lld is out of range for %s (0..=%lld)", (long long)x, ty, (long long)max);
    unsigned char *to = mz_bytes_grow(p, w);
    for (int k = 0; k < w; k++) to[big ? w - 1 - k : k] = (unsigned char)((uint64_t)x >> (8 * k));
    return MZ_UNIT;
}
#define MZ_BYTES_PUSH(name, w, big, max, ty) \
    static V mz_bm_bytes_push_##name(V *p, V a0, V a1, const char *site) { mz_drop(a1); return mz_bytes_push_int(p, a0, w, big, max, ty, site); }
MZ_BYTES_PUSH(u16_le, 2, 0, 65535, "u16")
MZ_BYTES_PUSH(u16_be, 2, 1, 65535, "u16")
MZ_BYTES_PUSH(u32_le, 4, 0, 4294967295LL, "u32")
MZ_BYTES_PUSH(u32_be, 4, 1, 4294967295LL, "u32")
MZ_BYTES_PUSH(i64_le, 8, 0, -1, "i64")
MZ_BYTES_PUSH(i64_be, 8, 1, -1, "i64")
