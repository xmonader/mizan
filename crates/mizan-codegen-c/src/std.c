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
/* The byte offset of character `k` of `s` (O(1) for ASCII text). */
static int64_t mz_str_off(MzStr *s, int64_t k) { return mz_str_chars(s) == s->len ? (k < s->len ? k : s->len) : mz_u8_off(s->s, s->len, k); }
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
    MzStr *rs = STR(r);
    if (mz_str_chars(rs) == rs->len) {
        /* ASCII: only A-Z or a-z change; text with none of them is returned as it is */
        int64_t i = 0;
        if (up) { while (i < rs->len && !(rs->s[i] >= 'a' && rs->s[i] <= 'z')) i++; }
        else { while (i < rs->len && !(rs->s[i] >= 'A' && rs->s[i] <= 'Z')) i++; }
        if (i == rs->len) return mz_dup(r);
        MzStr *o = mz_str_alloc(rs->len);
        memcpy(o->s, rs->s, (size_t)rs->len);
        for (; i < rs->len; i++) {
            char c = o->s[i];
            if (up && c >= 'a' && c <= 'z') o->s[i] = (char)(c - 32);
            else if (!up && c >= 'A' && c <= 'Z') o->s[i] = (char)(c + 32);
        }
        o->nch = rs->len;
        return mz_obj(T_STR, o);
    }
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
    int64_t nch = mz_str_chars(STR(r));
    MzVec *o = mz_vec_new(nch); const char *s = STR(r)->s; int64_t n = STR(r)->len, i = 0;
    if (nch == n) { for (; i < n; i++) o->a[i] = mz_int((unsigned char)s[i]); o->len = n; }
    else while (i < n) mz_vec_push(o, mz_int(mz_u8_next(s, n, &i)));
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
    return p ? mz_some(mz_int(mz_str_chars(STR(r)) == STR(r)->len ? p - STR(r)->s : mz_u8_count(STR(r)->s, p - STR(r)->s))) : mz_none();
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
    int64_t lo = mz_toi(a0), hi = mz_toi(a1), n = mz_str_chars(STR(r));
    if (lo < 0 || hi < lo || hi > n) mz_panicf(site, "slice %lld..<%lld is out of range for length %lld", (long long)lo, (long long)hi, (long long)n);
    int64_t a = mz_str_off(STR(r), lo), z = mz_str_off(STR(r), hi);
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
BI(dur_plus) { UNUSED; int64_t v; if (__builtin_add_overflow(r.u.i, a0.u.i, &v)) mz_panicf(site, "duration overflow"); return mz_dur(v); }
BI(dur_minus) { UNUSED; int64_t v; if (__builtin_sub_overflow(r.u.i, a0.u.i, &v)) mz_panicf(site, "duration overflow"); return mz_dur(v); }

#define LIST_RECV(what) NEED(r.t == T_LIST, what); MzVec *L = VEC(r)
BI(binary_search) {
    UNUSED; LIST_RECV("binary_search");
    int64_t lo = 0, hi = L->len;
    while (lo < hi) {
        int64_t mid = lo + (hi - lo) / 2;
        int c = mz_cmp(L->a[mid], a0);
        if (c < 0) lo = mid + 1; else if (c > 0) hi = mid; else return mz_ok(mz_int(mid));
    }
    return mz_err(mz_int(lo));
}
BI(dedup) {
    UNUSED; LIST_RECV("dedup");
    MzVec *o = mz_vec_new(L->len);
    for (int64_t i = 0; i < L->len; i++) if (!o->len || mz_cmp(o->a[o->len - 1], L->a[i]) != 0) mz_vec_push(o, mz_dup(L->a[i]));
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
BI(position) {
    UNUSED; LIST_RECV("position");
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
    for (int64_t i = 0; i < L->len; i++) if (mz_cmp(L->a[i], a0) == 0) return mz_some(mz_int(i));
    return mz_none();
}
static V mz_extreme(V r, int want) {
    MzVec *L = VEC(r); int64_t best = -1;
    for (int64_t i = 0; i < L->len; i++) if (best < 0 || mz_cmp(L->a[i], L->a[best]) == want) best = i;
    return best < 0 ? mz_none() : mz_some(mz_dup(L->a[best]));
}
BI(list_min) { UNUSED; NEED(r.t == T_LIST, "min"); return mz_extreme(r, -1); }
BI(list_max) { UNUSED; NEED(r.t == T_LIST, "max"); return mz_extreme(r, 1); }
BI(list_sum) {
    UNUSED; LIST_RECV("sum");
    int64_t acc = 0;
    for (int64_t i = 0; i < L->len; i++) if (__builtin_add_overflow(acc, mz_toi(L->a[i]), &acc)) return mz_none();
    return mz_some(mz_int(acc));
}
BI(list_sum_float) {
    UNUSED; LIST_RECV("sum");
    double acc = 0.0;
    for (int64_t i = 0; i < L->len; i++) acc += L->a[i].u.f;
    return mz_some(mz_float(acc));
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
    int64_t n = VEC(a0)->len, i = 0;
    /* ASCII prefix: one byte per code, written straight into the string */
    while (i < n && VEC(a0)->a[i].t == T_INT && (uint64_t)VEC(a0)->a[i].u.i < 128) i++;
    if (i == n) {
        MzStr *o = mz_str_alloc(n);
        for (int64_t j = 0; j < n; j++) o->s[j] = (char)VEC(a0)->a[j].u.i;
        o->nch = n;
        return mz_obj(T_STR, o);
    }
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
    m->len = MAP(r)->len; m->sorted = MAP(r)->sorted;
    return mz_obj(T_MAP, m);
}
BI(to_set) { UNUSED; if (r.t != T_LIST) mz_nomethod("to_set", r, site); return mz_set_of_list(r); }
BI(map_get_or) {
    UNUSED;
    if (r.t != T_MAP) mz_nomethod("get_or", r, site);
    int64_t i = mz_map_find(MAP(r), a0);
    return mz_dup(i < 0 ? a1 : MAP(r)->v[i]);
}
BI(map_merge) {
    UNUSED;
    if (r.t != T_MAP || a0.t != T_MAP) mz_nomethod("merge", r, site);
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
    mz_map_sort(MAP(r));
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
