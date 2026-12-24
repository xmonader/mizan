/* ---------- structured concurrency ----------
 *
 * Two schedules (docs/parallel.md), picked when the first scope or channel is made: the
 * deterministic one (`MIZAN_SCHEDULE=deterministic`, or a program built with
 * `--schedule deterministic`) and the parallel one (the default).
 *
 * Deterministic: a port of `mizan-eval/src/sched.rs`, so a native program runs the very
 * interleaving the interpreter runs. Every task is a coroutine (`mz_ctx_swap`, below) on the program's one
 * thread; only the task holding the baton runs. The baton moves only where the interpreter's
 * moves: a spawn runs the new task at once (the spawner goes to the front of the ready queue), a
 * blocking operation hands it to the first task of the FIFO ready queue, and a finishing task
 * hands it on. A change that may unblock others (send, receive, close, a finished task) moves the
 * tasks waiting on that channel or task to the back of the ready queue; they re-check their
 * condition when they run. When nothing can run and nothing waits for a timeout, every waiting
 * task is woken with the same deadlock report the interpreter prints.
 *
 * Parallel (M:N): tasks are the same coroutines, run by a pool of worker threads (`MIZAN_THREADS`,
 * else the available cores). The program's thread is worker 0 and runs `main`. A new task waits
 * in a shared queue until some idle worker starts it; from then on it stays on that worker (a
 * task never moves between threads, so thread-local state and the C compiler's caching of
 * thread-local addresses stay correct). Blocking parks the task in its worker's scheduler, and
 * a wake puts it on its worker's local queue. One lock (`mz_lk`) guards all scheduler, channel,
 * scope and actor state; Mizan code runs without it. Values that cross between tasks (spawned
 * closures, sent values, actor messages and replies, task results) are marked shared first
 * (`mz_share`), which makes their reference counts atomic. Deadlock is detected when no worker
 * runs a task, nothing is ready and nothing waits for a timeout.
 *
 * Panics inside tasks, scope bodies and actor handlers are caught with `setjmp`/`longjmp`
 * (`MzCatch`); a caught panic is its rendered text, re-raised unchanged where the interpreter
 * re-raises it. Objects left live by a caught panic are leaked, never freed twice. On wasm32-wasi
 * tasks are WebAssembly continuations and panics are handled without unwinding (wasm_tasks.c). */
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
#include <unistd.h>
#include <fcntl.h>
#include <poll.h>
#endif
#include <time.h>
#if defined(__SANITIZE_THREAD__)
#define MZ_TSAN 1
#elif defined(__has_feature)
#if __has_feature(thread_sanitizer)
#define MZ_TSAN 1
#endif
#endif
#ifdef MZ_TSAN
void *__tsan_get_current_fiber(void);
void *__tsan_create_fiber(unsigned flags);
void __tsan_destroy_fiber(void *fiber);
void __tsan_switch_to_fiber(void *fiber, unsigned flags);
#define MZ_FIBER_NEW() __tsan_create_fiber(0)
#define MZ_FIBER_CUR() __tsan_get_current_fiber()
#define MZ_FIBER_TO(f) __tsan_switch_to_fiber((f), 0)
#define MZ_FIBER_FREE(f) __tsan_destroy_fiber(f)
#else
#define MZ_FIBER_NEW() NULL
#define MZ_FIBER_CUR() NULL
#define MZ_FIBER_TO(f) ((void)(f))
#define MZ_FIBER_FREE(f) ((void)(f))
#endif
/* 1: parallel unless MIZAN_SCHEDULE says otherwise; `mizan build --schedule deterministic` sets 0. */
#ifndef MZ_SCHED_DEFAULT
#define MZ_SCHED_DEFAULT 1
#endif
#ifdef MZ_WASM_TASKS
static void mz_ss_switch(void); /* wasm_tasks.c: tasks are continuations */
#endif

#ifdef MZ_THREADS
/* A suspended context: a saved stack pointer (the assembly routine) or a `ucontext_t`. */
#ifdef MZ_ASMCTX
typedef void *MzCtx;
#else
typedef ucontext_t MzCtx;
#endif
static void mz_task_main(int id);
static void mz_w0_main(void);
/* Where a new context starts: task `id`, or worker 0's scheduler for -1. */
static void mz_ctx_entry(intptr_t id) {
    if (id < 0) mz_w0_main();
    else mz_task_main((int)id);
}
#ifndef MZ_ASMCTX
static void mz_ctx_entry_uc(int id) { mz_ctx_entry(id); }
#endif
/* Make `*c` a context that runs `mz_ctx_entry(id)` on `stack`; it never returns. */
static void mz_ctx_make(MzCtx *c, char *stack, size_t size, int id) {
#ifdef MZ_ASMCTX
    *c = mz_ctx_init(stack, size, mz_ctx_entry, id);
#else
    getcontext(c);
    c->uc_stack.ss_sp = stack;
    c->uc_stack.ss_size = size;
    c->uc_link = NULL;
    makecontext(c, (void (*)(void))mz_ctx_entry_uc, 1, id);
#endif
}
/* Save the running context in `*save` and resume `*load`. */
static void mz_ctx_swap(MzCtx *save, MzCtx *load) {
#ifdef MZ_ASMCTX
    mz_ctx_swap_v1(save, *load);
#else
    swapcontext(save, load);
#endif
}
#endif

#define MZ_TASK_KEY ((int64_t)1 << 40)
#define MZ_ACTOR_KEY ((int64_t)1 << 41)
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
#ifdef MZ_THREADS
    MzCtx ctx; /* while the task is switched out */
#endif
    char *stack;
    MzCatch *catch_top;
    MzDS ds;
    int64_t depth;
    int hdepth;
    int64_t *turns;
    int64_t nturns;
    /* parallel schedule: started by worker `worker` (-1 before), lock depth while parked */
    int started, worker, lockn;
    void *fiber;
    struct MzScope *scope;
    /* `num`: the number in its name (a slot may be reused by a later task); `wseq`: the number
     * of its current wait (stale timer and socket entries carry an older one); `io`: parked on a
     * socket; `kwi`: index in `mz_kw` while it waits on keys; `sidx`: index in its scope's task
     * list; `holds`: task handles alive; `offstack`: finished and switched away for good;
     * `freed`: the slot is on the free list */
    int64_t num;
    uint64_t wseq;
    int io, kwi, sidx, holds, offstack, freed, nextfree;
    int isolated, observed; /* `spawn_isolated`; its panic was returned by `join_result` */
    int wjoin;              /* waiting to join this task (its `what` is made on demand) */
} MzTask;
static void mz_fail_siblings(MzTask *t);
static void mz_task_try_free(int id);

typedef struct { int *a; int head, len, cap; } MzRing;
static void mz_ring_grow(MzRing *r) {
    if (r->len < r->cap) return;
    int nc = r->cap ? r->cap * 2 : 16;
    int *q = mz_alloc((size_t)nc * sizeof *q);
    for (int i = 0; i < r->len; i++) q[i] = r->a[(r->head + i) % r->cap];
    free(r->a); r->a = q; r->cap = nc; r->head = 0;
}
static void mz_ring_back(MzRing *r, int i) { mz_ring_grow(r); r->a[(r->head + r->len++) % r->cap] = i; }
static void mz_ring_front(MzRing *r, int i) { mz_ring_grow(r); r->head = (r->head + r->cap - 1) % r->cap; r->a[r->head] = i; r->len++; }
static int mz_ring_pop(MzRing *r) { int i = r->a[r->head]; r->head = (r->head + 1) % r->cap; r->len--; return i; }

static MzTask **mz_tk;
static int mz_ntk, mz_captk;
static _Thread_local int mz_run_id;
static MzRing mz_rq;
static char *mz_deadlock;
static int64_t mz_next_chan = 1, mz_next_actor = 1;
static _Thread_local int mz_hdepth;
static int mz_par = -1; /* -1 until the first scope or channel; then 0 deterministic, 1 parallel */
static int mz_ntimed;   /* waiting tasks with a deadline */

/* ---------- the parallel schedule's lock and workers ---------- */
#ifdef MZ_THREADS
static pthread_mutex_t mz_lk = PTHREAD_MUTEX_INITIALIZER;
static _Thread_local int mz_lockn;
static void mz_lock(void) { if (mz_par > 0 && mz_lockn++ == 0) pthread_mutex_lock(&mz_lk); }
static void mz_unlock(void) { if (mz_par > 0 && --mz_lockn == 0) pthread_mutex_unlock(&mz_lk); }
/* A panic leaves every locked region: catchers are only set where the lock is not held. */
static void mz_unlock_all(void) { if (mz_lockn) { mz_lockn = 0; pthread_mutex_unlock(&mz_lk); } }
typedef struct MzWorker {
    int id, sleeping, ticks;
    int wake[2]; /* a pipe: a byte wakes the worker from its sleep in `poll` */
    MzRing rq;      /* tasks started here and ready again */
    MzCtx sched;
    char *sstack;
    void *fiber;
} MzWorker;
static MzWorker **mz_wk;
static int mz_nwk;
static _Thread_local MzWorker *mz_w;
static MzRing mz_nq; /* tasks not started yet, for any worker */
static int mz_nrun, mz_nready;
#else
static void mz_lock(void) {}
static void mz_unlock(void) {}
static void mz_unlock_all(void) {}
#endif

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

/* Mark `v` and everything it reaches as shared, before it crosses to another task in the
 * parallel schedule. Only the task that owns an unshared object can reach it, so the plain
 * writes here race with nothing; an object already shared has shared children. */
static void mz_share(V v) {
    if (!ISHEAP(v)) return;
    MzObj *o = v.u.o;
    int64_t rc = MZ_RC_LOAD(o);
    if (rc < 0 || rc >= MZ_SHARED) return;
    if (v.t == T_MAP) mz_map_prepare(MAP(v));
    o->rc = rc + MZ_SHARED;
    switch (v.t) {
    case T_LIST: case T_TUPLE: case T_ARGS: for (int64_t i = 0; i < VEC(v)->len; i++) mz_share(VEC(v)->a[i]); break;
    case T_MAP: for (int64_t i = 0; i < MAP(v)->len; i++) { mz_share(MAP(v)->k[i]); mz_share(MAP(v)->v[i]); } break;
    case T_REC: case T_VAR: for (int i = 0; i < AGG(v)->d->n; i++) mz_share(AGG(v)->f[i]); break;
    case T_DYN: mz_share(DYN(v)->v); break;
    case T_FUNC: for (int i = 0; i < ((MzFn *)o)->n; i++) mz_share(((MzFn *)o)->env[i]); break;
    default: break;
    }
}
/* Prepare `v` to cross to another task: nothing in the deterministic schedule (one thread). */
static void mz_cross(V v) { if (mz_par > 0) mz_share(v); }

/* Tasks whose slot can be reused: a finished task's slot is freed once no handle to it is
 * alive, its stack is no longer in use and its scope no longer needs it (a panic is kept until
 * the scope ends), so a server that spawns a task per connection does not grow without bound.
 * Not on wasm32-wasi, whose continuations are indexed by slot (wasm_tasks.c). */
#ifdef MZ_THREADS
#define MZ_TASK_REUSE 1
#endif
static int mz_free_slot = -1;
static int64_t mz_tnum; /* tasks made so far: the next task's number */
/* Task stacks are kept for reuse (up to 64), so a short task costs no mmap and munmap. */
static char *mz_stack_pool[64];
static int mz_nstack_pool;
static char *mz_stack_get(void) {
    if (mz_nstack_pool) return mz_stack_pool[--mz_nstack_pool];
    return mz_alloc(MZ_TASK_STACK);
}
static void mz_stack_put(char *p) {
    if (!p) return;
    if (mz_nstack_pool < 64) mz_stack_pool[mz_nstack_pool++] = p;
    else free(p);
}
/* A task's name, made when first needed (a deadlock report): `task #N (spawned at f.mz:3:7)`. */
static const char *mz_task_name(MzTask *t) {
    if (!t->name) {
        char *loc = mz_loc(t->site);
        t->name = mz_fmt("task #%lld (spawned at %s)", (long long)t->num, loc);
        free(loc);
    }
    return t->name;
}
static int mz_task_new(char *name) {
    int id;
    MzTask *t;
    if (mz_free_slot >= 0) {
        id = mz_free_slot;
        t = mz_tk[id];
        mz_free_slot = t->nextfree;
    } else {
        if (mz_ntk == mz_captk) {
            mz_captk = mz_captk ? mz_captk * 2 : 16;
            mz_tk = mz_realloc(mz_tk, (size_t)mz_captk * sizeof *mz_tk);
        }
        t = mz_alloc(sizeof *t);
        id = mz_ntk++;
        mz_tk[id] = t;
    }
    memset(t, 0, sizeof *t);
    t->name = name; t->until = -1; t->fn = MZ_UNIT; t->result = MZ_UNIT; t->worker = -1;
    t->num = mz_tnum++; t->kwi = -1; t->sidx = -1; t->wjoin = -1;
    return id;
}
static int64_t mz_par_threads(void) {
    const char *e = getenv("MIZAN_THREADS");
    long n = e ? strtol(e, NULL, 10) : 0;
#ifdef MZ_THREADS
    if (n <= 0) n = sysconf(_SC_NPROCESSORS_ONLN);
    return n > 0 ? n : 1;
#else
    (void)n;
    return 1; /* no threads (wasm32-wasi): one worker */
#endif
}

#ifdef MZ_THREADS
/* Wake a sleeping worker (the lock is held). */
static void mz_kick(MzWorker *w) {
    w->sleeping = 0;
    char c = 1;
    if (write(w->wake[1], &c, 1) < 0) { /* full: it is being woken already */ }
}
#endif
/* Make waiting task `i` runnable again. */
static void mz_ready(int i) {
#ifdef MZ_THREADS
    if (mz_par > 0) {
        MzWorker *w = mz_wk[mz_tk[i]->worker];
        mz_ring_back(&w->rq, i);
        mz_nready++;
        if (w->sleeping) mz_kick(w);
        return;
    }
#endif
    mz_ring_back(&mz_rq, i);
}
#ifdef MZ_THREADS
/* Deterministic schedule: the task that switched to this one; once it has finished its stack
 * is free, so its slot may be reused. */
static int mz_prev = -1;
static void mz_after_switch(void) {
    int p = mz_prev;
    mz_prev = -1;
    if (p >= 0 && p != mz_run_id && mz_tk[p]->done && !mz_tk[p]->offstack) { mz_tk[p]->offstack = 1; mz_task_try_free(p); }
}
#endif
static void mz_switch(int to) {
    int me = mz_run_id;
    if (to == me) return;
    MzTask *a = mz_tk[me], *b = mz_tk[to];
    a->catch_top = mz_catch_top; a->depth = mz_depth; a->hdepth = mz_hdepth; a->ds = mz_ds;
    mz_run_id = to;
    mz_catch_top = b->catch_top; mz_depth = b->depth; mz_hdepth = b->hdepth; mz_ds = b->ds;
#ifdef MZ_THREADS
    mz_prev = me;
    mz_ctx_swap(&a->ctx, &b->ctx);
    mz_after_switch();
#elif defined(MZ_WASM_TASKS)
    mz_ss_switch();
#endif
}
/* ---------- wait bookkeeping ----------
 * Timed waits are in a binary min-heap by wake-up time; an entry whose task no longer waits, or
 * waits again (a newer `wseq`), is stale and skipped. Tasks that wait on keys (channels, joins,
 * the end of a scope) are listed in `mz_kw`, so a wake looks only at them. Both wake the tasks
 * they pick in task order, as the interpreter's scans over every task do. */
typedef struct { int64_t until; uint64_t seq; int id; } MzTimer;
static MzTimer *mz_th;
static int mz_nth, mz_capth;
static uint64_t mz_wseq;
static int *mz_kw;
static int mz_nkw, mz_capkw;
static int mz_nio; /* tasks parked on a socket (never a deadlock: the outside world may answer) */
static int *mz_wbuf;
static int mz_capwbuf;
static int mz_tlt(const MzTimer *a, const MzTimer *b) { return a->until < b->until || (a->until == b->until && a->id < b->id); }
static void mz_th_push(MzTimer e) {
    if (mz_nth == mz_capth) { mz_capth = mz_capth ? mz_capth * 2 : 64; mz_th = mz_realloc(mz_th, (size_t)mz_capth * sizeof *mz_th); }
    int i = mz_nth++;
    while (i > 0) {
        int p = (i - 1) / 2;
        if (!mz_tlt(&e, &mz_th[p])) break;
        mz_th[i] = mz_th[p]; i = p;
    }
    mz_th[i] = e;
}
static void mz_th_pop(void) {
    MzTimer e = mz_th[--mz_nth];
    if (!mz_nth) return;
    int i = 0;
    for (;;) {
        int c = 2 * i + 1;
        if (c >= mz_nth) break;
        if (c + 1 < mz_nth && mz_tlt(&mz_th[c + 1], &mz_th[c])) c++;
        if (!mz_tlt(&mz_th[c], &e)) break;
        mz_th[i] = mz_th[c]; i = c;
    }
    mz_th[i] = e;
}
static int mz_th_live(const MzTimer *e) {
    MzTask *t = mz_tk[e->id];
    return t->waiting && t->wseq == e->seq;
}
/* Waits that end early leave stale entries; rebuild the heap when they dominate it. */
static void mz_th_compact(void) {
    if (mz_nth < 1024 || mz_nth < 4 * mz_ntimed) return;
    int n = mz_nth, k = 0;
    MzTimer *old = mz_th;
    mz_th = mz_alloc((size_t)mz_capth * sizeof *mz_th);
    mz_nth = 0;
    for (int i = 0; i < n; i++) if (mz_th_live(&old[i])) { mz_th_push(old[i]); k++; }
    free(old);
    (void)k;
}
static void mz_wbuf_need(int n) {
    if (n <= mz_capwbuf) return;
    mz_capwbuf = n < 64 ? 64 : n * 2;
    mz_wbuf = mz_realloc(mz_wbuf, (size_t)mz_capwbuf * sizeof *mz_wbuf);
}
/* Sort task ids (a Shell sort: the wasm target's libc has no qsort). */
static void mz_sort_ids(int *a, int n) {
    for (int gap = n / 2; gap > 0; gap /= 2)
        for (int i = gap; i < n; i++) {
            int x = a[i], j = i;
            for (; j >= gap && a[j - gap] > x; j -= gap) a[j] = a[j - gap];
            a[j] = x;
        }
}
static void mz_kw_del(MzTask *t) {
    int i = t->kwi, last = mz_kw[--mz_nkw];
    mz_kw[i] = last;
    mz_tk[last]->kwi = i;
    t->kwi = -1;
}
static void mz_clear_wait(MzTask *t) {
    if (t->waiting && t->until >= 0) mz_ntimed--;
    if (t->io) { t->io = 0; mz_nio--; }
    if (t->kwi >= 0) mz_kw_del(t);
    t->waiting = 0; free(t->what); t->what = NULL; free(t->keys); t->keys = NULL; t->nkeys = 0; t->until = -1; t->wjoin = -1;
}
static void mz_wake(int64_t key) {
    int n = 0;
    mz_wbuf_need(mz_nkw);
    for (int j = 0; j < mz_nkw; j++) {
        MzTask *t = mz_tk[mz_kw[j]];
        for (int k = 0; k < t->nkeys; k++)
            if (t->keys[k] == key) { mz_wbuf[n++] = mz_kw[j]; break; }
    }
    if (n > 1) mz_sort_ids(mz_wbuf, n);
    for (int j = 0; j < n; j++) { mz_clear_wait(mz_tk[mz_wbuf[j]]); mz_ready(mz_wbuf[j]); }
}
static const char *mz_outcome(int me) {
    if (mz_deadlock) return mz_deadlock;
    if (mz_tk[me]->cancelled) return MZ_CANCELLED;
    return NULL;
}
static void mz_expire(int64_t now) {
    int n = 0;
    while (mz_nth && mz_th[0].until <= now) {
        MzTimer e = mz_th[0];
        mz_th_pop();
        if (!mz_th_live(&e)) continue;
        mz_wbuf_need(n + 1);
        mz_wbuf[n++] = e.id;
    }
    if (n > 1) mz_sort_ids(mz_wbuf, n);
    for (int j = 0; j < n; j++) { mz_clear_wait(mz_tk[mz_wbuf[j]]); mz_ready(mz_wbuf[j]); }
}
static int64_t mz_earliest(void) {
    while (mz_nth && !mz_th_live(&mz_th[0])) mz_th_pop();
    return mz_nth ? mz_th[0].until : -1;
}
/* Nothing can run and nothing waits for a timeout: wake every waiting task with the deadlock
 * report. Returns 0 when no task waits. */
static int mz_deadlock_wake(void) {
    int any = 0;
    MzSB b; sb_init(&b); sb_puts(&b, "deadlock: every task is blocked");
    for (int i = 0; i < mz_ntk; i++)
        if (mz_tk[i]->waiting) { any = 1; sb_ch(&b, '\n'); sb_puts(&b, mz_task_name(mz_tk[i])); sb_puts(&b, " waits to ");
            if (mz_tk[i]->what) sb_puts(&b, mz_tk[i]->what);
            else if (mz_tk[i]->wjoin >= 0) { sb_puts(&b, "join "); sb_puts(&b, mz_task_name(mz_tk[mz_tk[i]->wjoin])); }
            else sb_puts(&b, "wait for I/O");
        }
    if (!any) { free(b.p); return 0; }
    if (!mz_deadlock) mz_deadlock = sb_cstr(&b); else free(b.p);
    for (int i = 0; i < mz_ntk; i++)
        if (mz_tk[i]->waiting) { mz_clear_wait(mz_tk[i]); mz_ready(i); }
    return 1;
}

/* ---------- the I/O poller ----------
 * Sockets are registered once, edge-triggered, in one process-wide epoll (Linux) or kqueue
 * (macOS, the BSDs) set; elsewhere (or built with -DMZ_IO_POLL) `poll` runs over the sockets that
 * have waiters. A task whose socket operation would block records itself as the socket's reader
 * or writer (`mz_fdw`, indexed by descriptor) and parks with no wake-up time unless the socket
 * has a timeout, so an idle connection costs a parked task and no thread or timer. A readiness
 * event wakes the recorded tasks; when none waits it is kept as a token for the next waiter, so
 * an edge between a `recv` that would block and the park is never lost. The deterministic
 * schedule polls when nothing is ready (and without blocking every 32 switches otherwise); in
 * the parallel schedule one sleeping worker at a time waits on the set (the owner), and busy
 * workers look without blocking every 32 switches. Closing a socket wakes its waiters. */
#if defined(MZ_THREADS) && !defined(__wasm__) && (defined(__unix__) || defined(__APPLE__))
#define MZ_IO 1
static void mz_next(void);
static void mz_set_wait(char *what, int64_t *keys, int n, int64_t until);
#include <fcntl.h>
#include <poll.h>
#if defined(__linux__) && !defined(MZ_IO_POLL)
#include <sys/epoll.h>
#define MZ_IO_EPOLL 1
#elif (defined(__APPLE__) || defined(__FreeBSD__) || defined(__NetBSD__) || defined(__OpenBSD__) || defined(__DragonFly__)) && !defined(MZ_IO_POLL)
#include <sys/event.h>
#define MZ_IO_KQUEUE 1
#endif
typedef struct { int id; uint64_t seq; } MzIoW;
typedef struct {
    uint32_t gen;            /* bumped when the descriptor is closed */
    unsigned char reg, tok[2];
    MzIoW *w[2];             /* [0] readers, [1] writers */
    int nw[2], capw[2];
} MzFdw;
static MzFdw *mz_fdw;
static int mz_nfdw;
static int mz_ioq = -1, mz_io_ready, mz_io_owner = -1, mz_io_tick;
static void mz_io_init(void) {
    if (mz_io_ready) return;
    mz_io_ready = 1;
#if defined(MZ_IO_EPOLL)
    mz_ioq = epoll_create1(EPOLL_CLOEXEC);
#elif defined(MZ_IO_KQUEUE)
    mz_ioq = kqueue();
    if (mz_ioq >= 0) fcntl(mz_ioq, F_SETFD, FD_CLOEXEC);
#endif
}
static MzFdw *mz_fdw_at(int fd) {
    if (fd >= mz_nfdw) {
        int n = mz_nfdw ? mz_nfdw : 64;
        while (n <= fd) n *= 2;
        mz_fdw = mz_realloc(mz_fdw, (size_t)n * sizeof *mz_fdw);
        memset(mz_fdw + mz_nfdw, 0, (size_t)(n - mz_nfdw) * sizeof *mz_fdw);
        mz_nfdw = n;
    }
    return &mz_fdw[fd];
}
static int mz_io_register(int fd, MzFdw *f) {
    if (f->reg) return 0;
#if defined(MZ_IO_EPOLL)
    if (mz_ioq < 0) return -1;
    struct epoll_event ev;
    memset(&ev, 0, sizeof ev);
    ev.events = EPOLLIN | EPOLLOUT | EPOLLRDHUP | EPOLLET;
    ev.data.u64 = (uint64_t)(uint32_t)fd | ((uint64_t)f->gen << 32);
    if (epoll_ctl(mz_ioq, EPOLL_CTL_ADD, fd, &ev) && errno != EEXIST) return -1;
#elif defined(MZ_IO_KQUEUE)
    if (mz_ioq < 0) return -1;
    struct kevent ch[2];
    EV_SET(&ch[0], fd, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, (void *)(uintptr_t)f->gen);
    EV_SET(&ch[1], fd, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, 0, (void *)(uintptr_t)f->gen);
    if (kevent(mz_ioq, ch, 2, NULL, 0, NULL) < 0) return -1;
#endif
    f->reg = 1;
    return 0;
}
/* Wake the tasks waiting on one direction of a socket; 0 when none was waiting. */
static int mz_io_wake_dir(MzFdw *f, int d) {
    int any = 0;
    for (int i = 0; i < f->nw[d]; i++) {
        MzIoW w = f->w[d][i];
        MzTask *t = mz_tk[w.id];
        if (t->waiting && t->io && t->wseq == w.seq) { mz_clear_wait(t); mz_ready(w.id); any = 1; }
    }
    f->nw[d] = 0;
    return any;
}
/* A readiness event (the lock is held). */
static void mz_io_fire(int fd, uint32_t gen, int rd, int wr) {
    if (fd < 0 || fd >= mz_nfdw) return;
    MzFdw *f = &mz_fdw[fd];
    if (!f->reg || f->gen != gen) return;
    if (rd && !mz_io_wake_dir(f, 0)) f->tok[0] = 1;
    if (wr && !mz_io_wake_dir(f, 1)) f->tok[1] = 1;
}
/* The socket `fd` is being closed: wake its waiters (they then see it closed) and forget it. */
static void mz_io_forget(int fd) {
    if (fd < 0) return;
    mz_lock();
    if (fd < mz_nfdw) {
        MzFdw *f = &mz_fdw[fd];
        mz_io_wake_dir(f, 0);
        mz_io_wake_dir(f, 1);
        f->reg = 0; f->tok[0] = f->tok[1] = 0; f->gen++;
    }
    mz_unlock();
}
/* Park the running task until `fd` is ready to read (`d` 0) or write (1) or `until` passes (the
 * lock is held). 1: parked, or an event came since the last attempt (retry at once); 0: the
 * poller cannot take this descriptor (the caller falls back to timed retries). */
static int mz_io_park(int fd, int d, int64_t until) {
    mz_io_init();
    MzFdw *f = mz_fdw_at(fd);
    if (mz_io_register(fd, f)) return 0;
    if (f->tok[d]) { f->tok[d] = 0; return 1; }
    int me = mz_run_id;
    mz_set_wait(NULL, NULL, 0, until);
    MzTask *t = mz_tk[me];
    t->io = 1; mz_nio++;
    /* drop entries of tasks that no longer wait here */
    int k = 0;
    for (int i = 0; i < f->nw[d]; i++) {
        MzIoW w = f->w[d][i];
        MzTask *o = mz_tk[w.id];
        if (o->waiting && o->io && o->wseq == w.seq) f->w[d][k++] = w;
    }
    f->nw[d] = k;
    if (f->nw[d] == f->capw[d]) { f->capw[d] = f->capw[d] ? f->capw[d] * 2 : 2; f->w[d] = mz_realloc(f->w[d], (size_t)f->capw[d] * sizeof(MzIoW)); }
    f->w[d][f->nw[d]++] = (MzIoW){me, t->wseq};
#if !defined(MZ_IO_EPOLL) && !defined(MZ_IO_KQUEUE)
    /* the owner's `poll` set changed */
    if (mz_par > 0 && mz_io_owner >= 0 && mz_io_owner != mz_w->id) { MzWorker *ow = mz_wk[mz_io_owner]; char c = 1; if (write(ow->wake[1], &c, 1) < 0) {} }
#endif
    mz_next();
    return 1;
}
#define MZ_IO_BATCH 256
typedef struct { int fd; uint32_t gen; unsigned char rd, wr; } MzIoEv;
/* Wait up to `ms` (-1: for ever) for events, also waking when `wakefd` (when >= 0) is readable;
 * the events found are put in `ev`. Called without the lock in the parallel schedule. */
static int mz_io_collect(int64_t ms, int wakefd, MzIoEv *ev, int *woken) {
    int tmo = ms < 0 ? -1 : ms > 1000000 ? 1000000 : (int)ms;
    *woken = 0;
#if defined(MZ_IO_EPOLL) || defined(MZ_IO_KQUEUE)
    if (wakefd >= 0) {
        struct pollfd pf[2] = {{wakefd, POLLIN, 0}, {mz_ioq, POLLIN, 0}};
        int r = poll(pf, mz_ioq >= 0 ? 2 : 1, tmo);
        if (r <= 0) return 0;
        if (pf[0].revents) *woken = 1;
        if (mz_ioq < 0 || !pf[1].revents) return 0;
        tmo = 0;
    }
    if (mz_ioq < 0) return 0;
#if defined(MZ_IO_EPOLL)
    struct epoll_event es[MZ_IO_BATCH];
    int n = epoll_wait(mz_ioq, es, MZ_IO_BATCH, tmo);
    for (int i = 0; i < n; i++) {
        uint32_t e = es[i].events;
        ev[i].fd = (int)(uint32_t)es[i].data.u64; ev[i].gen = (uint32_t)(es[i].data.u64 >> 32);
        ev[i].rd = (e & (EPOLLIN | EPOLLRDHUP | EPOLLHUP | EPOLLERR)) != 0;
        ev[i].wr = (e & (EPOLLOUT | EPOLLHUP | EPOLLERR)) != 0;
    }
    return n < 0 ? 0 : n;
#else
    struct kevent es[MZ_IO_BATCH];
    struct timespec ts = {tmo / 1000, (long)(tmo % 1000) * 1000000};
    int n = kevent(mz_ioq, NULL, 0, es, MZ_IO_BATCH, tmo < 0 ? NULL : &ts);
    for (int i = 0; i < n; i++) {
        ev[i].fd = (int)es[i].ident; ev[i].gen = (uint32_t)(uintptr_t)es[i].udata;
        ev[i].rd = es[i].filter == EVFILT_READ || (es[i].flags & (EV_EOF | EV_ERROR));
        ev[i].wr = es[i].filter == EVFILT_WRITE || (es[i].flags & (EV_EOF | EV_ERROR));
    }
    return n < 0 ? 0 : n;
#endif
#else
    /* poll over the descriptors that have waiters (the table is read under the lock) */
    mz_lock();
    int n = 0, cap = 64;
    struct pollfd *pf = mz_alloc((size_t)cap * sizeof *pf);
    uint32_t *gens = mz_alloc((size_t)cap * sizeof *gens);
    if (wakefd >= 0) { pf[n].fd = wakefd; pf[n].events = POLLIN; pf[n].revents = 0; gens[n++] = 0; }
    int base = n;
    for (int fd = 0; fd < mz_nfdw; fd++) {
        MzFdw *f = &mz_fdw[fd];
        if (!f->reg || (!f->nw[0] && !f->nw[1])) continue;
        if (n == cap) { cap *= 2; pf = mz_realloc(pf, (size_t)cap * sizeof *pf); gens = mz_realloc(gens, (size_t)cap * sizeof *gens); }
        pf[n].fd = fd; pf[n].events = (short)((f->nw[0] ? POLLIN : 0) | (f->nw[1] ? POLLOUT : 0)); pf[n].revents = 0; gens[n++] = f->gen;
    }
    mz_unlock();
    int r = n ? poll(pf, (nfds_t)n, tmo) : 0;
    int k = 0;
    if (r > 0) {
        if (wakefd >= 0 && pf[0].revents) *woken = 1;
        for (int i = base; i < n && k < MZ_IO_BATCH; i++) {
            short e = pf[i].revents;
            if (!e) continue;
            ev[k].fd = pf[i].fd; ev[k].gen = gens[i];
            ev[k].rd = (e & (POLLIN | POLLHUP | POLLERR)) != 0;
            ev[k].wr = (e & (POLLOUT | POLLHUP | POLLERR)) != 0;
            k++;
        }
    } else if (!n && tmo != 0) {
        struct timespec ts = {tmo / 1000, (long)(tmo % 1000) * 1000000};
        if (tmo > 0) nanosleep(&ts, NULL);
    }
    free(pf); free(gens);
    return k;
#endif
}
static void mz_io_apply(MzIoEv *ev, int n) {
    for (int i = 0; i < n; i++) mz_io_fire(ev[i].fd, ev[i].gen, ev[i].rd, ev[i].wr);
}
/* Look for events without blocking and wake their tasks (the lock is held; nothing blocks). */
static void mz_io_peek(void) {
    if (!mz_nio) return;
#if defined(MZ_IO_EPOLL) || defined(MZ_IO_KQUEUE)
    MzIoEv ev[MZ_IO_BATCH];
    int w;
    mz_io_apply(ev, mz_io_collect(0, -1, ev, &w));
#endif
}
static int mz_ms_until(int64_t u, int64_t now) {
    if (u < 0) return -1;
    int64_t d = u - now;
    if (d <= 0) return 0;
    d = (d + 999999) / 1000000;
    return d > 1000000 ? 1000000 : (int)d;
}
#else
static void mz_io_forget(int fd) { (void)fd; }
#endif

#ifdef MZ_THREADS
/* Park the running task in its worker's scheduler (parallel schedule; the lock is held, and is
 * held again on return). The task is pinned to this worker, so nothing else can resume it while
 * it is still switching out. */
static void mz_park(void) {
    int me = mz_run_id;
    MzTask *t = mz_tk[me];
    MzWorker *w = mz_w;
    t->catch_top = mz_catch_top; t->depth = mz_depth; t->hdepth = mz_hdepth; t->lockn = mz_lockn; t->ds = mz_ds;
    mz_lockn = 0;
    pthread_mutex_unlock(&mz_lk);
    MZ_FIBER_TO(w->fiber);
    mz_ctx_swap(&t->ctx, &w->sched);
    pthread_mutex_lock(&mz_lk);
    mz_lockn = t->lockn; mz_catch_top = t->catch_top; mz_depth = t->depth; mz_hdepth = t->hdepth; mz_ds = t->ds; mz_run_id = me;
}
static void mz_task_main(int id);
/* Run task `id` on worker `w` until it parks (the lock is held before and after). */
static void mz_run_task(MzWorker *w, int id) {
    MzTask *t = mz_tk[id];
    if (!t->started) {
        t->started = 1; t->worker = w->id;
        t->stack = mz_stack_get();
        mz_ctx_make(&t->ctx, t->stack, MZ_TASK_STACK, id);
        t->fiber = MZ_FIBER_NEW();
    }
    mz_run_id = id;
    mz_nrun++;
    pthread_mutex_unlock(&mz_lk);
    MZ_FIBER_TO(t->fiber);
    mz_ctx_swap(&w->sched, &t->ctx);
    pthread_mutex_lock(&mz_lk);
    mz_nrun--;
    if (t->done) {
        if (t->stack) { mz_stack_put(t->stack); t->stack = NULL; MZ_FIBER_FREE(t->fiber); t->fiber = NULL; }
        t->offstack = 1;
        mz_task_try_free(id);
    }
}
/* A task cancelled before any worker started it finishes without running (the lock is held;
 * dropping its function may close channels, so the drop runs as if under `mz_lock`). */
static void mz_skip_task(int id) {
    MzTask *t = mz_tk[id];
    MzSB b; sb_init(&b);
    sb_puts(&b, "panic: "); sb_puts(&b, MZ_CANCELLED); sb_ch(&b, '\n'); sb_puts(&b, t->site);
    t->panic = sb_cstr(&b);
    t->has_result = 1; t->started = 1;
    V f = t->fn; t->fn = MZ_UNIT;
    mz_lockn = 1;
    mz_drop(f);
    mz_lockn = 0;
    t->done = 1;
    mz_wake(MZ_TASK_KEY + id);
}
/* A worker's scheduler: run what is ready here, else start a new task, else sleep (in `poll` on
 * its wake pipe, and on the socket set when no other worker watches it). */
static void mz_wloop(MzWorker *w) {
    pthread_mutex_lock(&mz_lk);
    for (;;) {
        if (mz_ntimed) mz_expire(mz_now_ns());
#ifdef MZ_IO
        if (mz_nio && ++w->ticks >= 32) { w->ticks = 0; mz_io_peek(); }
#endif
        int id = -1;
        if (w->rq.len) id = mz_ring_pop(&w->rq);
        else if (mz_nq.len) id = mz_ring_pop(&mz_nq);
        if (id >= 0 && !mz_tk[id]->started && mz_tk[id]->cancelled) { mz_nready--; mz_skip_task(id); continue; }
        if (id >= 0) { mz_nready--; mz_run_task(w, id); continue; }
        if (!mz_nrun && !mz_nready && !mz_ntimed && !mz_nio && mz_deadlock_wake()) continue;
        w->sleeping = 1;
        int64_t u = mz_earliest();
        int own = 0;
#ifdef MZ_IO
        if (mz_nio && mz_io_owner < 0) { mz_io_owner = w->id; own = 1; }
        int ms = mz_ms_until(u, mz_now_ns());
        pthread_mutex_unlock(&mz_lk);
        MzIoEv ev[MZ_IO_BATCH];
        int woken = 0, n = 0;
        if (own) n = mz_io_collect(ms, w->wake[0], ev, &woken);
        else {
            struct pollfd pf = {w->wake[0], POLLIN, 0};
            woken = poll(&pf, 1, ms) > 0;
        }
        if (woken) { char buf[64]; while (read(w->wake[0], buf, sizeof buf) == (ssize_t)sizeof buf) {} }
        pthread_mutex_lock(&mz_lk);
        if (own) {
            mz_io_owner = -1;
            mz_io_apply(ev, n);
            /* hand the watch to another sleeping worker */
            if (mz_nio)
                for (int k = 0; k < mz_nwk; k++)
                    if (k != w->id && mz_wk[k]->sleeping) { mz_kick(mz_wk[k]); break; }
        }
#else
        (void)own; (void)u;
        pthread_mutex_unlock(&mz_lk);
        { char buf[64]; struct pollfd pf = {w->wake[0], POLLIN, 0}; if (poll(&pf, 1, -1) > 0) while (read(w->wake[0], buf, sizeof buf) == (ssize_t)sizeof buf) {} }
        pthread_mutex_lock(&mz_lk);
#endif
        w->sleeping = 0;
    }
}
/* Worker 0's scheduler starts when `main` first parks: `main` stops counting as running. */
static void mz_w0_main(void) {
    pthread_mutex_lock(&mz_lk);
    mz_nrun--;
    pthread_mutex_unlock(&mz_lk);
    mz_wloop(mz_wk[0]);
    abort();
}
static void *mz_wthread(void *p) {
    mz_w = p;
    mz_w->fiber = MZ_FIBER_CUR();
    mz_wloop(p);
    return NULL;
}
/* Start the worker pool; the calling thread becomes worker 0 and keeps running `main`. */
static void mz_par_init(void) {
    int n = (int)mz_par_threads();
    if (n > 1024) n = 1024;
    mz_wk = mz_alloc(sizeof *mz_wk * (size_t)n);
    for (int k = 0; k < n; k++) {
        MzWorker *w = mz_alloc(sizeof *w);
        memset(w, 0, sizeof *w);
        w->id = k;
        if (pipe(w->wake)) { fflush(stdout); fprintf(stderr, "error: cannot make the scheduler's wake pipe\n"); exit(2); }
        for (int j = 0; j < 2; j++) {
            fcntl(w->wake[j], F_SETFL, fcntl(w->wake[j], F_GETFL, 0) | O_NONBLOCK);
            fcntl(w->wake[j], F_SETFD, FD_CLOEXEC);
        }
        mz_wk[k] = w;
    }
    mz_nwk = n;
    MzWorker *w0 = mz_wk[0];
    size_t ss = (size_t)1 << 20;
    w0->sstack = mz_alloc(ss);
    mz_ctx_make(&w0->sched, w0->sstack, ss, -1);
    w0->fiber = MZ_FIBER_NEW();
    mz_w = w0;
    MzTask *m = mz_tk[0];
    m->started = 1; m->worker = 0; m->fiber = MZ_FIBER_CUR();
    mz_nrun = 1;
    pthread_attr_t at;
    pthread_attr_init(&at);
    pthread_attr_setstacksize(&at, (size_t)1 << 20);
    pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
    for (int k = 1; k < n; k++) {
        pthread_t th;
        if (pthread_create(&th, &at, mz_wthread, mz_wk[k]) != 0) break;
    }
    pthread_attr_destroy(&at);
}
#endif

static int mz_sched_ready;
static void mz_sched_init(void) {
    if (__atomic_load_n(&mz_sched_ready, __ATOMIC_ACQUIRE)) return;
#if defined(MZ_THREADS) && !defined(MZ_LIB)
    mz_par = MZ_SCHED_DEFAULT;
    const char *e = getenv("MIZAN_SCHEDULE");
    if (e && *e) {
        if (!strcmp(e, "deterministic")) mz_par = 0;
        else if (!strcmp(e, "parallel")) mz_par = 1;
        else { fflush(stdout); fprintf(stderr, "error: MIZAN_SCHEDULE must be `parallel` or `deterministic`, not `%s`\n", e); exit(2); }
    }
#else
    mz_par = 0;
#endif
    mz_task_new(mz_dupstr("main"));
#ifdef MZ_THREADS
    if (mz_par > 0) mz_par_init();
#endif
    __atomic_store_n(&mz_sched_ready, 1, __ATOMIC_RELEASE);
}

/* Hand the baton to the next runnable task; the caller is blocked or finished. */
static void mz_next(void) {
#ifdef MZ_THREADS
    if (mz_par > 0) { mz_park(); return; }
#endif
    for (;;) {
        int64_t now = mz_now_ns();
        mz_expire(now);
#ifdef MZ_IO
        if (mz_nio && mz_rq.len && ++mz_io_tick >= 32) { mz_io_tick = 0; mz_io_peek(); }
#endif
        if (mz_rq.len) { mz_switch(mz_ring_pop(&mz_rq)); return; }
        int64_t u = mz_earliest();
#ifdef MZ_IO
        if (mz_nio) {
            MzIoEv ev[MZ_IO_BATCH];
            int w;
            mz_io_apply(ev, mz_io_collect(mz_ms_until(u, now), -1, ev, &w));
            continue;
        }
#endif
        if (u >= 0) {
            int64_t d = u - now;
            struct timespec ts = {(time_t)(d / 1000000000), (long)(d % 1000000000)};
            nanosleep(&ts, NULL);
            continue;
        }
        if (!mz_deadlock_wake()) return;
    }
}
static const char *mz_start(int child) {
    int me = mz_run_id;
#ifdef MZ_THREADS
    if (mz_par > 0) {
        if (mz_tk[child]->isolated) {
            /* an isolated task is usually joined at once (a request handler): run it on this
             * worker, where its inputs are warm, when the spawner parks */
            mz_ring_back(&mz_w->rq, child);
            mz_nready++;
            return mz_outcome(me);
        }
        mz_ring_back(&mz_nq, child);
        mz_nready++;
        for (int k = 0; k < mz_nwk; k++)
            if (mz_wk[k]->sleeping) { mz_kick(mz_wk[k]); break; }
        return mz_outcome(me);
    }
#endif
    mz_ring_front(&mz_rq, me);
    mz_switch(child);
    return mz_outcome(me);
}
static void mz_set_wait(char *what, int64_t *keys, int n, int64_t until) {
    MzTask *t = mz_tk[mz_run_id];
    t->waiting = 1; t->what = what; t->nkeys = n; t->until = until;
    t->wseq = ++mz_wseq;
    if (until >= 0) { mz_ntimed++; mz_th_compact(); mz_th_push((MzTimer){until, t->wseq, mz_run_id}); }
    t->keys = n ? mz_alloc(sizeof(int64_t) * (size_t)n) : NULL;
    if (n) {
        memcpy(t->keys, keys, sizeof(int64_t) * (size_t)n);
        if (mz_nkw == mz_capkw) { mz_capkw = mz_capkw ? mz_capkw * 2 : 64; mz_kw = mz_realloc(mz_kw, (size_t)mz_capkw * sizeof *mz_kw); }
        t->kwi = mz_nkw; mz_kw[mz_nkw++] = mz_run_id;
    }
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
        sb_puts(&b, "panic: an actor handler cannot block: it would ");
        int j = mz_tk[mz_run_id]->wjoin;
        if (what) sb_puts(&b, what);
        else if (j >= 0) { sb_puts(&b, "join "); sb_puts(&b, mz_task_name(mz_tk[j])); }
        sb_ch(&b, '\n'); sb_puts(&b, site);
        mz_die(&b);
    }
    const char *e = mz_block(what, keys, n, until);
    mz_tk[mz_run_id]->wjoin = -1;
    if (e) mz_block_panic(e, site);
}
static void mz_cancel(int id) {
    MzTask *t = mz_tk[id];
    if (t->done) return;
    t->cancelled = 1;
    if (t->waiting) { mz_clear_wait(t); mz_ready(id); }
}
static MZ_NORET void mz_finish(int me) {
    mz_tk[me]->done = 1;
    mz_wake(MZ_TASK_KEY + me);
    mz_next();
    abort();
}
static void mz_task_main(int id) {
    mz_lock();
    MzTask *t = mz_tk[id];
#ifdef MZ_THREADS
    if (mz_par <= 0) mz_after_switch();
#endif
    mz_unlock();
    /* a task starts with empty per-task state: in the parallel schedule its worker's thread
     * still holds the state of the task that parked last (each task saves its own on parking) */
    mz_depth = 0; mz_catch_top = NULL; mz_hdepth = 0; mz_ds = (MzDS){0};
    MzCatch c;
    char *volatile panic = NULL;
    V volatile r = MZ_UNIT;
    mz_catch_push(&c);
#ifdef __wasm__
    c.kind = MZ_CK_TASK; c.arg = id;
#endif
    if (!setjmp(c.jb)) {
        r = mz_call(t->fn, NULL, t->site);
        mz_catch_pop(&c);
        mz_cross(r);
    } else {
        panic = mz_caught;
    }
    V f = t->fn; t->fn = MZ_UNIT; mz_drop(f);
    free(mz_ds.a); mz_ds = (MzDS){0};
#ifdef MZ_TASK_REUSE
    mz_lock();
    int orphan = t->holds == 0;
    mz_unlock();
    if (orphan) { mz_drop(r); r = MZ_UNIT; } /* no handle is left to join it */
#endif
    mz_lock();
    t->result = r; t->panic = panic;
    t->has_result = 1;
    if (panic && mz_par > 0) mz_fail_siblings(t);
    mz_finish(id);
}
static int64_t *mz_turn(int64_t sel) {
    mz_lock();
    MzTask *t = mz_tk[mz_run_id];
    mz_unlock();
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
typedef struct MzScope { MzObj h; int64_t dl_ms, start; int closed, nt, capt, na, capa, failed, nholes; int *tasks; MzActor **actors; } MzScope;
typedef struct { MzObj h; int id; } MzTaskV;
#define SCOPE(v) ((MzScope *)(v).u.o)

/* Free the slot of finished task `id` when nothing needs it any more (the lock is held). */
static void mz_task_try_free(int id) {
#ifdef MZ_TASK_REUSE
    MzTask *t = mz_tk[id];
    if (t->freed || !t->done || !t->offstack || t->holds > 0) return;
    MzScope *sc = t->scope;
    if (sc) {
        if (t->panic && !t->observed) return; /* the scope reports it when it ends */
        sc->tasks[t->sidx] = -1;
        sc->nholes++;
        if (sc->nholes > 32 && sc->nholes * 2 > sc->nt) {
            int k = 0;
            for (int i = 0; i < sc->nt; i++)
                if (sc->tasks[i] >= 0) { sc->tasks[k] = sc->tasks[i]; mz_tk[sc->tasks[k]]->sidx = k; k++; }
            sc->nt = k; sc->nholes = 0;
        }
    }
    mz_stack_put(t->stack); t->stack = NULL;
    free(t->name); t->name = NULL; free(t->panic); t->panic = NULL; free(t->turns); t->turns = NULL;
    free(t->what); t->what = NULL; free(t->keys); t->keys = NULL;
    t->freed = 1;
    t->nextfree = mz_free_slot;
    mz_free_slot = id;
#else
    (void)id;
#endif
}
/* A task handle was dropped: once none is left, the result can never be joined. */
static void mz_task_release(int id) {
    mz_lock();
    MzTask *t = mz_tk[id];
    t->holds--;
    V res = MZ_UNIT;
#ifdef MZ_TASK_REUSE
    if (!t->holds && t->has_result) { res = t->result; t->result = MZ_UNIT; }
#endif
    mz_task_try_free(id);
    mz_unlock();
    mz_drop(res);
}

static MzScope *mz_scope_begin(int64_t dl_ms) {
    mz_sched_init();
    MzScope *s = mz_alloc(sizeof *s);
    memset(s, 0, sizeof *s);
    s->h.rc = MZ_SHARED + 1; s->dl_ms = dl_ms; s->start = mz_now_ns();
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
    if (__atomic_load_n(&s->closed, __ATOMIC_ACQUIRE)) mz_panic(site, "this scope has already ended");
    if (mz_expired(s)) mz_deadline_panic(s, site);
}

static V mz_spawn(V r, V f, int isolated, const char *site);
static V mz_b_spawn(V r, V f, V a1, const char *site) { (void)a1; return mz_spawn(r, f, 0, site); }
static V mz_b_spawn_isolated(V r, V f, V a1, const char *site) { (void)a1; return mz_spawn(r, f, 1, site); }
static V mz_spawn(V r, V f, int isolated, const char *site) {
    MzScope *sc = SCOPE(r);
    mz_cross(f);
    mz_lock();
    mz_scope_check(sc, site);
    int id = mz_task_new(NULL);
    MzTask *t = mz_tk[id];
    t->fn = mz_dup(f); t->site = site; t->scope = sc; t->holds = 1; t->isolated = isolated;
    if (sc->failed) t->cancelled = 1; /* parallel: a sibling has already failed */
#ifdef MZ_THREADS
    if (mz_par <= 0) {
        t->stack = mz_stack_get();
        mz_ctx_make(&t->ctx, t->stack, MZ_TASK_STACK, id);
    }
#elif defined(MZ_WASM_TASKS)
    /* its continuation is made when it first runs (wasm_tasks.c) */
#else
    mz_panic(site, "tasks need a Unix system in native programs");
#endif
    if (sc->nt == sc->capt) { sc->capt = sc->capt ? sc->capt * 2 : 8; sc->tasks = mz_realloc(sc->tasks, (size_t)sc->capt * sizeof(int)); }
    t->sidx = sc->nt;
    sc->tasks[sc->nt++] = id;
    const char *e = mz_start(id);
    if (e) mz_block_panic(e, site);
    if (mz_par <= 0 && t->panic && !isolated) mz_rethrow(t->panic);
    MzTaskV *tv = mz_alloc(sizeof *tv);
    tv->h.rc = MZ_SHARED + 1; tv->id = id;
    mz_scope_check(sc, site);
    mz_unlock();
    return mz_obj(T_TASK, tv);
}
static int mz_is_cancel(const char *text) {
    char *m = mz_panic_msg(text);
    int c = !strcmp(m, MZ_CANCELLED);
    free(m);
    return c;
}
/* Parallel schedule: a task that panicked cancels its unfinished siblings at once (the lock is
 * held), so tasks waiting for it fail instead of waiting for the end of the scope. */
static void mz_fail_siblings(MzTask *t) {
    MzScope *sc = t->scope;
    if (!sc || t->isolated || mz_is_cancel(t->panic)) return;
    sc->failed = 1;
    for (int i = 0; i < sc->nt; i++) if (sc->tasks[i] >= 0 && !mz_tk[sc->tasks[i]]->has_result) mz_cancel(sc->tasks[i]);
}
static V mz_c_join(V r, const char *site) {
    int id = ((MzTaskV *)r.u.o)->id;
    mz_lock();
    MzTask *t = mz_tk[id];
    for (;;) {
        if (t->has_result) {
            if (t->panic) mz_rethrow(t->panic);
            V v = mz_dup(t->result);
            mz_unlock();
            return v;
        }
        int64_t k = MZ_TASK_KEY + id;
        mz_tk[mz_run_id]->wjoin = id;
        mz_block_on(NULL, &k, 1, -1, site);
    }
}
/* `t.join_result()`: Ok(result), or Err(panic message) for a task that panicked (not for a
 * cancellation or a deadlock report, which are re-raised as `join` would). An observed panic of
 * an isolated task no longer fails its scope. */
static V mz_b_join_result(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1;
    int id = ((MzTaskV *)r.u.o)->id;
    mz_lock();
    MzTask *t = mz_tk[id];
    for (;;) {
        if (t->has_result) {
            if (t->panic) {
                char *m = mz_panic_msg(t->panic);
                if (!strcmp(m, MZ_CANCELLED) || !strncmp(m, "deadlock:", 9)) { free(m); mz_rethrow(t->panic); }
                t->observed = 1;
                mz_unlock();
                V s = mz_cstr(m);
                free(m);
                return mz_err(s);
            }
            V v = mz_dup(t->result);
            mz_unlock();
            return mz_ok(v);
        }
        int64_t k = MZ_TASK_KEY + id;
        mz_tk[mz_run_id]->wjoin = id;
        mz_block_on(NULL, &k, 1, -1, site);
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
    mz_lock();
    c->id = mz_next_chan++;
    mz_unlock();
    c->rc = 2; c->cap = cap; c->origin = mz_loc(site);
    c->buf = mz_alloc(sizeof(V) * (size_t)(cap < 1024 ? cap : 1024));
    if (cap > 1024) c->buf = mz_realloc(c->buf, sizeof(V) * (size_t)cap);
    MzEnd *tx = mz_alloc(sizeof *tx), *rx = mz_alloc(sizeof *rx);
    tx->h.rc = MZ_SHARED + 1; tx->c = c; rx->h.rc = MZ_SHARED + 1; rx->c = c;
    return mz_tuple2(mz_obj(T_SEND, tx), mz_obj(T_RECV, rx));
}
static V mz_chsend(V r, V v, int try_send, const char *site) {
    MzChan *c = CHAN(r);
    mz_cross(v);
    /* A value that may hold resources is owned by the send until it is buffered: when the send
     * panics (closed channel, cancellation, deadlock) it drops with the frames (docs/resources.md). */
    V held = v;
    int owns = !try_send && (v.t == T_REC || v.t == T_VAR || v.t == T_TUPLE || v.t == T_LIST);
    if (owns) mz_own(&held, site);
    mz_lock();
    for (;;) {
        if (c->closed) mz_panicf(site, "send on closed channel #%lld", (long long)c->id);
        if (c->len < c->cap) {
            if (owns) mz_disown(1);
            c->buf[(c->head + c->len++) % c->cap] = mz_dup(v);
            mz_wake(c->id);
            mz_unlock();
            return try_send ? mz_ok(MZ_UNIT) : MZ_UNIT;
        }
        if (try_send) {
            mz_unlock();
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
    mz_lock();
    CHAN(r)->closed = 1;
    mz_wake(CHAN(r)->id);
    mz_unlock();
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
    mz_lock();
    for (;;) {
        if (c->len) { V v = mz_chpop(c); mz_wake(c->id); mz_unlock(); return mz_some(v); }
        if (c->closed) { mz_unlock(); return mz_none(); }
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
    mz_lock();
    for (;;) {
        for (int k = 0; k < n; k++) {
            int i = (start + k) % nn;
            if (chs[i].t != T_RECV) continue;
            MzChan *c = CHAN(chs[i]);
            if (c->len) { *out = mz_chpop(c); mz_wake(c->id); mz_unlock(); free(open); return i; }
        }
        int no = 0;
        for (int i = 0; i < n; i++)
            if (chs[i].t == T_RECV && !CHAN(chs[i])->closed) open[no++] = CHAN(chs[i])->id;
        if (!no && closed_arm >= 0) { mz_unlock(); free(open); return closed_arm; }
        if (deadline >= 0 && mz_now_ns() >= deadline) { mz_unlock(); free(open); return after_arm; }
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
/* The reply slot of an `ask` in the parallel schedule. */
typedef struct { int done, failed; V v; } MzReply;
typedef struct { int h; V *args; const char *site; int reply; MzReply *rep; } MzMsg;
struct MzActor {
    MzObj h;
    const MzActorDesc *d;
    V *f;
    MzMsg *q;
    int qh, qn, qcap, running, observed, stopped, has_reply;
    char *failed;
    V reply;
    int64_t id;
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
    a->h.rc = MZ_SHARED + 2; a->d = d; a->f = f; a->reply = MZ_UNIT;
    mz_lock();
    a->id = mz_next_actor++;
    if (sc->na == sc->capa) { sc->capa = sc->capa ? sc->capa * 2 : 4; sc->actors = mz_realloc(sc->actors, sizeof(MzActor *) * (size_t)sc->capa); }
    sc->actors[sc->na++] = a;
    mz_unlock();
    mz_scope_check(sc, site);
    return mz_obj(T_ACTOR, a);
}
#ifdef MZ_WASM_TASKS
typedef struct { MzActor *a; MzMsg *m; V *fields; int saved; V v; } MzHCall;
static void mz_hcall(void *p) {
    MzHCall *h = p;
    h->v = h->a->d->h[h->m->h](h->fields, h->m->args, h->m->site);
    mz_hdepth = h->saved;
    if (h->a->d->inv) h->a->d->inv(h->fields, h->m->site);
}
static int mz_ss_try(void (*fn)(void *), void *arg, MzCatch *c);
#endif
/* Run message `m`'s handler on a copy of the fields; on success the copy becomes the state.
 * Returns 1 and the handler's value in `*out`, or 0 with the failure in `a->failed`. */
static int mz_handle(MzActor *a, MzMsg m, V *out) {
    int nf = a->d->nf;
    V *volatile fields = mz_alloc(sizeof(V) * (size_t)(nf ? nf : 1));
    for (int i = 0; i < nf; i++) fields[i] = mz_dup(a->f[i]);
    int saved = mz_hdepth;
    MzCatch c;
    mz_catch_push(&c);
    mz_hdepth = saved + 1;
#ifdef MZ_WASM_TASKS
    /* the handler runs on a continuation of its own, which a panic abandons */
    MzHCall hc = {a, &m, fields, saved, MZ_UNIT};
    if (!mz_ss_try(mz_hcall, &hc, &c)) {
        V v = hc.v;
#else
    if (!setjmp(c.jb)) {
        V v = a->d->h[m.h](fields, m.args, m.site);
        mz_hdepth = saved;
        if (a->d->inv) a->d->inv(fields, m.site);
#endif
        mz_catch_pop(&c);
        for (int i = 0; i < nf; i++) mz_drop(a->f[i]);
        free(a->f);
        a->f = fields;
        *out = v;
        return 1;
    }
    mz_hdepth = saved;
    char *msg = mz_panic_msg(mz_caught), *loc = mz_loc(mz_caught);
    char *failed = mz_fmt("%s (in handler `%s` at %s)", msg, a->d->hn[m.h], loc);
    free(msg); free(loc);
    mz_lock();
    a->failed = failed;
    mz_unlock();
    return 0;
}
static void mz_drain(MzActor *a) {
    a->running = 1;
    for (;;) {
        if (a->failed) {
            while (a->qn) {
                MzMsg m = a->q[a->qh]; a->qh = (a->qh + 1) % a->qcap; a->qn--; free(m.args);
                if (m.rep) { m.rep->failed = 1; m.rep->done = 1; }
            }
            if (mz_par > 0) mz_wake(MZ_ACTOR_KEY + a->id);
            break;
        }
        if (!a->qn) break;
        MzMsg m = a->q[a->qh];
        a->qh = (a->qh + 1) % a->qcap; a->qn--;
        V v = MZ_UNIT;
        /* the parallel schedule runs handlers without the lock; the running flag keeps them one at a time */
        mz_unlock();
        int ok = mz_handle(a, m, &v);
        if (ok && m.rep) mz_cross(v);
        mz_lock();
        if (ok) {
            if (m.rep) { m.rep->v = v; m.rep->done = 1; mz_wake(MZ_ACTOR_KEY + a->id); }
            else if (m.reply) { mz_drop(a->reply); a->reply = v; a->has_reply = 1; }
            else mz_drop(v);
        } else if (m.rep) { m.rep->failed = 1; m.rep->done = 1; mz_wake(MZ_ACTOR_KEY + a->id); }
        free(m.args);
    }
    a->running = 0;
}
static V mz_actor_msg(V r, const char *h, V *args, int n, const char *site, int ask) {
    MzActor *a = (MzActor *)r.u.o;
    if (ask && mz_hdepth > 0) mz_panic(site, "`ask` was called while an actor handler is running; handlers must not block");
    for (int i = 0; i < n; i++) mz_cross(args[i]);
    mz_lock();
    if (a->stopped) mz_panicf(site, "actor `%s` has stopped: its scope has ended", a->d->name);
    if (!ask && a->failed) { mz_unlock(); for (int i = 0; i < n; i++) mz_drop(args[i]); return MZ_UNIT; }
    int hi = 0;
    while (hi < a->d->nh && strcmp(a->d->hn[hi], h)) hi++;
    MzMsg m;
    MzReply rep = {0, 0, MZ_UNIT};
    m.h = hi; m.site = site; m.reply = ask; m.rep = ask && mz_par > 0 ? &rep : NULL;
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
        mz_unlock();
        return MZ_UNIT;
    }
    if (mz_par > 0) {
        if (!a->running) mz_drain(a);
        /* Another worker is draining: wait for this message's reply. A handler cannot block, so
         * the reply always comes; cancellation is noticed at the task's next blocking point. */
        while (!rep.done) {
            int64_t k = MZ_ACTOR_KEY + a->id;
            mz_set_wait(mz_fmt("receive a reply from actor `%s`", a->d->name), &k, 1, -1);
            mz_next();
        }
        if (rep.failed) {
            a->observed = 1;
            V s = mz_cstr(a->failed);
            mz_unlock();
            return mz_err(mz_agg(T_VAR, mz_askfail_desc, &s));
        }
        mz_unlock();
        return mz_ok(rep.v);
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
    mz_lock();
    if (sc->nt) {
        int me = mz_run_id;
        int failed = body_panic != NULL;
        for (int i = 0; i < sc->nt; i++) if (sc->tasks[i] >= 0 && mz_tk[sc->tasks[i]]->has_result && mz_tk[sc->tasks[i]]->panic && !mz_tk[sc->tasks[i]]->observed) failed = 1;
        if (failed)
            for (int i = 0; i < sc->nt; i++) if (sc->tasks[i] >= 0 && !mz_tk[sc->tasks[i]]->has_result) mz_cancel(sc->tasks[i]);
        char *loc = mz_loc(site);
        for (;;) {
            /* in parallel a task may fail while the scope waits: cancel its siblings then */
            if (mz_par > 0 && !failed) {
                for (int i = 0; i < sc->nt; i++) if (sc->tasks[i] >= 0 && mz_tk[sc->tasks[i]]->has_result && mz_tk[sc->tasks[i]]->panic && !mz_tk[sc->tasks[i]]->observed) failed = 1;
                if (failed)
                    for (int i = 0; i < sc->nt; i++) if (sc->tasks[i] >= 0 && !mz_tk[sc->tasks[i]]->has_result) mz_cancel(sc->tasks[i]);
            }
            int nl = 0;
            int64_t *keys = mz_alloc(sizeof(int64_t) * (size_t)sc->nt);
            MzSB b; sb_init(&b);
            sb_puts(&b, "leave the scope at "); sb_puts(&b, loc); sb_puts(&b, " (tasks ");
            for (int i = 0; i < sc->nt; i++) {
                int id = sc->tasks[i];
                if (id < 0 || mz_tk[id]->has_result) continue;
                if (nl) sb_puts(&b, ", ");
                sb_ch(&b, '#'); sb_i64(&b, mz_tk[id]->num);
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
            if (sc->tasks[i] < 0) continue;
            MzTask *t = mz_tk[sc->tasks[i]];
            if (mz_par <= 0) { mz_stack_put(t->stack); t->stack = NULL; t->offstack = 1; }
            if (t->panic && !t->observed && !first && !mz_is_cancel(t->panic)) first = mz_dupstr(t->panic);
        }
        /* the scope no longer needs its tasks: free the slots of those without a handle */
        for (int i = 0; i < sc->nt; i++) {
            if (sc->tasks[i] < 0) continue;
            mz_tk[sc->tasks[i]]->scope = NULL;
            mz_task_try_free(sc->tasks[i]);
        }
        sc->nt = 0; sc->nholes = 0;
        if (!body_panic) {
            const char *e = mz_outcome(me);
            if (e && strcmp(e, MZ_CANCELLED)) dl_err = e;
        }
    }
    int expired = mz_expired(sc);
    __atomic_store_n(&sc->closed, 1, __ATOMIC_RELEASE);
    const char *failure = NULL, *fname = NULL;
    for (int i = 0; i < sc->na; i++) {
        MzActor *a = sc->actors[i];
        a->stopped = 1;
        if (a->failed && !a->observed && !failure) { failure = mz_dupstr(a->failed); fname = a->d->name; }
    }
    for (int i = 0; i < sc->na; i++) mz_drop(mz_obj(T_ACTOR, sc->actors[i]));
    sc->na = 0;
    /* parallel: a body that failed only because a task's failure cancelled or starved it
     * reports that task's panic, the cause */
    if (body_panic && first && mz_par > 0) {
        char *m = mz_panic_msg(body_panic), *fm = mz_panic_msg(first);
        int derived = !strcmp(m, MZ_CANCELLED) || (!strncmp(m, "deadlock:", 9) && strncmp(fm, "deadlock:", 9));
        free(m); free(fm);
        if (derived) mz_rethrow(first);
    }
    if (body_panic) mz_rethrow(body_panic);
    if (dl_err) mz_block_panic(dl_err, site);
    if (first) mz_rethrow(first);
    if (failure) { char *m = mz_fmt("actor `%s` failed: %s", fname, failure); mz_panic(site, m); }
    if (expired) mz_deadline_panic(sc, site);
    mz_unlock();
    mz_drop(mz_obj(T_SCOPE, sc));
    return v;
}

/* ---------- freeing and showing ---------- */
static void mz_conc_free(V v) {
    switch (v.t) {
    case T_SCOPE: { MzScope *s = SCOPE(v); free(s->tasks); free(s->actors); free(s); break; }
    case T_TASK: mz_task_release(((MzTaskV *)v.u.o)->id); free(v.u.o); break;
    case T_SEND: {
        MzChan *c = CHAN(v);
        mz_lock();
        c->closed = 1;
        mz_wake(c->id);
        mz_chan_unref(c);
        mz_unlock();
        free(v.u.o);
        break;
    }
    case T_RECV: mz_lock(); mz_chan_unref(CHAN(v)); mz_unlock(); free(v.u.o); break;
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
        m->len = s->len; m->sorted = s->sorted;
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
#ifdef __wasm__
    c.kind = MZ_CK_PAR; /* one worker, in order: its panic is the one to raise */
#endif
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
    free(mz_ds.a);
    return NULL;
}
#endif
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
