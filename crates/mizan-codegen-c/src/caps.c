/* ===== Clock, Rng and Env capabilities (`sys.clock`, `sys.rng`, `sys.env` and their fakes) =====
 * A capability is a T_CAP whose number says which: the real clock, random source and
 * environment are fixed negative numbers; `Clock.fake`, `Rng.seeded` and `Env.fake` allocate a
 * slot in a table and encode its index. The generators are the interpreter's PCG32 (stream 54),
 * so seeded sequences match `mizan run` exactly. */
enum { MZ_CAP_CLOCK = -1, MZ_CAP_ENV = -3, MZ_CAP_PROCESS = -4, MZ_CAP_STDIN = -5 };
#define MZ_FAKE_CLOCK (-1000000)
#define MZ_RNG_BASE (-2000000)
#define MZ_FAKE_ENV (-3000000)
#define MZ_CAP_SLOTS 900000

typedef struct { uint64_t st, inc; int system; } MzPcg;
static int64_t *mz_fclocks; static int64_t mz_nfclocks;
static MzPcg *mz_rngs; static int64_t mz_nrngs;
static V *mz_fenvs; static int64_t mz_nfenvs;

static uint32_t mz_pcg_step(MzPcg *g) {
    uint64_t old = g->st;
    g->st = old * 6364136223846793005ULL + g->inc;
    uint32_t xs = (uint32_t)(((old >> 18) ^ old) >> 27), rot = (uint32_t)(old >> 59);
    return (xs >> rot) | (xs << ((32 - rot) & 31));
}
static MzPcg mz_pcg_seed(uint64_t seed) {
    MzPcg g = {0, (54ULL << 1) | 1, 0};
    mz_pcg_step(&g);
    g.st += seed;
    mz_pcg_step(&g);
    return g;
}
static void *mz_grow(void *p, int64_t n, size_t each) {
    if (n >= MZ_CAP_SLOTS) { fflush(stdout); fputs("panic: too many fake capabilities\n", stderr); exit(101); }
    void *q = realloc(p, (size_t)(n + 1) * each);
    if (!q) { fputs("out of memory\n", stderr); exit(1); }
    return q;
}
static int64_t mz_new_rng(uint64_t seed, int system) {
    mz_lock();
    mz_rngs = mz_grow(mz_rngs, mz_nrngs, sizeof *mz_rngs);
    mz_rngs[mz_nrngs] = mz_pcg_seed(seed);
    mz_rngs[mz_nrngs].system = system;
    int64_t i = mz_nrngs++;
    mz_unlock();
    return i;
}

/* The operating system's random bytes. */
#ifdef __wasm__
static void mz_sys_random(uint8_t *p, size_t n) {
    if (mz_wasi_random(p, n) != 0) { fflush(stdout); fputs("panic: the wasm host gave no random numbers\n", stderr); exit(1); }
}
#else
static void mz_sys_random(uint8_t *p, size_t n) {
    FILE *f = fopen("/dev/urandom", "rb");
    size_t got = f ? fread(p, 1, n, f) : 0;
    if (f) fclose(f);
    if (got != n) { fflush(stdout); fputs("panic: cannot read the operating system's random numbers (/dev/urandom)\n", stderr); exit(1); }
}
#endif

static V mz_sys_cap(const char *which) {
    if (!strcmp(which, "clock")) return mz_cap(MZ_CAP_CLOCK);
    if (!strcmp(which, "env")) return mz_cap(MZ_CAP_ENV);
    if (!strcmp(which, "process")) return mz_cap(MZ_CAP_PROCESS);
    if (!strcmp(which, "stdin")) return mz_cap(MZ_CAP_STDIN);
    uint64_t seed = 0;
    mz_sys_random((uint8_t *)&seed, sizeof seed);
    return mz_cap(MZ_RNG_BASE - mz_new_rng(seed, 1));
}
static const char *mz_cap_name(int64_t c) {
    if (c == MZ_CAP_CLOCK || (c <= MZ_FAKE_CLOCK && c > MZ_FAKE_CLOCK - MZ_CAP_SLOTS)) return "<Clock>";
    if (c <= MZ_RNG_BASE && c > MZ_RNG_BASE - MZ_CAP_SLOTS) return "<Rng>";
    if (c == MZ_CAP_ENV || (c <= MZ_FAKE_ENV && c > MZ_FAKE_ENV - MZ_CAP_SLOTS)) return "<Env>";
    if (c == MZ_CAP_PROCESS) return "<Process>";
    if (c == MZ_CAP_STDIN) return "<Stdin>";
    return "<capability>";
}

/* ----- Clock ----- */
static int64_t mz_clock_slot(V r, const char *what, const char *site) {
    if (r.t == T_CAP && r.u.i == MZ_CAP_CLOCK) return -1;
    if (r.t == T_CAP && r.u.i <= MZ_FAKE_CLOCK && r.u.i > MZ_FAKE_CLOCK - MZ_CAP_SLOTS) return MZ_FAKE_CLOCK - r.u.i;
    mz_nomethod(what, r, site);
}
static int64_t mz_mono_start = -1;
static int64_t mz_mono_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}
static V mz_s_clock_fake(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    mz_lock();
    mz_fclocks = mz_grow(mz_fclocks, mz_nfclocks, sizeof *mz_fclocks);
    mz_fclocks[mz_nfclocks] = mz_toi(a0);
    int64_t i = mz_nfclocks++;
    mz_unlock();
    return mz_cap(MZ_FAKE_CLOCK - i);
}
BI(clock_now) {
    UNUSED;
    int64_t k = mz_clock_slot(r, "now", site), ms;
    if (k < 0) {
        struct timespec ts;
        clock_gettime(CLOCK_REALTIME, &ts);
        ms = (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
    } else {
        ms = mz_fclocks[k];
    }
    V t = mz_int(ms);
    return mz_agg(T_REC, mz_sdesc(MZ_SD_INSTANT), &t);
}
BI(clock_ticks) {
    UNUSED;
    int64_t k = mz_clock_slot(r, "ticks", site);
    V d; d.t = T_DUR;
    if (k >= 0) { d.u.i = mz_fclocks[k]; return d; }
    mz_lock();
    if (mz_mono_start < 0) mz_mono_start = mz_mono_ms();
    mz_unlock();
    d.u.i = mz_mono_ms() - mz_mono_start;
    return d;
}
static void mz_fclock_add(int64_t k, int64_t ms) {
    if (ms < 0) ms = 0;
    mz_lock();
    int64_t c = mz_fclocks[k];
    mz_fclocks[k] = c > INT64_MAX - ms ? INT64_MAX : c + ms;
    mz_unlock();
}
BI(clock_sleep) {
    UNUSED;
    int64_t k = mz_clock_slot(r, "sleep", site), ms = a0.u.i;
    if (k >= 0) { mz_fclock_add(k, ms); return MZ_UNIT; }
    if (ms > 0) {
        struct timespec ts = {(time_t)(ms / 1000), (long)(ms % 1000) * 1000000};
        nanosleep(&ts, NULL);
    }
    return MZ_UNIT;
}
BI(clock_advance) {
    UNUSED;
    int64_t k = mz_clock_slot(r, "advance", site);
    if (k < 0) mz_panic(site, "`advance` needs a fake clock (`Clock.fake`)");
    mz_fclock_add(k, a0.u.i);
    return MZ_UNIT;
}

/* ----- Rng ----- */
static MzPcg *mz_rng_of(V r, const char *what, const char *site) {
    if (r.t == T_CAP && r.u.i <= MZ_RNG_BASE && r.u.i > MZ_RNG_BASE - MZ_CAP_SLOTS) return &mz_rngs[MZ_RNG_BASE - r.u.i];
    mz_nomethod(what, r, site);
}
static V mz_s_rng_seeded(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    return mz_cap(MZ_RNG_BASE - mz_new_rng((uint64_t)mz_toi(a0), 0));
}
static uint64_t mz_rng_u64(MzPcg *g) {
    mz_lock();
    uint64_t hi = mz_pcg_step(g), lo = mz_pcg_step(g);
    mz_unlock();
    return (hi << 32) | lo;
}
/* Uniform in lo..=hi by rejection sampling, as the interpreter does. */
static int64_t mz_rng_in(MzPcg *g, int64_t lo, int64_t hi) {
    uint64_t w = (uint64_t)hi - (uint64_t)lo + 1;
    if (w == 0) return (int64_t)mz_rng_u64(g);
    uint64_t lim = (UINT64_MAX / w) * w;
    for (;;) {
        uint64_t x = mz_rng_u64(g);
        if (x < lim) return (int64_t)((uint64_t)lo + x % w);
    }
}
BI(rng_next) {
    UNUSED;
    MzPcg *g = mz_rng_of(r, "next_u32", site);
    mz_lock();
    uint32_t x = mz_pcg_step(g);
    mz_unlock();
    return mz_int((int64_t)x);
}
BI(rng_int_in) {
    UNUSED;
    MzPcg *g = mz_rng_of(r, "int_in", site);
    int64_t lo = mz_toi(a0), hi = mz_toi(a1);
    if (lo > hi) mz_panicf(site, "int_in: the lower bound %lld is above the upper bound %lld", (long long)lo, (long long)hi);
    return mz_int(mz_rng_in(g, lo, hi));
}
BI(rng_float) {
    UNUSED;
    MzPcg *g = mz_rng_of(r, "float", site);
    uint64_t x = mz_rng_u64(g) >> 11;
    return mz_float((double)x / (double)(1ULL << 53));
}
BI(rng_shuffle) {
    UNUSED;
    MzPcg *g = mz_rng_of(r, "shuffle", site);
    int64_t n = VEC(a0)->len;
    MzVec *o = mz_vec_new(n);
    for (int64_t i = 0; i < n; i++) mz_vec_push(o, mz_dup(VEC(a0)->a[i]));
    for (int64_t k = n - 1; k >= 1; k--) {
        int64_t j = mz_rng_in(g, 0, k);
        V t = o->a[k]; o->a[k] = o->a[j]; o->a[j] = t;
    }
    return mz_obj(T_LIST, o);
}
BI(rng_choice) {
    UNUSED;
    MzPcg *g = mz_rng_of(r, "choice", site);
    int64_t n = VEC(a0)->len;
    if (n == 0) return mz_none();
    return mz_some(mz_dup(VEC(a0)->a[mz_rng_in(g, 0, n - 1)]));
}
BI(rng_bytes) {
    UNUSED;
    MzPcg *g = mz_rng_of(r, "bytes", site);
    int64_t n = mz_toi(a0);
    if (n < 0 || n > ((int64_t)1 << 30)) mz_panicf(site, "`bytes(%lld)` needs a count in 0..=2^30", (long long)n);
    uint8_t *p = malloc((size_t)n + 4);
    if (!p) { fputs("out of memory\n", stderr); exit(1); }
    if (g->system) {
        mz_sys_random(p, (size_t)n);
    } else {
        for (int64_t i = 0; i < n; i += 4) {
            mz_lock();
            uint32_t x = mz_pcg_step(g);
            mz_unlock();
            p[i] = (uint8_t)x; p[i + 1] = (uint8_t)(x >> 8); p[i + 2] = (uint8_t)(x >> 16); p[i + 3] = (uint8_t)(x >> 24);
        }
    }
    return mz_bytes_take(p, n);
}

/* ----- Env ----- */
static V mz_s_env_fake(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    mz_lock();
    mz_fenvs = mz_grow(mz_fenvs, mz_nfenvs, sizeof *mz_fenvs);
    mz_fenvs[mz_nfenvs] = mz_dup(a0);
    int64_t i = mz_nfenvs++;
    mz_unlock();
    return mz_cap(MZ_FAKE_ENV - i);
}
static int64_t mz_env_slot(V r, const char *what, const char *site) {
    if (r.t == T_CAP && r.u.i == MZ_CAP_ENV) return -1;
    if (r.t == T_CAP && r.u.i <= MZ_FAKE_ENV && r.u.i > MZ_FAKE_ENV - MZ_CAP_SLOTS) return MZ_FAKE_ENV - r.u.i;
    mz_nomethod(what, r, site);
}
BI(env_get) {
    UNUSED;
    int64_t k = mz_env_slot(r, "get", site);
    MzStr *name = STR(a0);
    if (k < 0) {
        if (memchr(name->s, 0, (size_t)name->len)) return mz_none();
        const char *v = getenv(name->s);
        return v ? mz_some(mz_cstr(v)) : mz_none();
    }
    MzVec *ps = VEC(mz_fenvs[k]);
    for (int64_t i = 0; i < ps->len; i++) {
        MzVec *t = VEC(ps->a[i]);
        MzStr *n = STR(t->a[0]);
        if (n->len == name->len && !memcmp(n->s, name->s, (size_t)n->len)) return mz_some(mz_dup(t->a[1]));
    }
    return mz_none();
}
#ifndef __wasm__
extern char **environ;
#endif
static int mz_env_cmp(const void *a, const void *b) {
    MzVec *x = VEC(*(const V *)a), *y = VEC(*(const V *)b);
    for (int f = 0; f < 2; f++) {
        MzStr *p = STR(x->a[f]), *q = STR(y->a[f]);
        int64_t n = p->len < q->len ? p->len : q->len;
        int c = memcmp(p->s, q->s, (size_t)n);
        if (c) return c;
        if (p->len != q->len) return p->len < q->len ? -1 : 1;
    }
    return 0;
}
BI(env_vars) {
    UNUSED;
    int64_t k = mz_env_slot(r, "vars", site);
    MzVec *o = mz_vec_new(0);
    if (k < 0) {
#ifndef __wasm__
        for (char **e = environ; e && *e; e++) {
            const char *eq = strchr(*e, '=');
            if (!eq) continue;
            mz_vec_push(o, mz_tuple2(mz_str(*e, (int64_t)(eq - *e)), mz_cstr(eq + 1)));
        }
#endif
    } else {
        MzVec *ps = VEC(mz_fenvs[k]);
        for (int64_t i = 0; i < ps->len; i++) mz_vec_push(o, mz_dup(ps->a[i]));
    }
    for (int64_t i = 1; i < o->len; i++) { /* insertion sort: environments are small */
        V x = o->a[i];
        int64_t j = i;
        while (j > 0 && mz_env_cmp(&o->a[j - 1], &x) > 0) { o->a[j] = o->a[j - 1]; j--; }
        o->a[j] = x;
    }
    return mz_obj(T_LIST, o);
}

/* ----- Process (`exit` only) and standard input ----- */
BI(process_exit) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == MZ_CAP_PROCESS)) mz_nomethod("exit", r, site);
    fflush(stdout);
    fflush(stderr);
    exit((int)mz_toi(a0));
}
static int mz_stdin_byte(void) {
#ifdef __wasm__
    unsigned char c;
    return fread(&c, 1, 1, stdin) == 1 ? c : -1;
#else
    return getc(stdin);
#endif
}
static void mz_stdin_check(V r, const char *what, const char *site) {
    if (!(r.t == T_CAP && r.u.i == MZ_CAP_STDIN)) mz_nomethod(what, r, site);
    fflush(stdout);
}
/* The rest of standard input as Bytes. */
static V mz_stdin_rest(void) {
    size_t cap = 4096, n = 0;
    uint8_t *p = malloc(cap);
    if (!p) { fputs("out of memory\n", stderr); exit(1); }
    for (;;) {
        if (n == cap) {
            cap *= 2;
            uint8_t *q = realloc(p, cap);
            if (!q) { fputs("out of memory\n", stderr); exit(1); }
            p = q;
        }
        size_t k = fread(p + n, 1, cap - n, stdin);
        if (k == 0) break;
        n += k;
    }
    return mz_bytes_take(p, (int64_t)n);
}
BI(stdin_read_line) {
    UNUSED;
    mz_stdin_check(r, "read_line", site);
    size_t cap = 128, n = 0;
    uint8_t *p = malloc(cap);
    if (!p) { fputs("out of memory\n", stderr); exit(1); }
    int c = 0, any = 0;
    while ((c = mz_stdin_byte()) >= 0) {
        any = 1;
        if (c == '\n') break;
        if (n == cap) {
            cap *= 2;
            uint8_t *q = realloc(p, cap);
            if (!q) { fputs("out of memory\n", stderr); exit(1); }
            p = q;
        }
        p[n++] = (uint8_t)c;
    }
    if (!any) { free(p); return mz_none(); }
    if (c == '\n' && n > 0 && p[n - 1] == '\r') n--;
    V b = mz_bytes_take(p, (int64_t)n);
    V s = mz_s_str_from_utf8(b, MZ_UNIT, site);
    mz_drop(b);
    return mz_some(s);
}
BI(stdin_read_bytes) { UNUSED; mz_stdin_check(r, "read_bytes", site); return mz_stdin_rest(); }
BI(stdin_read_all) {
    UNUSED;
    mz_stdin_check(r, "read_all", site);
    V b = mz_stdin_rest();
    V s = mz_s_str_from_utf8(b, MZ_UNIT, site);
    mz_drop(b);
    return s;
}
BI(stdin_lines) {
    UNUSED;
    mz_stdin_check(r, "lines", site);
    V b = mz_stdin_rest();
    V s = mz_s_str_from_utf8(b, MZ_UNIT, site);
    mz_drop(b);
    V l = mz_b_lines(s, MZ_UNIT, MZ_UNIT, site);
    mz_drop(s);
    return l;
}
