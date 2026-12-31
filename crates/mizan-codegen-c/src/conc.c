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
 * runs a task, nothing is ready and nothing waits for a timeout or a descriptor.
 *
 * Sockets and standard input are non-blocking. A task that would block records the descriptor and
 * the direction it waits for ("waiting for descriptors", below) and runs again when `poll` says
 * the descriptor is ready, its deadline passes or another task closes it.
 *
 * Panics inside tasks, scope bodies and actor handlers are caught with `setjmp`/`longjmp`
 * (`MzCatch`); a caught panic is its rendered text, re-raised unchanged where the interpreter
 * re-raises it. What the frames it left still held is released at the end of a task with a region
 * (runtime.c, "regions"), and leaks elsewhere, where the panic ends the program. On wasm32-wasi
 * tasks are WebAssembly continuations and panics are handled without unwinding (wasm_tasks.c). */
#ifdef MZ_THREADS
/* Task contexts. On x86-64 and AArch64 (Linux, macOS, the BSDs) a task switch is the small
 * assembly routine below, which saves the callee-saved registers of the platform ABI on the
 * current stack and swaps stack pointers; elsewhere it is `ucontext`, which macOS deprecates and
 * which also changes the signal mask on every switch. The routine is a weak, hidden symbol, so
 * several Mizan libraries can be linked into one program. */
#if (defined(__x86_64__) || defined(__aarch64__)) && !defined(MZ_UCONTEXT) && !defined(MZ_WIN)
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
#elif !defined(MZ_WIN)
#include <ucontext.h>
#endif
#include <unistd.h>
#endif
#include <time.h>
#if !defined(__wasm__) && (defined(__unix__) || defined(__APPLE__))
#define MZ_IOWAIT 1
#include <fcntl.h>
#include <poll.h>
/* `poll` works everywhere; on Linux `epoll` keeps the cost of a wait independent of how many
 * tasks wait. MZ_NO_EPOLL builds the portable form there too. */
#if defined(__linux__) && !defined(MZ_NO_EPOLL)
#define MZ_EPOLL 1
#include <sys/epoll.h>
#endif
#endif
#ifdef MZ_WIN
#define MZ_IOWAIT 1 /* winsock.c has `WSAPoll` behind the calls of `poll` */
#endif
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
#if defined(__SANITIZE_ADDRESS__)
#define MZ_ASAN 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer)
#define MZ_ASAN 1
#endif
#endif
/* 1: parallel unless MIZAN_SCHEDULE says otherwise; `mizan build --schedule deterministic` sets 0. */
#ifndef MZ_SCHED_DEFAULT
#define MZ_SCHED_DEFAULT 1
#endif
#ifdef MZ_WASM_TASKS
static void mz_ss_switch(void); /* wasm_tasks.c: tasks are continuations */
#endif

#ifdef MZ_THREADS
/* A suspended context: a saved stack pointer (the assembly routine), a fiber (Windows) or a
 * `ucontext_t`. */
#if defined(MZ_ASMCTX) || defined(MZ_WIN)
typedef void *MzRawCtx;
#else
typedef ucontext_t MzRawCtx;
#endif
#ifdef MZ_ASAN
/* AddressSanitizer is told of every switch and of the stack it goes to. Without that, the frames a
 * caught panic leaves by `longjmp` stay poisoned on a task's stack (it clears them within the
 * stack it knows, the thread's), and later frames there are reported as overflows. */
typedef struct { MzRawCtx c; const void *lo; size_t size; void *fake; } MzCtx;
void __sanitizer_start_switch_fiber(void **fake_save, const void *lo, size_t size);
void __sanitizer_finish_switch_fiber(void *fake, const void **old_lo, size_t *old_size);
static _Thread_local MzCtx *mz_asan_from; /* the context the running one was switched from */
static __attribute__((noinline)) void mz_asan_arrive(void *fake) { __sanitizer_finish_switch_fiber(fake, &mz_asan_from->lo, &mz_asan_from->size); }
#define MZ_RAW(x) (&(x)->c)
#else
typedef MzRawCtx MzCtx;
#define MZ_RAW(x) (x)
#endif
static void mz_task_main(int id);
static void mz_w0_main(void);
/* Where a new context starts: task `id`, or worker 0's scheduler for -1. */
static void mz_ctx_entry(intptr_t id) {
#ifdef MZ_ASAN
    mz_asan_arrive(NULL);
#endif
    if (id < 0) mz_w0_main();
    else mz_task_main((int)id);
}
#ifdef MZ_WIN
/* A fiber has its own stack, with the guard pages Windows grows it by, and switching to it
 * switches what the thread knows of its stack. */
static void CALLBACK mz_fiber_entry(void *id) {
    mz_win_stack_reserve();
    mz_ctx_entry((intptr_t)id);
}
#elif !defined(MZ_ASMCTX)
static void mz_ctx_entry_uc(int id) { mz_ctx_entry(id); }
#endif
/* Make `*c` a context that runs `mz_ctx_entry(id)` on `stack`; it never returns. */
static void mz_ctx_make(MzCtx *c, char *stack, size_t size, int id) {
#ifdef MZ_ASMCTX
    *MZ_RAW(c) = mz_ctx_init(stack, size, mz_ctx_entry, id);
#elif defined(MZ_WIN)
    /* `stack` is where the fiber is kept, to delete it with (mz_stack_free) */
    void *f = CreateFiberEx(0, size, FIBER_FLAG_FLOAT_SWITCH, mz_fiber_entry, (void *)(intptr_t)id);
    if (!f) { fflush(stdout); fputs("error: cannot make the stack of a task\n", stderr); exit(2); }
    *(void **)stack = *MZ_RAW(c) = f;
#else
    ucontext_t *u = MZ_RAW(c);
    getcontext(u);
    u->uc_stack.ss_sp = stack;
    u->uc_stack.ss_size = size;
    u->uc_link = NULL;
    makecontext(u, (void (*)(void))mz_ctx_entry_uc, 1, id);
#endif
#ifdef MZ_ASAN
    c->lo = stack; c->size = size; c->fake = NULL;
#endif
}
/* Save the running context in `*save` and resume `*load`. */
static void mz_ctx_swap(MzCtx *save, MzCtx *load) {
#ifdef MZ_ASAN
    mz_asan_from = save;
    __sanitizer_start_switch_fiber(&save->fake, load->lo, load->size);
#endif
#ifdef MZ_ASMCTX
    mz_ctx_swap_v1(MZ_RAW(save), *MZ_RAW(load));
#elif defined(MZ_WIN)
    if (!IsThreadAFiber()) ConvertThreadToFiberEx(NULL, FIBER_FLAG_FLOAT_SWITCH);
    *MZ_RAW(save) = GetCurrentFiber();
    SwitchToFiber(*MZ_RAW(load));
#else
    swapcontext(MZ_RAW(save), MZ_RAW(load));
#endif
#ifdef MZ_ASAN
    mz_asan_arrive(save->fake);
#endif
}
#endif

#define MZ_TASK_KEY ((int64_t)1 << 40)
#define MZ_ACTOR_KEY ((int64_t)1 << 41)
#ifndef MZ_TASK_STACK
#define MZ_TASK_STACK ((size_t)64 << 20)
#endif
static const char MZ_CANCELLED[] = "task cancelled: another task of its scope failed";
static const char MZ_STOPPED[] = "task cancelled: its scope was cancelled";

typedef struct MzTask {
    int id;
    int refs; /* the scope's list, and the `Task` value until its last copy drops */
    char *name;
    int waiting, done, has_result;
    int cancelled; /* 1 because a sibling failed, 2 by `s.cancel()` */
    int isolated;
    char *what;
    int64_t *keys;
    int nkeys;
    int64_t until; /* monotonic ns, or -1 */
    int64_t limit; /* the wait ends here at the latest, by the scopes' deadline, or -1 */
    /* deterministic schedule: asleep until `until`, woken in the order of `(vd, seq)` */
    int sleeping;
    int64_t vd, seq;
    int io_fd;     /* the descriptor it waits for, or -1 */
    short io_events;
    uint64_t io_gen; /* tells one wait from the next */
    struct MzTask *io_next; /* epoll: the next task waiting for the same descriptor */
    V fn, result;
    V *held; /* what a task cancelled before it started drops (mz_unstarted) */
    char *panic; /* rendered panic text; of an isolated task only one that is not contained */
    MzRegion *reg, *cur; /* its region; the running one while the task is switched out */
    const char *site;
#ifdef MZ_THREADS
    MzCtx ctx; /* while the task is switched out */
#endif
    char *stack;
    MzCatch *catch_top;
    MzDS ds;
    int64_t depth;
    const MzFrame *frames;
    int hdepth;
    int64_t *turns;
    int64_t nturns;
    /* parallel schedule: started by worker `worker` (-1 before), lock depth while parked */
    int started, worker, lockn;
    /* parallel schedule: the helper thread it is on ("calls that block", below), or NULL, and
     * whether it waits there */
    struct MzHelper *helper;
    int hwait;
    char *cb_panic;
    int unstarted; /* parallel schedule: `cancelled` when a worker took it, which decides whether it runs */
    void *fiber;
    int cont; /* wasm: its continuation + 1 (wasm_tasks.c) */
    struct MzScope *scope;
    /* every wait ends at this scope deadline (monotonic ns, or -1), which is `end_ms` long: the
     * earliest of the scopes around the running code */
    int64_t end, end_ms;
    struct MzScope *in; /* the innermost of those scopes */
    int nscope; /* how many of them this task opened itself */
    int cut;    /* one of its own scopes failed: the depth (from 1) of the outermost, or 0 */
    int late;   /* cancelled when its deadline had passed, which is then what it reports */
    int over;   /* isolated: it ended by the deadline of a scope around it */
} MzTask;
static void mz_fail_siblings(MzTask *t);
static void mz_dur_text(MzSB *b, int64_t ms);

typedef struct { int *a; int head, len, cap; } MzRing;
static void mz_ring_grow(MzRing *r) {
    if (r->len < r->cap) return;
    int nc = r->cap ? r->cap * 2 : 16;
    int *q = mz_galloc((size_t)nc * sizeof *q);
    for (int i = 0; i < r->len; i++) q[i] = r->a[(r->head + i) % r->cap];
    free(r->a); r->a = q; r->cap = nc; r->head = 0;
}
static void mz_ring_back(MzRing *r, int i) { mz_ring_grow(r); r->a[(r->head + r->len++) % r->cap] = i; }
static void mz_ring_front(MzRing *r, int i) { mz_ring_grow(r); r->head = (r->head + r->cap - 1) % r->cap; r->a[r->head] = i; r->len++; }
static int mz_ring_pop(MzRing *r) { int i = r->a[r->head]; r->head = (r->head + 1) % r->cap; r->len--; return i; }

static MzTask **mz_tk; /* the tasks that still matter to someone, by id */
static int mz_ntk, mz_captk, mz_next_task;
static _Thread_local int mz_run_id;
static MzRing mz_rq;
static char *mz_deadlock;
static int64_t mz_next_chan = 1, mz_next_actor = 1;
static _Thread_local int mz_hdepth;
static int mz_sched_ready;
static int mz_par = -1; /* -1 until the first scope or channel; then 0 deterministic, 1 parallel */
static int mz_ntimed;   /* waiting tasks with a deadline */
static int mz_nlimit;   /* waiting tasks under a scope deadline, */
static int64_t mz_limit_min; /* and a time no later than the first of those */
static int mz_nio;      /* waiting tasks with a descriptor */
#ifdef MZ_EPOLL
static MzTask **mz_fdw; /* by descriptor: the tasks that wait for it */
static int mz_fdcap;
#endif

/* ---------- the parallel schedule's lock and workers ---------- */
#ifdef MZ_THREADS
static pthread_mutex_t mz_lk = PTHREAD_MUTEX_INITIALIZER;
static _Thread_local int mz_lockn;
static void mz_lock(void) { if (mz_par > 0 && mz_lockn++ == 0) pthread_mutex_lock(&mz_lk); }
static void mz_unlock(void) { if (mz_par > 0 && --mz_lockn == 0) pthread_mutex_unlock(&mz_lk); }
/* A panic leaves every locked region: catchers are only set where the lock is not held. */
static void mz_unlock_all(void) { if (mz_lockn) { mz_lockn = 0; pthread_mutex_unlock(&mz_lk); } }
typedef struct MzWorker {
    int id, sleeping; /* idle: on `cv`, or in `poll` if it is `mz_poller` */
    int yielded;
    int live;       /* tasks started here and not finished; only this worker's thread uses it */
    struct MzTask *leaving; /* the task that switched out to go to a helper thread */
    pthread_cond_t cv;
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
/* A thread that runs one call that may block ("calls that block", below). */
typedef struct MzHelper {
    MzCtx ctx;
    void *fiber;
    pthread_cond_t cv; /* for a task that waits while it is here */
} MzHelper;
static int mz_naway;  /* tasks on a helper, or queued for one */
static int mz_nstuck; /* workers in a call that may block (atomic) */
/* At most one idle worker waits in `poll` for the descriptors; a byte in the pipe ends its wait. */
static MzWorker *mz_poller;
static int mz_kicked, mz_wpipe[2] = {-1, -1};
static int64_t mz_poll_until; /* when the poller wakes by itself, or -1 */
static void mz_kick(void) {
    if (!mz_poller || mz_kicked) return;
    mz_kicked = 1;
#ifdef MZ_IOWAIT
    ssize_t k = mz_sys_write(mz_wpipe[1], "", 1);
    (void)k;
#endif
}
static void mz_worker_wake(MzWorker *w) {
    if (!w->sleeping) return;
    w->sleeping = 0;
    if (w == mz_poller) mz_kick(); else pthread_cond_signal(&w->cv);
}
/* Wake one idle worker, leaving the poller to its descriptors if another can go. */
static void mz_wake_one(void) {
    for (int k = 0; k < mz_nwk; k++)
        if (mz_wk[k]->sleeping && mz_wk[k] != mz_poller) { mz_worker_wake(mz_wk[k]); return; }
    if (mz_poller) mz_worker_wake(mz_poller);
}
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
static char *mz_dupstr(const char *s) { size_t n = strlen(s) + 1; char *p = mz_galloc(n); memcpy(p, s, n); return p; }
static char *mz_fmt(const char *fmt, ...) {
    va_list ap; va_start(ap, fmt);
    int n = vsnprintf(NULL, 0, fmt, ap);
    va_end(ap);
    char *p = mz_galloc((size_t)n + 1);
    va_start(ap, fmt); vsnprintf(p, (size_t)n + 1, fmt, ap); va_end(ap);
    return p;
}
/* Where the location starts in a rendered panic, after its message; or in a rendered site. */
static const char *mz_loc_at(const char *text) {
    const char *p = strncmp(text, "  --> ", 6) ? strstr(text, "\n  --> ") : text;
    return p && *p == '\n' ? p + 1 : p;
}
/* `f.mz:3:7` from a rendered site (`  --> f.mz:3:7\n...`) or panic. */
static char *mz_loc(const char *site) {
    const char *p = mz_loc_at(site);
    if (!p) return mz_dupstr("");
    p += 6;
    const char *e = strchr(p, '\n');
    size_t n = e ? (size_t)(e - p) : strlen(p);
    char *s = mz_galloc(n + 1); memcpy(s, p, n); s[n] = 0;
    return s;
}
/* The message of a rendered panic. */
static char *mz_panic_msg(const char *text) {
    const char *p = text;
    if (!strncmp(p, "panic: ", 7)) p += 7;
    const char *l = mz_loc_at(p), *e = l && l > p ? l - 1 : strchr(p, '\n');
    size_t n = e ? (size_t)(e - p) : strlen(p);
    char *s = mz_galloc(n + 1); memcpy(s, p, n); s[n] = 0;
    return s;
}
/* A text builder outside any region, for texts another task may free. */
static void sb_ginit(MzSB *b) { b->cap = 32; b->n = 0; b->p = mz_galloc(32); }
/* Panic with a message this frees. */
static MZ_NORET void mz_panic_own(const char *site, char *msg) {
    MzSB b; sb_ginit(&b);
    sb_puts(&b, "panic: "); sb_puts(&b, msg); sb_ch(&b, '\n'); sb_puts(&b, site);
    free(msg);
    mz_die(&b);
}
static MZ_NORET void mz_rethrow(const char *text) {
    MzSB b; sb_ginit(&b); sb_puts(&b, text);
    mz_die(&b);
}
/* A failed blocking operation as a panic: the first line is the message, the rest are notes. */
static MZ_NORET void mz_block_panic(const char *msg, const char *site) {
    MzSB b; sb_ginit(&b);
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

/* The C stack of a task. */
#ifdef MZ_WIN
/* On Windows the fiber has the stack, and this holds the fiber (mz_ctx_make). */
static char *mz_stack_new(void) { char *p = mz_galloc(sizeof(void *)); memset(p, 0, sizeof(void *)); return p; }
static void mz_stack_free(char *p) {
    if (p && *(void **)p) DeleteFiber(*(void **)p);
    free(p);
}
#else
static char *mz_stack_new(void) { return mz_galloc(MZ_TASK_STACK); }
static void mz_stack_free(char *p) { free(p); }
#endif

/* `v` and its buffers leave the running region's list (an object made elsewhere is on none). */
static void mz_detach1(void *p) { if (MZ_TRACKED(p)) mz_unlink(MZ_BLK(p)); }
static void mz_detach(V v) {
    v.t &= 255;
    mz_detach1(v.u.o);
    switch (v.t) {
    case T_LIST: case T_TUPLE: case T_ARGS: if (VEC(v)->cap >= 0) mz_detach1(VEC(v)->a); break;
    case T_MAP: mz_detach1(MAP(v)->t); for (int64_t i = 0; i < MAP(v)->nl; i++) mz_detach1(MAP(v)->t[i].l); break;
    case T_BYTES: mz_detach1(BYT(v)->p); break;
    default: break;
    }
}
static void mz_share(V v);
/* `c` is a child of an object that was just shared: the reference is that object's from now on. */
static void mz_share_child(V c) { mz_share(c); mz_give(c); }
/* Mark `v` and everything it reaches as shared, before it crosses to another task. Only the task
 * that owns an unshared object can reach it, so the plain writes here race with nothing; an
 * object already shared has shared children. */
static void mz_share(V v) {
    if (!ISHEAP(v)) return;
    v.t &= 255;
    MzObj *o = v.u.o;
    int64_t rc = MZ_RC_LOAD(o);
    if (rc < 0 || rc >= MZ_SHARED) return;
    o->rc = rc + MZ_SHARED;
    if (mz_reg) { mz_detach(v); mz_led(v, rc); }
    switch (v.t) {
    case T_LIST: case T_TUPLE: case T_ARGS: for (int64_t i = 0; i < VEC(v)->len; i++) mz_share_child(VEC(v)->a[i]); break;
    case T_MAP: { MzCur c = mz_cur(MAP(v)); V *k, *x; while (mz_step(&c, &k, &x)) { mz_share_child(*k); mz_share_child(*x); } break; }
    case T_REC: case T_VAR: for (int i = 0; i < AGG(v)->d->n; i++) mz_share_child(AGG(v)->f[i]); break;
    case T_DYN: mz_share_child(DYN(v)->v); break;
    case T_FUNC: for (int i = 0; i < ((MzFn *)o)->n; i++) mz_share_child(((MzFn *)o)->env[i]); break;
    default: break;
    }
}
/* Prepare `v` to cross to another task (in both schedules: a region needs to know). */
static void mz_cross(V v) { mz_share(v); }

/* ---------- constants ----------
 * A constant is evaluated at its first use and kept in a static `V`. `state` is 0 before that, 2
 * once the value may be read. Two tasks may both evaluate it: the first to finish keeps its value
 * for all, the other uses its own once. Nobody waits, so an initializer can do anything. */
static void mz_freeze(V v) { /* uncounted from now on, as a literal is */
    if (!ISHEAP(v)) return;
    v.t &= 255;
    MzObj *o = v.u.o;
    int64_t rc = MZ_RC_LOAD(o);
    if (rc < 0) return;
    /* The first use may be in a contained task: what the constant holds must outlive its region. */
    if (rc >= MZ_SHARED) { mz_give(v); return; }
    if (mz_reg) mz_detach(v);
    o->rc = -1;
    switch (v.t) {
    case T_LIST: case T_TUPLE: for (int64_t i = 0; i < VEC(v)->len; i++) mz_freeze(VEC(v)->a[i]); break;
    case T_MAP: { MzCur c = mz_cur(MAP(v)); V *k, *x; while (mz_step(&c, &k, &x)) { mz_freeze(*k); mz_freeze(*x); } break; }
    case T_REC: case T_VAR: for (int i = 0; i < AGG(v)->d->n; i++) mz_freeze(AGG(v)->f[i]); break;
    case T_DYN: mz_freeze(DYN(v)->v); break;
    case T_FUNC: for (int i = 0; i < ((MzFn *)o)->n; i++) mz_freeze(((MzFn *)o)->env[i]); break;
    default: break;
    }
}
static inline int mz_const_ready(int *state) { return __atomic_load_n(state, __ATOMIC_ACQUIRE) == 2; }
static V mz_const_keep(V *c, int *state, V v) {
    int none = 0;
    if (!__atomic_compare_exchange_n(state, &none, 1, 0, __ATOMIC_ACQ_REL, __ATOMIC_RELAXED)) return v;
    mz_freeze(v);
    *c = v;
    __atomic_store_n(state, 2, __ATOMIC_RELEASE);
    return mz_dup(v);
}

/* The task `id`, or NULL once it is forgotten. */
static MzTask *mz_task(int id) {
    int lo = 0, hi = mz_ntk;
    while (lo < hi) {
        int mid = lo + (hi - lo) / 2;
        if (mz_tk[mid]->id < id) lo = mid + 1; else hi = mid;
    }
    return lo < mz_ntk && mz_tk[lo]->id == id ? mz_tk[lo] : NULL;
}
static MzTask *mz_task_new(char *name) {
    if (mz_ntk == mz_captk) {
        mz_captk = mz_captk ? mz_captk * 2 : 16;
        mz_tk = mz_grealloc(mz_tk, (size_t)mz_captk * sizeof *mz_tk);
    }
    MzTask *t = mz_galloc(sizeof *t);
    memset(t, 0, sizeof *t);
    t->id = mz_next_task++; t->name = name; t->until = -1; t->limit = -1; t->end = -1; t->io_fd = -1; t->fn = MZ_UNIT; t->result = MZ_UNIT; t->worker = -1;
    mz_tk[mz_ntk++] = t;
    return t;
}
/* Forget `t` once it has finished, left its stack and nobody refers to it (the lock is held). */
static void mz_task_reap(MzTask *t) {
    if (t->refs || !t->done || (mz_par > 0 && t->stack)) return;
    int i = 0, hi = mz_ntk;
    while (i < hi) { int mid = i + (hi - i) / 2; if (mz_tk[mid]->id < t->id) i = mid + 1; else hi = mid; }
    memmove(mz_tk + i, mz_tk + i + 1, (size_t)(mz_ntk - i - 1) * sizeof *mz_tk);
    mz_ntk--;
    mz_drop_own(t->result);
    free(t->name); free(t->panic); free(t->turns); free(t->held); mz_stack_free(t->stack); free(t);
}
static void mz_task_unref(MzTask *t) { t->refs--; mz_task_reap(t); }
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

/* Make waiting task `i` runnable again. */
static void mz_ready(int i) {
#ifdef MZ_THREADS
    if (mz_par > 0) {
        MzTask *t = mz_task(i);
        /* it runs from now on, not from when its thread wakes: nobody may see a deadlock between */
        if (t->hwait) { t->hwait = 0; mz_naway++; pthread_cond_signal(&t->helper->cv); return; }
        MzWorker *w = mz_wk[t->worker];
        mz_ring_back(&w->rq, i);
        mz_nready++;
        mz_worker_wake(w);
        return;
    }
#endif
    mz_ring_back(&mz_rq, i);
}
static void mz_switch(int to) {
    int me = mz_run_id;
    if (to == me) return;
    MzTask *a = mz_task(me), *b = mz_task(to);
    a->catch_top = mz_catch_top; a->depth = mz_depth; a->frames = mz_frames; a->hdepth = mz_hdepth; a->ds = mz_ds; a->cur = mz_reg;
    mz_run_id = to;
    mz_catch_top = b->catch_top; mz_depth = b->depth; mz_frames = b->frames; mz_hdepth = b->hdepth; mz_ds = b->ds; mz_reg = b->cur;
#ifdef MZ_THREADS
    mz_ctx_swap(&a->ctx, &b->ctx);
#elif defined(MZ_WASM_TASKS)
    mz_ss_switch();
#endif
}
static void mz_clear_wait(MzTask *t) {
    if (t->waiting && t->until >= 0) mz_ntimed--;
    if (t->waiting && t->limit >= 0) mz_nlimit--;
    if (t->waiting && t->io_fd >= 0) {
        mz_nio--;
#ifdef MZ_EPOLL
        MzTask **p = &mz_fdw[t->io_fd];
        while (*p != t) p = &(*p)->io_next;
        *p = t->io_next;
#endif
    }
    t->io_fd = -1;
    t->waiting = 0; free(t->what); t->what = NULL; free(t->keys); t->keys = NULL; t->nkeys = 0; t->until = -1; t->limit = -1;
}
static void mz_wake(int64_t key) {
    for (int i = 0; i < mz_ntk; i++) {
        MzTask *t = mz_tk[i];
        if (!t->waiting) continue;
        for (int k = 0; k < t->nkeys; k++)
            if (t->keys[k] == key) { mz_clear_wait(t); mz_ready(t->id); break; }
    }
}
/* The report of a deadline of `ms`, good until this thread's next one. */
static const char *mz_over_text(int64_t ms) {
    static _Thread_local char over[64];
    MzSB m; sb_ginit(&m); sb_puts(&m, "scope deadline of "); mz_dur_text(&m, ms); sb_puts(&m, " exceeded");
    snprintf(over, sizeof over, "%s", sb_cstr(&m));
    free(m.p);
    return over;
}
static int mz_over(const MzTask *t) { return t->end >= 0 && mz_now_ns() >= t->end; }
/* Why `t` is cancelled: 1 because a task failed next to it or in a scope of its own, 2 by
 * `s.cancel()`, or 0. */
static int mz_why(const MzTask *t) { return t->cancelled ? t->cancelled : t->cut ? 1 : 0; }
static const char *mz_outcome(int me) {
    if (mz_deadlock) return mz_deadlock;
    MzTask *t = mz_task(me);
    int c = mz_why(t);
    if (c && t->late && mz_over(t)) return mz_over_text(t->end_ms);
    if (c) return c == 1 ? MZ_CANCELLED : MZ_STOPPED;
    return NULL;
}
/* The same for a task that is about to wait: it does not when its deadline has passed. */
static const char *mz_wait_outcome(int me) {
    const char *e = mz_outcome(me);
    MzTask *t = mz_task(me);
    return !e && mz_over(t) ? mz_over_text(t->end_ms) : e;
}
/* Sleeping tasks are woken in the order of the logical times they asked for (`vd`, then `seq`),
 * one at a time, so that the order in which they run does not depend on the speed of the machine.
 * `mz_slept` is the time of the last one woken, `mz_woken` one that has not run yet, or -1. */
static int64_t mz_slept, mz_sleep_seq;
static int mz_woken = -1;
static MzTask *mz_first_sleeper(void) {
    MzTask *s = NULL;
    for (int i = 0; i < mz_ntk; i++) {
        MzTask *t = mz_tk[i];
        if (t->sleeping && t->waiting && (!s || t->vd < s->vd || (t->vd == s->vd && t->seq < s->seq))) s = t;
    }
    return s;
}
/* Wake the tasks whose time has come, first those with a timeout or a deadline, by id. */
static void mz_expire(int64_t now) {
    int limits = mz_nlimit && mz_limit_min <= now;
    if (limits) mz_limit_min = INT64_MAX;
    for (int i = 0; i < mz_ntk && (mz_ntimed || limits); i++) {
        MzTask *t = mz_tk[i];
        if (!t->waiting) continue;
        if ((!t->sleeping && t->until >= 0 && t->until <= now) || (t->limit >= 0 && t->limit <= now)) { mz_clear_wait(t); mz_ready(t->id); }
        else if (limits && t->limit >= 0 && t->limit < mz_limit_min) mz_limit_min = t->limit;
    }
    if (mz_sleep_seq && mz_woken < 0) {
        MzTask *s = mz_first_sleeper();
        if (s && s->until <= now) {
            mz_slept = s->vd;
            mz_woken = s->id;
            mz_clear_wait(s);
            mz_ready(s->id);
        }
    }
}
static int64_t mz_earliest(void) {
    int64_t u = -1;
    if (mz_sleep_seq && mz_woken < 0) {
        MzTask *s = mz_first_sleeper();
        if (s) u = s->until;
    }
    for (int i = 0; i < mz_ntk && mz_ntimed; i++)
        if (!mz_tk[i]->sleeping && mz_tk[i]->waiting && mz_tk[i]->until >= 0 && (u < 0 || mz_tk[i]->until < u)) u = mz_tk[i]->until;
    if (mz_nlimit && (u < 0 || mz_limit_min < u)) u = mz_limit_min;
    return u;
}
/* Nothing can run and nothing waits for a timeout (the deadline of a scope is none: it would only
 * replace the report, later): wake every waiting task with the deadlock report. Returns 0 when no
 * task waits. */
static int mz_deadlock_wake(void) {
    int any = 0;
    MzSB b; sb_ginit(&b); sb_puts(&b, "deadlock: every task is blocked");
    for (int i = 0; i < mz_ntk; i++)
        if (mz_tk[i]->waiting) { any = 1; sb_ch(&b, '\n'); sb_puts(&b, mz_tk[i]->name); sb_puts(&b, " waits to "); sb_puts(&b, mz_tk[i]->what); }
    if (!any) { free(b.p); return 0; }
    if (!mz_deadlock) mz_deadlock = sb_cstr(&b); else free(b.p);
    for (int i = 0; i < mz_ntk; i++)
        if (mz_tk[i]->waiting) { mz_clear_wait(mz_tk[i]); mz_ready(mz_tk[i]->id); }
    return 1;
}

/* ---------- waiting for descriptors ----------
 * The same order as the interpreter's scheduler (`sched.rs`): when nothing can run, the thread
 * sleeps in `poll` until a descriptor is ready or the earliest deadline; while other tasks run,
 * readiness is checked once the tasks that were ready at the last check have had their turn, and
 * no more often than a pause that grows with the number of descriptors, so `poll` stays a small
 * part of the time. The lock is held. */
#ifdef MZ_IOWAIT
static uint64_t mz_io_gen;
static int mz_io_round;
static int64_t mz_io_last;
static int mz_io_due(int64_t now) {
    if (mz_io_round > 0) { mz_io_round--; return 0; }
#ifdef MZ_EPOLL
    return now - mz_io_last >= 20000;
#else
    return now - mz_io_last >= 20000 + 1000 * (int64_t)mz_nio;
#endif
}
static int mz_io_timeout(int64_t until) {
    if (until < 0) return -1;
    int64_t d = until - mz_now_ns();
    if (d <= 0) return 0;
    d = (d - 1) / 1000000 + 1;
    return d > 1000000000 ? 1000000000 : (int)d;
}
/* A wait that may sleep releases the parallel schedule's lock. */
static void mz_io_release(int ms) {
#ifdef MZ_THREADS
    if (mz_par > 0 && ms) pthread_mutex_unlock(&mz_lk);
#else
    (void)ms;
#endif
}
static void mz_io_acquire(int ms) {
#ifdef MZ_THREADS
    if (mz_par > 0 && ms) pthread_mutex_lock(&mz_lk);
#else
    (void)ms;
#endif
}
static void mz_io_checked(void) {
#ifdef MZ_THREADS
    mz_io_round = mz_par > 0 ? mz_nready : mz_rq.len;
#else
    mz_io_round = mz_rq.len;
#endif
    mz_io_last = mz_now_ns();
}

#ifdef MZ_EPOLL
/* Every descriptor in the set is armed for one event (`EPOLLONESHOT`) covering what its waiting
 * tasks want; a wait that ends otherwise leaves it armed, and the event then finds nobody. The
 * wake-up pipe stays armed. */
static int mz_ep = -1;
static int mz_ep_fd(void) {
    if (mz_ep < 0) {
        mz_ep = epoll_create1(EPOLL_CLOEXEC);
        if (mz_ep < 0) { fflush(stdout); fputs("error: cannot make the scheduler's epoll set\n", stderr); exit(2); }
    }
    return mz_ep;
}
/* 0 if the descriptor cannot be waited for (a file, or it is closed). */
static int mz_ep_arm(int fd) {
    struct epoll_event e = {EPOLLONESHOT, {0}};
    for (MzTask *t = mz_fdw[fd]; t; t = t->io_next) e.events |= t->io_events & POLLIN ? EPOLLIN : EPOLLOUT;
    e.data.fd = fd;
    int ep = mz_ep_fd();
    return !epoll_ctl(ep, EPOLL_CTL_MOD, fd, &e) || (errno == ENOENT && !epoll_ctl(ep, EPOLL_CTL_ADD, fd, &e));
}
static void mz_io_watch(MzTask *t) {
    int fd = t->io_fd;
    if (fd >= mz_fdcap) {
        int nc = mz_fdcap ? mz_fdcap : 64;
        while (nc <= fd) nc *= 2;
        mz_fdw = mz_grealloc(mz_fdw, sizeof *mz_fdw * (size_t)nc);
        memset(mz_fdw + mz_fdcap, 0, sizeof *mz_fdw * (size_t)(nc - mz_fdcap));
        mz_fdcap = nc;
    }
    t->io_next = mz_fdw[fd];
    mz_fdw[fd] = t;
    if (!mz_ep_arm(fd)) { mz_clear_wait(t); mz_ready(t->id); }
}
static int mz_by_id(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
/* Wait until `until` (-1: for ever; 0: not at all) for a descriptor. */
static void mz_io_poll(int64_t until) {
    struct epoll_event ev[64];
    int ms = mz_io_timeout(until), ep = mz_ep_fd();
    mz_io_release(ms);
    int r = epoll_wait(ep, ev, 64, ms);
    mz_io_acquire(ms);
    /* the tasks that can go on, in the order of the interpreter's scheduler: by task */
    int *who = NULL, n = 0, cap = 0;
    for (int i = 0; i < r; i++) {
        int fd = ev[i].data.fd;
        if (fd < 0 || fd >= mz_fdcap) continue;
        uint32_t got = ev[i].events;
        for (MzTask *t = mz_fdw[fd]; t; t = t->io_next) {
            if (!(got & (EPOLLERR | EPOLLHUP)) && !(got & (t->io_events & POLLIN ? EPOLLIN : EPOLLOUT))) continue;
            if (n == cap) { cap = cap ? cap * 2 : 16; who = mz_grealloc(who, sizeof *who * (size_t)cap); }
            who[n++] = t->id;
        }
    }
    if (n > 1) qsort(who, (size_t)n, sizeof *who, mz_by_id);
    for (int i = 0; i < n; i++) { MzTask *t = mz_task(who[i]); mz_clear_wait(t); mz_ready(t->id); }
    free(who);
    /* what still has waiting tasks is armed again */
    for (int i = 0; i < r; i++) {
        int fd = ev[i].data.fd;
        if (fd >= 0 && fd < mz_fdcap && mz_fdw[fd]) mz_ep_arm(fd);
    }
    mz_io_checked();
}
#else
static struct pollfd *mz_pfd;
typedef struct { int id; uint64_t gen; } MzWho;
static MzWho *mz_pwho;
static int mz_pcap;
/* `poll`'s list: the wake-up pipe (parallel schedule), then one entry per waiting task. */
static int mz_io_gather(void) {
    if (mz_nio + 1 > mz_pcap) {
        mz_pcap = (mz_nio + 1) * 2;
        mz_pfd = mz_grealloc(mz_pfd, sizeof *mz_pfd * (size_t)mz_pcap);
        mz_pwho = mz_grealloc(mz_pwho, sizeof *mz_pwho * (size_t)mz_pcap);
    }
    int n = 0;
#ifdef MZ_THREADS
    if (mz_par > 0) { mz_pfd[0] = (struct pollfd){mz_wpipe[0], POLLIN, 0}; mz_pwho[0].id = -1; n = 1; }
#endif
    for (int i = 0; i < mz_ntk; i++) {
        MzTask *t = mz_tk[i];
        if (!t->waiting || t->io_fd < 0) continue;
        mz_pfd[n] = (struct pollfd){t->io_fd, t->io_events, 0};
        mz_pwho[n].id = t->id; mz_pwho[n].gen = t->io_gen;
        n++;
    }
    return n;
}
static void mz_io_watch(MzTask *t) {
    (void)t;
#ifdef MZ_THREADS
    mz_kick(); /* the list of a `poll` under way lacks this descriptor */
#endif
}
/* Wait until `until` (-1: for ever; 0: not at all) for a descriptor. */
static void mz_io_poll(int64_t until) {
    int n = mz_io_gather();
    int ms = mz_io_timeout(until);
    mz_io_release(ms);
    int r = mz_sys_poll(mz_pfd, (nfds_t)n, ms);
    mz_io_acquire(ms);
    for (int i = 0; i < n && r > 0; i++) {
        if (!mz_pfd[i].revents || mz_pwho[i].id < 0) continue;
        MzTask *t = mz_task(mz_pwho[i].id);
        /* unless its wait ended while the lock was released */
        if (t && t->waiting && t->io_gen == mz_pwho[i].gen) { mz_clear_wait(t); mz_ready(t->id); }
    }
    mz_io_checked();
}
#endif
#endif
/* `fd` is about to be closed, or to change owners: the tasks waiting for it run again and see
 * that (the lock is held). */
static void mz_io_forget(int fd) {
    for (int i = 0; i < mz_ntk && mz_nio; i++)
        if (mz_tk[i]->waiting && mz_tk[i]->io_fd == fd) { mz_clear_wait(mz_tk[i]); mz_ready(mz_tk[i]->id); }
#ifdef MZ_EPOLL
    if (mz_ep >= 0) epoll_ctl(mz_ep, EPOLL_CTL_DEL, fd, NULL);
#elif defined(MZ_THREADS)
    /* a `poll` under way keeps a closed socket open until it returns */
    mz_kick();
#endif
}

#ifdef MZ_THREADS
/* Wait for `cv` until the monotonic time `u`, or for ever if it is -1. The lock is held. */
static void mz_cv_wait(pthread_cond_t *cv, int64_t u) {
    if (u < 0) { pthread_cond_wait(cv, &mz_lk); return; }
    struct timespec ts = {(time_t)(u / 1000000000), (long)(u % 1000000000)};
#ifdef __APPLE__
    /* No condition variable on the monotonic clock there: wait for the time that is left. */
    int64_t left = u - mz_now_ns();
    if (left < 0) left = 0;
    ts.tv_sec = (time_t)(left / 1000000000);
    ts.tv_nsec = (long)(left % 1000000000);
    pthread_cond_timedwait_relative_np(cv, &mz_lk, &ts);
#else
    pthread_cond_timedwait(cv, &mz_lk, &ts);
#endif
}
static void mz_cv_init(pthread_cond_t *cv) {
    pthread_condattr_t ca;
    pthread_condattr_init(&ca);
#ifndef __APPLE__
    pthread_condattr_setclock(&ca, CLOCK_MONOTONIC);
#endif
    pthread_cond_init(cv, &ca);
    pthread_condattr_destroy(&ca);
}

/* ---------- calls that block (parallel schedule) ----------
 * A call that may block in the kernel (opening a pipe, a read from a slow disk, `fsync`, a name
 * lookup, a write to a full pipe, a `@blocking` foreign function) must stop its own task only. The
 * other tasks that were started on its worker cannot move to another one, so the call moves: its
 * task switches out, a helper thread takes over its stack, makes the call, and switches back, and
 * the task goes on on its worker.
 *
 * That costs two thread switches. The worker makes the call itself when nobody can miss it: no other
 * task was started on it, and at most half of the workers do so at a time (or no other task exists).
 *
 * Helpers are started when none is idle, up to MZ_HELPERS, and end after ten idle seconds; when all
 * are taken, further calls wait for one. While a task is on a helper it is in no queue and does not
 * wait, so nothing wakes or resumes it, and it counts as running where a deadlock is looked for.
 *
 * The code between the switches is on another thread: it must not use the address of a
 * thread-local variable (`errno` too) that was taken before. So it is called through a pointer
 * (`mz_far`), and what switches is never inlined. */
#ifndef MZ_HELPERS
#define MZ_HELPERS 512
#endif
#define MZ_FAR __attribute__((noinline))
static int mz_nhelp, mz_nhidle, mz_flushing;
static pthread_cond_t mz_help_cv;
static MzRing mz_aq; /* tasks for a helper, or -1: write what is printed */
static MZ_FAR void mz_task_save(MzTask *t) {
    t->catch_top = mz_catch_top; t->depth = mz_depth; t->frames = mz_frames; t->hdepth = mz_hdepth; t->ds = mz_ds; t->cur = mz_reg; t->cb_panic = mz_cb_panic;
    mz_cb_panic = NULL;
}
static MZ_FAR void mz_task_load(MzTask *t) {
    mz_catch_top = t->catch_top; mz_depth = t->depth; mz_frames = t->frames; mz_hdepth = t->hdepth; mz_ds = t->ds; mz_reg = t->cur; mz_cb_panic = t->cb_panic;
    mz_run_id = t->id;
}
/* Leave this thread for `to`; returns on the thread that resumes the task. */
static MZ_FAR void mz_hop(MzTask *t, MzCtx *to, void *fiber) {
    mz_task_save(t);
    MZ_FIBER_TO(fiber);
    mz_ctx_swap(&t->ctx, to);
    mz_task_load(t);
}
static void *mz_help(void *p) {
    (void)p;
    MzHelper h;
    memset(&h, 0, sizeof h);
    h.fiber = MZ_FIBER_CUR();
    mz_cv_init(&h.cv);
    pthread_mutex_lock(&mz_lk);
    for (;;) {
        int64_t end = mz_now_ns() + (int64_t)10 * 1000000000;
        mz_nhidle++;
        while (!mz_aq.len && mz_now_ns() < end) mz_cv_wait(&mz_help_cv, end);
        mz_nhidle--;
        if (!mz_aq.len) break;
        int id = mz_ring_pop(&mz_aq);
        MzTask *t = id < 0 ? NULL : mz_task(id);
        if (t) t->helper = &h;
        pthread_mutex_unlock(&mz_lk);
        if (t) {
            MZ_FIBER_TO(t->fiber);
            mz_ctx_swap(&h.ctx, &t->ctx);
        } else mz_out_flush(0);
        pthread_mutex_lock(&mz_lk);
        if (t) { t->helper = NULL; mz_naway--; mz_ready(id); }
        /* a worker that went idle meanwhile left what it had printed to this */
        else if (mz_out_waits()) mz_ring_front(&mz_aq, -1);
        else mz_flushing = 0;
    }
    mz_nhelp--;
    pthread_mutex_unlock(&mz_lk);
    mz_pool_flush();
#ifndef MZ_WIN
    pthread_cond_destroy(&h.cv);
#endif
    return NULL;
}
/* Queue `id` for a helper; 0 if there is none and none can be started (the lock is held). */
static int mz_help_queue(int id) {
    if (mz_nhidle > mz_aq.len) pthread_cond_signal(&mz_help_cv);
    else if (mz_nhelp < MZ_HELPERS) {
        pthread_attr_t at;
        pthread_t th;
        pthread_attr_init(&at);
        pthread_attr_setstacksize(&at, (size_t)1 << 20);
        pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
        int bad = pthread_create(&th, &at, mz_help, NULL);
        pthread_attr_destroy(&at);
        if (!bad) mz_nhelp++;
        else if (!mz_nhelp) return 0;
    }
    mz_ring_back(&mz_aq, id);
    return 1;
}
static int mz_out_hand(void) {
    if (!__atomic_load_n(&mz_sched_ready, __ATOMIC_ACQUIRE) || mz_par <= 0 || mz_lockn) return 0;
    pthread_mutex_lock(&mz_lk);
    if (!mz_flushing) mz_flushing = mz_help_queue(-1);
    int handed = mz_flushing;
    pthread_mutex_unlock(&mz_lk);
    return handed;
}
/* The task that has just switched out goes to a helper; if there is none, it is resumed and makes the
 * call here (the lock is held). */
static void mz_send_away(MzWorker *w) {
    MzTask *t = w->leaving;
    w->leaving = NULL;
    if (mz_help_queue(t->id)) mz_naway++;
    else mz_ready(t->id);
}
#define MZ_STUCK ((MzTask *)1)
/* May this worker's thread block? Then it is counted in `mz_nstuck` until mz_unstick. */
static int mz_stick(void) {
    if (__atomic_add_fetch(&mz_nstuck, 1, __ATOMIC_RELAXED) * 2 <= mz_nwk) return 1;
    __atomic_sub_fetch(&mz_nstuck, 1, __ATOMIC_RELAXED);
    return 0;
}
static void mz_unstick(void) { __atomic_sub_fetch(&mz_nstuck, 1, __ATOMIC_RELAXED); }
/* Before a call that may block: moves the running task to a helper thread if others need this one.
 * Give the result to mz_go_back after the call. */
static MZ_FAR MzTask *mz_go_away(void) {
    if (!__atomic_load_n(&mz_sched_ready, __ATOMIC_ACQUIRE) || mz_par <= 0) return NULL;
    MzWorker *w = mz_w;
    if (!w || mz_lockn) return NULL; /* on a helper already, or another thread; or it must not switch */
    if (w->live == 1 && mz_stick()) return MZ_STUCK;
    pthread_mutex_lock(&mz_lk);
    MzTask *t = mz_task(mz_run_id);
    int alone = mz_ntk == 1;
    pthread_mutex_unlock(&mz_lk);
    if (alone) return NULL;
    w->leaving = t;
    mz_hop(t, &w->sched, w->fiber);
    return t->helper ? t : NULL;
}
static MZ_FAR void mz_go_back(MzTask *t) {
    if (t == MZ_STUCK) mz_unstick();
    else if (t) mz_hop(t, &t->helper->ctx, t->helper->fiber);
}
/* Run `fn(arg)`, which may block, where it stops no other task. A panic in it goes on here. */
static MZ_FAR char *mz_far_try(void (*fn)(void *), void *arg) {
    MzCatch c;
    mz_catch_push(&c);
    if (setjmp(c.jb)) return mz_caught;
    fn(arg);
    mz_catch_pop(&c);
    return NULL;
}
static void mz_far(void (*fn)(void *), void *arg) {
    MzTask *t = mz_go_away();
    if (!t) { fn(arg); return; }
    char *panic = mz_far_try(fn, arg);
    mz_go_back(t);
    if (panic) {
        MzSB b; sb_ginit(&b); sb_puts(&b, panic);
        free(panic);
        mz_die(&b);
    }
}
/* A task on a helper waits (a callback of a `@blocking` foreign function): the helper does. */
static void mz_help_wait(MzTask *t) {
    MzHelper *h = t->helper;
    int n = mz_lockn;
    mz_lockn = 0;
    t->hwait = 1;
    mz_naway--;
    if (mz_nio && !mz_poller) mz_wake_one();
    while (t->hwait) {
        if (mz_ntimed || mz_nlimit) mz_expire(mz_now_ns());
        if (!t->hwait) break;
        if (!mz_nrun && !mz_nready && !mz_naway && !mz_ntimed && !mz_nio && mz_deadlock_wake()) continue;
        mz_cv_wait(&h->cv, mz_earliest());
    }
    mz_lockn = n;
}
/* Park the running task in its worker's scheduler (parallel schedule; the lock is held, and is
 * held again on return). The task is pinned to this worker, so nothing else can resume it while
 * it is still switching out. */
static void mz_park(void) {
    int me = mz_run_id;
    MzTask *t = mz_task(me);
    MzWorker *w = mz_w;
    if (!w) { mz_help_wait(t); return; }
    t->catch_top = mz_catch_top; t->depth = mz_depth; t->frames = mz_frames; t->hdepth = mz_hdepth; t->lockn = mz_lockn; t->ds = mz_ds; t->cur = mz_reg;
    mz_lockn = 0;
    pthread_mutex_unlock(&mz_lk);
    MZ_FIBER_TO(w->fiber);
    mz_ctx_swap(&t->ctx, &w->sched);
    pthread_mutex_lock(&mz_lk);
    mz_lockn = t->lockn; mz_catch_top = t->catch_top; mz_depth = t->depth; mz_frames = t->frames; mz_hdepth = t->hdepth; mz_ds = t->ds; mz_reg = t->cur; mz_run_id = me;
}
static void mz_task_main(int id);
/* Run task `id` on worker `w` until it parks (the lock is held before and after). */
static void mz_run_task(MzWorker *w, int id) {
    MzTask *t = mz_task(id);
    if (!t->started) {
        t->started = 1; t->worker = w->id; t->unstarted = t->cancelled;
        w->live++;
        t->stack = mz_stack_new();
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
    mz_reg = NULL; /* the scheduler itself is in no region */
    if (t->done && t->stack) {
        mz_stack_free(t->stack); t->stack = NULL;
        MZ_FIBER_FREE(t->fiber); t->fiber = NULL;
        w->live--;
        mz_lockn = 1; /* dropping its result may close channels */
        mz_task_reap(t);
        mz_lockn = 0;
    }
}
/* A task cancelled before any worker started it finishes without running (the lock is held;
 * dropping its function may close channels, so the drop runs as if under `mz_lock`). */
static int mz_holds_nothing(MzTask *t);
static void mz_skip_task(int id) {
    MzTask *t = mz_task(id);
    MzSB b; sb_ginit(&b);
    sb_puts(&b, "panic: "); sb_puts(&b, t->cancelled == 1 ? MZ_CANCELLED : MZ_STOPPED); sb_ch(&b, '\n'); sb_puts(&b, t->site);
    t->panic = sb_cstr(&b);
    t->has_result = 1; t->started = 1;
    V f = t->fn; t->fn = MZ_UNIT;
    mz_lockn = 1;
    mz_drop(f);
    mz_lockn = 0;
    if (t->reg) { mz_region_end(t->reg); t->reg = NULL; }
    t->done = 1;
    mz_wake(MZ_TASK_KEY + id);
}
/* A worker's scheduler: run what is ready here, else start a new task, else sleep, one idle
 * worker in `poll` when tasks wait for descriptors. */
static void mz_wloop(MzWorker *w) {
    pthread_mutex_lock(&mz_lk);
    for (;;) {
        if (w->leaving) mz_send_away(w);
        if (mz_ntimed || mz_nlimit) mz_expire(mz_now_ns());
#ifdef MZ_IOWAIT
        if (mz_nio && !mz_poller && (w->rq.len || mz_nq.len) && mz_io_due(mz_now_ns())) mz_io_poll(0);
#endif
        int id = -1;
        if (w->rq.len && !(w->yielded && mz_nq.len)) id = mz_ring_pop(&w->rq);
        else if (mz_nq.len) id = mz_ring_pop(&mz_nq);
        w->yielded = 0;
        if (id >= 0 && !mz_task(id)->started && mz_task(id)->cancelled && mz_holds_nothing(mz_task(id))) { mz_nready--; mz_skip_task(id); continue; }
        if (id >= 0) {
            mz_nready--;
            /* this worker is busy now: another idle one takes over the descriptors */
            if (mz_nio && !mz_poller) mz_wake_one();
            mz_run_task(w, id);
            continue;
        }
        if (!mz_nrun && !mz_nready && !mz_naway && !mz_ntimed && !mz_nio && mz_deadlock_wake()) continue;
        /* what was printed is seen before a wait; writing it may block, which must not hold up this
         * worker's tasks */
        if (mz_out_waits() && !mz_flushing) {
            int stuck = !w->live && mz_stick();
            if (stuck || !mz_help_queue(-1)) {
                pthread_mutex_unlock(&mz_lk);
                mz_out_flush(0);
                pthread_mutex_lock(&mz_lk);
                if (stuck) mz_unstick();
                continue;
            }
            mz_flushing = 1;
        }
        w->sleeping = 1;
        int64_t u = mz_earliest();
#ifdef MZ_IOWAIT
        if (mz_nio && !mz_poller) {
            mz_poller = w;
            mz_kicked = 0;
            mz_poll_until = u;
            mz_io_poll(u);
            mz_poller = NULL;
            if (mz_kicked) { char c[16]; while (mz_sys_read(mz_wpipe[0], c, sizeof c) > 0) {} mz_kicked = 0; }
            w->sleeping = 0;
            continue;
        }
#endif
        mz_cv_wait(&w->cv, u);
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
    mz_pool_flush();
    return NULL;
}
/* Start the worker pool; the calling thread becomes worker 0 and keeps running `main`. */
static void mz_par_init(void) {
    int n = (int)mz_par_threads();
    if (n > 1024) n = 1024;
    mz_wk = mz_galloc(sizeof *mz_wk * (size_t)n);
#ifdef MZ_IOWAIT
    if (mz_sys_pipe(mz_wpipe) != 0) { fflush(stdout); fputs("error: cannot make the scheduler's wake-up pipe\n", stderr); exit(2); }
    for (int i = 0; i < 2; i++) {
#ifdef MZ_WIN
        mz_set_nonblock(mz_wpipe[i], 1);
#else
        fcntl(mz_wpipe[i], F_SETFL, O_NONBLOCK);
        fcntl(mz_wpipe[i], F_SETFD, FD_CLOEXEC);
#endif
    }
#ifdef MZ_EPOLL
    struct epoll_event we = {EPOLLIN, {.fd = -1}};
    epoll_ctl(mz_ep_fd(), EPOLL_CTL_ADD, mz_wpipe[0], &we);
#endif
#endif
    mz_cv_init(&mz_help_cv);
    for (int k = 0; k < n; k++) {
        MzWorker *w = mz_galloc(sizeof *w);
        memset(w, 0, sizeof *w);
        w->id = k;
        mz_cv_init(&w->cv);
        mz_wk[k] = w;
    }
    mz_nwk = n;
    MzWorker *w0 = mz_wk[0];
    size_t ss = (size_t)1 << 20;
#ifdef MZ_WIN
    w0->sstack = mz_stack_new();
#else
    w0->sstack = mz_galloc(ss);
#endif
    mz_ctx_make(&w0->sched, w0->sstack, ss, -1);
    w0->fiber = MZ_FIBER_NEW();
    mz_w = w0;
    MzTask *m = mz_tk[0];
    w0->live = 1;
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
#ifdef MZ_IOWAIT
        if (mz_nio && mz_rq.len && mz_io_due(now)) mz_io_poll(0);
#endif
        if (mz_rq.len) {
            int to = mz_ring_pop(&mz_rq);
            if (to == mz_woken) mz_woken = -1;
            mz_switch(to);
            return;
        }
        int64_t u = mz_earliest();
#ifdef MZ_IOWAIT
        if (mz_nio) {
            mz_out_flush(0); /* what was printed is seen before a wait */
            mz_io_poll(u);
            continue;
        }
#endif
        if (mz_ntimed && u >= 0) {
            int64_t d = u > now ? u - now : 0;
            struct timespec ts = {(time_t)(d / 1000000000), (long)(d % 1000000000)};
            mz_out_flush(0); /* what was printed is seen before a wait */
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
        mz_ring_back(&mz_nq, child);
        mz_nready++;
        mz_wake_one();
        return mz_outcome(me);
    }
#endif
    mz_ring_front(&mz_rq, me);
    mz_switch(child);
    return mz_outcome(me);
}
static void mz_set_wait(char *what, int64_t *keys, int n, int64_t until, int64_t limit) {
    MzTask *t = mz_task(mz_run_id);
    t->waiting = 1; t->what = what; t->nkeys = n; t->until = until; t->limit = limit;
    if (until >= 0) mz_ntimed++;
    if (limit >= 0 && (!mz_nlimit++ || limit < mz_limit_min)) mz_limit_min = limit;
    t->keys = mz_galloc(sizeof(int64_t) * (size_t)(n ? n : 1));
    if (n) memcpy(t->keys, keys, sizeof(int64_t) * (size_t)n);
}
/* Block until woken, `until`, or `fd` (if not -1) is ready for `events`. The deadline of the scopes
 * around the task wakes it too; the caller then looks again whether it can go on, and if not, the
 * next call here fails. */
static const char *mz_block_fd(char *what, int64_t *keys, int n, int64_t until, int fd, int events) {
    int me = mz_run_id;
    const char *e = mz_wait_outcome(me);
    if (e) { free(what); return e; }
    int64_t limit = mz_task(me)->end;
    mz_set_wait(what, keys, n, until, limit);
#if defined(MZ_IOWAIT)
    if (fd >= 0) {
        MzTask *t = mz_task(me);
        t->io_fd = fd; t->io_events = (short)events; t->io_gen = ++mz_io_gen;
        mz_nio++;
        mz_io_watch(t);
    }
#ifdef MZ_THREADS
    /* the poller sleeps past this deadline */
    int64_t first = until < 0 || (limit >= 0 && limit < until) ? limit : until;
    if (mz_poller && first >= 0 && (mz_poll_until < 0 || first < mz_poll_until)) mz_kick();
#endif
#else
    (void)fd; (void)events;
#endif
    mz_next();
    return mz_outcome(me);
}
static const char *mz_block(char *what, int64_t *keys, int n, int64_t until) { return mz_block_fd(what, keys, n, until, -1, 0); }
static void mz_block_on(char *what, int64_t *keys, int n, int64_t until, const char *site) {
    if (mz_hdepth > 0) {
        MzSB b; sb_ginit(&b);
        sb_puts(&b, "panic: an actor handler cannot block: it would "); sb_puts(&b, what); sb_ch(&b, '\n'); sb_puts(&b, site);
        free(what);
        mz_die(&b);
    }
    const char *e = mz_block(what, keys, n, until);
    if (e) mz_block_panic(e, site);
}
/* `clock.sleep` while other tasks run. */
static void mz_task_sleep(int64_t ms, const char *site) {
    mz_lock();
    int64_t now = mz_now_ns();
    int64_t until = ms > (INT64_MAX - now) / 1000000 ? INT64_MAX : now + ms * 1000000;
    MzTask *t = mz_task(mz_run_id);
    if (mz_par <= 0) {
        t->sleeping = 1;
        t->vd = ms > INT64_MAX - mz_slept ? INT64_MAX : mz_slept + ms;
        t->seq = mz_sleep_seq++;
    }
    const char *e = mz_block(mz_dupstr("sleep"), NULL, 0, until);
    t->sleeping = 0;
    if (!e && t->end >= 0 && t->end < until) e = mz_over_text(t->end_ms);
    if (e) mz_block_panic(e, site);
    mz_unlock();
}
#ifndef MZ_THREADS
static MzTask *mz_go_away(void) { return NULL; }
static void mz_go_back(MzTask *t) { (void)t; }
#endif
/* Let the tasks that are ready run, then go on. */
static void mz_task_yield(const char *site) {
    mz_lock();
    const char *e = mz_wait_outcome(mz_run_id);
#ifdef MZ_THREADS
    if (!e && mz_par > 0 && !mz_w) { mz_unlock(); return; } /* on a helper: the others run anyway */
#endif
    if (!e) {
        mz_ready(mz_run_id);
#ifdef MZ_THREADS
        /* this worker takes a task nobody has started before it resumes this one */
        if (mz_par > 0) { mz_w->yielded = 1; mz_wake_one(); }
#endif
        mz_next();
        e = mz_outcome(mz_run_id);
    }
    if (e) mz_block_panic(e, site);
    mz_unlock();
}
/* Cancel `t`: the operation it is blocked in fails, and every later one. A task that waits at the
 * end of a scope of its own cancels that scope's tasks when it wakes (`mz_scope_end`). */
static void mz_cancel(MzTask *t, int why) {
    if (t->has_result || t->cancelled) return;
    t->cancelled = why;
    t->late = mz_over(t);
    if (t->waiting) { mz_clear_wait(t); mz_ready(t->id); }
}
static MZ_NORET void mz_finish(MzTask *t) {
    t->done = 1;
    mz_wake(MZ_TASK_KEY + t->id);
    mz_next();
    abort();
}
/* A rendered panic that says some task was cancelled. */
static int mz_is_cancel(const char *text) {
    char *m = mz_panic_msg(text);
    int c = !strcmp(m, MZ_CANCELLED) || !strcmp(m, MZ_STOPPED);
    free(m);
    return c;
}
/* Did `t` end with the panic `text` because it was cancelled? Any other panic is a failure. */
static int mz_was_cancelled(MzTask *t, const char *text) { return t->over || (t->cancelled && mz_is_cancel(text)); }
/* The deadline of a scope around an isolated task cancels it. (One of a scope that the task itself
 * opened is a panic like any other.) */
static int mz_ended_over(MzTask *t, const char *text) {
    if (!mz_over(t)) return 0;
    char *m = mz_panic_msg(text);
    int c = !strcmp(m, mz_over_text(t->end_ms));
    free(m);
    return c;
}
/* The panic `text` of the isolated task `t` is contained, unless it is the task's cancellation
 * or a deadlock, which concerns the whole program. */
static int mz_contained(MzTask *t, const char *text) {
    if (mz_was_cancelled(t, text)) return 0;
    return !(mz_deadlock && !strncmp(text, "panic: deadlock:", 16));
}
static const MzDesc *mz_taskpanic_desc;
/* The `TaskPanic` of a rendered panic. */
static V mz_task_panic(const char *text) {
    char *m = mz_panic_msg(text), *loc = mz_loc(text);
    MzVec *notes = mz_vec_new(0);
    const char *at = mz_loc_at(text);
    for (const char *p = at ? strchr(at, '\n') : NULL; p && p[1]; p = strchr(p + 1, '\n')) {
        if (strncmp(p + 1, "  = ", 4)) continue;
        const char *s = p + 5, *e = strchr(s, '\n');
        mz_vec_push(notes, mz_str(s, e ? (int64_t)(e - s) : (int64_t)strlen(s)));
    }
    V f[3] = {mz_cstr(m), mz_cstr(loc), mz_obj(T_LIST, notes)};
    free(m); free(loc);
    return mz_agg(T_REC, mz_taskpanic_desc, f);
}
/* The end of the running task `t`, whose function returned `r` or panicked with `panic`: release
 * what it held, record its result and finish it. */
static MZ_NORET void mz_task_end(MzTask *t, V r, char *panic) {
    if (!panic) {
        if (t->isolated) r = mz_ok(r);
        mz_cross(r);
        mz_give(r);
    }
    V f = t->fn; t->fn = MZ_UNIT; mz_drop(f);
    mz_reg = NULL;
    if (t->reg) { mz_region_end(t->reg); t->reg = NULL; }
    free(mz_ds.a); mz_ds = (MzDS){0};
    mz_lock();
    t->over = panic && t->isolated && mz_ended_over(t, panic);
    int contained = panic && t->isolated && mz_contained(t, panic);
    mz_unlock();
    if (contained) {
        /* never lost: reported when it happens, joined or not */
        MzSB b; sb_ginit(&b);
        sb_puts(&b, panic); sb_puts(&b, "  = contained in "); sb_puts(&b, t->name); sb_ch(&b, '\n');
        mz_write(mz_cap(CAP_ERR), b.p, b.n, 0);
        free(b.p);
        r = mz_err(mz_task_panic(panic));
        mz_cross(r);
        free(panic); panic = NULL;
    }
    mz_lock();
    t->result = panic ? MZ_UNIT : r; t->panic = panic;
    t->has_result = 1;
    if (panic) mz_fail_siblings(t);
    mz_finish(t);
}
/* `t` was cancelled before its function ran: it fails at once, and what the function was given to
 * own drops with that failure. Only a closure passed to a spawn holds resources, and it owns them. */
static MZ_NORET void mz_unstarted(MzTask *t, int why) {
    MzFn *f = t->fn.t == T_FUNC ? (MzFn *)t->fn.u.o : NULL;
    if (f && f->n) {
        V *held = t->held = mz_galloc(sizeof(V) * (size_t)f->n);
        for (int i = 0; i < f->n; i++) { held[i] = f->env[i]; mz_own(&held[i], t->site); }
    }
    mz_block_panic(why == 1 ? MZ_CANCELLED : MZ_STOPPED, t->site);
}
/* Can such a task be finished without a stack to run drops on? */
static int mz_holds_nothing(MzTask *t) {
    MzFn *f = t->fn.t == T_FUNC ? (MzFn *)t->fn.u.o : NULL;
    for (int i = 0; f && i < f->n; i++) {
        int k = MZ_KIND(f->env[i]);
        if (k == T_REC || k == T_VAR || k == T_TUPLE || k == T_LIST) return 0;
    }
    return 1;
}
static void mz_task_main(int id) {
    mz_lock();
    MzTask *volatile t = mz_task(id);
    mz_unlock();
    /* a task starts with empty per-task state: in the parallel schedule its worker's thread
     * still holds the state of the task that parked last (each task saves its own on parking) */
    mz_depth = 0; mz_frames = NULL; mz_catch_top = NULL; mz_hdepth = 0; mz_ds = (MzDS){0}; mz_reg = t->reg;
    mz_got(t->fn);
    MzCatch c;
    V volatile r = MZ_UNIT;
    mz_catch_push(&c);
#ifdef __wasm__
    c.kind = MZ_CK_TASK; c.arg = id;
#endif
    if (!setjmp(c.jb)) {
#ifdef MZ_THREADS
        int why = mz_par > 0 ? t->unstarted : t->cancelled;
#else
        int why = t->cancelled;
#endif
        if (why) mz_unstarted(t, why);
        r = mz_call(t->fn, NULL, t->site);
        mz_catch_pop(&c);
        mz_task_end(t, r, NULL);
    }
    mz_task_end(t, MZ_UNIT, mz_caught);
}
static int64_t *mz_turn(int64_t sel) {
    mz_lock();
    MzTask *t = mz_task(mz_run_id);
    mz_unlock();
    if (sel >= t->nturns) {
        int64_t n = sel + 16;
        t->turns = mz_grealloc(t->turns, (size_t)n * sizeof(int64_t));
        for (int64_t i = t->nturns; i < n; i++) t->turns[i] = 0;
        t->nturns = n;
    }
    return &t->turns[sel];
}
static int64_t mz_ms(V v) { int64_t m = (v.t == T_INT || v.t == T_DUR) ? v.u.i : 0; return m < 0 ? 0 : m; }

/* ---------- scopes and tasks ---------- */
typedef struct MzActor MzActor;
/* What a fake clock showed when a scope with a deadline began. */
typedef struct { int64_t id, at; } MzMark;
typedef struct MzScope {
    MzObj h;
    int64_t dl_ms, start, end, end_ms, outer_end, outer_ms;
    int closed, nt, capt, na, capa, failed, ending;
    MzTask **tasks;
    MzActor **actors;
    struct MzScope *up; /* the scope around it */
    MzTask *body;       /* the task that opened it, */
    int depth;          /* and how many scopes that had open then, with this one */
    MzMark *marks; int nmarks;
} MzScope;
static MzMark *mz_clock_marks(int *n);
typedef struct { MzObj h; MzTask *t; } MzTaskV;
#define SCOPE(v) ((MzScope *)(v).u.o)

static MzScope *mz_scope_begin(int64_t dl_ms) {
    mz_sched_init();
    MzScope *s = mz_galloc(sizeof *s);
    memset(s, 0, sizeof *s);
    s->h.rc = MZ_SHARED + 1; s->dl_ms = dl_ms; s->start = mz_now_ns();
    mz_lock();
    MzTask *t = mz_task(mz_run_id);
    s->outer_end = t->end; s->outer_ms = t->end_ms;
    if (dl_ms >= 0 && dl_ms <= (INT64_MAX - s->start) / 1000000) {
        int64_t end = s->start + dl_ms * 1000000;
        if (t->end < 0 || end < t->end) { t->end = end; t->end_ms = dl_ms; }
    }
    s->end = t->end; s->end_ms = t->end_ms;
    s->up = t->in; t->in = s;
    s->body = t; s->depth = ++t->nscope;
    if (dl_ms >= 0) s->marks = mz_clock_marks(&s->nmarks);
    mz_unlock();
    mz_got(mz_obj(T_SCOPE, s));
    return s;
}
static void mz_dur_text(MzSB *b, int64_t ms) {
    if (ms % 1000 == 0) { sb_i64(b, ms / 1000); sb_ch(b, 's'); } else { sb_i64(b, ms); sb_puts(b, "ms"); }
}
static MZ_NORET void mz_deadline_panic(MzScope *s, const char *site) {
    MzSB m; sb_ginit(&m); sb_puts(&m, "scope deadline of "); mz_dur_text(&m, s->dl_ms); sb_puts(&m, " exceeded");
    mz_panic_own(site, sb_cstr(&m));
}
static int mz_expired(MzScope *s) { return s->dl_ms >= 0 && mz_now_ns() - s->start > s->dl_ms * 1000000; }
static void mz_scope_check(MzScope *s, const char *site) {
    if (__atomic_load_n(&s->closed, __ATOMIC_ACQUIRE)) mz_panic(site, "this scope has already ended");
    if (mz_expired(s)) mz_deadline_panic(s, site);
}

/* Drop the scope's references to tasks whose end needs no more attention, so that a scope which
 * spawns for as long as the program runs holds only the live ones. */
static void mz_scope_trim(MzScope *sc) {
    int k = 0;
    for (int i = 0; i < sc->nt; i++) {
        MzTask *t = sc->tasks[i];
        if (t->done && !t->panic && !(mz_par > 0 && t->stack)) mz_task_unref(t);
        else sc->tasks[k++] = t;
    }
    sc->nt = k;
}
static V mz_c_spawn(V r, V f, const char *site, int isolated) {
    MzScope *sc = SCOPE(r);
    mz_cross(f);
    mz_lock();
    mz_scope_check(sc, site);
    if (sc->nt == sc->capt) {
        mz_scope_trim(sc);
        if (sc->nt * 2 >= sc->capt) { sc->capt = sc->capt ? sc->capt * 2 : 8; sc->tasks = mz_grealloc(sc->tasks, (size_t)sc->capt * sizeof *sc->tasks); }
    }
    char *loc = mz_loc(site);
    MzTask *t = mz_task_new(mz_fmt("task #%d (spawned at %s)", mz_next_task, loc));
    free(loc);
    t->fn = mz_dup(f); mz_give(f); /* the task's reference */
    t->site = site; t->scope = sc; t->isolated = isolated;
    t->end = sc->end; t->end_ms = sc->end_ms; t->in = sc;
    /* a task below an isolated one ends with its panic, so it has a region too */
    if (isolated || mz_reg) t->reg = mz_region_new();
    t->cancelled = sc->failed; /* the scope was cancelled, or a sibling has failed */
#ifdef MZ_THREADS
    if (mz_par <= 0) {
        t->stack = mz_stack_new();
        mz_ctx_make(&t->ctx, t->stack, MZ_TASK_STACK, t->id);
    }
#elif defined(MZ_WASM_TASKS)
    /* its continuation is made when it first runs (wasm_tasks.c) */
#else
    mz_panic(site, "tasks need a Unix system in native programs");
#endif
    sc->tasks[sc->nt++] = t;
    MzTaskV *tv = mz_galloc(sizeof *tv);
    tv->h.rc = MZ_SHARED + 1; tv->t = t;
    t->refs = 2;
    V v = mz_got(mz_obj(T_TASK, tv));
    const char *e = mz_start(t->id);
    if (mz_par <= 0 && t->panic && !mz_was_cancelled(t, t->panic)) mz_rethrow(t->panic);
    if (e) mz_block_panic(e, site);
    mz_scope_check(sc, site);
    mz_unlock();
    return v;
}
static V mz_b_spawn(V r, V f, V a1, const char *site) { (void)a1; return mz_c_spawn(r, f, site, 0); }
static V mz_b_spawn_isolated(V r, V f, V a1, const char *site) { (void)a1; return mz_c_spawn(r, f, site, 1); }
/* `s.cancel()`: the operation every unfinished task of the scope blocks in fails, and a
 * task spawned later is cancelled before it starts. */
static V mz_b_cancel(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1; (void)site;
    MzScope *sc = SCOPE(r);
    mz_lock();
    if (!sc->failed) sc->failed = 2;
    for (int i = 0; i < sc->nt; i++) mz_cancel(sc->tasks[i], 2);
    mz_unlock();
    return MZ_UNIT;
}
/* A task that panicked cancels its unfinished siblings at once (the lock is held), and what the
 * scope's body waits for inside the scope fails too: neither waits for the end of the scope. */
static void mz_fail_siblings(MzTask *t) {
    MzScope *sc = t->scope;
    if (!sc || mz_was_cancelled(t, t->panic)) return;
    sc->failed = 1;
    for (int i = 0; i < sc->nt; i++) mz_cancel(sc->tasks[i], 1);
    MzTask *b = sc->body;
    if (sc->ending) return;
    if (!b->cut && !b->cancelled) b->late = mz_over(b);
    if (!b->cut || sc->depth < b->cut) b->cut = sc->depth;
    if (b->waiting) { mz_clear_wait(b); mz_ready(b->id); }
}
static V mz_c_join(V r, const char *site) {
    MzTask *t = ((MzTaskV *)r.u.o)->t;
    mz_lock();
    for (;;) {
        if (t->has_result) {
            if (t->panic) mz_rethrow(t->panic);
            V v = mz_dup(t->result);
            mz_unlock();
            return v;
        }
        int64_t k = MZ_TASK_KEY + t->id;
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
        if (res && MZ_KIND(v) == T_VAR) {
            if (mz_vd(v)->vid == VID_ERR) { mz_drop(mz_obj(T_LIST, o)); return v; }
            mz_vec_push(o, mz_dup(mz_vf(v, 0)));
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
typedef struct { int64_t rc, id, cap, head, len; int closed; V *buf; char *origin; const char *site; } MzChan;
typedef struct { MzObj h; MzChan *c; } MzEnd;
#define CHAN(v) (((MzEnd *)(v).u.o)->c)
static const MzDesc *mz_full_desc;

/* Gives up one of the two ends; true for the last one, after which `mz_chan_free` is due. */
static int mz_chan_unref(MzChan *c) { return !--c->rc; }
/* What is still buffered is dropped with the channel, `drop` blocks and all, outside the lock. */
static void mz_chan_free(MzChan *c) {
    for (int64_t i = 0; i < c->len; i++) {
        V v = c->buf[(c->head + i) % c->cap];
        mz_rdrop(v, c->site);
        mz_drop(v);
    }
    mz_gfree(c->buf); mz_gfree(c->origin); mz_gfree(c);
}
static V mz_channel(V capv, const char *csite, const char *site) {
    int64_t cap = capv.t == T_INT ? capv.u.i : 0;
    if (cap < 1) mz_panicf(csite, "channel capacity must be at least 1, got %lld", (long long)cap);
    mz_sched_init();
    MzChan *c = mz_galloc(sizeof *c);
    memset(c, 0, sizeof *c);
    mz_lock();
    c->id = mz_next_chan++;
    mz_unlock();
    c->rc = 2; c->cap = cap; c->origin = mz_loc(site); c->site = site;
    c->buf = mz_galloc(sizeof(V) * (size_t)(cap < 1024 ? cap : 1024));
    if (cap > 1024) c->buf = mz_grealloc(c->buf, sizeof(V) * (size_t)cap);
    MzEnd *tx = mz_galloc(sizeof *tx), *rx = mz_galloc(sizeof *rx);
    tx->h.rc = MZ_SHARED + 1; tx->c = c; rx->h.rc = MZ_SHARED + 1; rx->c = c;
    mz_got(mz_obj(T_SEND, tx)); mz_got(mz_obj(T_RECV, rx));
    return mz_tuple2(mz_obj(T_SEND, tx), mz_obj(T_RECV, rx));
}
static V mz_chsend(V r, V v, int try_send, const char *site) {
    MzChan *c = CHAN(r);
    mz_cross(v);
    /* A value that may hold resources is owned by the send until it is buffered: when the send
     * panics (closed channel, cancellation, deadlock) it drops with the frames (docs/resources.md). */
    V held = v;
    int owns = !try_send && (v.t == T_REC || MZ_KIND(v) == T_VAR || v.t == T_TUPLE || v.t == T_LIST);
    if (owns) mz_own(&held, site);
    mz_lock();
    for (;;) {
        if (c->closed) mz_panicf(site, "send on closed channel #%lld", (long long)c->id);
        if (c->len < c->cap) {
            if (owns) mz_disown(1);
            c->buf[(c->head + c->len++) % c->cap] = mz_dup(v);
            mz_give(v);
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
    return mz_got(v);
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
/* Has an operation's own timeout `until` (or -1) passed, and before the scopes' deadline? */
static int mz_timed_out(int64_t until) {
    if (until < 0 || mz_now_ns() < until) return 0;
    mz_lock();
    int64_t end = mz_task(mz_run_id)->end;
    mz_unlock();
    return end < 0 || until <= end;
}
/* `select`: returns the index of the arm that fires; a receive arm's value goes to `*out`. */
static int mz_select(V *chs, int n, int64_t *turn, int64_t after_ms, int closed_arm, int after_arm, V *out, const char *site) {
    int64_t now = mz_now_ns();
    int64_t deadline = after_arm < 0 ? -1 : after_ms > (INT64_MAX - now) / 1000000 ? INT64_MAX : now + after_ms * 1000000;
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
        if (mz_timed_out(deadline)) { mz_unlock(); free(open); return after_arm; }
        if (!no && deadline < 0) mz_panic(site, "every channel of this `select` is closed and it has no `closed` arm");
        MzSB b; sb_ginit(&b);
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
typedef struct { int done, failed, gone; V v; } MzReply; /* `gone`: nobody waits for it any more */
typedef struct { int h, n; V *args; const char *site; int reply; MzReply *rep; } MzMsg;
struct MzActor {
    MzObj h;
    const MzActorDesc *d;
    V *f;
    MzMsg *q;
    int qh, qn, qcap, running, observed, stopped, has_reply;
    char *failed;
    V reply;
    int64_t id;
    MzRegion *reg; /* of its state and handlers, when a contained task started it */
    MzScope *sc;   /* where it was started: that scope's deadline is the handlers' */
};
static const MzActorDesc **mz_actor_tab;
static int mz_nactor;
static const MzDesc *mz_askfail_desc;
static void mz_actor_reg(int k, const MzActorDesc *d) {
    if (k >= mz_nactor) { mz_actor_tab = mz_grealloc(mz_actor_tab, sizeof *mz_actor_tab * (size_t)(k + 1)); mz_nactor = k + 1; }
    mz_actor_tab[k] = d;
}
static V mz_b_start(V r, V a0, V a1, const char *site) {
    (void)a1;
    MzScope *sc = SCOPE(r);
    mz_scope_check(sc, site);
    const MzActorDesc *d = mz_actor_tab[a0.u.i];
    MzActor *a = mz_galloc(sizeof *a);
    memset(a, 0, sizeof *a);
    a->h.rc = MZ_SHARED + 1; a->d = d; a->reply = MZ_UNIT; a->sc = sc;
    MZ_RC_INC(&sc->h); /* a handler may still run while its scope ends */
    V v = mz_got(mz_obj(T_ACTOR, a));
    V *f = a->f = mz_galloc(sizeof(V) * (size_t)(d->nf ? d->nf : 1));
    for (int i = 0; i < d->nf; i++) f[i] = MZ_UNIT;
    MzRegion *mine = mz_reg;
    if (mine) mz_reg = a->reg = mz_region_new();
    d->init(f);
    if (d->inv) d->inv(f, site);
    mz_reg = mine;
    mz_lock();
    a->id = mz_next_actor++;
    if (sc->na == sc->capa) { sc->capa = sc->capa ? sc->capa * 2 : 4; sc->actors = mz_grealloc(sc->actors, sizeof(MzActor *) * (size_t)sc->capa); }
    MZ_RC_INC(&a->h);
    sc->actors[sc->na++] = a;
    mz_unlock();
    mz_scope_check(sc, site);
    return v;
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
/* Run message `m`'s handler on the fields, which it changes in place: they leave the actor while
 * it runs, in the actor's region. A handler or invariant that panics fails the actor, and a failed
 * actor has no state (nothing reads it again). Returns 1 and the handler's value in `*out`, or 0
 * with the failure in `a->failed`. */
static int mz_handle(MzActor *a, MzMsg m, V *out) {
    V *volatile fields = a->f;
    a->f = NULL;
    int saved = mz_hdepth;
    MzRegion *mine = mz_reg;
    mz_reg = a->reg;
    for (int i = 0; i < m.n; i++) mz_got(m.args[i]);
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
        a->f = fields;
        if (m.reply) { mz_cross(v); mz_give(v); *out = v; } else mz_drop(v);
        mz_reg = mine;
        return 1;
    }
    mz_hdepth = saved;
    free(fields);
    mz_reg = NULL;
    if (a->reg) { mz_region_end(a->reg); a->reg = NULL; }
    mz_reg = mine;
    char *msg = mz_panic_msg(mz_caught), *loc = mz_loc(mz_caught);
    free(mz_caught);
    char *failed = mz_fmt("%s (in handler `%s` at %s)", msg, a->d->hn[m.h], loc);
    free(msg); free(loc);
    mz_lock();
    a->failed = failed;
    mz_unlock();
    return 0;
}
/* The reply of a message is there (or the actor failed). */
static void mz_reply(MzReply *p, int failed, V v) {
    if (p->gone) { if (!failed) mz_drop_own(v); free(p); return; }
    p->failed = failed; p->v = v; p->done = 1;
}
static void mz_drain(MzActor *a) {
    a->running = 1;
    MzTask *t = mz_task(mz_run_id);
    for (;;) {
        if (a->failed) {
            while (a->qn) {
                MzMsg m = a->q[a->qh]; a->qh = (a->qh + 1) % a->qcap; a->qn--;
                for (int i = 0; i < m.n; i++) mz_drop_own(m.args[i]);
                free(m.args);
                if (m.rep) mz_reply(m.rep, 1, MZ_UNIT);
            }
            if (mz_par > 0) mz_wake(MZ_ACTOR_KEY + a->id);
            break;
        }
        if (!a->qn) break;
        MzMsg m = a->q[a->qh];
        a->qh = (a->qh + 1) % a->qcap; a->qn--;
        V v = MZ_UNIT;
        /* the parallel schedule runs handlers without the lock; the running flag keeps them one at a time */
        int64_t end = t->end, end_ms = t->end_ms;
        MzScope *in = t->in;
        t->end = a->sc->end; t->end_ms = a->sc->end_ms; t->in = a->sc;
        mz_unlock();
        int ok = mz_handle(a, m, &v);
        mz_lock();
        t->end = end; t->end_ms = end_ms; t->in = in;
        if (ok) {
            if (m.rep) { mz_reply(m.rep, 0, v); mz_wake(MZ_ACTOR_KEY + a->id); }
            else if (m.reply) { mz_drop_own(a->reply); a->reply = v; a->has_reply = 1; }
        } else if (m.rep) { mz_reply(m.rep, 1, MZ_UNIT); mz_wake(MZ_ACTOR_KEY + a->id); }
        free(m.args);
    }
    a->running = 0;
}
static V mz_actor_msg(V r, const char *h, V *args, int n, const char *site, int ask) {
    MzActor *a = (MzActor *)r.u.o;
    if (ask && mz_hdepth > 0) mz_panic(site, "`ask` was called while an actor handler is running; handlers must not block");
    for (int i = 0; i < n; i++) mz_cross(args[i]);
    mz_lock();
    if (a->stopped) mz_panicf(site, "actor `%s` has stopped: its scope has ended", mz_plain(a->d->name));
    if (!ask && a->failed) { mz_unlock(); for (int i = 0; i < n; i++) mz_drop(args[i]); return MZ_UNIT; }
    int hi = 0;
    while (hi < a->d->nh && strcmp(a->d->hn[hi], h)) hi++;
    MzMsg m;
    MzReply *rep = NULL;
    if (ask && mz_par > 0) { rep = mz_galloc(sizeof *rep); *rep = (MzReply){0, 0, 0, MZ_UNIT}; }
    m.h = hi; m.n = n; m.site = site; m.reply = ask; m.rep = rep;
    m.args = mz_galloc(sizeof(V) * (size_t)(n ? n : 1));
    for (int i = 0; i < n; i++) { m.args[i] = args[i]; mz_give(args[i]); }
    if (a->qn == a->qcap) {
        int nc = a->qcap ? a->qcap * 2 : 4;
        MzMsg *q = mz_galloc(sizeof(MzMsg) * (size_t)nc);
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
        /* Another worker is draining: wait for this message's reply. A task that is cancelled
         * meanwhile, or whose deadline passes, leaves; the message is handled all the same. */
        while (!rep->done) {
            int64_t k = MZ_ACTOR_KEY + a->id;
            const char *e = mz_block(mz_fmt("receive a reply from actor `%s`", mz_plain(a->d->name)), &k, 1, -1);
            if (e && !rep->done) { rep->gone = 1; mz_block_panic(e, site); }
        }
        int failed = rep->failed;
        V v = rep->v;
        free(rep);
        if (failed) {
            a->observed = 1;
            V s = mz_cstr(a->failed);
            mz_unlock();
            return mz_err(mz_agg(T_VAR, mz_askfail_desc, &s));
        }
        mz_unlock();
        return mz_ok(mz_got(v));
    }
    mz_drain(a);
    if (a->failed) {
        a->observed = 1;
        V s = mz_cstr(a->failed);
        return mz_err(mz_agg(T_VAR, mz_askfail_desc, &s));
    }
    V v = a->has_reply ? a->reply : MZ_UNIT;
    a->reply = MZ_UNIT; a->has_reply = 0;
    return mz_ok(mz_got(v));
}

/* ---------- the end of a scope ---------- */
/* Whether a task of the scope failed it. */
static int mz_scope_failed(MzScope *sc) {
    for (int i = 0; i < sc->nt; i++) {
        MzTask *t = sc->tasks[i];
        if (t->has_result && t->panic && !mz_was_cancelled(t, t->panic)) return 1;
    }
    return 0;
}
/* End the scope with the body's value `v`, or with its panic `body_panic` (which this frees). */
static V mz_scope_end(MzScope *sc, V v, char *body_panic, const char *site) {
    const char *dl_err = NULL;
    char *first = NULL;
    mz_lock();
    MzTask *self = mz_task(mz_run_id);
    /* a failed task of this scope no longer cuts the body short: the body is over */
    sc->ending = 1;
    if (self->cut >= sc->depth) self->cut = 0;
    if (sc->nt) {
        int me = mz_run_id, stopped = 0, cut = 0;
        int failed = body_panic != NULL;
        char *loc = mz_loc(site);
        for (;;) {
            /* A failed body or task cancels the others, also a task that fails while the scope
             * waits. The cancellation of this task itself reaches the tasks below it. */
            if (!stopped) {
                if (!failed) failed = mz_scope_failed(sc);
                int why = failed ? 1 : mz_why(self);
                if (why) {
                    stopped = 1;
                    for (int i = 0; i < sc->nt; i++) {
                        if (!sc->tasks[i]->has_result && mz_why(self)) cut = 1;
                        mz_cancel(sc->tasks[i], why);
                    }
                }
            }
            int nl = 0;
            int64_t *keys = mz_galloc(sizeof(int64_t) * (size_t)sc->nt);
            MzSB b; sb_ginit(&b);
            sb_puts(&b, "leave the scope at "); sb_puts(&b, loc); sb_puts(&b, " (tasks ");
            for (int i = 0; i < sc->nt; i++) {
                int id = sc->tasks[i]->id;
                if (sc->tasks[i]->has_result) continue;
                if (nl) sb_puts(&b, ", ");
                sb_ch(&b, '#'); sb_i64(&b, id);
                keys[nl++] = MZ_TASK_KEY + id;
            }
            sb_puts(&b, " have not finished)");
            if (!nl) { free(keys); free(b.p); break; }
            mz_set_wait(sb_cstr(&b), keys, nl, -1, -1);
            free(keys);
            mz_next();
        }
        free(loc);
        for (int i = 0; i < sc->nt; i++) {
            MzTask *t = sc->tasks[i];
            if (t->panic && !first && !mz_was_cancelled(t, t->panic)) first = mz_dupstr(t->panic);
            t->scope = NULL;
            mz_task_unref(t);
        }
        sc->nt = 0;
        if (!body_panic) {
            const char *e = mz_outcome(me);
            /* a scope cut short by this task's cancellation has no value */
            if (e && (mz_deadlock || (cut && !first))) dl_err = e;
        }
    }
    self->end = sc->outer_end; self->end_ms = sc->outer_ms; self->in = sc->up; self->nscope = sc->depth - 1;
    sc->up = NULL;
    int expired = mz_expired(sc);
    __atomic_store_n(&sc->closed, 1, __ATOMIC_RELEASE);
    char *failure = NULL;
    for (int i = 0; i < sc->na; i++) {
        MzActor *a = sc->actors[i];
        a->stopped = 1;
        if (a->failed && !a->observed && !failure) failure = mz_fmt("actor `%s` failed: %s", mz_plain(a->d->name), a->failed);
    }
    for (int i = 0; i < sc->na; i++) mz_drop_own(mz_obj(T_ACTOR, sc->actors[i]));
    sc->na = 0;
    /* a body that failed only because it was cancelled or, in parallel, because a task's failure
     * starved it reports that task's panic, the cause */
    if (body_panic && first) {
        char *m = mz_panic_msg(body_panic), *fm = mz_panic_msg(first);
        if (mz_is_cancel(body_panic) || (mz_par > 0 && !strncmp(m, "deadlock:", 9) && strncmp(fm, "deadlock:", 9))) { free(body_panic); body_panic = NULL; }
        free(m); free(fm);
    }
    char *text = body_panic ? body_panic : dl_err ? NULL : first;
    if (text) {
        MzSB b; sb_ginit(&b); sb_puts(&b, text);
        free(body_panic); free(first); free(failure);
        mz_die(&b);
    }
    free(first);
    if (dl_err) { free(failure); mz_block_panic(dl_err, site); }
    if (failure) mz_panic_own(site, failure);
    if (expired) mz_deadline_panic(sc, site);
    mz_unlock();
    mz_drop(mz_obj(T_SCOPE, sc));
    return v;
}

/* ---------- freeing and showing ---------- */
static void mz_conc_free(V v) {
    switch (v.t) {
    case T_SCOPE: { MzScope *s = SCOPE(v); mz_gfree(s->tasks); mz_gfree(s->actors); mz_gfree(s->marks); mz_gfree(s); break; }
    case T_TASK: mz_lock(); mz_task_unref(((MzTaskV *)v.u.o)->t); mz_unlock(); free(v.u.o); break;
    case T_SEND: {
        MzChan *c = CHAN(v);
        mz_lock();
        c->closed = 1;
        mz_wake(c->id);
        int last = mz_chan_unref(c);
        mz_unlock();
        if (last) mz_chan_free(c);
        free(v.u.o);
        break;
    }
    case T_RECV: {
        MzChan *c = CHAN(v);
        mz_lock();
        int last = mz_chan_unref(c);
        mz_unlock();
        if (last) mz_chan_free(c);
        free(v.u.o);
        break;
    }
    case T_ACTOR: {
        MzActor *a = (MzActor *)v.u.o;
        if (a->reg) mz_region_end(a->reg);
        else for (int i = 0; a->f && i < a->d->nf; i++) mz_drop(a->f[i]);
        mz_drop(a->reply);
        mz_gfree(a->f); mz_gfree(a->q); mz_gfree(a->failed);
        mz_drop_own(mz_obj(T_SCOPE, a->sc));
        free(a);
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
    case T_ACTOR: sb_puts(b, "<actor "); sb_puts(b, mz_plain(((MzActor *)v.u.o)->d->name)); sb_ch(b, '>'); break;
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
    if (MZ_INL(v)) { V x = mz_deep(mz_vf(v, 0)); return mz_agg(T_VAR, mz_vd(v), &x); }
    switch (v.t) {
    case T_STR: return mz_str(STR(v)->s, STR(v)->len);
    case T_BYTES: return mz_bytes_from(BYT(v)->p, BYT(v)->len);
    case T_RANGE: return mz_range_v(RNG(v)->lo, RNG(v)->hi);
    case T_LIST: case T_TUPLE: case T_ARGS: {
        MzVec *s = VEC(v), *o = mz_vec_new(s->len);
        for (int64_t i = 0; i < s->len; i++) mz_vec_push(o, mz_deep(s->a[i]));
        return mz_obj(v.t, o);
    }
    case T_MAP: {
        MzMap *m = mz_map_new();
        MzCur c = mz_cur(MAP(v)); V *k, *x;
        while (mz_step(&c, &k, &x)) mz_map_add_last(m, mz_deep(*k), mz_deep(*x));
        return mz_obj(T_MAP, m);
    }
    case T_REC: case T_VAR: {
        MzAgg *a = AGG(v);
        V *f = mz_galloc(sizeof(V) * (size_t)(a->d->n ? a->d->n : 1));
        for (int i = 0; i < a->d->n; i++) f[i] = mz_deep(a->f[i]);
        V r = mz_agg(v.t, a->d, f);
        free(f);
        return r;
    }
    case T_DYN: return mz_dyn(DYN(v)->vt, mz_deep(DYN(v)->v));
    case T_FUNC: {
        MzFn *p = (MzFn *)v.u.o;
        V *e = mz_galloc(sizeof(V) * (size_t)(p->n ? p->n : 1));
        for (int i = 0; i < p->n; i++) e[i] = mz_deep(p->env[i]);
        V r = mz_closure(p->fn, p->n, e);
        free(e);
        return r;
    }
    default: return mz_dup(v);
    }
}
typedef struct { V f; V *xs; V *out; int64_t n; const char *site; char *panic; MzRegion *reg; } MzPar;
/* Under a contained task each worker has a region of its own, which starts with its copies. */
static void mz_par_run(MzPar *w) {
    MzRegion *mine = mz_reg;
    mz_reg = w->reg;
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
            V v = mz_call(w->f, a, w->site);
            if (w->reg) { mz_cross(v); mz_give(v); }
            w->out[i] = v;
        }
        mz_catch_pop(&c);
    } else {
        w->panic = mz_caught;
        for (int64_t j = i; j < w->n; j++) w->out[j] = MZ_UNIT;
    }
    mz_reg = NULL;
    if (w->reg) mz_region_end(w->reg);
    mz_reg = mine;
}
#ifdef MZ_THREADS
static void *mz_par_thread(void *p) {
    mz_depth = 0;
    mz_catch_top = NULL;
    mz_par_run(p);
    free(mz_ds.a);
    mz_pool_flush();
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
        MzPar *ws = mz_galloc(sizeof(MzPar) * (size_t)nt);
        V *out = mz_galloc(sizeof(V) * (size_t)n);
        for (int64_t k = 0; k < nt; k++) {
            int64_t lo = k * chunk, m = n - lo < chunk ? n - lo : chunk;
            MzRegion *mine = mz_reg;
            if (mine) mz_reg = mz_region_new();
            ws[k].reg = mz_reg;
            ws[k].f = mz_deep(f);
            ws[k].xs = mz_galloc(sizeof(V) * (size_t)m);
            for (int64_t i = 0; i < m; i++) ws[k].xs[i] = mz_deep(VEC(xs)->a[lo + i]);
            mz_reg = mine;
            ws[k].out = out + lo; ws[k].n = m; ws[k].site = site; ws[k].panic = NULL;
        }
        int ran = 0;
#ifdef MZ_THREADS
        if (nt > 1) {
            pthread_t *th = mz_galloc(sizeof(pthread_t) * (size_t)nt);
            char *ok = mz_galloc((size_t)nt);
            pthread_attr_t at;
            pthread_attr_init(&at);
            pthread_attr_setstacksize(&at, (size_t)256 << 20);
            for (int64_t k = 0; k < nt; k++) ok[k] = pthread_create(&th[k], &at, mz_par_thread, &ws[k]) == 0;
            for (int64_t k = 0; k < nt; k++) {
                if (ok[k]) pthread_join(th[k], NULL);
                else { int64_t d = mz_depth; const MzFrame *f = mz_frames; mz_depth = 0; mz_frames = NULL; mz_par_run(&ws[k]); mz_depth = d; mz_frames = f; }
            }
            pthread_attr_destroy(&at);
            free(th); free(ok);
            ran = 1;
        }
#endif
        if (!ran) { int64_t d = mz_depth; const MzFrame *f = mz_frames; mz_depth = 0; mz_frames = NULL; mz_par_run(&ws[0]); mz_depth = d; mz_frames = f; }
        char *panic = NULL;
        for (int64_t k = 0; k < nt; k++) {
            if (!ws[k].reg) {
                mz_drop(ws[k].f);
                for (int64_t i = 0; i < ws[k].n; i++) mz_drop(ws[k].xs[i]);
            }
            free(ws[k].xs);
            if (!panic) panic = ws[k].panic; else free(ws[k].panic);
        }
        if (panic) {
            for (int64_t i = 0; i < n; i++) mz_drop_own(out[i]);
            free(out); free(ws);
            MzSB b; sb_ginit(&b); sb_puts(&b, panic);
            free(panic);
            mz_die(&b);
        }
        for (int64_t i = 0; i < n; i++) mz_vec_push(o, mz_got(out[i]));
        free(out); free(ws);
    }
    V l = mz_obj(T_LIST, o);
    mz_scope_check(sc, site);
    return l;
}
