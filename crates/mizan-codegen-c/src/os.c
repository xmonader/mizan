/* ---------- OS capabilities: `Clock`, `Rng`, `Env`, `Fs`, `Process` and their fakes ----------
 *
 * A port of the capability half of `mizan-eval/src/stdlib.rs` (docs/stdlib.md, "Capabilities").
 * Plain capabilities (`sys.clock`, `sys.env`, `sys.process`, `sys.random`) are `T_CAP` scalars. Everything
 * with state (a fake clock, a generator, a fake environment, a narrowed or fake file system) is
 * a counted `T_OS` object, so copies share the state and it is freed with the last copy. State
 * that changes has its own mutex: tasks of the parallel schedule may share a capability.
 * Error texts follow Rust's `std::io::Error` display, as in net.c. On wasm32-wasi
 * only `FsRead.read_text` exists, and on Windows all but `Process` and standard input; the
 * compiler rejects the other built-ins (M1004). There fs_win.c stands in for the calls of POSIX. */

/* The records and `FsError` variants built here, in `OS_DESCS` order (lib.rs); set by the
 * generated program's init. */
enum { OSD_INSTANT, OSD_FILEINFO, OSD_OUTPUT, OSD_NOTFOUND, OSD_DENIED, OSD_EXISTS, OSD_ESCAPES, OSD_OTHER, OSD_N };
static const MzDesc *mz_os_desc[OSD_N];

/* ----- length-carrying byte strings (paths may contain NUL, which no system call may see) ----- */
typedef struct { char *p; size_t n; } MzS;
static MzS mz_s_of(const char *p, size_t n) {
    MzS s; s.p = mz_galloc(n + 1); if (n) memcpy(s.p, p, n); s.p[n] = 0; s.n = n;
    return s;
}
static MzS mz_s_val(V v) { return v.t == T_STR ? mz_s_of(STR(v)->s, (size_t)STR(v)->len) : mz_s_of("", 0); }
static int mz_has_nul(const char *p, size_t n) { return n && memchr(p, 0, n) != NULL; }

/* ----- records and errors, built from the descriptors ----- */

static V mz_fs_err(int k, const MzS *path, const char *msg) {
    V f[2] = {mz_str(path->p, (int64_t)path->n), MZ_UNIT};
    if (msg) f[1] = mz_cstr(msg);
    return mz_err(mz_agg(T_VAR, mz_os_desc[k], f));
}
#ifndef MZ_HAS_OS_ERR /* net.c has it, where there is a net.c */
static char *mz_os_err(int e) {
    char *m = mz_alloc(128);
    snprintf(m, 128, "%s (os error %d)", strerror(e), e);
    return m;
}
#endif
#define MZ_NOT_UTF8 "stream did not contain valid UTF-8"
#define MZ_NUL_PATH "file name contained an unexpected NUL byte"
#define MZ_NO_REAL_PATH "an in-memory file system has no real path"
/* `io_fs`: the FsError of the OS error `e`. */
static V mz_fs_errno(const MzS *path, int e) {
#ifdef MZ_WIN
    if (e >= MZ_W32) { /* the kinds Rust's `io::Error` gives the errors of Windows */
        DWORD w = (DWORD)(e - MZ_W32);
        if (w == ERROR_FILE_NOT_FOUND || w == ERROR_PATH_NOT_FOUND || w == ERROR_INVALID_DRIVE || w == ERROR_BAD_NETPATH || w == ERROR_BAD_NET_NAME)
            return mz_fs_err(OSD_NOTFOUND, path, NULL);
        if (w == ERROR_ACCESS_DENIED) return mz_fs_err(OSD_DENIED, path, NULL);
        if (w == ERROR_ALREADY_EXISTS || w == ERROR_FILE_EXISTS) return mz_fs_err(OSD_EXISTS, path, NULL);
        char t[1024], *m;
        mz_win_error_text((int)w, t, sizeof t);
        m = mz_fmt("%s (os error %d)", t, (int)w);
        V out = mz_fs_err(OSD_OTHER, path, m);
        free(m);
        return out;
    }
#endif
    if (e == ENOENT) return mz_fs_err(OSD_NOTFOUND, path, NULL);
    if (e == EACCES || e == EPERM) return mz_fs_err(OSD_DENIED, path, NULL);
    if (e == EEXIST) return mz_fs_err(OSD_EXISTS, path, NULL);
    char *m = mz_os_err(e);
    V v = mz_fs_err(OSD_OTHER, path, m);
    free(m);
    return v;
}

#if MZ_OS_CAPS

#ifdef MZ_WIN
#include <bcrypt.h>
#else
#include <dirent.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
/* not declared under a bare _POSIX_C_SOURCE */
extern char *realpath(const char *, char *);
#if defined(__linux__) || defined(__APPLE__)
#include <sys/random.h>
#else
/* the BSDs: declared in unistd.h, but not under a bare _POSIX_C_SOURCE */
extern int getentropy(void *, size_t);
#endif
#ifdef __APPLE__
#include <crt_externs.h>
#define mz_environ (*_NSGetEnviron())
#else
extern char **environ;
#define mz_environ environ
#endif
#if defined(__linux__)
extern int pipe2(int[2], int);
#endif
#endif /* !MZ_WIN */

static int mz_s_cmp(const char *a, size_t an, const char *b, size_t bn) {
    int c = memcmp(a, b, an < bn ? an : bn);
    return c ? (c < 0 ? -1 : 1) : (an < bn ? -1 : an > bn);
}

/* ----- the objects ----- */
enum { OK_CLOCK, OK_RNG, OK_ENV, OK_FS, OK_RANDOM, OK_FILE, OK_SIGNALS, OK_PROCESS };
typedef struct MzRunner MzRunner;
static void mz_runner_free(MzRunner *r);
/* A file of `Fs.fake()`: its contents, what of them `sync` has made durable, and its locks. The
 * store's mutex guards it; entries and open files count it. */
typedef struct { int64_t rc; char *data; size_t len, cap; char *synced; size_t slen; int shared, excl; int64_t mtime; int mode; } MzIno; /* mode: permissions + 1; 0: never set */
/* A path of `Fs.fake()`: what it names now (`ino`, `dir`) and what it names after `crash`
 * (`dino`, `ddir`), which `sync_dir` sets. */
typedef struct { char *k; size_t kn; uint64_t h; MzIno *ino, *dino; int dir, ddir; int mode; } MzEnt;
typedef struct { int64_t rc; pthread_mutex_t mu; MzEnt **t; size_t cap, used; int64_t epoch, ticks; } MzStore;
typedef struct { MzS k, v; } MzPair;
typedef struct MzOs {
    MzObj h;
    int kind, write;
    int64_t id;
    pthread_mutex_t mu;  /* clock and generator state */
    int64_t clock, born; /* fake clock, Unix milliseconds: now, and when it was made */
    struct MzOs *next, **prev; /* the other fake clocks */
    uint64_t st, inc;    /* PCG32: `Rng` and `SecureRandom.fake` */
    MzPair *env; int64_t nenv;
    MzStore *store;      /* `Fs.fake()`; NULL: the real file system */
    MzS root;            /* `under`'s root; an open file's path */
    int fd, held;        /* an open file: its descriptor (-1: fake or closed), its lock */
    MzIno *ino;          /* an open fake file */
    int64_t epoch;       /* the store's when it was opened: `crash` closes it */
    MzRunner *runner;    /* a narrowed or fake `Process` (proc.c) */
} MzOs;
#define OSO(v) ((MzOs *)(v).u.o)
/* The interpreter numbers these in creation order (shown when a capability is printed). */
static int64_t mz_nclock, mz_nrng, mz_nenv, mz_nroot, mz_nfake_random, mz_nfile, mz_nsignals, mz_nrunner;
static int mz_runner_run(V r, V a0, V a1, V *out);
static void mz_file_shut(MzOs *o);

/* `counter` NULL: the caller sets `id`. */
static MzOs *mz_os_new(int kind, int64_t *counter) {
    MzOs *o = mz_galloc(sizeof *o);
    memset(o, 0, sizeof *o);
    o->h.rc = MZ_SHARED + 1; o->kind = kind;
    if (counter) o->id = __atomic_fetch_add(counter, 1, __ATOMIC_RELAXED);
    pthread_mutex_init(&o->mu, NULL);
    mz_got(mz_obj(T_OS, o));
    return o;
}
static void mz_ino_release(MzIno *i) {
    if (i && !--i->rc) { free(i->data); free(i->synced); free(i); }
}
static void mz_store_release(MzStore *s) {
    if (__atomic_sub_fetch(&s->rc, 1, __ATOMIC_ACQ_REL)) return;
    for (size_t i = 0; i < s->cap; i++)
        if (s->t[i]) { mz_ino_release(s->t[i]->ino); mz_ino_release(s->t[i]->dino); mz_gfree(s->t[i]->k); mz_gfree(s->t[i]); }
    pthread_mutex_destroy(&s->mu);
    mz_gfree(s->t); mz_gfree(s);
}
static void mz_clock_gone(MzOs *o);
static void mz_os_free(V v) {
    MzOs *o = OSO(v);
    for (int64_t i = 0; i < o->nenv; i++) { mz_gfree(o->env[i].k.p); mz_gfree(o->env[i].v.p); }
    mz_gfree(o->env);
    if (o->kind == OK_FILE) mz_file_shut(o);
    if (o->kind == OK_CLOCK) mz_clock_gone(o);
    mz_runner_free(o->runner);
    if (o->store) mz_store_release(o->store);
    mz_gfree(o->root.p);
    pthread_mutex_destroy(&o->mu);
    mz_gfree(o);
}
static void mz_os_show(MzSB *b, V v) {
    MzOs *o = OSO(v);
    switch (o->kind) {
    case OK_CLOCK: sb_puts(b, "<FakeClock("); break;
    case OK_RNG: sb_puts(b, "<Rng("); break;
    case OK_ENV: sb_puts(b, "<Env("); break;
    case OK_SIGNALS: sb_puts(b, "<FakeSignals("); break;
    case OK_RANDOM: sb_puts(b, "<FakeSecureRandom("); break;
    case OK_FILE: sb_puts(b, "<File("); break;
    case OK_PROCESS: sb_puts(b, "<Process("); break;
    default:
        sb_puts(b, "<FsAt { write: "); sb_puts(b, o->write ? "true" : "false"); sb_puts(b, ", id: "); sb_i64(b, o->id); sb_puts(b, " }>");
        return;
    }
    sb_i64(b, o->id); sb_puts(b, ")>");
}

/* `Err(IoError("{what}: {msg}"))`; `what` may contain NUL. */
static V mz_io_fail(const MzS *what, const char *msg) {
    MzSB b; sb_init(&b);
    sb_put(&b, what->p, what->n); sb_puts(&b, ": "); sb_puts(&b, msg);
    V m = sb_done(&b);
    return mz_err(mz_agg(T_REC, mz_ioerror_desc, &m));
}
static V mz_io_errno(const MzS *what, int e) {
    char *m = mz_os_err(e);
    V v = mz_io_fail(what, m);
    free(m);
    return v;
}

/* ----- Clock ----- */
static V mz_instant(int64_t ms) { V f = mz_int(ms); return mz_agg(T_REC, mz_os_desc[OSD_INSTANT], &f); }
static int64_t mz_start_ns;
static int mz_is_clock(V r) { return r.t == T_OS && OSO(r)->kind == OK_CLOCK; }
static int64_t mz_clock_read(MzOs *o) {
    pthread_mutex_lock(&o->mu);
    int64_t t = o->clock;
    pthread_mutex_unlock(&o->mu);
    return t;
}
static void mz_clock_add(MzOs *o, int64_t d) {
    pthread_mutex_lock(&o->mu);
    o->clock = o->clock > INT64_MAX - d ? INT64_MAX : o->clock + d;
    pthread_mutex_unlock(&o->mu);
}
static V mz_b_clock_now(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    if (mz_is_clock(r)) return mz_instant(mz_clock_read(OSO(r)));
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return mz_instant(ts.tv_sec < 0 ? 0 : (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000);
}
static V mz_b_clock_ticks(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    if (mz_is_clock(r)) return mz_dur(mz_clock_read(OSO(r)));
    int64_t now = mz_now_ns(), start = 0;
    if (__atomic_compare_exchange_n(&mz_start_ns, &start, now, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) start = now;
    return mz_dur(now > start ? (now - start) / 1000000 : 0);
}
/* Let the other tasks run for `ms` milliseconds. */
static void mz_nap(int64_t ms, const char *site) {
    mz_out_show();
    if (mz_sched_ready && !mz_hdepth) { mz_task_sleep(ms < 0 ? 0 : ms, site); return; }
    /* no task to run meanwhile, or an actor handler, which cannot block: the thread sleeps, until
     * the deadline of the actor's scope at most */
    const char *over = NULL;
    if (mz_sched_ready) {
        mz_lock();
        MzTask *t = mz_task(mz_run_id);
        int64_t end = t->end, now = mz_now_ns();
        if (end >= 0 && (now >= end || ms > (end - now) / 1000000)) {
            over = mz_over_text(t->end_ms);
            ms = now >= end ? 0 : (end - now + 999999) / 1000000;
        }
        mz_unlock();
    }
#ifdef MZ_THREADS
    if (mz_sched_ready && mz_par > 0) {
        /* The worker's other tasks run meanwhile; the actor stays busy. A task may fail in a scope
         * around it, which ends the wait too: look every 20 ms. */
        int64_t now = mz_now_ns(), end = ms > (INT64_MAX - now) / 1000000 ? INT64_MAX : now + ms * 1000000;
        while (now < end) {
            mz_lock();
            mz_set_wait(mz_dupstr("sleep"), NULL, 0, end - now > 20000000 ? now + 20000000 : end, -1);
            mz_next();
            int failed = 0;
            for (MzScope *s = mz_task(mz_run_id)->in; s; s = s->up) failed |= s->failed == 1;
            mz_unlock();
            if (failed) mz_block_panic(MZ_CANCELLED, site);
            now = mz_now_ns();
        }
        if (over) mz_block_panic(over, site);
        return;
    }
#endif
    struct timespec ts = {(time_t)(ms / 1000), (long)(ms % 1000) * 1000000};
    while (nanosleep(&ts, &ts) && errno == EINTR) {}
    if (over) mz_block_panic(over, site);
}
static pthread_mutex_t mz_clocks_mu = PTHREAD_MUTEX_INITIALIZER;
static MzOs *mz_clocks; /* the fake clocks */
static void mz_clock_gone(MzOs *o) {
    pthread_mutex_lock(&mz_clocks_mu);
    *o->prev = o->next;
    if (o->next) o->next->prev = o->prev;
    pthread_mutex_unlock(&mz_clocks_mu);
}
static MzMark *mz_clock_marks(int *n) {
    MzMark *m = NULL;
    int k = 0;
    pthread_mutex_lock(&mz_clocks_mu);
    for (MzOs *o = mz_clocks; o; o = o->next) k++;
    if (k) m = mz_galloc(sizeof *m * (size_t)k);
    k = 0;
    for (MzOs *o = mz_clocks; o; o = o->next) m[k++] = (MzMark){o->id, mz_clock_read(o)};
    pthread_mutex_unlock(&mz_clocks_mu);
    *n = k;
    return m;
}
/* `sleep` on a fake clock moves it on, but not past the deadline of a scope around this task,
 * counted in its own time from the scope's start (or from its own, if that was later). */
static void mz_clock_nap(MzOs *o, int64_t ms, const char *site) {
    int64_t first = INT64_MAX, dl = -1;
    MzScope *s = NULL;
    if (mz_sched_ready) mz_lock();
    if (mz_sched_ready) s = mz_task(mz_run_id)->in;
    for (; s; s = s->up) {
        if (s->dl_ms < 0) continue;
        int64_t at = o->born;
        for (int i = 0; i < s->nmarks; i++)
            if (s->marks[i].id == o->id) at = s->marks[i].at;
        int64_t end = at > INT64_MAX - s->dl_ms ? INT64_MAX : at + s->dl_ms;
        if (end < first) { first = end; dl = s->dl_ms; }
    }
    if (mz_sched_ready) mz_unlock();
    pthread_mutex_lock(&o->mu);
    int64_t then = o->clock > INT64_MAX - ms ? INT64_MAX : o->clock + ms;
    int over = then > first;
    if (!over) o->clock = then;
    else if (o->clock < first) o->clock = first;
    pthread_mutex_unlock(&o->mu);
    if (over) mz_block_panic(mz_over_text(dl), site);
}
static V mz_b_clock_sleep(V r, V a0, V a1, const char *site) {
    (void)a1;
    int64_t ms = mz_dur_arg(a0);
    if (mz_is_clock(r)) { mz_clock_nap(OSO(r), ms, site); return MZ_UNIT; }
    mz_nap(ms, site);
    return MZ_UNIT;
}
static V mz_b_clock_yield(V r, V a0, V a1, const char *site) {
    (void)r; (void)a0; (void)a1;
    if (mz_sched_ready && !mz_hdepth) mz_task_yield(site);
    return MZ_UNIT;
}
static V mz_b_clock_advance(V r, V a0, V a1, const char *site) {
    (void)a1;
    if (!mz_is_clock(r)) mz_panic(site, "`advance` needs a fake clock (`Clock.fake`)");
    mz_clock_add(OSO(r), mz_dur_arg(a0));
    return MZ_UNIT;
}
static V mz_s_clock_fake(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    MzOs *o = mz_os_new(OK_CLOCK, &mz_nclock);
    o->clock = o->born = a0.u.i;
    pthread_mutex_lock(&mz_clocks_mu);
    o->next = mz_clocks; o->prev = &mz_clocks;
    if (mz_clocks) mz_clocks->prev = &o->next;
    mz_clocks = o;
    pthread_mutex_unlock(&mz_clocks_mu);
    return mz_obj(T_OS, o);
}

/* ----- Rng (PCG32, the interpreter's) ----- */
static uint32_t mz_pcg_step(MzOs *o) {
    uint64_t old = o->st;
    o->st = old * 6364136223846793005ULL + o->inc;
    uint32_t xs = (uint32_t)(((old >> 18) ^ old) >> 27), rot = (uint32_t)(old >> 59);
    return (xs >> rot) | (xs << ((32 - rot) & 31));
}
static void mz_pcg_seed(MzOs *o, uint64_t seed, uint64_t seq) {
    o->st = 0; o->inc = (seq << 1) | 1;
    mz_pcg_step(o);
    o->st += seed;
    mz_pcg_step(o);
}
static V mz_rng_new(uint64_t seed) {
    MzOs *o = mz_os_new(OK_RNG, &mz_nrng);
    mz_pcg_seed(o, seed, 54);
    return mz_obj(T_OS, o);
}
/* The next `words` (1 or 2) outputs of a `sys.rng`, the first one highest, as one step that no
 * other task can come between. The state is one word, so this needs no mutex. */
MZ_INLINE uint64_t mz_rng_draw(MzOs *o, int words) {
    uint64_t seen = __atomic_load_n(&o->st, __ATOMIC_RELAXED), x;
    MzOs next;
    next.inc = o->inc;
    do {
        next.st = seen;
        x = mz_pcg_step(&next);
        if (words == 2) x = (x << 32) | mz_pcg_step(&next);
    } while (!__atomic_compare_exchange_n(&o->st, &seen, next.st, 1, __ATOMIC_RELAXED, __ATOMIC_RELAXED));
    return x;
}
static V mz_s_rng_seeded(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    return mz_rng_new((uint64_t)a0.u.i);
}
static V mz_b_rng_next(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    return mz_int((int64_t)mz_rng_draw(OSO(r), 1));
}
static V mz_b_rng_next_u64(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    return mz_int((int64_t)mz_rng_draw(OSO(r), 2));
}

/* ----- SecureRandom: the operating system's source, or `SecureRandom.fake` (PCG32) ----- */
/* `n` bytes from the kernel. There is no weaker source to fall back on: without it, panic. */
static void mz_os_random(unsigned char *p, int64_t n, const char *site) {
    while (n) {
#ifdef MZ_WIN
        ULONG k = n > 1 << 20 ? 1 << 20 : (ULONG)n;
        if (BCryptGenRandom(NULL, p, k, BCRYPT_USE_SYSTEM_PREFERRED_RNG)) k = 0;
#elif defined(__linux__)
        ssize_t k = getrandom(p, n > 1 << 20 ? 1 << 20 : (size_t)n, 0);
        if (k < 0 && errno == EINTR) continue;
#else
        ssize_t k = n > 256 ? 256 : (ssize_t)n; /* getentropy's limit */
        if (getentropy(p, (size_t)k)) k = -1;
#endif
        if (k <= 0) mz_panic(site, "cannot read random bytes from the operating system");
        p += k; n -= k;
    }
}
static void mz_random_fill(V r, unsigned char *p, int64_t n, const char *site) {
    if (r.t != T_OS) { mz_os_random(p, n, site); return; }
    MzOs *o = OSO(r);
    pthread_mutex_lock(&o->mu);
    for (int64_t i = 0; i < n; i++) p[i] = (unsigned char)(mz_pcg_step(o) >> 24);
    pthread_mutex_unlock(&o->mu);
}
/* A buffer of `n * per` bytes for `what`, never NULL; panics on a length that cannot be had. */
static unsigned char *mz_random_buffer(int64_t n, int64_t per, const char *what, const char *site) {
    if (n < 0) mz_panicf(site, "SecureRandom.%s: length %lld is negative", what, (long long)n);
    unsigned char *p = n <= PTRDIFF_MAX / per ? mz_try_alloc((size_t)(n * per)) : NULL;
    if (!p) mz_panicf(site, "SecureRandom.%s: cannot allocate %lld bytes", what, (long long)n);
    return p;
}
/* Eight random bytes as one number, the first one highest. */
static V mz_b_secure_next_u64(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1;
    unsigned char p[8];
    mz_random_fill(r, p, 8, site);
    uint64_t x = 0;
    for (int i = 0; i < 8; i++) x = x << 8 | p[i];
    return mz_int((int64_t)x);
}
static V mz_s_secure_fake(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    MzOs *o = mz_os_new(OK_RANDOM, &mz_nfake_random);
    mz_pcg_seed(o, (uint64_t)a0.u.i, 55);
    return mz_obj(T_OS, o);
}
static V mz_b_secure_bytes(V r, V a0, V a1, const char *site) {
    (void)a1;
    int64_t n = a0.u.i;
    MzBytes *b = mz_bytes_new(n < 0 ? 0 : n, 0);
    b->p = mz_random_buffer(n, 1, "bytes", site);
    b->cap = n;
    mz_random_fill(r, b->p, n, site);
    if (!n) { free(b->p); b->p = NULL; }
    return mz_obj(T_BYTES, b);
}
static V mz_b_secure_token_hex(V r, V a0, V a1, const char *site) {
    (void)a1;
    int64_t n = a0.u.i;
    unsigned char *hex = mz_random_buffer(n, 2, "token_hex", site);
    mz_random_fill(r, hex + n, n, site);
    /* expanded in place: digit pairs never overtake the bytes still to be read */
    for (int64_t i = 0; i < n; i++) {
        unsigned char x = hex[n + i];
        hex[2 * i] = (unsigned char)"0123456789abcdef"[x >> 4];
        hex[2 * i + 1] = (unsigned char)"0123456789abcdef"[x & 15];
    }
    V s = mz_str((const char *)hex, 2 * n);
    free(hex);
    return s;
}

/* ----- Env ----- */
static int mz_pair_cmp(const void *a, const void *b) {
    const MzPair *x = a, *y = b;
    int c = mz_s_cmp(x->k.p, x->k.n, y->k.p, y->k.n);
    return c ? c : mz_s_cmp(x->v.p, x->v.n, y->v.p, y->v.n);
}
static V mz_s_env_fake(V a0, V a1, const char *site) {
    (void)a1; (void)site;
    MzOs *o = mz_os_new(OK_ENV, &mz_nenv);
    o->nenv = VEC(a0)->len;
    o->env = mz_galloc((size_t)o->nenv * sizeof *o->env);
    for (int64_t i = 0; i < o->nenv; i++) {
        MzVec *p = VEC(VEC(a0)->a[i]);
        o->env[i].k = mz_s_val(p->a[0]);
        o->env[i].v = mz_s_val(p->a[1]);
    }
    return mz_obj(T_OS, o);
}
#ifdef MZ_WIN
/* The environment of Windows is UTF-16, and `GetEnvironmentVariableW` compares names without
 * regard to case. */
/* `n` UTF-16 units as UTF-8 in `*out`; 0 when they are not valid UTF-16. */
static int mz_win_narrow(const wchar_t *w, size_t n, MzS *out) {
    int k = n ? WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, (int)n, NULL, 0, NULL, NULL) : 0;
    if (n && !k) return 0;
    out->p = mz_galloc((size_t)k + 1);
    if (k) WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, (int)n, out->p, k, NULL, NULL);
    out->p[k] = 0;
    out->n = (size_t)k;
    return 1;
}
static V mz_win_getenv(const char *k, size_t kn) {
    if (!kn || mz_has_nul(k, kn) || memchr(k, '=', kn)) return mz_none();
    wchar_t *name = mz_win_wide(k, kn), *w = NULL;
    DWORD room = 256, got;
    for (;;) {
        w = mz_grealloc(w, room * sizeof *w);
        SetLastError(0);
        got = GetEnvironmentVariableW(name, w, room);
        if (got < room) break;
        room = got;
    }
    V out = mz_none();
    MzS v;
    if ((got || GetLastError() != ERROR_ENVVAR_NOT_FOUND) && mz_win_narrow(w, got, &v)) {
        out = mz_some(mz_str(v.p, (int64_t)v.n));
        free(v.p);
    }
    free(w); free(name);
    return out;
}
/* The environment as `name=value` strings in UTF-8, ending with NULL. */
static char **mz_win_environ(const char *site) {
    wchar_t *block = GetEnvironmentStringsW();
    size_t n = 0, cap = 16;
    char **out = mz_galloc(cap * sizeof *out);
    for (const wchar_t *e = block; e && *e; e += wcslen(e) + 1) {
        MzS s;
        if (!mz_win_narrow(e, wcslen(e), &s)) mz_panic(site, "an environment variable is not valid UTF-8");
        if (n + 2 > cap) { cap *= 2; out = mz_grealloc(out, cap * sizeof *out); }
        out[n++] = s.p;
    }
    out[n] = NULL;
    if (block) FreeEnvironmentStringsW(block);
    return out;
}
#endif
static V mz_b_env_get(V r, V a0, V a1, const char *site) {
    (void)a1; (void)site;
    const char *k = STR(a0)->s; size_t kn = (size_t)STR(a0)->len;
    if (r.t == T_OS) {
        MzOs *o = OSO(r);
        for (int64_t i = 0; i < o->nenv; i++)
            if (o->env[i].k.n == kn && !memcmp(o->env[i].k.p, k, kn)) return mz_some(mz_str(o->env[i].v.p, (int64_t)o->env[i].v.n));
        return mz_none();
    }
#ifdef MZ_WIN
    return mz_win_getenv(k, kn);
#else
    // No name holds a `=`; some systems (macOS) would ignore what follows it.
    const char *v = mz_has_nul(k, kn) || memchr(k, '=', kn) ? NULL : getenv(k);
    /* `std::env::var` fails on a value that is not UTF-8 */
    if (!v || !mz_utf8_valid((const unsigned char *)v, (int64_t)strlen(v))) return mz_none();
    return mz_some(mz_cstr(v));
#endif
}
static V mz_b_env_vars(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1;
    MzPair *p; int64_t n = 0;
    if (r.t == T_OS) {
        MzOs *o = OSO(r);
        p = mz_galloc((size_t)o->nenv * sizeof *p);
        for (; n < o->nenv; n++) { p[n].k = mz_s_of(o->env[n].k.p, o->env[n].k.n); p[n].v = mz_s_of(o->env[n].v.p, o->env[n].v.n); }
    } else {
#ifdef MZ_WIN
        char **mz_environ = mz_win_environ(site);
#endif
        int64_t all = 0;
        while (mz_environ[all]) all++;
        p = mz_galloc((size_t)all * sizeof *p);
        for (int64_t i = 0; i < all; i++) {
            const char *e = mz_environ[i];
            /* as Rust: a name may begin with `=`; an entry without one later is skipped */
            const char *eq = *e ? strchr(e + 1, '=') : NULL;
            if (!eq) continue;
            if (!mz_utf8_valid((const unsigned char *)e, (int64_t)strlen(e))) mz_panic(site, "an environment variable is not valid UTF-8");
            p[n].k = mz_s_of(e, (size_t)(eq - e));
            p[n].v = mz_s_of(eq + 1, strlen(eq + 1));
            n++;
        }
#ifdef MZ_WIN
        for (int64_t i = 0; i < all; i++) free(mz_environ[i]);
        free(mz_environ);
#endif
    }
    if (n) qsort(p, (size_t)n, sizeof *p, mz_pair_cmp);
    MzVec *out = mz_vec_new(n);
    for (int64_t i = 0; i < n; i++) {
        mz_vec_push(out, mz_tuple2(mz_str(p[i].k.p, (int64_t)p[i].k.n), mz_str(p[i].v.p, (int64_t)p[i].v.n)));
        free(p[i].k.p); free(p[i].v.p);
    }
    free(p);
    return mz_obj(T_LIST, out);
}

/* ----- the in-memory file system: one hash table of paths, each a file, a directory or both ----- */
static uint64_t mz_fnv(const char *k, size_t n) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < n; i++) h = (h ^ (unsigned char)k[i]) * 0x100000001b3ULL;
    return h;
}
static int mz_ent_used(const MzEnt *e) { return e->ino || e->dino || e->dir || e->ddir; }
/* The entry of `k`, made when `make`; NULL otherwise. The store's mutex is held. */
static MzEnt *mz_ent(MzStore *s, const char *k, size_t n, int make) {
    uint64_t h = mz_fnv(k, n);
    size_t i = 0;
    if (s->cap) {
        for (i = h & (s->cap - 1); s->t[i]; i = (i + 1) & (s->cap - 1))
            if (s->t[i]->h == h && s->t[i]->kn == n && !memcmp(s->t[i]->k, k, n)) return s->t[i];
    }
    if (!make) return NULL;
    if ((s->used + 1) * 2 > s->cap) {
        /* grow, dropping the removed files */
        size_t live = 0, cap = 16;
        for (size_t j = 0; j < s->cap; j++) if (s->t[j] && mz_ent_used(s->t[j])) live++;
        while ((live + 1) * 4 > cap) cap *= 2;
        MzEnt **t = mz_galloc(cap * sizeof *t);
        memset(t, 0, cap * sizeof *t);
        s->used = 0;
        for (size_t j = 0; j < s->cap; j++) {
            MzEnt *e = s->t[j];
            if (!e) continue;
            if (!mz_ent_used(e)) { free(e->k); free(e); continue; }
            size_t at = e->h & (cap - 1);
            while (t[at]) at = (at + 1) & (cap - 1);
            t[at] = e; s->used++;
        }
        free(s->t);
        s->t = t; s->cap = cap;
        for (i = h & (cap - 1); s->t[i]; i = (i + 1) & (cap - 1)) {}
    }
    MzEnt *e = mz_galloc(sizeof *e);
    memset(e, 0, sizeof *e);
    MzS key = mz_s_of(k, n);
    e->k = key.p; e->kn = n; e->h = h;
    s->t[i] = e; s->used++;
    return e;
}
static MzIno *mz_ino_new(void) {
    MzIno *i = mz_galloc(sizeof *i);
    memset(i, 0, sizeof *i);
    i->rc = 1;
    return i;
}
/* `len` bytes, the new ones zero. */
static void mz_ino_resize(MzIno *f, size_t len) {
    if (len > f->cap) {
        size_t cap = f->cap ? f->cap : 16;
        while (len > cap) cap *= 2;
        f->data = mz_grealloc(f->data, cap);
        f->cap = cap;
    }
    if (len > f->len) memset(f->data + f->len, 0, len - f->len);
    f->len = len;
}
static void mz_ino_append(MzIno *f, const char *p, size_t n) {
    size_t at = f->len;
    mz_ino_resize(f, at + n);
    if (n) memcpy(f->data + at, p, n);
}
static int mz_parent_ok(MzStore *s, const char *k, size_t n) {
    while (n && k[n - 1] != '/') n--;
    if (!n) return 1;
    MzEnt *e = mz_ent(s, k, n - 1, 0);
    return e && e->dir;
}
static int mz_name_cmp(const void *a, const void *b) {
    const MzS *x = a, *y = b;
    return mz_s_cmp(x->p, x->n, y->p, y->n);
}
static V mz_names_list(MzS *names, size_t n, int copied) {
    if (n) qsort(names, n, sizeof *names, mz_name_cmp);
    MzVec *out = mz_vec_new((int64_t)n);
    for (size_t i = 0; i < n; i++) {
        mz_vec_push(out, mz_str(names[i].p, (int64_t)names[i].n));
        if (copied) free(names[i].p);
    }
    free(names);
    return mz_ok(mz_obj(T_LIST, out));
}
static V mz_file_info(int64_t size, int dir, int link) {
    V f[3] = {mz_int(size), mz_bool(dir), mz_bool(link)};
    return mz_ok(mz_agg(T_REC, mz_os_desc[OSD_FILEINFO], f));
}

/* ----- paths ----- */
#ifdef MZ_WIN
static int mz_is_sep(char c) { return c == '/' || c == '\\'; }
#else
static int mz_is_sep(char c) { return c == '/'; }
#endif
/* The path a capability `r` means by `p`: 0 when it escapes the root (`under`). For a real
 * file system `*out` is the path to use; for a fake one, the key. */
static int mz_lstat_ok(const char *p, size_t n) {
    struct stat st;
    return !mz_has_nul(p, n) && lstat(p, &st) == 0;
}
/* Rust's `PathBuf::pop`: shorten `p` to its parent; 0 when it has none. */
static int mz_path_pop(char *p, size_t *n) {
    size_t k = *n;
    for (;;) {
        if (k > 1 && mz_is_sep(p[k - 1])) k--;
        else if (k > 2 && p[k - 1] == '.' && mz_is_sep(p[k - 2])) k -= 2;
        else break;
    }
    if (!k || (k == 1 && mz_is_sep(p[0]))) return 0;
    while (k && !mz_is_sep(p[k - 1])) k--;
    for (;;) {
        if (k > 1 && mz_is_sep(p[k - 1])) k--;
        else if (k > 2 && p[k - 1] == '.' && mz_is_sep(p[k - 2])) k -= 2;
        else break;
    }
    p[k] = 0; *n = k;
    return 1;
}
/* The next component of a path, skipping empty and `.` ones. */
static int mz_comp(const char *p, size_t n, size_t *i, const char **c, size_t *cn) {
    while (*i < n) {
        size_t a = *i;
        while (*i < n && !mz_is_sep(p[*i])) (*i)++;
        size_t len = *i - a;
        if (*i < n) (*i)++;
        if (len && !(len == 1 && p[a] == '.')) { *c = p + a; *cn = len; return 1; }
    }
    return 0;
}
/* Rust's `Path::starts_with`: whole components. */
static int mz_path_within(const char *p, size_t n, const MzS *root) {
    if ((n && p[0] == '/') != (root->n && root->p[0] == '/')) return 0;
    size_t i = 0, j = 0;
    const char *a, *b; size_t an, bn;
    while (mz_comp(root->p, root->n, &j, &b, &bn))
        if (!mz_comp(p, n, &i, &a, &an) || an != bn || memcmp(a, b, an)) return 0;
    return 1;
}
static int mz_confine(const MzS *root, int fake, const MzS *p, MzS *out) {
    MzSB rel; sb_init(&rel);
    for (size_t i = 0; i <= p->n;) {
        size_t a = i;
        while (i < p->n && p->p[i] != '/') i++;
        size_t len = i - a;
        i++;
        if (!len || (len == 1 && p->p[a] == '.')) continue;
        if (len == 2 && p->p[a] == '.' && p->p[a + 1] == '.') { free(rel.p); return 0; }
#ifdef MZ_WIN
        if (!fake && !mz_w_plain_name(p->p + a, len)) { free(rel.p); return 0; }
#endif
        if (rel.n) sb_ch(&rel, '/');
        sb_put(&rel, p->p + a, len);
    }
    if (!fake && p->n && p->p[0] == '/') { free(rel.p); return 0; }
    MzSB full; sb_init(&full);
    sb_put(&full, root->p, root->n);
    if (rel.n) {
        if (root->n && !(!fake && root->p[root->n - 1] == '/')) sb_ch(&full, '/');
        sb_put(&full, rel.p, rel.n);
    }
    free(rel.p);
    *out = mz_s_of(full.p, full.n);
    free(full.p);
    if (fake) return 1;
    /* The deepest existing ancestor, symlinks resolved, must stay under the root. */
    MzS probe = mz_s_of(out->p, out->n);
    int inside = 1;
    for (;;) {
        if (mz_lstat_ok(probe.p, probe.n)) {
            char *cp = realpath(probe.p, NULL);
            inside = cp && mz_path_within(cp, strlen(cp), root);
            free(cp);
            break;
        }
        if (!mz_path_pop(probe.p, &probe.n)) break;
    }
    free(probe.p);
    if (!inside) { free(out->p); out->p = NULL; }
    return inside;
}

static int mz_fs_target(V c, const MzS *p, MzS *out) {
    if (c.t != T_OS) { *out = mz_s_of(p->p, p->n); return 1; }
    MzOs *o = OSO(c);
    return mz_confine(&o->root, o->store != NULL, p, out);
}

#if defined(MZ_NET) && !defined(MZ_WIN)
/* ----- Unix domain sockets (net.c), confined like the paths of `Fs` ----- */
/* What `path` names for the `Net` `p`: the key in a fake network, else the file. 0 when `p` does
 * not reach it. */
static int mz_unix_target(MzNet *p, const MzS *path, MzS *out) {
    if (p->pnothing || p->phost || p->pport >= 0) return 0;
    if (p->fake) {
        /* as on a fake file system: a leading `/` means the root */
        MzSB key; sb_init(&key);
        if (p->root) sb_puts(&key, p->root);
        const char *c; size_t cn, i = 0;
        while (mz_comp(path->p, path->n, &i, &c, &cn)) {
            if (cn == 2 && c[0] == '.' && c[1] == '.') { free(key.p); return 0; }
            if (key.n) sb_ch(&key, '/');
            sb_put(&key, c, cn);
        }
        *out = mz_s_of(key.p, key.n);
        free(key.p);
        return 1;
    }
    if (!p->root) { *out = mz_s_of(path->p, path->n); return 1; }
    MzS root = mz_s_of(p->root, strlen(p->root));
    int in = mz_confine(&root, 0, path, out);
    free(root.p);
    return in;
}
BI(net_under) {
    UNUSED;
    MzNet *p = NET(r);
    MzS path = mz_s_val(a0), t = {NULL, 0};
    if (!mz_unix_target(p, &path, &t)) {
        MzSB b; sb_init(&b);
        sb_puts(&b, "`under("); sb_put(&b, path.p, path.n); sb_puts(&b, ")` escapes the root");
        free(path.p);
        mz_panic(site, sb_cstr(&b));
    }
    free(path.p);
    MzNet *n = mz_net_new(NK_CAP, -1);
    n->fake = p->fake;
    char *real = p->fake ? NULL : realpath(t.p, NULL);
    if (real) n->root = mz_dupstr(real);
    else if (!p->fake && t.p[0] != '/') {
        char cwd[4096];
        n->root = getcwd(cwd, sizeof cwd) ? mz_fmt("%s/%s", cwd, t.p) : mz_dupstr(t.p);
    } else n->root = mz_dupstr(t.p);
    free(real);
    free(t.p);
    return mz_obj(T_NET, n);
}
/* The checks of `connect_unix` and `listen_unix`: 1 with `*target` to use, else 0 with the
 * Result.Err in `*out`. */
static int mz_unix_check(MzNet *p, V a0, MzS *target, V *out) {
    MzS path = mz_s_val(a0);
    int ok = 0;
    if (!path.n || mz_has_nul(path.p, path.n)) *out = mz_net_errs(NE_BADADDR, path.p);
    else if (!mz_unix_target(p, &path, target)) *out = mz_net_denied(path.p, p);
    else ok = 1;
    free(path.p);
    return ok;
}
BI(net_connect_unix) {
    UNUSED;
    MzNet *p = NET(r);
    MzS target = {NULL, 0};
    V e;
    if (!mz_unix_check(p, a0, &target, &e)) return e;
    const char *a = STR(a0)->s;
    int fd = -1;
    if (p->fake) {
        mz_lock();
        MzFakeL *l = mz_fake_find(p->fake, target.p, 0, 0, MZ_FAKE_UNIX);
        if (l) fd = mz_fake_queue(l, mz_dupstr(target.p), mz_dupstr(""));
        mz_unlock();
        if (fd < 0) e = mz_net_errs(NE_REFUSED, a);
    } else {
        fd = mz_connect_thread(target.p, 1, 30000, site, &e, NULL);
    }
    free(target.p);
    if (fd < 0) return e;
    V v = mz_ok(mz_net_stream(fd));
    char *addrs[2] = {mz_dupstr(""), mz_dupstr(a)};
    mz_net_addrs(v, addrs, 1);
    return v;
}
BI(net_listen_unix) {
    UNUSED;
    MzNet *p = NET(r);
    MzS target = {NULL, 0};
    V e;
    if (!mz_unix_check(p, a0, &target, &e)) return e;
    const char *a = STR(a0)->s;
    if (p->fake) {
        V v = mz_fake_listen(p, a, target.p, 0, 128, MZ_FAKE_UNIX);
        free(target.p);
        return v;
    }
    struct sockaddr_un sa;
    int fd = -1, eno = 0;
    char *custom = NULL;
    if (!mz_unix_addr(target.p, &sa)) custom = "path must be shorter than SUN_LEN";
    else if ((fd = socket(AF_UNIX, SOCK_STREAM, 0)) < 0) eno = errno;
    else if (bind(fd, (struct sockaddr *)&sa, sizeof sa) || listen(fd, MZ_BACKLOG)) { eno = errno; close(fd); fd = -1; }
    if (fd < 0) { free(target.p); return mz_net_io_err(a, eno, custom); }
    mz_fd_setup(fd, 0);
    MzNet *n = mz_net_new(NK_LISTEN, fd);
    n->unix_sock = 1;
    n->faddr[0] = mz_dupstr(a);
    char cwd[4096];
    n->file = target.p[0] != '/' && getcwd(cwd, sizeof cwd) ? mz_fmt("%s/%s", cwd, target.p) : mz_dupstr(target.p);
    free(target.p);
    return mz_ok(mz_obj(T_NET, n));
}
#endif

/* ----- the real file system ----- */
static int mz_open(const char *p, int flags) {
    int fd;
    do fd = open(p, flags | O_CLOEXEC, 0666); while (fd < 0 && errno == EINTR);
    return fd;
}
#ifndef O_NONBLOCK
#define O_NONBLOCK 0
#endif
#ifndef O_NOCTTY
#define O_NOCTTY 0
#endif
#define MZ_NOT_REGULAR (-1)
#define MZ_NOT_REGULAR_TEXT "not a regular file"
/* `mz_open` into `*fd`; an errno on failure. A capability narrowed with `under` (`narrowed`) is
 * used with names from strangers: it opens only regular files (and directories, to fail on them
 * as before), and does not wait for the other end of a pipe to find that out. */
static int mz_open_data(const char *p, int flags, int narrowed, int *fd) {
    *fd = mz_open(p, narrowed ? flags | O_NONBLOCK | O_NOCTTY : flags);
    struct stat st;
    if (*fd < 0) {
        /* what opening a socket, or a pipe nobody reads, says differs between systems */
        int e = errno;
        int special = narrowed && !stat(p, &st) && !S_ISREG(st.st_mode) && !S_ISDIR(st.st_mode);
        return special ? MZ_NOT_REGULAR : e;
    }
    if (narrowed && !fstat(*fd, &st) && !S_ISREG(st.st_mode) && !S_ISDIR(st.st_mode)) {
        close(*fd);
        return MZ_NOT_REGULAR;
    }
    return 0;
}
static V mz_fs_failed(const MzS *shown, int e) {
    return e == MZ_NOT_REGULAR ? mz_fs_err(OSD_OTHER, shown, MZ_NOT_REGULAR_TEXT) : mz_fs_errno(shown, e);
}
/* The whole file into `b` (initialised here); an errno or `MZ_NOT_REGULAR` on failure, `b` freed. */
static int mz_slurp(const char *p, int narrowed, MzSB *b) {
    int fd, failed = mz_open_data(p, O_RDONLY, narrowed, &fd);
    if (failed) return failed;
    sb_init(b);
    char *buf = mz_galloc(65536);
    int e = 0;
    for (;;) {
        ssize_t k = read(fd, buf, 65536);
        if (k > 0) sb_put(b, buf, (size_t)k);
        else if (k < 0 && errno == EINTR) continue;
        else { if (k < 0) e = errno; break; }
    }
    free(buf); close(fd);
    if (e) free(b->p);
    return e;
}
/* The whole file as `Bytes` in `*out`; an errno on failure. It reads straight into the value,
 * sized from the file's length, so a large file is held once. */
static int mz_slurp_bytes(const char *p, int narrowed, V *out) {
    int fd, failed = mz_open_data(p, O_RDONLY, narrowed, &fd);
    if (failed) return failed;
    struct stat st;
    int64_t cap = 65536;
    /* one byte more than the file, to see its end without growing */
    if (!fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_size > 0) cap = (int64_t)st.st_size + 1;
    MzBytes *b = mz_bytes_new(0, cap);
    int e = 0;
    for (;;) {
        if (b->len == b->cap) {
            b->p = mz_realloc(b->p, mz_size(b->cap, 2));
            b->cap *= 2;
        }
        ssize_t k = read(fd, b->p + b->len, (size_t)(b->cap - b->len));
        if (k > 0) b->len += k;
        else if (k < 0 && errno == EINTR) continue;
        else { if (k < 0) e = errno; break; }
    }
    close(fd);
    if (e) mz_drop(mz_obj(T_BYTES, b));
    else *out = mz_obj(T_BYTES, b);
    return e;
}
/* What a file write stores: the UTF-8 of a `String`, or the `Bytes` themselves. */
static const char *mz_file_data(V v, size_t *n) {
    if (v.t == T_BYTES) {
        *n = (size_t)BYT(v)->len;
        return BYT(v)->p ? (const char *)BYT(v)->p : "";
    }
    *n = (size_t)STR(v)->len;
    return STR(v)->s;
}
static int mz_spill(const char *p, int flags, int narrowed, const char *data, size_t n) {
    int fd, failed = mz_open_data(p, O_WRONLY | O_CREAT | flags, narrowed, &fd);
    if (failed) return failed;
    int e = 0;
    while (n) {
        ssize_t k = write(fd, data, n);
        if (k < 0 && errno == EINTR) continue;
        if (k < 0) { e = errno; break; }
        data += k; n -= (size_t)k;
    }
    close(fd);
    return e;
}
/* `read_to_string`; the `FsError` names the path `shown`. */
static V mz_read_text_at(const MzS *path, const MzS *shown, int narrowed) {
    if (mz_has_nul(path->p, path->n)) return mz_fs_err(OSD_OTHER, shown, MZ_NUL_PATH);
    MzSB b;
    int e = mz_slurp(path->p, narrowed, &b);
    if (e) return mz_fs_failed(shown, e);
    if (!mz_utf8_valid((const unsigned char *)b.p, (int64_t)b.n)) {
        free(b.p);
        return mz_fs_err(OSD_OTHER, shown, MZ_NOT_UTF8);
    }
    return mz_ok(sb_done(&b));
}
static int mz_isdir(const char *p) { struct stat st; return stat(p, &st) == 0 && S_ISDIR(st.st_mode); }
/* Rust's `create_dir_all`; an errno on failure. */
#ifdef MZ_WIN
#define MZ_NOENT(r) ((r) == MZ_W32 + ERROR_FILE_NOT_FOUND || (r) == MZ_W32 + ERROR_PATH_NOT_FOUND)
#else
#define MZ_NOENT(r) ((r) == ENOENT)
#endif
static int mz_mkdirs(const char *path, size_t n) {
    if (!n) return 0;
    char *p = mz_galloc(n + 1);
    memcpy(p, path, n + 1);
    /* climb while the parent is missing, remembering each path to create on the way down */
    size_t *todo = NULL, ntodo = 0, cap = 0, k = n;
    int e = 0;
    for (;;) {
        char save = p[k];
        p[k] = 0;
        int r = mkdir(p, 0777) ? errno : 0;
        if (r && !MZ_NOENT(r) && mz_isdir(p)) r = 0;
        p[k] = save;
        if (!r) break;
        if (!MZ_NOENT(r)) { e = r; break; }
        if (ntodo == cap) { cap = cap ? cap * 2 : 16; todo = mz_grealloc(todo, cap * sizeof *todo); }
        todo[ntodo++] = k;
        char *q = mz_galloc(k + 1);
        memcpy(q, p, k); q[k] = 0;
        size_t qn = k;
        int up = mz_path_pop(q, &qn);
        free(q);
        if (!up) { e = ENOENT; break; }
        if (!qn) break; /* a relative path of one component: nothing above to create */
        k = qn;
    }
    while (!e && ntodo) {
        k = todo[--ntodo];
        char save = p[k];
        p[k] = 0;
        int r = mkdir(p, 0777) ? errno : 0;
        if (r && !mz_isdir(p)) e = r;
        p[k] = save;
    }
    free(todo); free(p);
    return e;
}
static V mz_list_dir_at(const char *p, const MzS *shown) {
    DIR *d = opendir(p);
    if (!d) return mz_fs_errno(shown, errno);
    MzS *names = NULL; size_t n = 0, cap = 0;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        if (n == cap) { cap = cap ? cap * 2 : 16; names = mz_grealloc(names, cap * sizeof *names); }
        /* `to_string_lossy` */
        V s = mz_utf8_lossy((const unsigned char *)e->d_name, (int64_t)strlen(e->d_name));
        names[n++] = mz_s_val(s);
        mz_drop(s);
    }
    closedir(d);
    return mz_names_list(names, n, 1);
}

/* ----- the operations ----- */
enum { FS_READ_TEXT, FS_READ_BYTES, FS_EXISTS, FS_LIST_DIR, FS_METADATA, FS_WRITE, FS_APPEND, FS_CREATE_DIR_ALL, FS_REMOVE_FILE, FS_RENAME,
       FS_CREATE_DIR, FS_REMOVE_DIR, FS_REMOVE_DIR_ALL, FS_MODIFIED, FS_PERMISSIONS, FS_SET_PERMISSIONS,
       FS_REAL_PATH };

#ifdef MZ_WIN
static int mz_remove_dir_all(const char *p) { return mz_w_remove_dir_all(p); }
#else
/* Remove the entry `name` of the directory `dir` and all below it, without following any
 * symbolic link: every step is relative to a descriptor opened with O_NOFOLLOW. */
static int mz_rm_tree(int dir, const char *name) {
    int fd = openat(dir, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) {
        /* a file or a link (ENOTDIR, or ELOOP for a link) */
        if (errno != ENOTDIR && errno != ELOOP) return errno;
        return unlinkat(dir, name, 0) ? errno : 0;
    }
    DIR *d = fdopendir(fd);
    if (!d) { int e = errno; close(fd); return e; }
    int e = 0;
    struct dirent *x;
    while (!e && (x = readdir(d)))
        if (strcmp(x->d_name, ".") && strcmp(x->d_name, "..")) e = mz_rm_tree(fd, x->d_name);
    closedir(d);
    if (!e && unlinkat(dir, name, AT_REMOVEDIR)) e = errno;
    return e;
}
static int mz_remove_dir_all(const char *p) {
    struct stat st;
    if (lstat(p, &st)) return errno;
    if (S_ISLNK(st.st_mode)) return unlink(p) ? errno : 0;
    if (!S_ISDIR(st.st_mode)) return ENOTDIR;
    return mz_rm_tree(AT_FDCWD, p);
}
#endif
/* Whether the fake store has an entry below the key `k`; with `drop`, remove them all. */
static int mz_fake_below(MzStore *s, const MzS *k, int drop) {
    for (size_t i = 0; i < s->cap; i++) {
        MzEnt *x = s->t[i];
        if (!x || x->kn <= k->n || memcmp(x->k, k->p, k->n) || x->k[k->n] != '/' || (!x->ino && !x->dir)) continue;
        if (!drop) return 1;
        mz_ino_release(x->ino); x->ino = NULL; x->dir = 0; x->mode = 0;
    }
    return 0;
}

/* The canonical form of the deepest part of `p` that exists, followed by the rest. */
#ifdef MZ_WIN
#define MZ_SEP '\\'
#else
#define MZ_SEP '/'
#endif
static V mz_real_path_at(const char *p, const MzS *shown) {
    size_t n = strlen(p), i = 0, cn, len = 0;
    const char *c;
    char *probe = mz_galloc(n + 2), *rest = mz_galloc(n + 2);
    if (n && mz_is_sep(p[0])) probe[len++] = MZ_SEP;
#ifdef MZ_WIN
    if (n > 1 && mz_is_sep(p[0]) && mz_is_sep(p[1])) probe[len++] = MZ_SEP; /* a share */
#endif
    while (mz_comp(p, n, &i, &c, &cn)) {
        if (len && !mz_is_sep(probe[len - 1])) probe[len++] = MZ_SEP;
        memcpy(probe + len, c, cn);
        len += cn;
    }
    if (!len && n) probe[len++] = '.';
    probe[len] = 0;
    size_t tail = 0; /* the missing names, as "/a/b" in `rest` */
    struct stat st;
    V out;
    int e = 0;
    while (lstat(probe, &st)) {
        size_t a = len;
        while (a && !mz_is_sep(probe[a - 1])) a--;
        size_t name = len - a;
        if (!name || (name == 2 && !memcmp(probe + a, "..", 2))) { e = ENOENT; break; }
        memmove(rest + name + 1, rest, tail);
        rest[0] = MZ_SEP;
        memcpy(rest + 1, probe + a, name);
        tail += name + 1;
        len = a > 1 ? a - 1 : a;
        if (!len) probe[len++] = '.';
        probe[len] = 0;
    }
    char *real = e ? NULL : realpath(probe, NULL);
    if (!e && !real) e = errno;
    if (e) out = mz_fs_errno(shown, e);
    else {
        MzSB full; sb_init(&full);
        sb_puts(&full, real);
        /* the root ends in a slash already */
        if (tail && mz_is_sep(full.p[full.n - 1])) sb_put(&full, rest + 1, tail - 1);
        else sb_put(&full, rest, tail);
        out = mz_utf8_valid((const unsigned char *)full.p, (int64_t)full.n)
            ? mz_ok(mz_str(full.p, (int64_t)full.n))
            : mz_fs_err(OSD_OTHER, shown, "the real path is not valid UTF-8");
        free(full.p);
    }
    free(real); free(probe); free(rest);
    return out;
}

/* `Fs.fake()`: the operation `op` on the key `k`; `to` is rename's target key. */
static V mz_fake_op(int op, MzStore *s, const MzS *k, const MzS *p, V a1, const MzS *to, const MzS *to_shown) {
    V out;
    pthread_mutex_lock(&s->mu);
    MzEnt *e = mz_ent(s, k->p, k->n, 0);
    MzIno *f = e ? e->ino : NULL;
    int file = f != NULL, dir = e && e->dir;
    switch (op) {
    case FS_READ_TEXT:
        if (!file) out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        else if (!mz_utf8_valid((const unsigned char *)f->data, (int64_t)f->len)) out = mz_fs_err(OSD_OTHER, p, MZ_NOT_UTF8);
        else out = mz_ok(mz_str(f->data, (int64_t)f->len));
        break;
    case FS_READ_BYTES:
        out = file ? mz_ok(mz_bytes_from(f->data, (int64_t)f->len)) : mz_fs_err(OSD_NOTFOUND, p, NULL);
        break;
    case FS_EXISTS: out = mz_bool(!k->n || file || dir); break;
    case FS_LIST_DIR: {
        if (k->n && !dir) { out = mz_fs_err(OSD_NOTFOUND, p, NULL); break; }
        MzS *names = NULL; size_t n = 0, cap = 0, pre = k->n ? k->n + 1 : 0;
        for (size_t i = 0; i < s->cap; i++) {
            MzEnt *x = s->t[i];
            if (!x || (!x->ino && !x->dir) || x->kn <= pre) continue;
            if (pre && (memcmp(x->k, k->p, k->n) || x->k[k->n] != '/')) continue;
            if (memchr(x->k + pre, '/', x->kn - pre)) continue;
            if (n == cap) { cap = cap ? cap * 2 : 16; names = mz_grealloc(names, cap * sizeof *names); }
            names[n].p = x->k + pre; names[n].n = x->kn - pre; n++;
        }
        out = mz_names_list(names, n, 0);
        break;
    }
    case FS_METADATA:
        if (file) out = mz_file_info((int64_t)f->len, 0, 0);
        else if (!k->n || dir) out = mz_file_info(0, 1, 0);
        else out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        break;
    case FS_WRITE:
    case FS_APPEND:
        if (!mz_parent_ok(s, k->p, k->n)) out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        else if (!k->n || dir) out = mz_fs_err(OSD_OTHER, p, "is a directory");
        else {
            e = mz_ent(s, k->p, k->n, 1);
            if (!e->ino) e->ino = mz_ino_new();
            if (op == FS_WRITE) e->ino->len = 0;
            e->ino->mtime = ++s->ticks;
            size_t dn;
            const char *data = mz_file_data(a1, &dn);
            mz_ino_append(e->ino, data, dn);
            out = mz_ok(MZ_UNIT);
        }
        break;
    case FS_CREATE_DIR_ALL: {
        int bad = 0;
        for (size_t i = 1; i <= k->n && !bad; i++) {
            if (i < k->n && k->p[i] != '/') continue;
            MzEnt *x = mz_ent(s, k->p, i, 1);
            if (x->ino) bad = 1;
            else x->dir = 1;
        }
        out = bad ? mz_fs_err(OSD_EXISTS, p, NULL) : mz_ok(MZ_UNIT);
        break;
    }
    case FS_CREATE_DIR:
        if (!k->n || file || dir) out = mz_fs_err(OSD_EXISTS, p, NULL);
        else if (!mz_parent_ok(s, k->p, k->n)) out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        else {
            mz_ent(s, k->p, k->n, 1)->dir = 1;
            out = mz_ok(MZ_UNIT);
        }
        break;
    case FS_REMOVE_DIR:
    case FS_REMOVE_DIR_ALL:
        if (file) out = mz_fs_err(OSD_OTHER, p, "Not a directory (os error 20)");
        else if (!dir) out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        else if (op == FS_REMOVE_DIR && mz_fake_below(s, k, 0)) out = mz_fs_err(OSD_OTHER, p, "Directory not empty (os error 39)");
        else {
            mz_fake_below(s, k, 1);
            e->dir = 0; e->mode = 0;
            out = mz_ok(MZ_UNIT);
        }
        break;
    case FS_REAL_PATH:
        out = mz_fs_err(OSD_OTHER, p, MZ_NO_REAL_PATH);
        break;
    case FS_MODIFIED:
    case FS_PERMISSIONS:
    case FS_SET_PERMISSIONS:
        if (file) {
            if (op == FS_SET_PERMISSIONS) { f->mode = (int)a1.u.i + 1; out = mz_ok(MZ_UNIT); }
            else if (op == FS_MODIFIED) out = mz_ok(mz_instant(f->mtime));
            else out = mz_ok(mz_int(f->mode ? f->mode - 1 : 0644));
        } else if (!k->n || dir) {
            if (op == FS_SET_PERMISSIONS) { mz_ent(s, k->p, k->n, 1)->mode = (int)a1.u.i + 1; out = mz_ok(MZ_UNIT); }
            else if (op == FS_MODIFIED) out = mz_ok(mz_instant(0));
            else out = mz_ok(mz_int(e && e->mode ? e->mode - 1 : 0755));
        } else out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        break;
    case FS_REMOVE_FILE:
        if (!file) out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        else {
            mz_ino_release(f); e->ino = NULL;
            out = mz_ok(MZ_UNIT);
        }
        break;
    default:
        if (!mz_parent_ok(s, to->p, to->n)) out = mz_fs_err(OSD_NOTFOUND, to_shown, NULL);
        else if (!file) out = mz_fs_err(OSD_NOTFOUND, p, NULL);
        else {
            e->ino = NULL;
            MzEnt *t = mz_ent(s, to->p, to->n, 1); /* may free `e` */
            mz_ino_release(t->ino);
            t->ino = f;
            out = mz_ok(MZ_UNIT);
        }
        break;
    }
    pthread_mutex_unlock(&s->mu);
    return out;
}

static V mz_fs_run(int op, V r, V a0, V a1, const char *site) {
    if (op == FS_SET_PERMISSIONS && (a1.u.i < 0 || a1.u.i > 07777))
        mz_panicf(site, "set_permissions: %lld is not a mode in 0..=0o7777", (long long)a1.u.i);
    MzS p = mz_s_val(a0), t = {NULL, 0}, q = {NULL, 0}, t2 = {NULL, 0};
    MzStore *store = r.t == T_OS ? OSO(r)->store : NULL;
    V out;
    if (!mz_fs_target(r, &p, &t)) {
        if (op == FS_EXISTS) out = mz_bool(0);
        else out = mz_fs_err(OSD_ESCAPES, &p, NULL);
        free(p.p);
        return out;
    }
    if ((op == FS_REMOVE_DIR || op == FS_REMOVE_DIR_ALL) && r.t == T_OS && !mz_s_cmp(t.p, t.n, OSO(r)->root.p, OSO(r)->root.n)) {
        out = mz_fs_err(OSD_OTHER, &p, "cannot remove the root of the file system");
        goto done;
    }
    if (op == FS_RENAME) {
        q = mz_s_val(a1);
        if (!mz_fs_target(r, &q, &t2)) {
            out = mz_fs_err(OSD_ESCAPES, &q, NULL);
            goto done;
        }
    }
    if (store) {
        out = mz_fake_op(op, store, &t, &p, a1, &t2, &q);
        goto done;
    }
    int narrowed = r.t == T_OS;
    if (op == FS_READ_TEXT) { out = mz_read_text_at(&t, &p, narrowed); goto done; }
    if (mz_has_nul(t.p, t.n) || (op == FS_RENAME && mz_has_nul(t2.p, t2.n))) {
        out = op == FS_EXISTS ? mz_bool(0) : mz_fs_err(OSD_OTHER, &p, MZ_NUL_PATH);
        goto done;
    }
    int e = 0;
    struct stat st;
    switch (op) {
    case FS_READ_BYTES:
        e = mz_slurp_bytes(t.p, narrowed, &out);
        if (!e) { out = mz_ok(out); goto done; }
        break;
    case FS_EXISTS: out = mz_bool(stat(t.p, &st) == 0); goto done;
    case FS_LIST_DIR: out = mz_list_dir_at(t.p, &p); goto done;
    case FS_METADATA:
    {
        struct stat ls;
        if (stat(t.p, &st)) { e = errno; break; }
        int link = lstat(t.p, &ls) == 0 && S_ISLNK(ls.st_mode);
        out = mz_file_info((int64_t)st.st_size, S_ISDIR(st.st_mode), link);
    }
        goto done;
    case FS_WRITE:
    case FS_APPEND: {
        size_t dn;
        const char *data = mz_file_data(a1, &dn);
        e = mz_spill(t.p, op == FS_WRITE ? O_TRUNC : O_APPEND, narrowed, data, dn);
        break;
    }
    case FS_CREATE_DIR: e = mkdir(t.p, 0777) ? errno : 0; break;
    case FS_REMOVE_DIR: e = rmdir(t.p) ? errno : 0; break;
    case FS_REMOVE_DIR_ALL: e = mz_remove_dir_all(t.p); break;
    case FS_MODIFIED: {
#ifdef MZ_WIN
        int64_t ms;
        if (mz_w_modified(t.p, &ms)) { e = errno; break; }
        out = mz_ok(mz_instant(ms));
        goto done;
#else
        if (stat(t.p, &st)) { e = errno; break; }
#ifdef __APPLE__
        struct timespec at = st.st_mtimespec;
#else
        struct timespec at = st.st_mtim;
#endif
        out = mz_ok(mz_instant((int64_t)at.tv_sec * 1000 + at.tv_nsec / 1000000));
        goto done;
#endif
    }
    case FS_REAL_PATH: out = mz_real_path_at(t.p, &p); goto done;
    case FS_PERMISSIONS:
        if (stat(t.p, &st)) { e = errno; break; }
        out = mz_ok(mz_int(st.st_mode & 07777));
        goto done;
    case FS_SET_PERMISSIONS: e = chmod(t.p, (mode_t)a1.u.i) ? errno : 0; break;
    case FS_CREATE_DIR_ALL: e = mz_mkdirs(t.p, t.n); break;
    case FS_REMOVE_FILE: e = unlink(t.p) ? errno : 0; break;
    default: e = rename(t.p, t2.p) ? errno : 0; break;
    }
    out = e ? mz_fs_failed(&p, e) : mz_ok(MZ_UNIT);
done:
    free(p.p); free(t.p); free(q.p); free(t2.p);
    return out;
}
/* A built-in that may block in the kernel runs where it stops no other task (conc.c). */
typedef V (*MzBuiltin)(V r, V a0, V a1, const char *site);
typedef struct { MzBuiltin f; V r, a0, a1, out; const char *site; } MzFarCall;
static void mz_far_run(void *p) { MzFarCall *c = p; c->out = c->f(c->r, c->a0, c->a1, c->site); }
static V mz_far_call(MzBuiltin f, V r, V a0, V a1, const char *site) {
    /* a fake is in memory */
    if (r.t == T_OS && OSO(r)->store) return f(r, a0, a1, site);
    MzFarCall c = {f, r, a0, a1, MZ_UNIT, site};
    mz_far(mz_far_run, &c);
    return c.out;
}
typedef struct { int op; V r, a0, a1, out; const char *site; } MzFsCall;
static void mz_fs_far(void *p) { MzFsCall *c = p; c->out = mz_fs_run(c->op, c->r, c->a0, c->a1, c->site); }
static V mz_fs_op(int op, V r, V a0, V a1, const char *site) {
    if (r.t == T_OS && OSO(r)->store) return mz_fs_run(op, r, a0, a1, site);
    MzFsCall c = {op, r, a0, a1, MZ_UNIT, site};
    mz_far(mz_fs_far, &c);
    return c.out;
}
BI(fs_read_text) { return mz_fs_op(FS_READ_TEXT, r, a0, a1, site); }
BI(fs_read_bytes) { return mz_fs_op(FS_READ_BYTES, r, a0, a1, site); }
BI(fs_exists) { return mz_fs_op(FS_EXISTS, r, a0, a1, site); }
BI(fs_list_dir) { return mz_fs_op(FS_LIST_DIR, r, a0, a1, site); }
BI(fs_metadata) { return mz_fs_op(FS_METADATA, r, a0, a1, site); }
BI(fs_write_text) { return mz_fs_op(FS_WRITE, r, a0, a1, site); }
BI(fs_append_text) { return mz_fs_op(FS_APPEND, r, a0, a1, site); }
BI(fs_write_bytes) { return mz_fs_op(FS_WRITE, r, a0, a1, site); }
BI(fs_append_bytes) { return mz_fs_op(FS_APPEND, r, a0, a1, site); }
BI(fs_create_dir_all) { return mz_fs_op(FS_CREATE_DIR_ALL, r, a0, a1, site); }
BI(fs_remove_file) { return mz_fs_op(FS_REMOVE_FILE, r, a0, a1, site); }
BI(fs_rename) { return mz_fs_op(FS_RENAME, r, a0, a1, site); }
BI(fs_create_dir) { return mz_fs_op(FS_CREATE_DIR, r, a0, a1, site); }
BI(fs_remove_dir) { return mz_fs_op(FS_REMOVE_DIR, r, a0, a1, site); }
BI(fs_remove_dir_all) { return mz_fs_op(FS_REMOVE_DIR_ALL, r, a0, a1, site); }
BI(fs_modified) { return mz_fs_op(FS_MODIFIED, r, a0, a1, site); }
BI(fs_permissions) { return mz_fs_op(FS_PERMISSIONS, r, a0, a1, site); }
BI(fs_real_path) { return mz_fs_op(FS_REAL_PATH, r, a0, a1, site); }
BI(fs_set_permissions) { return mz_fs_op(FS_SET_PERMISSIONS, r, a0, a1, site); }

/* `read_text` on a `FsRead`: the unnarrowed one, or a narrowed or fake one. */
BI(read_text) {
    UNUSED;
    if (r.t == T_OS) return mz_fs_op(FS_READ_TEXT, r, a0, MZ_UNIT, "");
    if (!(r.t == T_CAP && r.u.i == CAP_FSREAD)) mz_nomethod("read_text", r, site);
    MzS p = mz_s_val(a0);
    V out = mz_read_text_at(&p, &p, 0);
    free(p.p);
    return out;
}
static V mz_fs_new(MzStore *store, MzS root, int write, int64_t *counter) {
    MzOs *o = mz_os_new(OK_FS, counter);
    o->store = store; o->root = root; o->write = write;
    return mz_obj(T_OS, o);
}
static V mz_os_read_only(V r) {
    MzOs *o = OSO(r);
    if (o->store) __atomic_fetch_add(&o->store->rc, 1, __ATOMIC_RELAXED);
    V v = mz_fs_new(o->store, mz_s_of(o->root.p, o->root.n), 0, NULL);
    OSO(v)->id = o->id; /* the same root, as in the interpreter */
    return v;
}
static V mz_s_fs_fake(V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    MzStore *s = mz_galloc(sizeof *s);
    memset(s, 0, sizeof *s);
    s->rc = 1;
    pthread_mutex_init(&s->mu, NULL);
    return mz_fs_new(s, mz_s_of("", 0), 1, &mz_nroot);
}
#ifdef __linux__
#include <sys/inotify.h>
#endif
/* `fs.notifier(dirs)` (std.watch): an inotify descriptor, as a pipe, that becomes readable when
 * something happens in one of the directories that the capability reaches. */
static V mz_b_fs_notifier(V r, V a0, V a1, const char *site) {
    (void)a1; (void)site;
#if defined(__linux__) && defined(MZ_NET)
    MzVec *dirs = (MzVec *)a0.u.o;
    if ((r.t == T_OS && OSO(r)->store) || !dirs->len) return mz_none();
    int fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    if (fd < 0) return mz_none();
    for (int64_t i = 0; i < dirs->len; i++) {
        MzS p = mz_s_val(dirs->a[i]), t = {NULL, 0};
        int ok = mz_fs_target(r, &p, &t);
        if (ok) ok = !mz_has_nul(t.p, t.n) && inotify_add_watch(fd, t.p,
            IN_MODIFY | IN_ATTRIB | IN_CLOSE_WRITE | IN_MOVED_FROM | IN_MOVED_TO | IN_CREATE | IN_DELETE | IN_DELETE_SELF | IN_MOVE_SELF) >= 0;
        free(p.p); free(t.p);
        if (!ok) { close(fd); return mz_none(); }
    }
    return mz_some(mz_obj(T_NET, mz_net_new(NK_PIPE, fd)));
#else
    (void)r; (void)a0;
    return mz_none();
#endif
}
static int mz_notice_drain(int fd) {
    int any = 0;
#ifdef MZ_NET
    char buf[4096];
    while (read(fd, buf, sizeof buf) > 0) any = 1;
#else
    (void)fd;
#endif
    return any;
}
/* `fs.await_notice(notifier, limit)`: the time waited. */
static V mz_b_fs_await_notice(V r, V a0, V a1, const char *site) {
    (void)r;
    int64_t ms = mz_dur_arg(a1);
    if (ms < 0) ms = 0;
    int64_t started = mz_now_ns();
    mz_out_show();
    int waited = 0;
#if defined(__linux__) && defined(MZ_NET)
    if (mz_is_var(a0, VID_SOME) && !mz_hdepth) {
        MzNet *n = NET(mz_inner(a0));
        int fd = mz_fd(n);
        if (fd >= 0) {
            waited = 1;
            MzPoll p = {mz_after_ms(ms), -1};
            if (!mz_notice_drain(fd) && mz_io_pause("a file to change", &n->fd, fd, POLLIN, &p, site)) {
                /* the rest of a burst, such as an editor writing a file in several steps */
                mz_task_sleep(20, site);
                mz_notice_drain(fd);
            }
        }
    }
#else
    (void)a0;
#endif
    if (!waited) mz_nap(ms, site);
    return (V){.t = T_DUR, .u.i = (mz_now_ns() - started) / 1000000};
}
static V mz_far_fs_under(V r, V a0, V a1, const char *site) {
    (void)a1;
    MzS p = mz_s_val(a0), t = {NULL, 0};
    if (!mz_fs_target(r, &p, &t)) {
        MzSB b; sb_init(&b);
        sb_puts(&b, "`under("); sb_put(&b, p.p, p.n); sb_puts(&b, ")` escapes the root");
        free(p.p);
        mz_panic(site, sb_cstr(&b));
    }
    free(p.p);
    int write = r.t == T_OS ? OSO(r)->write : r.u.i == CAP_FS;
    MzStore *store = r.t == T_OS ? OSO(r)->store : NULL;
    if (store) {
        __atomic_fetch_add(&store->rc, 1, __ATOMIC_RELAXED);
        return mz_fs_new(store, t, write, &mz_nroot);
    }
    /* the canonical path, or else the path from the working directory */
    MzSB abs; sb_init(&abs);
    char *cp = mz_has_nul(t.p, t.n) ? NULL : realpath(t.p, NULL);
    if (cp) sb_puts(&abs, cp);
    else {
        char *cwd = NULL;
        if (t.n && mz_is_sep(t.p[0])) sb_put(&abs, t.p, t.n);
#ifdef MZ_WIN
        else if (t.n > 1 && t.p[1] == ':') sb_put(&abs, t.p, t.n);
#endif
        else {
            for (size_t n = 4096;; n *= 2) {
                cwd = mz_grealloc(cwd, n);
                if (getcwd(cwd, n)) break;
                if (errno != ERANGE) { free(cwd); cwd = NULL; break; }
            }
            if (cwd) { sb_puts(&abs, cwd); if (!abs.n || !mz_is_sep(abs.p[abs.n - 1])) sb_ch(&abs, MZ_SEP); }
            sb_put(&abs, t.p, t.n);
        }
        free(cwd);
    }
    free(cp); free(t.p);
    V lossy = mz_utf8_lossy((const unsigned char *)abs.p, (int64_t)abs.n);
    free(abs.p);
    MzS root = mz_s_val(lossy);
    mz_drop(lossy);
    return mz_fs_new(NULL, root, write, &mz_nroot);
}
BI(fs_under) { return mz_far_call(mz_far_fs_under, r, a0, a1, site); }

/* ----- Process ----- */
#ifdef MZ_WIN
/* proc.c */
static int mz_spawn(char *const *argv, MzSB out[2], int *status);
#else
/* A pipe whose ends are close-on-exec and above the standard descriptors. */
static int mz_pipe(int fd[2]) {
#if defined(__linux__)
    if (pipe2(fd, O_CLOEXEC)) return errno;
#else
    if (pipe(fd)) return errno;
    fcntl(fd[0], F_SETFD, FD_CLOEXEC);
    fcntl(fd[1], F_SETFD, FD_CLOEXEC);
#endif
    for (int i = 0; i < 2; i++) {
        if (fd[i] > 2) continue;
        int up = fcntl(fd[i], F_DUPFD_CLOEXEC, 3);
        if (up < 0) { int e = errno; close(fd[0]); close(fd[1]); return e; }
        close(fd[i]); fd[i] = up;
    }
    return 0;
}
/* Run `argv` without a shell, collecting both outputs as they come; an errno on failure. */
static int mz_spawn(char *const *argv, MzSB out[2], int *status) {
    int o[2], e[2], err;
#ifndef __linux__
    /* no pipe2: keep another thread's child from inheriting a pipe before it is close-on-exec */
    static pthread_mutex_t spawning = PTHREAD_MUTEX_INITIALIZER;
    pthread_mutex_lock(&spawning);
#endif
    pid_t pid = 0;
    if ((err = mz_pipe(o))) goto unlock;
    if ((err = mz_pipe(e))) { close(o[0]); close(o[1]); goto unlock; }
    posix_spawn_file_actions_t acts;
    posix_spawnattr_t attr;
    posix_spawn_file_actions_init(&acts);
    posix_spawnattr_init(&attr);
    posix_spawn_file_actions_addopen(&acts, 0, "/dev/null", O_RDONLY, 0);
    posix_spawn_file_actions_adddup2(&acts, o[1], 1);
    posix_spawn_file_actions_adddup2(&acts, e[1], 2);
    sigset_t none, dfl;
    sigemptyset(&none); sigemptyset(&dfl); sigaddset(&dfl, SIGPIPE);
    posix_spawnattr_setsigmask(&attr, &none);
    posix_spawnattr_setsigdefault(&attr, &dfl);
    posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF);
    err = posix_spawnp(&pid, argv[0], &acts, &attr, argv, mz_environ);
    posix_spawn_file_actions_destroy(&acts);
    posix_spawnattr_destroy(&attr);
    close(o[1]); close(e[1]);
    if (err) { close(o[0]); close(e[0]); }
unlock:
#ifndef __linux__
    pthread_mutex_unlock(&spawning);
#endif
    if (err) return err;
    mz_out_show();
    struct pollfd pf[2] = {{o[0], POLLIN, 0}, {e[0], POLLIN, 0}};
    char *buf = mz_galloc(65536);
    for (int live = 2; live;) {
        if (poll(pf, 2, -1) < 0) { if (errno == EINTR) continue; err = errno; break; }
        for (int i = 0; i < 2; i++) {
            if (pf[i].fd < 0 || !pf[i].revents) continue;
            ssize_t k = read(pf[i].fd, buf, 65536);
            if (k > 0) sb_put(&out[i], buf, (size_t)k);
            else if (!k || errno != EINTR) {
                if (k < 0) err = errno;
                close(pf[i].fd); pf[i].fd = -1; live--;
            }
        }
    }
    free(buf);
    for (int i = 0; i < 2; i++) if (pf[i].fd >= 0) close(pf[i].fd);
    int st = 0;
    while (waitpid(pid, &st, 0) < 0) if (errno != EINTR) { if (!err) err = errno; break; }
    *status = WIFEXITED(st) ? WEXITSTATUS(st) : -1;
    return err;
}
#endif
static V mz_far_process_run(V r, V a0, V a1, const char *site) {
    (void)site;
    V narrowed;
    if (mz_runner_run(r, a0, a1, &narrowed)) return narrowed;
    MzS cmd = mz_s_val(a0);
    int64_t n = VEC(a1)->len;
    int nul = mz_has_nul(cmd.p, cmd.n);
    for (int64_t i = 0; i < n; i++) nul |= mz_has_nul(STR(VEC(a1)->a[i])->s, (size_t)STR(VEC(a1)->a[i])->len);
    V result;
    if (nul) {
        result = mz_io_fail(&cmd, "nul byte found in provided data");
    } else {
        char **argv = mz_galloc((size_t)(n + 2) * sizeof *argv);
        argv[0] = cmd.p;
        for (int64_t i = 0; i < n; i++) argv[i + 1] = STR(VEC(a1)->a[i])->s;
        argv[n + 1] = NULL;
        MzSB out[2];
        sb_init(&out[0]); sb_init(&out[1]);
        int status = -1;
        int e = mz_spawn(argv, out, &status);
        free(argv);
        if (e < 0) result = mz_io_fail(&cmd, "batch files run through cmd.exe, which this program does not use");
        else if (e) result = mz_io_errno(&cmd, e);
        else {
            V f[3] = {mz_int(status), mz_utf8_lossy((const unsigned char *)out[0].p, (int64_t)out[0].n),
                      mz_utf8_lossy((const unsigned char *)out[1].p, (int64_t)out[1].n)};
            result = mz_ok(mz_agg(T_REC, mz_os_desc[OSD_OUTPUT], f));
        }
        free(out[0].p); free(out[1].p);
    }
    free(cmd.p);
    return result;
}
BI(process_run) { return mz_far_call(mz_far_process_run, r, a0, a1, site); }
static V mz_b_process_exit(V r, V a0, V a1, const char *site) {
    (void)a1;
    if (r.t == T_OS) mz_panic(site, "a narrowed or fake `Process` cannot end the program");
    static int exiting;
    /* `exit` is not thread-safe: a second task that gets here waits for the process to end */
    if (__atomic_exchange_n(&exiting, 1, __ATOMIC_ACQ_REL))
#ifdef MZ_WIN
        Sleep(INFINITE);
#else
        for (;;) pause();
#endif
    exit(mz_out_end((int)a0.u.i));
}

/* ----- standard input (`sys.stdin`) ----- */
#ifdef MZ_WIN
/* proc.c: a socket that standard input is carried into, which can be waited for; or -1 */
static int mz_win_stdin(void);
#define mz_in_fd() mz_win_stdin()
#else
#include <termios.h>
#define mz_in_fd() 0
#endif
/* What has been read from descriptor 0 and not taken yet: `p[at..n]`. One for the process.
 * `seen` is how far a newline has been looked for. */
typedef struct { pthread_mutex_t mu; unsigned char *p; size_t at, seen, n, cap; } MzInput;
static MzInput mz_in = {PTHREAD_MUTEX_INITIALIZER, NULL, 0, 0, 0, 0};

/* `In.take(line)`: the next line with its newline, or all that is left, as `Bytes`; empty at the
 * end of the input. The reading and the taking are under one lock, and the task parks with what
 * it has read left in the buffer, so two readers never get parts of one line. */
/* `line`: 1 for a line, 0 for all that is left, -1 for what there is. */
static V mz_stdin_take(int line, const char *site) {
    MzPoll wait = {-1, -1};
    int fd0 = -1;
    for (;;) {
        pthread_mutex_lock(&mz_in.mu);
        size_t end = 0;
        int have = 0, err = 0, got = 0;
        if (line < 0 && mz_in.n > mz_in.at) { end = mz_in.n; have = 1; }
        if (line > 0 && mz_in.n > mz_in.seen) {
            unsigned char *nl = memchr(mz_in.p + mz_in.seen, '\n', mz_in.n - mz_in.seen);
            if (nl) { end = (size_t)(nl - mz_in.p) + 1; have = 1; }
            else mz_in.seen = mz_in.n;
        }
        if (!have) {
            fd0 = mz_in_fd();
            struct pollfd f = {fd0, POLLIN, 0};
            if (fd0 < 0) err = errno;
            else if (mz_sys_poll(&f, 1, 0) > 0) {
                if (mz_in.cap - mz_in.n < 4096) {
                    /* drop what has been taken, then grow if that is not room enough */
                    if (mz_in.at) {
                        memmove(mz_in.p, mz_in.p + mz_in.at, mz_in.n - mz_in.at);
                        mz_in.n -= mz_in.at; mz_in.seen -= mz_in.at; mz_in.at = 0;
                    }
                    if (mz_in.cap - mz_in.n < mz_in.cap / 2 + 4096) {
                        size_t cap = mz_in.cap * 2 + 65536;
                        unsigned char *p = realloc(mz_in.p, cap);
                        if (!p) { pthread_mutex_unlock(&mz_in.mu); mz_panic(site, "out of memory reading standard input"); }
                        mz_in.p = p; mz_in.cap = cap;
                    }
                }
                ssize_t k = mz_sys_read(fd0, mz_in.p + mz_in.n, mz_in.cap - mz_in.n);
                if (k > 0) { mz_in.n += (size_t)k; got = 1; }
                /* a closed descriptor is the end of the input, as in the interpreter */
                else if (k == 0 || errno == EBADF) { end = mz_in.n; have = 1; }
                else if (!mz_would_block(errno) && errno != EINTR) err = errno;
            }
        }
        V out = MZ_UNIT;
        if (have) {
            out = mz_bytes_from(mz_in.p ? mz_in.p + mz_in.at : NULL, (int64_t)(end - mz_in.at));
            mz_in.at = mz_in.seen = end;
            if (mz_in.at == mz_in.n) mz_in.at = mz_in.seen = mz_in.n = 0;
        }
        pthread_mutex_unlock(&mz_in.mu);
        if (have) return mz_ok(out);
        if (err) { MzS what = {(char *)"standard input", 14}; return mz_io_errno(&what, err); }
        if (got) continue;
        /* about to wait: a prompt that is still buffered has to be seen first */
        mz_out_show();
        mz_io_pause("standard input", &fd0, fd0, POLLIN, &wait, site);
    }
}
BI(in_take) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_IN)) mz_nomethod("take", r, site);
    return mz_stdin_take(a0.u.i != 0, site);
}
BI(in_some) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_IN)) mz_nomethod("read_some", r, site);
    return mz_stdin_take(-1, site);
}
#ifndef MZ_WIN
/* `In.set_raw(on)` and `Out.set_screen(enter, leave)`: the modes of the terminal. Both are undone
 * when the program ends, by a signal too, and while it is stopped. */
static struct termios mz_cooked, mz_rawed;
static volatile sig_atomic_t mz_is_raw, mz_screen_on, mz_screen_resumes;
static char mz_screen_enter[256], mz_screen_left[256];
static size_t mz_screen_entern, mz_screen_leftn;
/* only calls that a signal handler may make */
static void mz_screen_write(const char *p, size_t n) {
    while (n) {
        ssize_t k = write(1, p, n);
        if (k > 0) { p += k; n -= (size_t)k; }
        else if (k < 0 && errno != EINTR) return;
    }
}
static void mz_terminal_restore(void) {
    if (mz_screen_on) mz_screen_write(mz_screen_left, mz_screen_leftn);
    if (mz_is_raw) tcsetattr(0, TCSANOW, &mz_cooked);
}
static void mz_uncook(void) {
    mz_terminal_restore();
    mz_screen_on = 0;
    mz_is_raw = 0;
}
static void mz_screen_drop(void) {
    if (mz_screen_on) mz_screen_write(mz_screen_left, mz_screen_leftn);
    mz_screen_on = 0;
}
static void mz_term_end(int sig) {
    mz_uncook();
    signal(sig, SIG_DFL);
    raise(sig);
}
static void mz_term_stop(int sig) {
    (void)sig;
    int e = errno;
    mz_terminal_restore();
    raise(SIGSTOP);
    errno = e;
}
static void mz_term_continue(int sig) {
    (void)sig;
    int e = errno;
    if (mz_is_raw) tcsetattr(0, TCSANOW, &mz_rawed);
    if (mz_screen_on) {
        mz_screen_write(mz_screen_enter, mz_screen_entern);
        mz_screen_resumes++;
    }
    errno = e;
}
/* Take a signal that nothing else in the program has a use for. */
static void mz_take_signal(int sig, void (*handler)(int)) {
    struct sigaction now, mine;
    if (sigaction(sig, NULL, &now) || now.sa_handler != SIG_DFL) return;
    memset(&mine, 0, sizeof mine);
    mine.sa_handler = handler;
    sigemptyset(&mine.sa_mask);
    mine.sa_flags = SA_RESTART;
    sigaction(sig, &mine, NULL);
}
static void mz_terminal_hook(void) {
    static int hooked;
    if (hooked) return;
    hooked = 1;
    atexit(mz_uncook);
    mz_screen_leave = mz_screen_drop;
    mz_take_signal(SIGHUP, mz_term_end);
    mz_take_signal(SIGINT, mz_term_end);
    mz_take_signal(SIGQUIT, mz_term_end);
    mz_take_signal(SIGTERM, mz_term_end);
    mz_take_signal(SIGTSTP, mz_term_stop);
    mz_take_signal(SIGCONT, mz_term_continue);
}
BI(in_raw) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_IN)) mz_nomethod("set_raw", r, site);
    mz_out_show();
    if (!a0.u.i) {
        int was = mz_is_raw;
        if (was) tcsetattr(0, TCSANOW, &mz_cooked);
        mz_is_raw = 0;
        return mz_bool(was);
    }
    if (mz_is_raw) return mz_bool(1);
    struct termios t;
    if (tcgetattr(0, &t)) return mz_bool(0);
    mz_cooked = t;
    /* as `cfmakeraw`, but newlines are still translated on the way out */
    t.c_iflag &= ~(tcflag_t)(IGNBRK | BRKINT | PARMRK | ISTRIP | INLCR | IGNCR | ICRNL | IXON);
    t.c_lflag &= ~(tcflag_t)(ECHO | ECHONL | ICANON | ISIG | IEXTEN);
    t.c_cc[VMIN] = 1;
    t.c_cc[VTIME] = 0;
    if (tcsetattr(0, TCSANOW, &t)) return mz_bool(0);
    mz_rawed = t;
    mz_terminal_hook();
    mz_is_raw = 1;
    return mz_bool(1);
}
BI(out_screen) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_OUT)) mz_nomethod("set_screen", r, site);
    MzStr *enter = STR(a0), *leave = STR(a1);
    if (enter->len > (int64_t)sizeof mz_screen_enter || leave->len > (int64_t)sizeof mz_screen_left)
        mz_panic(site, "`set_screen` takes at most 256 bytes of each");
    mz_out_show();
    mz_screen_drop();
    memcpy(mz_screen_enter, enter->s, (size_t)enter->len);
    memcpy(mz_screen_left, leave->s, (size_t)leave->len);
    mz_screen_entern = (size_t)enter->len;
    mz_screen_leftn = (size_t)leave->len;
    if (mz_screen_entern || mz_screen_leftn) {
        mz_terminal_hook();
        mz_screen_on = 1;
        mz_screen_write(mz_screen_enter, mz_screen_entern);
    }
    return MZ_UNIT;
}
BI(out_resumes) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_OUT)) mz_nomethod("resumes", r, site);
    return mz_int(mz_screen_resumes);
}
BI(out_suspend) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_OUT)) mz_nomethod("suspend", r, site);
    mz_out_show();
    if (mz_screen_on) raise(SIGTSTP);
    return MZ_UNIT;
}
#else
/* As under `mizan run` on Windows: the modes of the console are left as they are. */
BI(in_raw) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_IN)) mz_nomethod("set_raw", r, site);
    mz_out_show();
    return mz_bool(0);
}
BI(out_screen) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_OUT)) mz_nomethod("set_screen", r, site);
    if (STR(a0)->len > 256 || STR(a1)->len > 256) mz_panic(site, "`set_screen` takes at most 256 bytes of each");
    mz_out_show();
    return MZ_UNIT;
}
BI(out_resumes) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_OUT)) mz_nomethod("resumes", r, site);
    return mz_int(0);
}
BI(out_suspend) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_OUT)) mz_nomethod("suspend", r, site);
    mz_out_show();
    return MZ_UNIT;
}
#endif
/* `In.ready(within)`: whether a read would not wait. */
BI(in_ready) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_IN)) mz_nomethod("ready", r, site);
    MzPoll wait = {mz_after_ms(a0.u.i > 0 ? a0.u.i : 0), -1};
    for (;;) {
        pthread_mutex_lock(&mz_in.mu);
        int have = mz_in.n > mz_in.at, fd0 = mz_in_fd();
        pthread_mutex_unlock(&mz_in.mu);
        struct pollfd f = {fd0, POLLIN, 0};
        /* a failure is there to be read */
        if (have || fd0 < 0 || mz_sys_poll(&f, 1, 0) > 0) return mz_bool(1);
        mz_out_show();
        if (!mz_io_pause("standard input", &fd0, fd0, POLLIN, &wait, site)) return mz_bool(0);
    }
}

/* ----- `sys` ----- */
static V mz_sys_stdin(void) { return mz_cap(CAP_IN); }
static V mz_sys_clock(void) { return mz_cap(CAP_CLOCK); }
static V mz_sys_env(void) { return mz_cap(CAP_ENV); }
static V mz_sys_process(void) { return mz_cap(CAP_PROCESS); }
static V mz_sys_signals(void) { return mz_cap(CAP_SIGNALS); }
static V mz_sys_random(void) { return mz_cap(CAP_RANDOM); }
/* ----- Signals: a request to stop (SIGINT, SIGTERM), or `Signals.fake` ----- */
/* Set by the handler, which any thread may run. */
static int mz_stop_got;
#ifdef MZ_WIN
/* Ctrl-C and Ctrl-Break: the first asks, a second one ends the program as usual. */
static BOOL WINAPI mz_on_console(DWORD event) {
    if (event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT) return FALSE;
    return __atomic_exchange_n(&mz_stop_got, 1, __ATOMIC_SEQ_CST) ? FALSE : TRUE;
}
static void mz_stop_watch(void) {
    static int installed;
    if (!__atomic_exchange_n(&installed, 1, __ATOMIC_ACQ_REL)) SetConsoleCtrlHandler(mz_on_console, TRUE);
}
#else
static void mz_on_stop(int sig) { (void)sig; __atomic_store_n(&mz_stop_got, 1, __ATOMIC_SEQ_CST); }
/* Catch the first SIGINT and the first SIGTERM; a second one ends the program as usual. */
static void mz_stop_install(void) {
    struct sigaction a;
    memset(&a, 0, sizeof a);
    a.sa_handler = mz_on_stop;
    a.sa_flags = SA_RESTART | SA_RESETHAND;
    sigemptyset(&a.sa_mask);
    sigaction(SIGINT, &a, NULL);
    sigaction(SIGTERM, &a, NULL);
}
static void mz_stop_watch(void) {
    static pthread_once_t once = PTHREAD_ONCE_INIT;
    pthread_once(&once, mz_stop_install);
}
#endif
/* 1 when a stop was requested of `r`, watching the real signals from now on. */
static int mz_stop_requested(V r) {
    if (r.t == T_OS) return __atomic_load_n(&OSO(r)->held, __ATOMIC_SEQ_CST);
    mz_stop_watch();
    return __atomic_load_n(&mz_stop_got, __ATOMIC_SEQ_CST);
}
static V mz_s_signals_fake(V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    return mz_obj(T_OS, mz_os_new(OK_SIGNALS, &mz_nsignals));
}
static V mz_b_signals_watch(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    if (r.t != T_OS) mz_stop_watch();
    return MZ_UNIT;
}
static V mz_b_signals_requested(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    return mz_bool(mz_stop_requested(r));
}
static V mz_b_signals_raise(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1;
    if (r.t != T_OS) mz_panic(site, "`raise` needs fake signals (`Signals.fake`)");
    __atomic_store_n(&OSO(r)->held, 1, __ATOMIC_SEQ_CST);
    return MZ_UNIT;
}
/* Wait up to `a0` for a request to stop, while other tasks run. */
static V mz_b_signals_wait(V r, V a0, V a1, const char *site) {
    (void)a1;
    int64_t until = mz_after_ms(mz_dur_arg(a0));
    static const int none = -1;
    for (;;) {
        int got = mz_stop_requested(r);
        if (got || mz_timed_out(until)) return mz_bool(got);
        int64_t next = mz_after_ms(10);
        if (until >= 0 && until < next) next = until;
        MzPoll p = {next, -1};
        mz_out_show();
        mz_io_pause("a signal", &none, -1, 0, &p, site);
    }
}

/* each `sys.rng` is a new generator, seeded from the time and the process */
static V mz_sys_rng(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    uint64_t t = (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#ifdef MZ_WIN
    uint64_t pid = GetCurrentProcessId();
#else
    uint64_t pid = (uint64_t)getpid();
#endif
    return mz_rng_new(t ^ (pid << 32) ^ (uint64_t)__atomic_load_n(&mz_nrng, __ATOMIC_RELAXED));
}

#endif
#if !MZ_OS_CAPS
/* The one file operation of this target. */
BI(read_text) {
    UNUSED;
    if (!(r.t == T_CAP && r.u.i == CAP_FSREAD)) mz_nomethod("read_text", r, site);
    MzS p = mz_s_val(a0);
    MzSB b; sb_init(&b);
    FILE *f = mz_has_nul(p.p, p.n) ? NULL : fopen(p.p, "rb");
    int e = f ? 0 : errno;
    char buf[65536]; size_t k;
    while (f && (k = fread(buf, 1, sizeof buf, f)) > 0) sb_put(&b, buf, k);
    if (f && ferror(f)) e = errno;
    if (f) fclose(f);
    V out;
    if (mz_has_nul(p.p, p.n)) out = mz_fs_err(OSD_OTHER, &p, MZ_NUL_PATH);
    else if (e) out = mz_fs_errno(&p, e);
    else if (!mz_utf8_valid((const unsigned char *)b.p, (int64_t)b.n)) out = mz_fs_err(OSD_OTHER, &p, MZ_NOT_UTF8);
    else { free(p.p); return mz_ok(sb_done(&b)); }
    free(p.p); free(b.p);
    return out;
}
/* No such capability on this target (the compiler rejects it): nothing here is ever reached. */
static MzMark *mz_clock_marks(int *n) { *n = 0; return NULL; }
static void mz_os_free(V v) { free(v.u.o); }
static void mz_os_show(MzSB *b, V v) { (void)v; sb_puts(b, "<capability>"); }
#endif
