
/* ---------- structured concurrency ----------
 *
 * A port of `mizan-eval/src/sched.rs`, so a native program runs the very interleaving the
 * interpreter runs. Every task is a coroutine (`ucontext`) on the program's one thread; only the
 * task holding the baton runs. The baton moves only where the interpreter's moves: a spawn runs
 * the new task at once (the spawner goes to the front of the ready queue), a blocking operation
 * hands it to the first task of the FIFO ready queue, and a finishing task hands it on. A change
 * that may unblock others (send, receive, close, a finished task) moves the tasks waiting on that
 * channel or task to the back of the ready queue; they re-check their condition when they run.
 * When nothing can run and nothing waits for a timeout, every waiting task is woken with the
 * same deadlock report the interpreter prints.
 *
 * Panics inside tasks, scope bodies and actor handlers are caught with `setjmp`/`longjmp`
 * (`MzCatch`); a caught panic is its rendered text, re-raised unchanged where the interpreter
 * re-raises it. Objects left live by a caught panic are leaked, never freed twice. */
#ifdef MZ_THREADS
/* Task contexts. On x86-64 and AArch64 (Linux, macOS, the BSDs) a task switch is the small
 * assembly routine below, which saves the callee-saved registers of the platform ABI on the
 * current stack and swaps stack pointers; elsewhere it is `ucontext`, which macOS deprecates and
 * which also changes the signal mask on every switch. The routine is a weak, hidden symbol, so
 * several Mizan libraries can be linked into one program. */
#if (defined(__x86_64__) || defined(__aarch64__)) && !defined(MZ_UCONTEXT)
#define MZ_ASMCTX 1
#if defined(__APPLE__)
#define MZ_CSYM(n) "_" #n
#define MZ_CSYM_DECL(n) ".globl _" #n "\n.weak_definition _" #n "\n.private_extern _" #n "\n"
#define MZ_TEXT_BEGIN ".text\n"
#define MZ_TEXT_END ""
#else
#define MZ_CSYM(n) #n
#define MZ_CSYM_DECL(n) ".weak " #n "\n.hidden " #n "\n.type " #n ", %function\n"
#define MZ_TEXT_BEGIN ".pushsection .text\n"
#define MZ_TEXT_END ".popsection\n"
#endif
/* mz_ctx_swap_v1(void **save, void *load): push the callee-saved state, store the stack pointer
 * in *save, switch to load and pop the state saved there. mz_ctx_start_v1 is where a new task's
 * first switch returns to: it calls fn(arg), both left in callee-saved registers by
 * mz_ctx_init. */
void mz_ctx_swap_v1(void **save, void *load);
void mz_ctx_start_v1(void);
#if defined(__x86_64__)
__asm__(MZ_TEXT_BEGIN MZ_CSYM_DECL(mz_ctx_swap_v1) ".p2align 4\n" MZ_CSYM(mz_ctx_swap_v1) ":\n"
        "pushq %rbp\n pushq %rbx\n pushq %r12\n pushq %r13\n pushq %r14\n pushq %r15\n"
        "subq $8, %rsp\n stmxcsr (%rsp)\n fnstcw 4(%rsp)\n"
        "movq %rsp, (%rdi)\n movq %rsi, %rsp\n"
        "ldmxcsr (%rsp)\n fldcw 4(%rsp)\n addq $8, %rsp\n"
        "popq %r15\n popq %r14\n popq %r13\n popq %r12\n popq %rbx\n popq %rbp\n ret\n"
        MZ_CSYM_DECL(mz_ctx_start_v1) ".p2align 4\n" MZ_CSYM(mz_ctx_start_v1) ":\n"
        "movq %r12, %rdi\n callq *%rbx\n ud2\n" MZ_TEXT_END);
/* The frame mz_ctx_swap_v1 pops, lowest address first. */
typedef struct { uint32_t mxcsr, fpcw; uint64_t r15, r14, r13, r12, rbx, rbp, ret; } MzCtxFrame;
static void *mz_ctx_init(char *stack, size_t size, void (*fn)(intptr_t), intptr_t arg) {
    uintptr_t top = ((uintptr_t)(stack + size) & ~(uintptr_t)15) - 16;
    MzCtxFrame *f = (MzCtxFrame *)(top - sizeof(MzCtxFrame));
    memset(f, 0, sizeof *f);
    f->mxcsr = 0x1F80; f->fpcw = 0x037F;
    f->rbx = (uint64_t)(uintptr_t)fn; f->r12 = (uint64_t)arg; f->ret = (uint64_t)(uintptr_t)mz_ctx_start_v1;
    return f;
}
#else
__asm__(MZ_TEXT_BEGIN MZ_CSYM_DECL(mz_ctx_swap_v1) ".p2align 2\n" MZ_CSYM(mz_ctx_swap_v1) ":\n"
        "sub sp, sp, #176\n"
        "stp x19, x20, [sp, #0]\n stp x21, x22, [sp, #16]\n stp x23, x24, [sp, #32]\n"
        "stp x25, x26, [sp, #48]\n stp x27, x28, [sp, #64]\n stp x29, x30, [sp, #80]\n"
        "stp d8, d9, [sp, #96]\n stp d10, d11, [sp, #112]\n stp d12, d13, [sp, #128]\n stp d14, d15, [sp, #144]\n"
        "mov x2, sp\n str x2, [x0]\n mov sp, x1\n"
        "ldp x19, x20, [sp, #0]\n ldp x21, x22, [sp, #16]\n ldp x23, x24, [sp, #32]\n"
        "ldp x25, x26, [sp, #48]\n ldp x27, x28, [sp, #64]\n ldp x29, x30, [sp, #80]\n"
        "ldp d8, d9, [sp, #96]\n ldp d10, d11, [sp, #112]\n ldp d12, d13, [sp, #128]\n ldp d14, d15, [sp, #144]\n"
        "add sp, sp, #176\n ret\n"
        MZ_CSYM_DECL(mz_ctx_start_v1) ".p2align 2\n" MZ_CSYM(mz_ctx_start_v1) ":\n"
        "mov x0, x20\n blr x19\n brk #0\n" MZ_TEXT_END);
typedef struct { uint64_t x[12]; uint64_t d[8]; uint64_t pad[2]; } MzCtxFrame; /* x19..x30, d8..d15 */
static void *mz_ctx_init(char *stack, size_t size, void (*fn)(intptr_t), intptr_t arg) {
    uintptr_t top = ((uintptr_t)(stack + size) & ~(uintptr_t)15) - 16;
    MzCtxFrame *f = (MzCtxFrame *)(top - sizeof(MzCtxFrame));
    memset(f, 0, sizeof *f);
    f->x[0] = (uint64_t)(uintptr_t)fn; f->x[1] = (uint64_t)arg; f->x[11] = (uint64_t)(uintptr_t)mz_ctx_start_v1;
    return f;
}
#endif
#else
#include <ucontext.h>
#endif
#endif
#include <time.h>

#define MZ_TASK_KEY ((int64_t)1 << 40)
#define MZ_TASK_STACK ((size_t)64 << 20)
static const char MZ_CANCELLED[] = "task cancelled: another task of its scope failed";

typedef struct MzTask {
    char *name;
    int waiting, done, cancelled, has_result;
    char *what;
    int64_t *keys;
    int nkeys;
    int64_t until; /* monotonic ns, or -1 */
    V fn, result;
    char *panic; /* rendered panic text */
    const char *site;
#if defined(MZ_ASMCTX)
    void *sp; /* saved stack pointer while the task is switched out */
#elif defined(MZ_THREADS)
    ucontext_t ctx;
#endif
    char *stack;
    MzCatch *catch_top;
    int64_t depth;
    int hdepth;
    int64_t *turns;
    int64_t nturns;
} MzTask;

static MzTask **mz_tk;
static int mz_ntk, mz_captk, mz_run_id;
static int *mz_rq;
static int mz_rq_head, mz_rq_len, mz_rq_cap;
static char *mz_deadlock;
static int64_t mz_next_chan = 1;
static int mz_hdepth;

static int64_t mz_now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static char *mz_dupstr(const char *s) { size_t n = strlen(s) + 1; char *p = mz_alloc(n); memcpy(p, s, n); return p; }
static char *mz_fmt(const char *fmt, ...) {
    va_list ap; va_start(ap, fmt);
    int n = vsnprintf(NULL, 0, fmt, ap);
    va_end(ap);
    char *p = mz_alloc((size_t)n + 1);
    va_start(ap, fmt); vsnprintf(p, (size_t)n + 1, fmt, ap); va_end(ap);
    return p;
}
/* `f.mz:3:7` from a rendered site (`  --> f.mz:3:7\n...`). */
static char *mz_loc(const char *site) {
    const char *p = strstr(site, "--> ");
    if (!p) return mz_dupstr("");
    p += 4;
    const char *e = strchr(p, '\n');
    size_t n = e ? (size_t)(e - p) : strlen(p);
    char *s = mz_alloc(n + 1); memcpy(s, p, n); s[n] = 0;
    return s;
}
/* The message line of a rendered panic. */
static char *mz_panic_msg(const char *text) {
    const char *p = text;
    if (!strncmp(p, "panic: ", 7)) p += 7;
    const char *e = strchr(p, '\n');
    size_t n = e ? (size_t)(e - p) : strlen(p);
    char *s = mz_alloc(n + 1); memcpy(s, p, n); s[n] = 0;
    return s;
}
static MZ_NORET void mz_rethrow(const char *text) {
    MzSB b; sb_init(&b); sb_puts(&b, text);
    mz_die(&b);
}
/* A failed blocking operation as a panic: the first line is the message, the rest are notes. */
static MZ_NORET void mz_block_panic(const char *msg, const char *site) {
    MzSB b; sb_init(&b);
    const char *nl = strchr(msg, '\n');
    sb_puts(&b, "panic: ");
    sb_put(&b, msg, nl ? (size_t)(nl - msg) : strlen(msg));
    sb_ch(&b, '\n'); sb_puts(&b, site);
    while (nl) {
        const char *s = nl + 1;
        nl = strchr(s, '\n');
        sb_puts(&b, "  = "); sb_put(&b, s, nl ? (size_t)(nl - s) : strlen(s)); sb_ch(&b, '\n');
    }
    mz_die(&b);
}

static int mz_task_new(char *name) {
    if (mz_ntk == mz_captk) {
        mz_captk = mz_captk ? mz_captk * 2 : 16;
        mz_tk = mz_realloc(mz_tk, (size_t)mz_captk * sizeof *mz_tk);
    }
    MzTask *t = mz_alloc(sizeof *t);
    memset(t, 0, sizeof *t);
    t->name = name; t->until = -1; t->fn = MZ_UNIT; t->result = MZ_UNIT;
    mz_tk[mz_ntk] = t;
    return mz_ntk++;
}
static void mz_sched_init(void) { if (!mz_ntk) mz_task_new(mz_dupstr("main")); }

static void mz_rq_grow(void) {
    if (mz_rq_len < mz_rq_cap) return;
    int nc = mz_rq_cap ? mz_rq_cap * 2 : 16;
    int *q = mz_alloc((size_t)nc * sizeof *q);
    for (int i = 0; i < mz_rq_len; i++) q[i] = mz_rq[(mz_rq_head + i) % mz_rq_cap];
    free(mz_rq); mz_rq = q; mz_rq_cap = nc; mz_rq_head = 0;
}
static void mz_rq_back(int i) { mz_rq_grow(); mz_rq[(mz_rq_head + mz_rq_len++) % mz_rq_cap] = i; }
static void mz_rq_front(int i) { mz_rq_grow(); mz_rq_head = (mz_rq_head + mz_rq_cap - 1) % mz_rq_cap; mz_rq[mz_rq_head] = i; mz_rq_len++; }
static int mz_rq_pop(void) { int i = mz_rq[mz_rq_head]; mz_rq_head = (mz_rq_head + 1) % mz_rq_cap; mz_rq_len--; return i; }

static void mz_switch(int to) {
    int me = mz_run_id;
    if (to == me) return;
    MzTask *a = mz_tk[me], *b = mz_tk[to];
    a->catch_top = mz_catch_top; a->depth = mz_depth; a->hdepth = mz_hdepth;
    mz_run_id = to;
    mz_catch_top = b->catch_top; mz_depth = b->depth; mz_hdepth = b->hdepth;
#if defined(MZ_ASMCTX)
    mz_ctx_swap_v1(&a->sp, b->sp);
#elif defined(MZ_THREADS)
    swapcontext(&a->ctx, &b->ctx);
#endif
}
static void mz_clear_wait(MzTask *t) {
    t->waiting = 0; free(t->what); t->what = NULL; free(t->keys); t->keys = NULL; t->nkeys = 0; t->until = -1;
}
static void mz_wake(int64_t key) {
    for (int i = 0; i < mz_ntk; i++) {
        MzTask *t = mz_tk[i];
        if (!t->waiting) continue;
        for (int k = 0; k < t->nkeys; k++)
            if (t->keys[k] == key) { mz_clear_wait(t); mz_rq_back(i); break; }
    }
}
static const char *mz_outcome(int me) {
    if (mz_deadlock) return mz_deadlock;
    if (mz_tk[me]->cancelled) return MZ_CANCELLED;
    return NULL;
}
/* Hand the baton to the next runnable task; the caller is blocked or finished. */
static void mz_next(void) {
    for (;;) {
        int64_t now = mz_now_ns();
        for (int i = 0; i < mz_ntk; i++)
            if (mz_tk[i]->waiting && mz_tk[i]->until >= 0 && mz_tk[i]->until <= now) { mz_clear_wait(mz_tk[i]); mz_rq_back(i); }
        if (mz_rq_len) { mz_switch(mz_rq_pop()); return; }
        int64_t u = -1;
        for (int i = 0; i < mz_ntk; i++)
            if (mz_tk[i]->waiting && mz_tk[i]->until >= 0 && (u < 0 || mz_tk[i]->until < u)) u = mz_tk[i]->until;
        if (u >= 0) {
            int64_t d = u - now;
            struct timespec ts = {(time_t)(d / 1000000000), (long)(d % 1000000000)};
            nanosleep(&ts, NULL);
            continue;
        }
        int any = 0;
        MzSB b; sb_init(&b); sb_puts(&b, "deadlock: every task is blocked");
        for (int i = 0; i < mz_ntk; i++)
            if (mz_tk[i]->waiting) { any = 1; sb_ch(&b, '\n'); sb_puts(&b, mz_tk[i]->name); sb_puts(&b, " waits to "); sb_puts(&b, mz_tk[i]->what); }
        if (!any) { free(b.p); return; }
        if (!mz_deadlock) mz_deadlock = sb_cstr(&b); else free(b.p);
        for (int i = 0; i < mz_ntk; i++)
            if (mz_tk[i]->waiting) { mz_clear_wait(mz_tk[i]); mz_rq_back(i); }
    }
}
static const char *mz_start(int child) {
    int me = mz_run_id;
    mz_rq_front(me);
    mz_switch(child);
    return mz_outcome(me);
}
static void mz_set_wait(char *what, int64_t *keys, int n, int64_t until) {
    MzTask *t = mz_tk[mz_run_id];
    t->waiting = 1; t->what = what; t->nkeys = n; t->until = until;
    t->keys = mz_alloc(sizeof(int64_t) * (size_t)(n ? n : 1));
    if (n) memcpy(t->keys, keys, sizeof(int64_t) * (size_t)n);
}
static const char *mz_block(char *what, int64_t *keys, int n, int64_t until) {
    int me = mz_run_id;
    const char *e = mz_outcome(me);
    if (e) { free(what); return e; }
    mz_set_wait(what, keys, n, until);
    mz_next();
    return mz_outcome(me);
}
static void mz_block_on(char *what, int64_t *keys, int n, int64_t until, const char *site) {
    if (mz_hdepth > 0) {
        MzSB b; sb_init(&b);
        sb_puts(&b, "panic: an actor handler cannot block: it would "); sb_puts(&b, what); sb_ch(&b, '\n'); sb_puts(&b, site);
        mz_die(&b);
    }
    const char *e = mz_block(what, keys, n, until);
    if (e) mz_block_panic(e, site);
}
static void mz_cancel(int id) {
    MzTask *t = mz_tk[id];
    if (t->done) return;
    t->cancelled = 1;
    if (t->waiting) { mz_clear_wait(t); mz_rq_back(id); }
}
static MZ_NORET void mz_finish(int me) {
    mz_tk[me]->done = 1;
    mz_wake(MZ_TASK_KEY + me);
    mz_next();
    abort();
}
static void mz_task_main(int id) {
    MzTask *t = mz_tk[id];
    MzCatch c;
    mz_catch_push(&c);
    if (!setjmp(c.jb)) {
        V r = mz_call(t->fn, NULL, t->site);
        mz_catch_pop(&c);
        t->result = r;
    } else {
        t->panic = mz_caught;
    }
    t->has_result = 1;
    V f = t->fn; t->fn = MZ_UNIT; mz_drop(f);
    mz_finish(id);
}
#ifdef MZ_ASMCTX
static void mz_task_entry(intptr_t id) { mz_task_main((int)id); }
#endif
static int64_t *mz_turn(int64_t sel) {
    MzTask *t = mz_tk[mz_run_id];
    if (sel >= t->nturns) {
        int64_t n = sel + 16;
        t->turns = mz_realloc(t->turns, (size_t)n * sizeof(int64_t));
        for (int64_t i = t->nturns; i < n; i++) t->turns[i] = 0;
        t->nturns = n;
    }
    return &t->turns[sel];
}
static int64_t mz_ms(V v) { int64_t m = (v.t == T_INT || v.t == T_DUR) ? v.u.i : 0; return m < 0 ? 0 : m; }

/* ---------- scopes and tasks ---------- */
typedef struct MzActor MzActor;
typedef struct { MzObj h; int64_t dl_ms, start; int closed, nt, capt, na, capa; int *tasks; MzActor **actors; } MzScope;
typedef struct { MzObj h; int id; } MzTaskV;
#define SCOPE(v) ((MzScope *)(v).u.o)

static MzScope *mz_scope_begin(int64_t dl_ms) {
    mz_sched_init();
    MzScope *s = mz_alloc(sizeof *s);
    memset(s, 0, sizeof *s);
    s->h.rc = 1; s->dl_ms = dl_ms; s->start = mz_now_ns();
    return s;
}
static void mz_dur_text(MzSB *b, int64_t ms) {
    if (ms % 1000 == 0) { sb_i64(b, ms / 1000); sb_ch(b, 's'); } else { sb_i64(b, ms); sb_puts(b, "ms"); }
}
static MZ_NORET void mz_deadline_panic(MzScope *s, const char *site) {
    MzSB m; sb_init(&m); sb_puts(&m, "scope deadline of "); mz_dur_text(&m, s->dl_ms); sb_puts(&m, " exceeded");
    mz_panic(site, sb_cstr(&m));
}
static int mz_expired(MzScope *s) { return s->dl_ms >= 0 && mz_now_ns() - s->start > s->dl_ms * 1000000; }
static void mz_scope_check(MzScope *s, const char *site) {
    if (s->closed) mz_panic(site, "this scope has already ended");
    if (mz_expired(s)) mz_deadline_panic(s, site);
}

static V mz_b_spawn(V r, V f, V a1, const char *site) {
    (void)a1;
    MzScope *sc = SCOPE(r);
    mz_scope_check(sc, site);
    char *loc = mz_loc(site);
    int id = mz_task_new(mz_fmt("task #%d (spawned at %s)", mz_ntk, loc));
    free(loc);
    MzTask *t = mz_tk[id];
    t->fn = mz_dup(f); t->site = site;
#ifdef MZ_THREADS
    t->stack = mz_alloc(MZ_TASK_STACK);
#if defined(MZ_ASMCTX)
    t->sp = mz_ctx_init(t->stack, MZ_TASK_STACK, mz_task_entry, id);
#else
    getcontext(&t->ctx);
    t->ctx.uc_stack.ss_sp = t->stack;
    t->ctx.uc_stack.ss_size = MZ_TASK_STACK;
    t->ctx.uc_link = NULL;
    makecontext(&t->ctx, (void (*)(void))mz_task_main, 1, id);
#endif
#else
    mz_panic(site, "tasks need a Unix system in native programs");
#endif
    if (sc->nt == sc->capt) { sc->capt = sc->capt ? sc->capt * 2 : 8; sc->tasks = mz_realloc(sc->tasks, (size_t)sc->capt * sizeof(int)); }
    sc->tasks[sc->nt++] = id;
    const char *e = mz_start(id);
    if (e) mz_block_panic(e, site);
    if (t->panic) mz_rethrow(t->panic);
    MzTaskV *tv = mz_alloc(sizeof *tv);
    tv->h.rc = 1; tv->id = id;
    mz_scope_check(sc, site);
    return mz_obj(T_TASK, tv);
}
static V mz_c_join(V r, const char *site) {
    int id = ((MzTaskV *)r.u.o)->id;
    MzTask *t = mz_tk[id];
    for (;;) {
        if (t->has_result) {
            if (t->panic) mz_rethrow(t->panic);
            return mz_dup(t->result);
        }
        int64_t k = MZ_TASK_KEY + id;
        mz_block_on(mz_fmt("join %s", t->name), &k, 1, -1, site);
    }
}
static V mz_c_smap(V r, V xs, V f, const char *site, int res) {
    MzScope *sc = SCOPE(r);
    mz_scope_check(sc, site);
    MzVec *o = mz_vec_new(0);
    int64_t n = xs.t == T_LIST ? VEC(xs)->len : xs.t == T_RANGE ? RNG(xs)->hi - RNG(xs)->lo : 0;
    for (int64_t i = 0; i < n; i++) {
        V a[1] = {xs.t == T_LIST ? mz_dup(VEC(xs)->a[i]) : mz_int(RNG(xs)->lo + i)};
        V v = mz_call(f, a, site);
        mz_scope_check(sc, site);
        if (res && v.t == T_VAR) {
            if (AGG(v)->d->vid == VID_ERR) { mz_drop(mz_obj(T_LIST, o)); return v; }
            mz_vec_push(o, mz_dup(AGG(v)->f[0]));
            mz_drop(v);
            continue;
        }
        mz_vec_push(o, v);
    }
    V l = mz_obj(T_LIST, o);
    if (res) l = mz_ok(l);
    mz_scope_check(sc, site);
    return l;
}
static V mz_b_map_result(V r, V a0, V a1, const char *site) { return mz_c_smap(r, a0, a1, site, 1); }

/* ---------- channels ---------- */
typedef struct { int64_t rc, id, cap, head, len; int closed; V *buf; char *origin; } MzChan;
typedef struct { MzObj h; MzChan *c; } MzEnd;
#define CHAN(v) (((MzEnd *)(v).u.o)->c)
static const MzDesc *mz_full_desc;

static void mz_chan_unref(MzChan *c) {
    if (--c->rc) return;
    for (int64_t i = 0; i < c->len; i++) mz_drop(c->buf[(c->head + i) % c->cap]);
    free(c->buf); free(c->origin); free(c);
}
static V mz_channel(V capv, const char *csite, const char *site) {
    int64_t cap = capv.t == T_INT ? capv.u.i : 0;
    if (cap < 1) mz_panicf(csite, "channel capacity must be at least 1, got %lld", (long long)cap);
    mz_sched_init();
    MzChan *c = mz_alloc(sizeof *c);
    memset(c, 0, sizeof *c);
    c->rc = 2; c->id = mz_next_chan++; c->cap = cap; c->origin = mz_loc(site);
    c->buf = mz_alloc(sizeof(V) * (size_t)(cap < 1024 ? cap : 1024));
    if (cap > 1024) c->buf = mz_realloc(c->buf, sizeof(V) * (size_t)cap);
    MzEnd *tx = mz_alloc(sizeof *tx), *rx = mz_alloc(sizeof *rx);
    tx->h.rc = 1; tx->c = c; rx->h.rc = 1; rx->c = c;
    return mz_tuple2(mz_obj(T_SEND, tx), mz_obj(T_RECV, rx));
}
static V mz_chsend(V r, V v, int try_send, const char *site) {
    MzChan *c = CHAN(r);
    for (;;) {
        if (c->closed) mz_panicf(site, "send on closed channel #%lld", (long long)c->id);
        if (c->len < c->cap) {
            c->buf[(c->head + c->len++) % c->cap] = mz_dup(v);
            mz_wake(c->id);
            return try_send ? mz_ok(MZ_UNIT) : MZ_UNIT;
        }
        if (try_send) {
            V f = mz_int(c->cap);
            return mz_err(mz_agg(T_REC, mz_full_desc, &f));
        }
        mz_block_on(mz_fmt("send to channel #%lld (full, capacity %lld, created at %s)", (long long)c->id, (long long)c->cap, c->origin), &c->id, 1, -1, site);
    }
}
static V mz_b_send(V r, V a0, V a1, const char *site) { (void)a1; return mz_chsend(r, a0, 0, site); }
static V mz_b_try_send(V r, V a0, V a1, const char *site) { (void)a1; return mz_chsend(r, a0, 1, site); }
static V mz_b_close(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    CHAN(r)->closed = 1;
    mz_wake(CHAN(r)->id);
    return MZ_UNIT;
}
static V mz_chpop(MzChan *c) {
    V v = c->buf[c->head];
    c->head = (c->head + 1) % c->cap; c->len--;
    return v;
}
static V mz_b_recv(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1;
    MzChan *c = CHAN(r);
    for (;;) {
        if (c->len) { V v = mz_chpop(c); mz_wake(c->id); return mz_some(v); }
        if (c->closed) return mz_none();
        mz_block_on(mz_fmt("receive from channel #%lld (created at %s)", (long long)c->id, c->origin), &c->id, 1, -1, site);
    }
}
/* `select`: returns the index of the arm that fires; a receive arm's value goes to `*out`. */
static int mz_select(V *chs, int n, int64_t *turn, int64_t after_ms, int closed_arm, int after_arm, V *out, const char *site) {
    int64_t deadline = after_arm >= 0 ? mz_now_ns() + after_ms * 1000000 : -1;
    int nn = n > 0 ? n : 1;
    int start = (int)(*turn % nn);
    (*turn)++;
    int64_t *open = mz_alloc(sizeof(int64_t) * (size_t)nn);
    for (;;) {
        for (int k = 0; k < n; k++) {
            int i = (start + k) % nn;
            if (chs[i].t != T_RECV) continue;
            MzChan *c = CHAN(chs[i]);
            if (c->len) { *out = mz_chpop(c); mz_wake(c->id); free(open); return i; }
        }
        int no = 0;
        for (int i = 0; i < n; i++)
            if (chs[i].t == T_RECV && !CHAN(chs[i])->closed) open[no++] = CHAN(chs[i])->id;
        if (!no && closed_arm >= 0) { free(open); return closed_arm; }
        if (deadline >= 0 && mz_now_ns() >= deadline) { free(open); return after_arm; }
        if (!no && deadline < 0) mz_panic(site, "every channel of this `select` is closed and it has no `closed` arm");
        MzSB b; sb_init(&b);
        if (!no) sb_puts(&b, "wait for the `after` arm of a select");
        else {
            sb_puts(&b, "select on channel(s) ");
            for (int i = 0; i < no; i++) { if (i) sb_puts(&b, ", "); sb_ch(&b, '#'); sb_i64(&b, open[i]); }
        }
        mz_block_on(sb_cstr(&b), open, no, deadline, site);
    }
}

/* ---------- actors ---------- */
typedef V (*MzHandler)(V *f, V *a, const char *site);
typedef struct {
    const char *name;
    int nf;
    void (*init)(V *);
    void (*inv)(V *, const char *);
    int nh;
    const MzHandler *h;
    const char *const *hn;
} MzActorDesc;
typedef struct { int h; V *args; const char *site; int reply; } MzMsg;
struct MzActor {
    MzObj h;
    const MzActorDesc *d;
    V *f;
    MzMsg *q;
    int qh, qn, qcap, running, observed, stopped, has_reply;
    char *failed;
    V reply;
};
static const MzActorDesc **mz_actor_tab;
static int mz_nactor;
static const MzDesc *mz_askfail_desc;
static void mz_actor_reg(int k, const MzActorDesc *d) {
    if (k >= mz_nactor) { mz_actor_tab = mz_realloc(mz_actor_tab, sizeof *mz_actor_tab * (size_t)(k + 1)); mz_nactor = k + 1; }
    mz_actor_tab[k] = d;
}
static V mz_b_start(V r, V a0, V a1, const char *site) {
    (void)a1;
    MzScope *sc = SCOPE(r);
    mz_scope_check(sc, site);
    const MzActorDesc *d = mz_actor_tab[a0.u.i];
    V *f = mz_alloc(sizeof(V) * (size_t)(d->nf ? d->nf : 1));
    for (int i = 0; i < d->nf; i++) f[i] = MZ_UNIT;
    d->init(f);
    if (d->inv) d->inv(f, site);
    MzActor *a = mz_alloc(sizeof *a);
    memset(a, 0, sizeof *a);
    a->h.rc = 2; a->d = d; a->f = f; a->reply = MZ_UNIT;
    if (sc->na == sc->capa) { sc->capa = sc->capa ? sc->capa * 2 : 4; sc->actors = mz_realloc(sc->actors, sizeof(MzActor *) * (size_t)sc->capa); }
    sc->actors[sc->na++] = a;
    mz_scope_check(sc, site);
    return mz_obj(T_ACTOR, a);
}
static void mz_drain(MzActor *a) {
    a->running = 1;
    for (;;) {
        if (a->failed) {
            while (a->qn) { MzMsg m = a->q[a->qh]; a->qh = (a->qh + 1) % a->qcap; a->qn--; free(m.args); }
            break;
        }
        if (!a->qn) break;
        MzMsg m = a->q[a->qh];
        a->qh = (a->qh + 1) % a->qcap; a->qn--;
        int nf = a->d->nf;
        V *volatile fields = mz_alloc(sizeof(V) * (size_t)(nf ? nf : 1));
        for (int i = 0; i < nf; i++) fields[i] = mz_dup(a->f[i]);
        int saved = mz_hdepth;
        MzCatch c;
        mz_catch_push(&c);
        mz_hdepth = saved + 1;
        if (!setjmp(c.jb)) {
            V v = a->d->h[m.h](fields, m.args, m.site);
            mz_hdepth = saved;
            if (a->d->inv) a->d->inv(fields, m.site);
            mz_catch_pop(&c);
            for (int i = 0; i < nf; i++) mz_drop(a->f[i]);
            free(a->f);
            a->f = fields;
            if (m.reply) { mz_drop(a->reply); a->reply = v; a->has_reply = 1; } else mz_drop(v);
        } else {
            mz_hdepth = saved;
            char *msg = mz_panic_msg(mz_caught), *loc = mz_loc(mz_caught);
            a->failed = mz_fmt("%s (in handler `%s` at %s)", msg, a->d->hn[m.h], loc);
            free(msg); free(loc);
        }
        free(m.args);
    }
    a->running = 0;
}
static V mz_actor_msg(V r, const char *h, V *args, int n, const char *site, int ask) {
    MzActor *a = (MzActor *)r.u.o;
    if (ask && mz_hdepth > 0) mz_panic(site, "`ask` was called while an actor handler is running; handlers must not block");
    if (a->stopped) mz_panicf(site, "actor `%s` has stopped: its scope has ended", a->d->name);
    if (!ask && a->failed) { for (int i = 0; i < n; i++) mz_drop(args[i]); return MZ_UNIT; }
    int hi = 0;
    while (hi < a->d->nh && strcmp(a->d->hn[hi], h)) hi++;
    MzMsg m;
    m.h = hi; m.site = site; m.reply = ask;
    m.args = mz_alloc(sizeof(V) * (size_t)(n ? n : 1));
    for (int i = 0; i < n; i++) m.args[i] = args[i];
    if (a->qn == a->qcap) {
        int nc = a->qcap ? a->qcap * 2 : 4;
        MzMsg *q = mz_alloc(sizeof(MzMsg) * (size_t)nc);
        for (int i = 0; i < a->qn; i++) q[i] = a->q[(a->qh + i) % a->qcap];
        free(a->q); a->q = q; a->qh = 0; a->qcap = nc;
    }
    a->q[(a->qh + a->qn++) % a->qcap] = m;
    if (!ask) {
        if (!a->running) mz_drain(a);
        return MZ_UNIT;
    }
    mz_drain(a);
    if (a->failed) {
        a->observed = 1;
        V s = mz_cstr(a->failed);
        return mz_err(mz_agg(T_VAR, mz_askfail_desc, &s));
    }
    V v = a->has_reply ? a->reply : MZ_UNIT;
    a->reply = MZ_UNIT; a->has_reply = 0;
    return mz_ok(v);
}

/* ---------- the end of a scope ---------- */
static V mz_scope_end(MzScope *sc, V v, const char *body_panic, const char *site) {
    const char *dl_err = NULL, *first = NULL;
    if (sc->nt) {
        int me = mz_run_id;
        int failed = body_panic != NULL;
        for (int i = 0; i < sc->nt; i++) if (mz_tk[sc->tasks[i]]->has_result && mz_tk[sc->tasks[i]]->panic) failed = 1;
        if (failed)
            for (int i = 0; i < sc->nt; i++) if (!mz_tk[sc->tasks[i]]->has_result) mz_cancel(sc->tasks[i]);
        char *loc = mz_loc(site);
        for (;;) {
            int nl = 0;
            int64_t *keys = mz_alloc(sizeof(int64_t) * (size_t)sc->nt);
            MzSB b; sb_init(&b);
            sb_puts(&b, "leave the scope at "); sb_puts(&b, loc); sb_puts(&b, " (tasks ");
            for (int i = 0; i < sc->nt; i++) {
                int id = sc->tasks[i];
                if (mz_tk[id]->has_result) continue;
                if (nl) sb_puts(&b, ", ");
                sb_ch(&b, '#'); sb_i64(&b, id);
                keys[nl++] = MZ_TASK_KEY + id;
            }
            sb_puts(&b, " have not finished)");
            if (!nl) { free(keys); free(b.p); break; }
            mz_set_wait(sb_cstr(&b), keys, nl, -1);
            free(keys);
            mz_next();
        }
        free(loc);
        for (int i = 0; i < sc->nt; i++) {
            MzTask *t = mz_tk[sc->tasks[i]];
            free(t->stack); t->stack = NULL;
            if (t->panic && !first) {
                char *m = mz_panic_msg(t->panic);
                if (strcmp(m, MZ_CANCELLED)) first = t->panic;
                free(m);
            }
        }
        sc->nt = 0;
        if (!body_panic) {
            const char *e = mz_outcome(me);
            if (e && strcmp(e, MZ_CANCELLED)) dl_err = e;
        }
    }
    int expired = mz_expired(sc);
    sc->closed = 1;
    const char *failure = NULL, *fname = NULL;
    for (int i = 0; i < sc->na; i++) {
        MzActor *a = sc->actors[i];
        a->stopped = 1;
        if (a->failed && !a->observed && !failure) { failure = mz_dupstr(a->failed); fname = a->d->name; }
    }
    for (int i = 0; i < sc->na; i++) {
        MzActor *a = sc->actors[i];
        if (--a->h.rc == 0) mz_free(mz_obj(T_ACTOR, a));
    }
    sc->na = 0;
    if (body_panic) mz_rethrow(body_panic);
    if (dl_err) mz_block_panic(dl_err, site);
    if (first) mz_rethrow(first);
    if (failure) { char *m = mz_fmt("actor `%s` failed: %s", fname, failure); mz_panic(site, m); }
    if (expired) mz_deadline_panic(sc, site);
    if (--sc->h.rc == 0) mz_free(mz_obj(T_SCOPE, sc));
    return v;
}

/* ---------- freeing and showing ---------- */
static void mz_conc_free(V v) {
    switch (v.t) {
    case T_SCOPE: { MzScope *s = SCOPE(v); free(s->tasks); free(s->actors); free(s); break; }
    case T_TASK: free(v.u.o); break;
    case T_SEND: {
        MzChan *c = CHAN(v);
        c->closed = 1;
        mz_wake(c->id);
        mz_chan_unref(c);
        free(v.u.o);
        break;
    }
    case T_RECV: mz_chan_unref(CHAN(v)); free(v.u.o); break;
    case T_ACTOR: {
        MzActor *a = (MzActor *)v.u.o;
        for (int i = 0; i < a->d->nf; i++) mz_drop(a->f[i]);
        mz_drop(a->reply);
        free(a->f); free(a->q); free(a->failed); free(a);
        break;
    }
    default: break;
    }
}
static void mz_conc_show(MzSB *b, V v) {
    switch (v.t) {
    case T_SCOPE: sb_puts(b, "<scope>"); break;
    case T_TASK: sb_puts(b, "<task>"); break;
    case T_SEND: sb_puts(b, "<sender of channel #"); sb_i64(b, CHAN(v)->id); sb_ch(b, '>'); break;
    case T_RECV: sb_puts(b, "<receiver of channel #"); sb_i64(b, CHAN(v)->id); sb_ch(b, '>'); break;
    case T_ACTOR: sb_puts(b, "<actor "); sb_puts(b, ((MzActor *)v.u.o)->d->name); sb_ch(b, '>'); break;
    default: break;
    }
}

/* ---------- `s.par_map(xs, f)`: real parallelism ----------
 *
 * The checker admits only a pure `f` over plain data (M0470), so a worker thread needs nothing
 * shared: before any thread starts, this thread gives each worker its own deep copy of `f` and of
 * its slice of `xs` (immortal objects, which are never counted or written, stay shared). Each
 * worker writes its results into its own part of the output; the call depth and the panic
 * catcher are thread-local. Results come back in input order, and when workers panic the panic
 * of the lowest element index is raised, which is the one a sequential `map` would raise. */
#ifdef MZ_THREADS
#include <unistd.h>
#endif
static V mz_deep(V v) {
    if (!ISHEAP(v) || v.u.o->rc < 0) return v;
    switch (v.t) {
    case T_STR: return mz_str(STR(v)->s, STR(v)->len);
    case T_RANGE: return mz_range_v(RNG(v)->lo, RNG(v)->hi);
    case T_LIST: case T_TUPLE: case T_ARGS: {
        MzVec *s = VEC(v), *o = mz_vec_new(s->len);
        for (int64_t i = 0; i < s->len; i++) mz_vec_push(o, mz_deep(s->a[i]));
        return mz_obj(v.t, o);
    }
    case T_MAP: {
        MzMap *s = MAP(v), *m = mz_map_new(s->len);
        for (int64_t i = 0; i < s->len; i++) { m->k[i] = mz_deep(s->k[i]); m->v[i] = mz_deep(s->v[i]); }
        m->len = s->len;
        return mz_obj(T_MAP, m);
    }
    case T_REC: case T_VAR: {
        MzAgg *a = AGG(v);
        V *f = mz_alloc(sizeof(V) * (size_t)(a->d->n ? a->d->n : 1));
        for (int i = 0; i < a->d->n; i++) f[i] = mz_deep(a->f[i]);
        V r = mz_agg(v.t, a->d, f);
        free(f);
        return r;
    }
    case T_DYN: return mz_dyn(DYN(v)->vt, mz_deep(DYN(v)->v));
    case T_FUNC: {
        MzFn *p = (MzFn *)v.u.o;
        V *e = mz_alloc(sizeof(V) * (size_t)(p->n ? p->n : 1));
        for (int i = 0; i < p->n; i++) e[i] = mz_deep(p->env[i]);
        V r = mz_closure(p->fn, p->n, e);
        free(e);
        return r;
    }
    default: return mz_dup(v);
    }
}
typedef struct { V f; V *xs; V *out; int64_t n; const char *site; char *panic; } MzPar;
static void mz_par_run(MzPar *w) {
    MzCatch c;
    volatile int64_t i = 0;
    mz_catch_push(&c);
    if (!setjmp(c.jb)) {
        for (; i < w->n; i++) {
            V a[1] = {w->xs[i]};
            w->xs[i] = MZ_UNIT;
            w->out[i] = mz_call(w->f, a, w->site);
        }
        mz_catch_pop(&c);
    } else {
        w->panic = mz_caught;
        for (int64_t j = i; j < w->n; j++) w->out[j] = MZ_UNIT;
    }
}
#ifdef MZ_THREADS
static void *mz_par_thread(void *p) {
    mz_depth = 0;
    mz_catch_top = NULL;
    mz_par_run(p);
    return NULL;
}
#endif
static int64_t mz_par_threads(void) {
    const char *e = getenv("MIZAN_THREADS");
    long n = e ? strtol(e, NULL, 10) : 0;
#ifdef MZ_THREADS
    if (n <= 0) n = sysconf(_SC_NPROCESSORS_ONLN);
#endif
    return n > 0 ? n : 1;
}
static V mz_b_par_map(V r, V xs, V f, const char *site) {
    MzScope *sc = SCOPE(r);
    mz_scope_check(sc, site);
    int64_t n = xs.t == T_LIST ? VEC(xs)->len : 0;
    MzVec *o = mz_vec_new(n);
    if (n) {
        int64_t nt = mz_par_threads();
        if (nt > n) nt = n;
        int64_t chunk = (n + nt - 1) / nt;
        nt = (n + chunk - 1) / chunk;
        MzPar *ws = mz_alloc(sizeof(MzPar) * (size_t)nt);
        V *out = mz_alloc(sizeof(V) * (size_t)n);
        for (int64_t k = 0; k < nt; k++) {
            int64_t lo = k * chunk, m = n - lo < chunk ? n - lo : chunk;
            ws[k].f = mz_deep(f);
            ws[k].xs = mz_alloc(sizeof(V) * (size_t)m);
            for (int64_t i = 0; i < m; i++) ws[k].xs[i] = mz_deep(VEC(xs)->a[lo + i]);
            ws[k].out = out + lo; ws[k].n = m; ws[k].site = site; ws[k].panic = NULL;
        }
        int ran = 0;
#ifdef MZ_THREADS
        if (nt > 1) {
            pthread_t *th = mz_alloc(sizeof(pthread_t) * (size_t)nt);
            char *ok = mz_alloc((size_t)nt);
            pthread_attr_t at;
            pthread_attr_init(&at);
            pthread_attr_setstacksize(&at, (size_t)256 << 20);
            for (int64_t k = 0; k < nt; k++) ok[k] = pthread_create(&th[k], &at, mz_par_thread, &ws[k]) == 0;
            for (int64_t k = 0; k < nt; k++) {
                if (ok[k]) pthread_join(th[k], NULL);
                else { int64_t d = mz_depth; mz_depth = 0; mz_par_run(&ws[k]); mz_depth = d; }
            }
            pthread_attr_destroy(&at);
            free(th); free(ok);
            ran = 1;
        }
#endif
        if (!ran) { int64_t d = mz_depth; mz_depth = 0; mz_par_run(&ws[0]); mz_depth = d; }
        const char *panic = NULL;
        for (int64_t k = 0; k < nt && !panic; k++) panic = ws[k].panic;
        for (int64_t k = 0; k < nt; k++) {
            mz_drop(ws[k].f);
            for (int64_t i = 0; i < ws[k].n; i++) mz_drop(ws[k].xs[i]);
            free(ws[k].xs);
        }
        if (panic) mz_rethrow(panic);
        for (int64_t i = 0; i < n; i++) mz_vec_push(o, out[i]);
        free(out); free(ws);
    }
    V l = mz_obj(T_LIST, o);
    mz_scope_check(sc, site);
    return l;
}
