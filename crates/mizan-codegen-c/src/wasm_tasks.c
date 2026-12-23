/* ---------- tasks on wasm32-wasi: stack switching (docs/wasm.md) ----------
 *
 * WebAssembly cannot switch the C stack or unwind it, so a native coroutine (`ucontext`) and a
 * caught panic (`longjmp`) have no direct equivalent. A module that uses tasks is built with the
 * WebAssembly stack-switching proposal instead: after linking, `wasm_ss.rs` gives the stub
 * functions of `wasm/switch.c` bodies that make (`cont.new`), resume (`resume`) and suspend
 * (`suspend`) continuations. On top of that:
 *
 * - `main` keeps the module's own stack; every spawned task runs on a continuation with its own
 *   shadow stack (the part of the C stack in linear memory). When `main` hands the baton on, it
 *   resumes the task that holds it until that task hands it back to `main` (`mz_ss_hub`); a
 *   task that hands it on suspends to `main`, which resumes the next one. The scheduler itself
 *   (`conc.c`) is unchanged, so the interleaving is the interpreter's.
 * - A panic does not unwind: the innermost catcher handles it where it happened. A task's
 *   catcher records the panic and finishes the task, whose continuation is never resumed; a
 *   scope's catcher ends the scope (cancelling and waiting for its tasks, as `mz_scope_end`
 *   always does) and raises the panic again outwards; an actor handler runs on a continuation
 *   of its own, which a panic abandons (`mz_ss_try`). Objects live in abandoned frames leak, as
 *   they do natively after a `longjmp`. */
#ifdef MZ_WASM_TASKS
/* Stubs in wasm/switch.c, given their bodies by the stack-switching rewrite (wasm_ss.rs). */
int mz_ss_new(int slot);
int mz_ss_resume(int slot);
void mz_ss_suspend(void);
void mz_ss_drop(int slot);

static int mz_get_sp(void) {
    int sp;
    __asm__ volatile(".globaltype __stack_pointer, i32\n\tglobal.get __stack_pointer\n\tlocal.set %0" : "=r"(sp));
    return sp;
}
static void mz_set_sp(int sp) { __asm__ volatile(".globaltype __stack_pointer, i32\n\tlocal.get %0\n\tglobal.set __stack_pointer" : : "r"(sp)); }

/* One continuation: its shadow stack, saved stack pointer and entry. */
typedef struct { int used, sp, panicked; char *stack; void (*fn)(void *); void *arg; } MzSS;
static MzSS *mz_ss;
static int mz_nss, mz_capss;
static int mz_ss_inside; /* resumes in progress on the current stack */
static int mz_ss_cur;    /* the continuation being resumed (read by its entry) */
static int *mz_ss_task;  /* task id -> continuation, or -1 */
static int mz_ss_ntask;
#define MZ_SS_STACK (((size_t)8 << 20) - 64)

__attribute__((export_name("mz_ss_entry"))) void mz_ss_entry(void) {
    MzSS *s = &mz_ss[mz_ss_cur];
    s->fn(s->arg);
}
static int mz_ss_alloc(void (*fn)(void *), void *arg) {
    int k = 0;
    while (k < mz_nss && mz_ss[k].used) k++;
    if (k == mz_nss) {
        if (mz_nss == mz_capss) { mz_capss = mz_capss ? mz_capss * 2 : 16; mz_ss = mz_realloc(mz_ss, sizeof(MzSS) * (size_t)mz_capss); }
        mz_nss++;
    }
    MzSS *s = &mz_ss[k];
    s->used = 1; s->panicked = 0; s->fn = fn; s->arg = arg;
    s->stack = mz_alloc(MZ_SS_STACK);
    s->sp = (int)(((uintptr_t)s->stack + MZ_SS_STACK) & ~(uintptr_t)15);
    mz_ss_new(k);
    return k;
}
static void mz_ss_release(int k) {
    mz_ss_drop(k);
    free(mz_ss[k].stack);
    mz_ss[k].stack = NULL;
    mz_ss[k].used = 0;
}
/* Resume continuation `k` on its own shadow stack: 0 when its entry returned, 1 when it
   suspended. */
static int mz_ss_run(int k) {
    int hub = mz_get_sp();
    mz_ss_cur = k;
    mz_ss_inside++;
    mz_set_sp(mz_ss[k].sp);
    int r = mz_ss_resume(k);
    mz_ss[k].sp = mz_get_sp();
    mz_set_sp(hub);
    mz_ss_inside--;
    return r;
}
static void mz_ss_task_entry(void *p) { mz_task_main((int)(intptr_t)p); }
/* On `main`'s own stack: run the tasks that hold the baton until it comes back to `me`. */
static void mz_ss_hub(int me) {
    while (mz_run_id != me) {
        int id = mz_run_id;
        if (id >= mz_ss_ntask) {
            mz_ss_task = mz_realloc(mz_ss_task, sizeof(int) * (size_t)(id + 16));
            for (int i = mz_ss_ntask; i < id + 16; i++) mz_ss_task[i] = -1;
            mz_ss_ntask = id + 16;
        }
        if (mz_ss_task[id] < 0) mz_ss_task[id] = mz_ss_alloc(mz_ss_task_entry, (void *)(intptr_t)id);
        mz_ss_run(mz_ss_task[id]);
        if (mz_tk[id]->done) { mz_ss_release(mz_ss_task[id]); mz_ss_task[id] = -1; }
    }
}
/* `mz_switch` has handed the baton to `mz_run_id`. */
static void mz_ss_switch(void) {
    if (mz_ss_inside > 0) mz_ss_suspend();
    else mz_ss_hub(0);
}
/* Run `fn(arg)` on a continuation of its own, under the catcher `c` (already pushed): 0 when
   it returned, 1 when it panicked (the text is in `mz_caught`). */
static int mz_ss_try(void (*fn)(void *), void *arg, MzCatch *c) {
    int me = mz_run_id;
    int k = mz_ss_alloc(fn, arg);
    c->kind = MZ_CK_TRY; c->arg = k;
    for (;;) {
        int r = mz_ss_run(k);
        int p = mz_ss[k].panicked;
        if (r == 0 || p) { mz_ss_release(k); return p; }
        /* it handed the baton on: pass that on to whoever resumed us */
        if (mz_ss_inside > 0) mz_ss_suspend();
        else mz_ss_hub(me);
    }
}
/* A panic reached the catcher `c` (already popped). */
static MZ_NORET void mz_ss_unwind(MzCatch *c, char *text) {
    switch (c->kind) {
    case MZ_CK_SCOPE:
        mz_scope_end((MzScope *)c->scope, MZ_UNIT, text, c->site); /* raises it again */
        break;
    case MZ_CK_TASK: {
        MzTask *t = mz_tk[c->arg];
        t->panic = text;
        t->has_result = 1;
        V f = t->fn; t->fn = MZ_UNIT; mz_drop(f);
        mz_finish(c->arg);
    }
    case MZ_CK_TRY:
        mz_caught = text;
        mz_ss[c->arg].panicked = 1;
        mz_ss_suspend(); /* never resumed */
        break;
    default: break;
    }
    abort();
}
#endif
