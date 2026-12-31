/* Mizan native runtime (embedded into every generated program).
 *
 * Values are 16-byte tagged words. Strings, lists, tuples, maps, records, variants, ranges and
 * closures live on the heap with a reference count; every mutation goes through a
 * `*_uniq` helper that copies the object first when it is shared (copy on write), so
 * assignment is a logical copy, exactly like the reference interpreter. Objects with a
 * negative count are immortal (literals, function values) and are never mutated in place. */
#define _POSIX_C_SOURCE 200809L
#ifdef __APPLE__
/* With a bare _POSIX_C_SOURCE, macOS headers may hide clock_gettime and _SC_NPROCESSORS_ONLN. */
#define _DARWIN_C_SOURCE 1
#endif
#include <errno.h>
#include <math.h>
#include <setjmp.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if (defined(__unix__) || defined(__APPLE__)) && !defined(__wasm__)
#include <unistd.h>
#endif
#if defined(__unix__) || defined(__APPLE__)
#include <pthread.h>
#endif
/* win.c has what pthreads gives on Windows */
#if defined(__unix__) || defined(__APPLE__) || defined(MZ_WIN)
#define MZ_THREADS 1
#endif

enum { T_UNIT, T_BOOL, T_INT, T_FLOAT, T_DUR, T_CAP, T_STR, T_LIST, T_TUPLE, T_MAP, T_REC, T_VAR, T_RANGE, T_FUNC, T_ARGS, T_SCOPE, T_TASK, T_SEND, T_RECV, T_ACTOR, T_DYN,
    /* sized integers (docs/integers.md), in mizan_check::IntKind order: u.i holds the value
       sign-extended (signed) or zero-extended (unsigned; T_U64 uses all 64 bits) */
    T_I8, T_I16, T_I32, T_I64, T_U8, T_U16, T_U32, T_U64,
    /* sockets and the `Net` capability (net.c) */
    T_NET,
    /* `Bytes`: one byte per element (std.c has its methods) */
    T_BYTES,
    /* capabilities with state: fake clocks, generators, fake environments, narrowed and fake
       file systems (os.c) */
    T_OS };
enum { CAP_SYSTEM, CAP_OUT, CAP_FS, CAP_FSREAD, CAP_CLOCK, CAP_ENV, CAP_PROCESS, CAP_RANDOM, CAP_IN, CAP_ERR, CAP_SIGNALS };
enum { VID_NONE, VID_SOME, VID_ERR, VID_OK };
enum { OP_ADD, OP_SUB, OP_MUL, OP_DIV, OP_REM, OP_ADDW, OP_SUBW, OP_MULW, OP_ADDS, OP_SUBS, OP_MULS };
#define MZ_ISSIZED(t) ((t) >= T_I8 && (t) <= T_U64)
#define MZ_ISINT(t) ((t) == T_INT || MZ_ISSIZED(t))

typedef struct MzObj { int64_t rc; } MzObj;
typedef struct V { int32_t t; union { int64_t i; double f; MzObj *o; } u; } V;
typedef struct { MzObj h; int64_t len, cap; char s[]; } MzStr; /* cap: room for text, without the final 0 */
typedef struct { MzObj h; int64_t len, cap; V *a; } MzVec;
typedef struct { MzObj h; int64_t len, cap; unsigned char *p; } MzBytes; /* p is NULL while cap is 0 */
/* A map (and a set: a map to Unit) is a sorted sequence of entries cut into leaves of at most
 * MZ_LEAF, none of them empty. The top level holds each leaf with a copy of its first key, so a
 * lookup is two binary searches, and an insertion moves part of one leaf, and part of the top
 * level when that leaf splits. */
#define MZ_LEAF 128
typedef struct { int n, cap; V a[]; } MzLeaf; /* the keys, then from a[cap] the values */
typedef struct { V key; MzLeaf *l; } MzTop;
typedef struct { MzObj h; int64_t len, nl, cap; MzTop *t; } MzMap;
/* A position in a map; `mz_step` steps through the entries in key order. */
typedef struct { const MzMap *m; int64_t i; int j; } MzCur;
typedef struct MzDesc {
    const char *name;  /* record or variant name */
    const char *ename; /* enum name, NULL for records */
    int vid;           /* interned variant name */
    int n;
    const int *fids;
    const char *const *fnames;
    void (*inv)(V, const char *);
    void (*drop)(V, const char *); /* the `drop` block of a resource record */
    int ix; /* position in `mz_dtab` of a variant with one field, else 0 */
} MzDesc;
/* The descriptors of the variants with one field, from 1: the program defines the table. */
extern const MzDesc *const mz_dtab[];
typedef struct { MzObj h; const MzDesc *d; V f[]; } MzAgg;
typedef struct { MzObj h; int64_t lo, hi; } MzRange;
typedef struct MzFn MzFn;
typedef V (*MzFnPtr)(MzFn *, V *, const char *);
struct MzFn { MzObj h; MzFnPtr fn; int n; V env[]; };

extern const char *const mz_fnames[];
static const MzDesc *mz_ioerror_desc;
static V mz_args_v;
static _Thread_local int64_t mz_depth;
/* The Mizan functions that are running, innermost first, for the backtrace of a panic
 * (`MIZAN_BACKTRACE`, docs/debugging.md): each has its frame on its own stack. `site` is where
 * it was called from. Saved and restored together with `mz_depth`. */
typedef struct MzFrame { const struct MzFrame *prev; const char *name, *site; } MzFrame;
static _Thread_local const MzFrame *mz_frames;
/* A panic catcher (tasks, scope bodies, actor handlers): `mz_die` jumps to the innermost one
 * with the rendered panic text in `mz_caught` instead of exiting. */
/* The owners of resources (docs/resources.md), innermost last: every variable that owns a
 * resource is registered here while its scope runs, so a panic can drop what the frames it
 * leaves still own (`mz_unwind`). Per thread, and saved per task by the scheduler. */
typedef struct { V *slot; const char *site; } MzOwn;
typedef struct { MzOwn *a; int64_t n, cap; } MzDS;
static _Thread_local MzDS mz_ds;
typedef struct MzRegion MzRegion;
typedef struct MzCatch {
    jmp_buf jb;
    struct MzCatch *prev;
    int64_t depth, ds;
    const MzFrame *frames;
    MzRegion *reg;
#ifdef __wasm__
    /* wasm cannot jump: what a panic does instead (wasm_tasks.c) */
    int kind, arg;
    void *scope;
    const char *site;
#endif
} MzCatch;
static _Thread_local MzCatch *mz_catch_top;
static _Thread_local char *mz_caught;
/* The panic of a callback that C called (docs/ffi.md): it cannot leave through C frames, so it is
 * raised when the C function returns. */
static _Thread_local char *mz_cb_panic;
/* The region of the running task (below); NULL for a task whose panic is not contained. */
static _Thread_local MzRegion *mz_reg;
#ifdef __wasm__
enum { MZ_CK_JUMP, MZ_CK_SCOPE, MZ_CK_TASK, MZ_CK_TRY, MZ_CK_PAR };
static void mz_catch_push(MzCatch *c) { c->prev = mz_catch_top; c->depth = mz_depth; c->frames = mz_frames; c->ds = mz_ds.n; c->reg = mz_reg; c->kind = MZ_CK_JUMP; mz_catch_top = c; }
/* The catcher of a scope body: a panic in the body ends the scope, then goes on outwards. */
static void mz_catch_scope(MzCatch *c, void *scope, const char *site) { c->kind = MZ_CK_SCOPE; c->scope = scope; c->site = site; }
#else
static void mz_catch_push(MzCatch *c) { c->prev = mz_catch_top; c->depth = mz_depth; c->frames = mz_frames; c->ds = mz_ds.n; c->reg = mz_reg; mz_catch_top = c; }
#endif
static void mz_catch_pop(MzCatch *c) { mz_catch_top = c->prev; }
static V mz_c_smap(V r, V xs, V f, const char *site, int res);
static V mz_c_join(V r, const char *site);
static void mz_conc_free(V v);
static void mz_unlock_all(void);
static void mz_net_free(V v);
static void mz_os_free(V v);
static int mz_exit_code;
static void mz_program(void);
/* Foreign functions are declared under a private name bound to the real symbol, so their exact
   prototypes never clash with a system header's declaration of the same function. */
#ifdef __APPLE__
#define MZ_SYM(s) "_" s
#else
#define MZ_SYM(s) s
#endif

#define MZ_UNIT ((V){T_UNIT, {.i = 0}})
/* A variant with one field needs no object: the low byte of `t` is the tag of the field's value,
 * `u` is its payload, and the bits above name the variant in `mz_dtab` (so `t` is above 255). Two
 * such variants can nest (`Ok(VInt(n))`): bits 8..19 name the inner one and the bits from 20 up
 * the outer one. Everything that only counts references sees the innermost value itself: the
 * reference of such a variant is the reference of its field. Everything that asks what a value is
 * uses `MZ_KIND`, and reads variants with `mz_vd` and `mz_vf`. The same variant may also be an
 * object on the heap (a third level, for example), so every reader takes both. */
#define MZ_HEAP_TAGS (((2u << T_DYN) - (1u << T_STR)) | (1u << T_NET) | (1u << T_BYTES) | (1u << T_OS))
#define ISHEAP(v) ((MZ_HEAP_TAGS >> ((v).t & 31)) & 1)
#define MZ_INL(v) ((v).t > 255)
#define MZ_KIND(v) (MZ_INL(v) ? T_VAR : (v).t)
#define STR(v) ((MzStr *)(v).u.o)
#define VEC(v) ((MzVec *)(v).u.o)
#define BYT(v) ((MzBytes *)(v).u.o)
#define MAP(v) ((MzMap *)(v).u.o)
#define AGG(v) ((MzAgg *)(v).u.o)
#define RNG(v) ((MzRange *)(v).u.o)

static inline V mz_int(int64_t i) { V v; v.t = T_INT; v.u.i = i; return v; }
static inline V mz_sized(int t, int64_t bits) { V v; v.t = t; v.u.i = bits; return v; }
/* sized arguments of exported functions (`@export("C")`) */
static inline V mz_from_i8(int8_t x) { return mz_sized(T_I8, x); }
static inline V mz_from_i16(int16_t x) { return mz_sized(T_I16, x); }
static inline V mz_from_i32(int32_t x) { return mz_sized(T_I32, x); }
static inline V mz_from_i64(int64_t x) { return mz_sized(T_I64, x); }
static inline V mz_from_u8(uint8_t x) { return mz_sized(T_U8, x); }
static inline V mz_from_u16(uint16_t x) { return mz_sized(T_U16, x); }
static inline V mz_from_u32(uint32_t x) { return mz_sized(T_U32, (int64_t)x); }
static inline V mz_from_u64(uint64_t x) { return mz_sized(T_U64, (int64_t)x); }
static inline V mz_dur(int64_t i) { V v; v.t = T_DUR; v.u.i = i; return v; }
static inline V mz_cap(int64_t i) { V v; v.t = T_CAP; v.u.i = i; return v; }
static inline V mz_bool(int b) { V v; v.t = T_BOOL; v.u.i = b != 0; return v; }
static inline V mz_float(double f) { V v; v.t = T_FLOAT; v.u.f = f; return v; }
static inline V mz_fbits(uint64_t b) { V v; v.t = T_FLOAT; memcpy(&v.u.f, &b, 8); return v; }
static inline V mz_obj(int t, void *o) { V v; v.t = t; v.u.o = (MzObj *)o; return v; }
static inline int mz_truth(V v) { return v.t == T_BOOL && v.u.i; }
static inline int64_t mz_toi(V v) { return v.t == T_INT ? v.u.i : 0; }
/* Reference counts. A count at or above MZ_SHARED marks an object that more than one thread may
 * reach (docs/parallel.md): its count is changed with atomic operations and holds MZ_SHARED plus
 * the number of references. Every other object belongs to one task, and its count is a plain
 * integer. Objects are marked shared when they cross between tasks in parallel mode (`mz_share`);
 * handles (scopes, tasks, channel ends, actors) are shared from birth. Negative counts are
 * immortal objects (literals), never counted or freed. */
#define MZ_SHARED ((int64_t)1 << 48)
#ifdef MZ_THREADS
#define MZ_RC_LOAD(o) __atomic_load_n(&(o)->rc, __ATOMIC_RELAXED)
#define MZ_RC_INC(o) __atomic_fetch_add(&(o)->rc, 1, __ATOMIC_RELAXED)
#define MZ_RC_DEC(o) __atomic_sub_fetch(&(o)->rc, 1, __ATOMIC_ACQ_REL)
#define MZ_RC_ACQ(o) __atomic_load_n(&(o)->rc, __ATOMIC_ACQUIRE)
#else
#define MZ_RC_LOAD(o) ((o)->rc)
#define MZ_RC_INC(o) ((o)->rc++)
#define MZ_RC_DEC(o) (--(o)->rc)
#define MZ_RC_ACQ(o) ((o)->rc)
#endif
static void mz_dup_shared(V v);
static void mz_drop_shared(V v);
static inline V mz_dup(V v) {
    if (ISHEAP(v)) {
        int64_t rc = MZ_RC_LOAD(v.u.o);
        if (rc > 0) { if (rc < MZ_SHARED) v.u.o->rc = rc + 1; else mz_dup_shared(v); }
    }
    return v;
}
static void mz_free(V v);
/* Most values dropped are not on the heap: that test is made at the place, and counting is a
 * call. Forcing more of this inline makes programs up to 15% faster and their C compile up to
 * 40% slower. */
static __attribute__((noinline)) void mz_drop_heap(V v) {
    int64_t rc = MZ_RC_LOAD(v.u.o);
    if (rc <= 0) return;
    if (rc < MZ_SHARED) { v.u.o->rc = rc - 1; if (rc == 1) mz_free(v); }
    else mz_drop_shared(v);
}
static inline void mz_drop(V v) {
    if (ISHEAP(v)) mz_drop_heap(v);
}
/* Only this reference points to `o`, so it may be changed in place. An object that was shared
 * and has one reference left goes back to its task: a changed object can hold unshared values,
 * and a shared one never does (`mz_share`). In a region it is copied instead, because the region
 * cannot free the memory of an object made elsewhere. */
static inline int mz_uniq(MzObj *o) {
    int64_t rc = MZ_RC_ACQ(o);
    if (rc == 1) return 1;
    if (rc != MZ_SHARED + 1 || mz_reg) return 0;
    o->rc = 1;
    return 1;
}
/* Small operations on operands of statically known type, inlined into the generated code. */
#define MZ_INLINE static inline __attribute__((always_inline, unused))

/* ---------- memory, and the regions of contained tasks (docs/parallel.md) ----------
 *
 * A panic leaves C frames by `longjmp`, so the references they held are never dropped. For a
 * panic that ends the program that does not matter. A task whose panic is contained
 * (`s.spawn_isolated`, and every task below one) therefore has a region, which knows what to
 * release when its frames are gone:
 *
 * - every block the task allocated and still owns alone, on a doubly linked list. Such a block
 *   has a header of `MZ_HDR` bytes, so its address is 8 modulo 16, where those of `malloc` are
 *   multiples of 16: that is how `free` and `realloc` tell the two apart.
 * - how many references to each *shared* object the task holds, in its frames and in its own
 *   objects together (the ledger). References inside shared objects belong to those objects.
 *
 * An object that crosses to another task leaves the list and enters the ledger (`mz_share`);
 * `mz_give` and `mz_got` move a reference out of and into the running task. At the end of the
 * task the region drops the references of the ledger and frees the blocks of the list. A task
 * without a region pays one test per allocation. State of the runtime itself, which outlives
 * tasks or is freed by others, comes from `mz_galloc` and is never in a region. */
typedef struct MzBlk { struct MzBlk *prev, *next; } MzBlk;
#define MZ_HDR 24
#define MZ_TRACKED(p) (((uintptr_t)(p) & 15) == 8)
#define MZ_BLK(p) ((MzBlk *)((char *)(p) - MZ_HDR))
typedef struct { MzObj *o; int64_t n; int t; } MzLed;
struct MzRegion {
    MzBlk head;
    MzLed *e;    /* in the order the task first held them */
    int32_t *ix; /* hash index into `e`: 0 empty, else position + 1 */
    int64_t n, cap;
};
/* Built with -DMZ_STATS (bench/apps.sh), a program says at its end how often it allocated. */
#ifdef MZ_STATS
static uint64_t mz_allocations;
static void mz_stats(void) { fprintf(stderr, "allocations: %llu\n", (unsigned long long)mz_allocations); }
static void mz_count_alloc(void) { if (!__atomic_fetch_add(&mz_allocations, 1, __ATOMIC_RELAXED)) atexit(mz_stats); }
#else
#define mz_count_alloc() ((void)0)
#endif
static void mz_oom(void) { fflush(stdout); fputs("panic: out of memory\n", stderr); exit(1); }
static void *mz_galloc(size_t n) {
    mz_count_alloc();
    void *p = malloc(n ? n : 1);
    if (!p) mz_oom();
    return p;
}
/* NULL when the memory cannot be had. */
static void *mz_try_alloc(size_t n) {
    mz_count_alloc();
    if (!mz_reg) return malloc(n ? n : 1);
    MzBlk *b = n <= PTRDIFF_MAX - MZ_HDR ? malloc(n + MZ_HDR) : NULL;
    if (!b) return NULL;
    b->prev = &mz_reg->head; b->next = mz_reg->head.next;
    b->next->prev = b; b->prev->next = b;
    return (char *)b + MZ_HDR;
}
static void *mz_region_alloc(size_t n) {
    void *p = mz_try_alloc(n);
    if (!p) mz_oom();
    return p;
}
static inline void *mz_alloc(size_t n) { return mz_reg ? mz_region_alloc(n) : mz_galloc(n); }
static void mz_unlink(MzBlk *b) { b->prev->next = b->next; b->next->prev = b->prev; b->prev = b->next = b; }
static inline void mz_release(void *p) {
    if (MZ_TRACKED(p)) { mz_unlink(MZ_BLK(p)); p = MZ_BLK(p); }
    free(p);
}
/* A block stays in the region it is in, or in none. */
static void *mz_realloc(void *q, size_t n) {
    if (!q) return mz_alloc(n);
    if (MZ_TRACKED(q)) {
        if (n > PTRDIFF_MAX - MZ_HDR) mz_oom();
        MzBlk *b = MZ_BLK(q);
        int alone = b->next == b;
        b = realloc(b, n + MZ_HDR);
        if (!b) mz_oom();
        if (alone) b->prev = b->next = b;
        else { b->prev->next = b; b->next->prev = b; }
        return (char *)b + MZ_HDR;
    }
    void *p = realloc(q, n ? n : 1);
    if (!p) mz_oom();
    return p;
}
static void *mz_grealloc(void *q, size_t n) { return q ? mz_realloc(q, n) : mz_galloc(n); }
#define free(p) mz_release(p)
/* Frees a block that an object shared between tasks holds (a channel, an actor, a scope, a
 * socket), or the runtime itself. Such a block comes from `mz_galloc` or `mz_grealloc`, never
 * from `mz_alloc`: a task's region is released when the task ends, and only its own thread may
 * change its list. Under `-DMZ_REGION_CHECK` a block of a region ends the program here. */
static inline void mz_gfree(void *p) {
#ifdef MZ_REGION_CHECK
    if (p && MZ_TRACKED(p)) { fputs("region: a task's block is held by an object that outlives the task\n", stderr); abort(); }
#endif
    free(p);
}

/* ---------- small objects (docs/native.md, "Small objects") ----------
 * Records, variants, tuples, lists, strings, closures and `dyn` boxes of up to `MZ_SMALL` bytes
 * come from, and go back to, lists of free blocks per thread and size. Each block is its own
 * `malloc` block, so one may be freed by another thread than took it (it then serves that thread),
 * grown with `realloc`, or given to `free`. The rule that makes this safe: a block freed with
 * `mz_small_free(p, n)` holds at least `n` bytes rounded up to 16, so whatever allocates such an
 * object, or grows one, asks for that much (`mz_small`, `mz_round`). Blocks of a region are never
 * listed. Off where a tool must see each block die (AddressSanitizer), in libraries, whose
 * callers' threads come and go, and on wasm; `-DMZ_NO_POOL` turns it off too. */
#define MZ_SMALL 256
#define MZ_SMALL_KEEP 4096 /* blocks of one size a thread holds on to */
#if defined(__SANITIZE_ADDRESS__)
#define MZ_NO_POOL 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(memory_sanitizer)
#define MZ_NO_POOL 1
#endif
#endif
#if defined(MZ_LIB) || defined(__wasm__)
#define MZ_NO_POOL 1
#endif
static inline size_t mz_round(size_t n) { return n <= MZ_SMALL ? (n + 15) & ~(size_t)15 : n; }
#ifdef MZ_NO_POOL
MZ_INLINE void *mz_small(size_t n) { return mz_alloc(n); }
MZ_INLINE void mz_small_free(void *q, size_t n) { (void)n; mz_release(q); }
static void mz_pool_flush(void) {}
#else
typedef struct { void *head; int n; } MzPool;
static _Thread_local MzPool mz_pool[MZ_SMALL / 16];
MZ_INLINE void *mz_small(size_t n) {
    if (n <= MZ_SMALL && !mz_reg) {
        MzPool *p = &mz_pool[(n - 1) / 16];
        void *b = p->head;
        if (b) { p->head = *(void **)b; p->n--; return b; }
        return mz_galloc(mz_round(n));
    }
    return mz_alloc(n);
}
MZ_INLINE void mz_small_free(void *q, size_t n) {
    if (n <= MZ_SMALL && !MZ_TRACKED(q)) {
        MzPool *p = &mz_pool[(n - 1) / 16];
        if (p->n < MZ_SMALL_KEEP) { *(void **)q = p->head; p->head = q; p->n++; return; }
    }
    mz_release(q);
}
/* What a thread that ends has listed. */
static void mz_pool_flush(void) {
    for (int i = 0; i < MZ_SMALL / 16; i++) {
        while (mz_pool[i].head) { void *b = mz_pool[i].head; mz_pool[i].head = *(void **)b; mz_release(b); }
        mz_pool[i].n = 0;
    }
}
#endif

static MzRegion *mz_region_new(void) {
    MzRegion *r = mz_galloc(sizeof *r);
    memset(r, 0, sizeof *r);
    r->head.prev = r->head.next = &r->head;
    return r;
}
static uint64_t mz_led_hash(MzObj *o) { uint64_t h = ((uint64_t)(uintptr_t)o >> 3) * 0x9E3779B97F4A7C15u; return h ^ (h >> 32); }
/* The running task holds `d` more references to the shared object of `v`. */
static void mz_led(V v, int64_t d) {
    MzRegion *r = mz_reg;
    if (r->cap) {
        uint64_t m = (uint64_t)r->cap * 2 - 1;
        for (uint64_t i = mz_led_hash(v.u.o) & m; r->ix[i]; i = (i + 1) & m) {
            MzLed *e = &r->e[r->ix[i] - 1];
            /* an entry without references may name an object freed since: its address is reused */
            if (e->o == v.u.o) { e->n += d; e->t = v.t; return; }
        }
    }
    if (r->n == r->cap) {
        int64_t live = 0;
        for (int64_t i = 0; i < r->n; i++) if (r->e[i].n) r->e[live++] = r->e[i];
        r->n = live;
        if (live * 2 >= r->cap) {
            r->cap = r->cap ? r->cap * 2 : 16;
            if (r->cap > INT32_MAX / 4) mz_oom();
            r->e = mz_grealloc(r->e, (size_t)r->cap * sizeof *r->e);
            r->ix = mz_grealloc(r->ix, (size_t)r->cap * 2 * sizeof *r->ix);
        }
        memset(r->ix, 0, (size_t)r->cap * 2 * sizeof *r->ix);
        uint64_t m = (uint64_t)r->cap * 2 - 1;
        for (int64_t k = 0; k < r->n; k++) {
            uint64_t i = mz_led_hash(r->e[k].o) & m;
            while (r->ix[i]) i = (i + 1) & m;
            r->ix[i] = (int32_t)(k + 1);
        }
    }
    uint64_t m = (uint64_t)r->cap * 2 - 1, i = mz_led_hash(v.u.o) & m;
    while (r->ix[i]) i = (i + 1) & m;
    r->e[r->n] = (MzLed){v.u.o, d, v.t};
    r->ix[i] = (int32_t)++r->n;
}
static inline int mz_is_shared(V v) { return ISHEAP(v) && MZ_RC_LOAD(v.u.o) >= MZ_SHARED; }
/* A reference to a shared object leaves the running task (into a channel, a message, a result),
 * or comes to it. */
static void mz_give(V v) { if (mz_reg && mz_is_shared(v)) { v.t &= 255; mz_led(v, -1); } }
static V mz_got(V v) { if (mz_reg && mz_is_shared(v)) { V x = v; x.t &= 255; mz_led(x, 1); } return v; }
static void mz_dup_shared(V v) { v.t &= 255; MZ_RC_INC(v.u.o); if (mz_reg) mz_led(v, 1); }
/* The children of a shared object are its own, not the running task's. */
static void mz_drop_shared(V v) {
    v.t &= 255;
    MzRegion *r = mz_reg;
    if (r) mz_led(v, -1);
    if (MZ_RC_DEC(v.u.o) == MZ_SHARED) { mz_reg = NULL; mz_free(v); mz_reg = r; }
}
/* Drop a reference that belongs to the runtime, not to the running task. */
static void mz_drop_own(V v) { MzRegion *r = mz_reg; mz_reg = NULL; mz_drop(v); mz_reg = r; }
/* Release what the task of `r` still held; its frames are gone (or done), and `r` is not the
 * running region any more. */
static void mz_region_end(MzRegion *r) {
    MzRegion *cur = mz_reg;
    mz_reg = NULL;
    for (int64_t i = 0; i < r->n; i++) {
#ifdef MZ_REGION_CHECK
        if (r->e[i].n < 0) { fprintf(stderr, "region: %lld references to a value of type %d\n", (long long)r->e[i].n, r->e[i].t); abort(); }
#endif
        for (int64_t k = r->e[i].n; k > 0; k--) { V v; v.t = r->e[i].t; v.u.o = r->e[i].o; mz_drop(v); }
    }
    while (r->head.next != &r->head) { MzBlk *b = r->head.next; free((char *)b + MZ_HDR); }
    free(r->e); free(r->ix); free(r);
    mz_reg = cur;
}

/* ---------- string builder ---------- */
typedef struct { char *p; size_t n, cap; } MzSB;
static void sb_init(MzSB *b) { b->cap = 32; b->n = 0; b->p = mz_small(32); }
static void sb_put(MzSB *b, const char *s, size_t n) {
    if (b->n + n > b->cap) {
        while (b->n + n > b->cap) b->cap *= 2;
        b->p = mz_realloc(b->p, b->cap);
    }
    if (n) memcpy(b->p + b->n, s, n);
    b->n += n;
}
static void sb_puts(MzSB *b, const char *s) { sb_put(b, s, strlen(s)); }
static void sb_ch(MzSB *b, char c) { sb_put(b, &c, 1); }
static void sb_i64(MzSB *b, int64_t i) { char t[32]; int k = snprintf(t, sizeof t, "%lld", (long long)i); sb_put(b, t, (size_t)k); }
static char *sb_cstr(MzSB *b) { sb_ch(b, 0); b->n--; return b->p; }
/* The text of `b` outside any region, and `b` freed. */
static char *mz_sb_keep(MzSB *b) {
    char *p = mz_galloc(b->n + 1);
    memcpy(p, b->p, b->n); p[b->n] = 0;
    free(b->p);
    return p;
}

/* ---------- character positions ----------
 * A position in a `String` counts code points. A string whose capacity is MZ_IX_MIN bytes or more
 * has an index after its text, in the same block: the number of code points (plus 1; 0 while the
 * index is not built), and for every MZ_IX_STEP bytes the number of code points that start before
 * them. It is built by the first call that needs a position, and kept right by `mz_append`, the
 * only change made to a string in place. Immortal strings are read by several threads: each would
 * build the same index, and the count is published last. A shorter string has no index and is
 * scanned, which takes bounded time. */
#define MZ_IX_MIN 512
#define MZ_IX_STEP 256
typedef struct { uint64_t n; uint32_t at[]; } MzIx;
static inline int mz_has_ix(int64_t cap) { return cap >= MZ_IX_MIN && (uint64_t)cap < UINT32_MAX; }
static inline size_t mz_ix_off(int64_t cap) { return (sizeof(MzStr) + (size_t)cap + 1 + 7) & ~(size_t)7; }
/* The size of the block of a string of capacity `cap`. */
static inline size_t mz_str_size(int64_t cap) {
    return mz_has_ix(cap) ? mz_ix_off(cap) + sizeof(MzIx) + (size_t)(cap / MZ_IX_STEP) * sizeof(uint32_t) : sizeof(MzStr) + (size_t)cap + 1;
}
static inline MzIx *mz_ix(MzStr *s) { return (MzIx *)((char *)s + mz_ix_off(s->cap)); }
/* The code points that start in `n` bytes: the bytes that are not 10xxxxxx, eight at a time. */
static int64_t mz_u8_count(const char *s, int64_t n) {
    int64_t i = 0, c = n;
    for (; i + 8 <= n; i += 8) {
        uint64_t x; memcpy(&x, s + i, 8);
        uint64_t m = x & ~(x << 1) & UINT64_C(0x8080808080808080);
        c -= (int64_t)(((m >> 7) * UINT64_C(0x0101010101010101)) >> 56);
    }
    for (; i < n; i++) c -= ((unsigned char)s[i] & 0xC0) == 0x80;
    return c;
}
/* The code points of `s`; builds the index of a long string. */
static int64_t mz_str_count(MzStr *s) {
    if (!mz_has_ix(s->cap)) return mz_u8_count(s->s, s->len);
    MzIx *x = mz_ix(s);
    uint64_t built = __atomic_load_n(&x->n, __ATOMIC_ACQUIRE);
    if (built) return (int64_t)built - 1;
    int64_t c = 0, i = 0;
    for (; i + MZ_IX_STEP <= s->len; i += MZ_IX_STEP) {
        c += mz_u8_count(s->s + i, MZ_IX_STEP);
        __atomic_store_n(&x->at[i / MZ_IX_STEP], (uint32_t)c, __ATOMIC_RELAXED);
    }
    c += mz_u8_count(s->s + i, s->len - i);
    __atomic_store_n(&x->n, (uint64_t)c + 1, __ATOMIC_RELEASE);
    return c;
}
/* The byte offset of code point `k`, `0 <= k <= n`, where `n` is `mz_str_count(s)`. */
static int64_t mz_str_offset(MzStr *s, int64_t k, int64_t n) {
    if (n == s->len) return k; /* ASCII */
    if (k >= n) return s->len;
    int64_t i = 0, have = 0;
    if (mz_has_ix(s->cap)) {
        MzIx *x = mz_ix(s);
        int64_t lo = 0, hi = s->len / MZ_IX_STEP; /* the last step with at most `k` before it */
        while (lo < hi) {
            int64_t m = (lo + hi + 1) / 2;
            if (__atomic_load_n(&x->at[m - 1], __ATOMIC_RELAXED) <= (uint64_t)k) lo = m; else hi = m - 1;
        }
        if (lo) { i = lo * MZ_IX_STEP; have = __atomic_load_n(&x->at[lo - 1], __ATOMIC_RELAXED); }
    }
    for (; i + 8 <= s->len; i += 8) { /* whole words first */
        int64_t c = mz_u8_count(s->s + i, 8);
        if (have + c > k) break;
        have += c;
    }
    for (; i < s->len; i++)
        if (((unsigned char)s->s[i] & 0xC0) != 0x80 && have++ == k) return i;
    return s->len;
}
/* The code points before byte `off`, from the index when there is one already. */
static int64_t mz_str_position(MzStr *s, int64_t off) {
    if (mz_has_ix(s->cap)) {
        MzIx *x = mz_ix(s);
        uint64_t built = __atomic_load_n(&x->n, __ATOMIC_ACQUIRE);
        if (built) {
            if ((int64_t)built - 1 == s->len) return off;
            int64_t j = off / MZ_IX_STEP;
            int64_t before = j ? __atomic_load_n(&x->at[j - 1], __ATOMIC_RELAXED) : 0;
            return before + mz_u8_count(s->s + j * MZ_IX_STEP, off - j * MZ_IX_STEP);
        }
    }
    return mz_u8_count(s->s, off);
}

static MzStr *mz_str_alloc(int64_t n) {
    MzStr *s = mz_small(mz_str_size(n));
    s->h.rc = 1; s->len = s->cap = n; s->s[n] = 0;
    if (mz_has_ix(n)) mz_ix(s)->n = 0;
    return s;
}
static size_t mz_size(int64_t n, size_t unit);
/* Room for `cap` bytes in the text of `s`, which only the caller refers to; an index stays. */
static MzStr *mz_str_grow(MzStr *s, int64_t cap) {
    int64_t old = s->cap, steps = s->len / MZ_IX_STEP;
    mz_size(cap, 1); /* refuses a capacity whose block size would overflow */
    s = mz_realloc(s, mz_round(mz_str_size(cap)));
    s->cap = cap;
    if (mz_has_ix(cap)) {
        MzIx *x = mz_ix(s);
        if (mz_has_ix(old)) memmove(x, (char *)s + mz_ix_off(old), sizeof(MzIx) + (size_t)steps * sizeof(uint32_t));
        else x->n = 0;
    }
    return s;
}
/* `n` bytes more in `s`, which has room for them and which only the caller refers to. */
static void mz_str_extend(MzStr *s, const char *p, int64_t n) {
    int64_t old = s->len, need = old + n;
    memcpy(s->s + old, p, (size_t)n);
    s->s[need] = 0; s->len = need;
    if (!mz_has_ix(s->cap)) return;
    MzIx *x = mz_ix(s);
    if (!x->n) return;
    int64_t c = (int64_t)x->n - 1, i = old;
    for (int64_t j = old / MZ_IX_STEP + 1; j <= need / MZ_IX_STEP; j++) {
        c += mz_u8_count(s->s + i, j * MZ_IX_STEP - i);
        i = j * MZ_IX_STEP;
        x->at[j - 1] = (uint32_t)c;
    }
    x->n = (uint64_t)(c + mz_u8_count(s->s + i, need - i)) + 1;
}
static V mz_str(const char *p, int64_t n) { MzStr *s = mz_str_alloc(n); if (n) memcpy(s->s, p, (size_t)n); return mz_obj(T_STR, s); }
static V mz_cstr(const char *p) { return mz_str(p, (int64_t)strlen(p)); }
static V mz_str_imm(const char *p, int64_t n) { V v = mz_str(p, n); v.u.o->rc = -1; return v; }
static V sb_done(MzSB *b) { V v = mz_str(b->p, (int64_t)b->n); mz_small_free(b->p, b->cap); return v; }

/* ---------- containers ---------- */
static MzVec *mz_vec_new(int64_t cap) {
    MzVec *v = mz_small(sizeof(MzVec));
    v->h.rc = 1; v->len = 0; v->cap = cap > 0 ? cap : 0;
    v->a = v->cap ? mz_small((size_t)v->cap * sizeof(V)) : NULL;
    return v;
}
static void mz_vec_push(MzVec *v, V x) {
    if (v->len == v->cap) {
        v->cap = v->cap ? v->cap * 2 : 4;
        /* the first block of a list can come from the pool */
        v->a = v->a ? mz_realloc(v->a, (size_t)v->cap * sizeof(V)) : mz_small((size_t)v->cap * sizeof(V));
    }
    v->a[v->len++] = x;
}
/* The items of a new tuple (its length never changes) sit right behind its header, in one block,
 * and its `cap` is -1. The address cannot tell the two layouts apart: with an allocator that puts
 * no header between blocks, the separate items of a list may start where its header ends. */
#define MZ_INLINE_A(v) ((V *)((v) + 1))
static V mz_vec_from(int t, V *xs, int64_t n) {
    MzVec *v;
    if (t == T_TUPLE) {
        v = mz_small(sizeof(MzVec) + (size_t)n * sizeof(V));
        v->h.rc = 1; v->cap = -1; v->a = MZ_INLINE_A(v);
    } else v = mz_vec_new(n);
    if (n) memcpy(v->a, xs, (size_t)n * sizeof(V));
    v->len = n;
    return mz_obj(t, v);
}
/* The allocation size of `n` elements of `unit` bytes. `size_t` is 32 bits on wasm32, so a size
 * that does not fit must not be cut down to one that does. */
static size_t mz_size(int64_t n, size_t unit) {
    if ((uint64_t)n > (uint64_t)PTRDIFF_MAX / unit) { fflush(stdout); fputs("panic: out of memory\n", stderr); exit(1); }
    return (size_t)n * unit;
}
/* `len` bytes, not yet filled, with room for `cap` (>= len). */
static MzBytes *mz_bytes_new(int64_t len, int64_t cap) {
    MzBytes *b = mz_alloc(sizeof(MzBytes));
    b->h.rc = 1; b->len = len; b->cap = cap;
    b->p = cap ? mz_alloc(mz_size(cap, 1)) : NULL;
    return b;
}
static V mz_bytes_from(const void *p, int64_t n) {
    MzBytes *b = mz_bytes_new(n, n);
    if (n) memcpy(b->p, p, (size_t)n);
    return mz_obj(T_BYTES, b);
}
/* Make `*p` uniquely owned and `extra` bytes longer (amortized O(1) per byte), and return
 * where the new bytes go; NULL when the result is empty. */
static unsigned char *mz_bytes_grow(V *p, int64_t extra) {
    MzBytes *o = BYT(*p);
    int64_t len = o->len, need = len + extra;
    int uniq = mz_uniq(&o->h);
    if (!uniq || need > o->cap) {
        int64_t cap = extra ? (need > 2 * len ? need : 2 * len) : need;
        if (extra && cap < 16) cap = 16;
        if (uniq) {
            o->p = mz_realloc(o->p, mz_size(cap, 1));
            o->cap = cap;
        } else {
            MzBytes *c = mz_bytes_new(len, cap);
            if (len) memcpy(c->p, o->p, (size_t)len);
            mz_drop(*p);
            p->u.o = &c->h;
            o = c;
        }
    }
    o->len = need;
    return o->p ? o->p + len : NULL;
}
static V mz_list_empty(void) { return mz_obj(T_LIST, mz_vec_new(0)); }
static V mz_tuple2(V a, V b) { V xs[2] = {a, b}; return mz_vec_from(T_TUPLE, xs, 2); }
static MzVec *mz_vec_uniq(V *p) {
    MzVec *o = VEC(*p);
    if (mz_uniq(&o->h)) return o;
    MzVec *c = mz_vec_new(o->len);
    for (int64_t i = 0; i < o->len; i++) c->a[i] = mz_dup(o->a[i]);
    c->len = o->len;
    mz_drop(*p);
    p->u.o = &c->h;
    return c;
}
static MzMap *mz_map_new(void) {
    MzMap *m = mz_alloc(sizeof(MzMap));
    m->h.rc = 1; m->len = m->nl = m->cap = 0; m->t = NULL;
    return m;
}
static V mz_map_empty(void) { return mz_obj(T_MAP, mz_map_new()); }
MZ_INLINE MzCur mz_cur(const MzMap *m) { return (MzCur){m, 0, 0}; }
MZ_INLINE int mz_step(MzCur *c, V **k, V **v) {
    if (c->i >= c->m->nl) return 0;
    MzLeaf *l = c->m->t[c->i].l;
    *k = &l->a[c->j]; *v = &l->a[l->cap + c->j];
    if (++c->j == l->n) { c->j = 0; c->i++; }
    return 1;
}
static MzLeaf *mz_leaf_new(int cap) {
    MzLeaf *l = mz_alloc(sizeof(MzLeaf) + 2 * (size_t)cap * sizeof(V));
    l->n = 0; l->cap = cap;
    return l;
}
/* Room for one more leaf at position `i` of the top level. */
static void mz_top_open(MzMap *m, int64_t i) {
    if (m->nl == m->cap) { m->cap = m->cap ? m->cap * 2 : 1; m->t = mz_realloc(m->t, mz_size(m->cap, sizeof(MzTop))); }
    memmove(m->t + i + 1, m->t + i, (size_t)(m->nl - i) * sizeof(MzTop));
    m->nl++;
}
/* Insert an entry at position `j` of leaf `i` (`i` is 0 in an empty map); k and v owned. */
static void mz_map_put_at(MzMap *m, int64_t i, int j, V k, V v) {
    m->len++;
    if (!m->nl) { mz_top_open(m, 0); m->t[0].l = mz_leaf_new(4); }
    MzLeaf *l = m->t[i].l;
    if (l->n == l->cap) {
        if (l->cap < MZ_LEAF) {
            int cap = l->cap * 2 < MZ_LEAF ? l->cap * 2 : MZ_LEAF;
            MzLeaf *g = mz_leaf_new(cap);
            memcpy(g->a, l->a, (size_t)l->n * sizeof(V));
            memcpy(g->a + cap, l->a + l->cap, (size_t)l->n * sizeof(V));
            g->n = l->n;
            free(l);
            m->t[i].l = l = g;
        } else {
            /* Split in half; after the last entry of the map, start a new leaf, so that keys
             * that come in order fill theirs. */
            int keep = i == m->nl - 1 && j == l->n ? l->n : l->n / 2, more = l->n - keep;
            MzLeaf *g = mz_leaf_new(MZ_LEAF);
            memcpy(g->a, l->a + keep, (size_t)more * sizeof(V));
            memcpy(g->a + MZ_LEAF, l->a + l->cap + keep, (size_t)more * sizeof(V));
            g->n = more; l->n = keep;
            mz_top_open(m, i + 1);
            m->t[i + 1].l = g;
            if (more) m->t[i + 1].key = g->a[0];
            if (j > keep || !more) { i++; j -= keep; l = g; }
        }
    }
    V *ks = l->a, *vs = l->a + l->cap;
    memmove(ks + j + 1, ks + j, (size_t)(l->n - j) * sizeof(V));
    memmove(vs + j + 1, vs + j, (size_t)(l->n - j) * sizeof(V));
    ks[j] = k; vs[j] = v; l->n++;
    if (j == 0) m->t[i].key = k;
}
/* Add an entry whose key is above every key of `m`. */
static void mz_map_add_last(MzMap *m, V k, V v) {
    int64_t i = m->nl ? m->nl - 1 : 0;
    mz_map_put_at(m, i, m->nl ? m->t[i].l->n : 0, k, v);
}
/* Take out the entry at `j` of leaf `i`, whose key and value the caller now owns. */
static void mz_map_cut(MzMap *m, int64_t i, int j) {
    MzLeaf *l = m->t[i].l;
    V *ks = l->a, *vs = l->a + l->cap;
    memmove(ks + j, ks + j + 1, (size_t)(l->n - j - 1) * sizeof(V));
    memmove(vs + j, vs + j + 1, (size_t)(l->n - j - 1) * sizeof(V));
    l->n--; m->len--;
    if (l->n && j == 0) m->t[i].key = ks[0];
    /* Join two neighbours that are half a leaf together, so removals leave no trail of small leaves. */
    int64_t a = i + 1 < m->nl ? i : i - 1;
    int gone = l->n == 0;
    if (!gone && a >= 0 && m->t[a].l->n + m->t[a + 1].l->n <= MZ_LEAF / 2) {
        MzLeaf *x = m->t[a].l, *y = m->t[a + 1].l, *g = mz_leaf_new(MZ_LEAF);
        memcpy(g->a, x->a, (size_t)x->n * sizeof(V));
        memcpy(g->a + x->n, y->a, (size_t)y->n * sizeof(V));
        memcpy(g->a + MZ_LEAF, x->a + x->cap, (size_t)x->n * sizeof(V));
        memcpy(g->a + MZ_LEAF + x->n, y->a + y->cap, (size_t)y->n * sizeof(V));
        g->n = x->n + y->n;
        free(x);
        m->t[a].l = g;
        i = a + 1; gone = 1;
    }
    if (gone) {
        free(m->t[i].l);
        memmove(m->t + i, m->t + i + 1, (size_t)(m->nl - i - 1) * sizeof(MzTop));
        m->nl--;
    }
}
static MzMap *mz_map_copy(const MzMap *o) {
    MzMap *c = mz_map_new();
    if (!o->nl) return c;
    c->len = o->len; c->nl = c->cap = o->nl;
    c->t = mz_alloc((size_t)o->nl * sizeof(MzTop));
    for (int64_t i = 0; i < o->nl; i++) {
        const MzLeaf *l = o->t[i].l;
        MzLeaf *g = mz_leaf_new(l->cap);
        for (int j = 0; j < l->n; j++) { g->a[j] = mz_dup(l->a[j]); g->a[g->cap + j] = mz_dup(l->a[l->cap + j]); }
        g->n = l->n;
        c->t[i].l = g; c->t[i].key = g->a[0];
    }
    return c;
}
static MzMap *mz_map_uniq(V *p) {
    MzMap *o = MAP(*p);
    if (mz_uniq(&o->h)) return o;
    MzMap *c = mz_map_copy(o);
    mz_drop(*p);
    p->u.o = &c->h;
    return c;
}
static V mz_box(int t, const MzDesc *d, const V *f) {
    MzAgg *a = mz_small(sizeof(MzAgg) + (size_t)d->n * sizeof(V));
    a->h.rc = 1; a->d = d;
    if (d->n) memcpy(a->f, f, (size_t)d->n * sizeof(V));
    return mz_obj(t, a);
}
/* A record or variant of `d` with the fields `f`, which it takes. */
static inline V mz_agg(int t, const MzDesc *d, const V *f) {
    if (d->ix && d->ix < 2048) {
        int t = f[0].t;
        if (t <= 255) { V v = f[0]; v.t = t | d->ix << 8; return v; }
        if (t < 1 << 20) { V v = f[0]; v.t = t | d->ix << 20; return v; }
    }
    return mz_box(t, d, f);
}
static MzAgg *mz_agg_uniq(V *p) {
    MzAgg *o = AGG(*p);
    if (mz_uniq(&o->h)) return o;
    V tmp[64];
    V *f = o->d->n <= 64 ? tmp : mz_alloc((size_t)o->d->n * sizeof(V));
    for (int i = 0; i < o->d->n; i++) f[i] = mz_dup(o->f[i]);
    V c = mz_box(p->t, o->d, f);
    if (f != tmp) free(f);
    mz_drop(*p);
    *p = c;
    return AGG(c);
}
static V mz_range_v(int64_t lo, int64_t hi) {
    MzRange *r = mz_alloc(sizeof(MzRange));
    r->h.rc = 1; r->lo = lo; r->hi = hi;
    return mz_obj(T_RANGE, r);
}
static V mz_closure(MzFnPtr fn, int n, const V *env) {
    MzFn *f = mz_small(sizeof(MzFn) + (size_t)n * sizeof(V));
    f->h.rc = 1; f->fn = fn; f->n = n;
    if (n) memcpy(f->env, env, (size_t)n * sizeof(V));
    return mz_obj(T_FUNC, f);
}
static V mz_fn_imm(MzFnPtr fn) { V v = mz_closure(fn, 0, NULL); v.u.o->rc = -1; return v; }

/* ---------- `dyn Trait` values (docs/dyn.md) ----------
 * A box holding a value and the vtable of its type's impl of the trait: one generic function
 * pointer per trait method, in declaration order, each cast back to its exact type at the call.
 * Copies share the box; an `inout self` method changes the value inside after making the box
 * unique (`mz_mut_dyn`). */
typedef V (*MzAnyFn)(void);
typedef struct MzVt { const char *tname; const MzAnyFn *m; } MzVt;
typedef struct { MzObj h; const MzVt *vt; V v; } MzDyn;
#define DYN(v) ((MzDyn *)(v).u.o)
static V mz_dyn(const MzVt *vt, V x) {
    MzDyn *d = mz_small(sizeof(MzDyn));
    d->h.rc = 1; d->vt = vt; d->v = x;
    return mz_obj(T_DYN, d);
}
/* The value inside an owned `dyn` value, owned; the box is released. */
static V mz_undyn(V d) { V x = mz_dup(DYN(d)->v); mz_drop(d); return x; }
/* The place of the value inside `*p`, whose box is made unique first. */
static V *mz_mut_dyn(V *p) {
    MzDyn *d = DYN(*p);
    if (!mz_uniq(&d->h)) {
        V c = mz_dyn(d->vt, mz_dup(d->v));
        mz_drop(*p);
        *p = c;
    }
    return &DYN(*p)->v;
}

static void mz_free(V v) {
    v.t &= 255;
    switch (v.t) {
    case T_STR: mz_small_free(v.u.o, mz_str_size(STR(v)->cap)); break;
    case T_RANGE: free(v.u.o); break;
    case T_LIST: case T_TUPLE: case T_ARGS: {
        MzVec *o = VEC(v);
        for (int64_t i = 0; i < o->len; i++) mz_drop(o->a[i]);
        if (o->cap < 0) mz_small_free(o, sizeof(MzVec) + (size_t)o->len * sizeof(V));
        else {
            if (o->a) mz_small_free(o->a, (size_t)o->cap * sizeof(V));
            mz_small_free(o, sizeof(MzVec));
        }
        break;
    }
    case T_MAP: {
        MzMap *m = MAP(v);
        for (int64_t i = 0; i < m->nl; i++) {
            MzLeaf *l = m->t[i].l;
            for (int j = 0; j < l->n; j++) { mz_drop(l->a[j]); mz_drop(l->a[l->cap + j]); }
            free(l);
        }
        free(m->t); free(m); break;
    }
    case T_REC: case T_VAR: {
        MzAgg *a = AGG(v);
        int n = a->d->n;
        for (int i = 0; i < n; i++) mz_drop(a->f[i]);
        mz_small_free(a, sizeof(MzAgg) + (size_t)n * sizeof(V));
        break;
    }
    case T_FUNC: {
        MzFn *f = (MzFn *)v.u.o;
        int n = f->n;
        for (int i = 0; i < n; i++) mz_drop(f->env[i]);
        mz_small_free(f, sizeof(MzFn) + (size_t)n * sizeof(V));
        break;
    }
    case T_DYN: mz_drop(DYN(v)->v); mz_small_free(v.u.o, sizeof(MzDyn)); break;
    case T_BYTES: free(BYT(v)->p); free(v.u.o); break;
    case T_NET: mz_net_free(v); break;
    case T_OS: mz_os_free(v); break;
    default: mz_conc_free(v); break;
    }
}

/* ---------- Option / Result ---------- */
static const int mz_fid_value[1] = {0};
static const int mz_fid_error[1] = {1};
static const char *const mz_fn_value[1] = {"value"};
static const char *const mz_fn_error[1] = {"error"};
static const MzDesc MZ_D_SOME = {"Some", "Option", VID_SOME, 1, mz_fid_value, mz_fn_value, NULL, NULL, 1};
static const MzDesc MZ_D_NONE = {"None", "Option", VID_NONE, 0, NULL, NULL, NULL};
static const MzDesc MZ_D_OK = {"Ok", "Result", VID_OK, 1, mz_fid_value, mz_fn_value, NULL, NULL, 2};
static const MzDesc MZ_D_ERR = {"Err", "Result", VID_ERR, 1, mz_fid_error, mz_fn_error, NULL, NULL, 3};
/* The descriptor, the number of fields and field `i` (borrowed) of a variant of either form. */
static inline const MzDesc *mz_vd(V v) { return MZ_INL(v) ? mz_dtab[v.t >> 20 ? v.t >> 20 : v.t >> 8] : AGG(v)->d; }
/* The tag of the field of a variant without an object. */
static inline int mz_inner_t(int t) { return t >> 20 ? t & 0xfffff : t & 255; }
static inline V mz_vf(V v, int i) { if (!MZ_INL(v)) return AGG(v)->f[i]; v.t = mz_inner_t(v.t); return v; }
/* The fields of a record or variant, `one` holding the field of a variant without an object. */
static inline const V *mz_vfs(V v, V *one) { if (!MZ_INL(v)) return AGG(v)->f; *one = v; one->t = mz_inner_t(v.t); return one; }
/* `None` and every enum variant without fields is one immortal object. */
static MzAgg mz_none_o = {{-1}, &MZ_D_NONE};
static V mz_some(V x) { return mz_agg(T_VAR, &MZ_D_SOME, &x); }
static V mz_none(void) { return mz_obj(T_VAR, &mz_none_o); }
static V mz_ok(V x) { return mz_agg(T_VAR, &MZ_D_OK, &x); }
static V mz_err(V x) { return mz_agg(T_VAR, &MZ_D_ERR, &x); }
/* Run the `drop` blocks of the resources inside `v` (docs/resources.md): a record's own block,
 * then its fields last to first; tuple items last to first, list items first to last. A moved
 * variable holds Unit, which drops nothing. Reference counts are not touched. */
static void mz_rdrop(V v, const char *site) {
    if (v.t == T_REC || MZ_KIND(v) == T_VAR) {
        const MzDesc *d = mz_vd(v);
        if (d->drop) d->drop(v, site);
        for (int i = d->n - 1; i >= 0; i--) mz_rdrop(mz_vf(v, i), site);
    } else if (v.t == T_TUPLE) {
        for (int64_t i = VEC(v)->len - 1; i >= 0; i--) mz_rdrop(VEC(v)->a[i], site);
    } else if (v.t == T_LIST) {
        for (int64_t i = 0; i < VEC(v)->len; i++) mz_rdrop(VEC(v)->a[i], site);
    }
}
static void mz_own(V *slot, const char *site) {
    if (mz_ds.n == mz_ds.cap) {
        mz_ds.cap = mz_ds.cap ? mz_ds.cap * 2 : 64;
        mz_ds.a = mz_grealloc(mz_ds.a, (size_t)mz_ds.cap * sizeof *mz_ds.a);
    }
    mz_ds.a[mz_ds.n].slot = slot; mz_ds.a[mz_ds.n].site = site; mz_ds.n++;
}
static void mz_disown(int64_t k) { mz_ds.n -= k; }
static int mz_is_optres(V v) {
    if (MZ_KIND(v) != T_VAR) return 0;
    const MzDesc *d = mz_vd(v);
    /* the built-in descriptors first, without comparing names */
    if (d == &MZ_D_SOME || d == &MZ_D_NONE || d == &MZ_D_OK || d == &MZ_D_ERR) return 1;
    return d->ename && (!strcmp(d->ename, "Option") || !strcmp(d->ename, "Result"));
}

/* ---------- formatting ---------- */
/* A number with a fraction and at most 15 digits, such as 12.5 or 0.001, without trying one
 * precision after the other: it is `m / 10^k` for the smallest `k` for which an integer `m`
 * gives `f` back (both are exact doubles, so the quotient is what the digits are read as).
 * Below 2^49 two such decimals are not read as one double, so these are the shortest digits. */
static int sb_short_float(MzSB *b, double f) {
    double ten = 1;
    for (int k = 1; k <= 15; k++) {
        ten *= 10;
        double m = trunc(f * ten + (f < 0 ? -0.5 : 0.5));
        if (!(fabs(m) < 5e14)) return 0;
        if (m / ten != f) continue;
        uint64_t u = (uint64_t)fabs(m);
        char dig[40];
        int n = sizeof dig, frac = k;
        for (; frac > 0; frac--, u /= 10) dig[--n] = (char)('0' + u % 10);
        dig[--n] = '.';
        do dig[--n] = (char)('0' + u % 10); while (u /= 10);
        if (signbit(f)) dig[--n] = '-';
        sb_put(b, dig + n, sizeof dig - (size_t)n);
        return 1;
    }
    return 0;
}
static void sb_float(MzSB *b, double f) {
    if (isnan(f)) { sb_puts(b, "NaN"); return; }
    if (isinf(f)) { sb_puts(b, f < 0 ? "-inf" : "inf"); return; }
    char buf[64];
    if (f == trunc(f) && fabs(f) < 1e15) { snprintf(buf, sizeof buf, "%.1f", f); sb_puts(b, buf); return; }
    if (sb_short_float(b, f)) return;
    int p;
    for (p = 1; p <= 17; p++) {
        snprintf(buf, sizeof buf, "%.*e", p - 1, f);
        if (strtod(buf, NULL) == f) break;
    }
    /* buf: [-]d[.ddd]e[+-]xx -> plain decimal, as Rust's Display for f64 prints it */
    const char *s = buf;
    if (*s == '-') { sb_ch(b, '-'); s++; }
    char dig[32]; int nd = 0;
    while (*s && *s != 'e') { if (*s != '.') dig[nd++] = *s; s++; }
    int ex = atoi(s + 1);
    while (nd > 1 && dig[nd - 1] == '0') nd--;
    int pos = ex + 1;
    if (pos <= 0) {
        sb_puts(b, "0.");
        for (int i = 0; i < -pos; i++) sb_ch(b, '0');
        sb_put(b, dig, (size_t)nd);
    } else if (pos >= nd) {
        sb_put(b, dig, (size_t)nd);
        for (int i = nd; i < pos; i++) sb_ch(b, '0');
    } else {
        sb_put(b, dig, (size_t)pos); sb_ch(b, '.'); sb_put(b, dig + pos, (size_t)(nd - pos));
    }
}
static void sb_quote(MzSB *b, const char *s, int64_t n) {
    sb_ch(b, '"');
    for (int64_t i = 0; i < n; i++) {
        char c = s[i];
        if (c == '"') sb_puts(b, "\\\"");
        else if (c == '\\') sb_puts(b, "\\\\");
        else if (c == '\n') sb_puts(b, "\\n");
        else if (c == '\t') sb_puts(b, "\\t");
        else sb_ch(b, c);
    }
    sb_ch(b, '"');
}
/* The name of a type or variant as declared, without the module that tells it from others (names.rs). */
static const char *mz_plain(const char *name) { const char *c; while ((c = strchr(name, ':'))) name = c + 1; return name; }
static void sb_show(MzSB *b, V v, int top);
static void mz_conc_show(MzSB *b, V v);
static void mz_net_show(MzSB *b, V v);
static void mz_os_show(MzSB *b, V v);
static void sb_fields(MzSB *b, const MzDesc *d, const V *f) {
    for (int i = 0; i < d->n; i++) {
        if (i) sb_puts(b, ", ");
        sb_puts(b, d->fnames[i]); sb_puts(b, ": "); sb_show(b, f[i], 0);
    }
}
static void sb_show(MzSB *b, V v, int top) {
    switch (MZ_KIND(v)) {
    case T_UNIT: sb_puts(b, "()"); break;
    case T_INT: case T_I8: case T_I16: case T_I32: case T_I64: case T_U8: case T_U16: case T_U32: sb_i64(b, v.u.i); break;
    case T_U64: { char t[32]; int k = snprintf(t, sizeof t, "%llu", (unsigned long long)(uint64_t)v.u.i); sb_put(b, t, (size_t)k); break; }
    case T_FLOAT: sb_float(b, v.u.f); break;
    case T_BOOL: sb_puts(b, v.u.i ? "true" : "false"); break;
    case T_STR: if (top) sb_put(b, STR(v)->s, (size_t)STR(v)->len); else sb_quote(b, STR(v)->s, STR(v)->len); break;
    case T_LIST: case T_TUPLE: {
        MzVec *o = VEC(v);
        sb_ch(b, v.t == T_LIST ? '[' : '(');
        for (int64_t i = 0; i < o->len; i++) { if (i) sb_puts(b, ", "); sb_show(b, o->a[i], 0); }
        sb_ch(b, v.t == T_LIST ? ']' : ')');
        break;
    }
    case T_MAP: {
        MzCur c = mz_cur(MAP(v)); V *k, *x; int first = 1;
        sb_ch(b, '{');
        for (; mz_step(&c, &k, &x); first = 0) { if (!first) sb_puts(b, ", "); sb_show(b, *k, 0); sb_puts(b, ": "); sb_show(b, *x, 0); }
        sb_ch(b, '}');
        break;
    }
    case T_REC:
        /* `std.secret`'s `Secret` does not print what it holds. */
        if (AGG(v)->d->n == 1 && !strcmp(AGG(v)->d->name, "Secret") && !strcmp(AGG(v)->d->fnames[0], "masked_secret")) { sb_puts(b, "***"); break; }
        sb_puts(b, mz_plain(AGG(v)->d->name)); sb_ch(b, '('); sb_fields(b, AGG(v)->d, AGG(v)->f); sb_ch(b, ')'); break;
    case T_VAR: {
        const MzDesc *d = mz_vd(v);
        V one;
        if (d->n == 0) sb_puts(b, mz_plain(d->name));
        else if (mz_is_optres(v)) { sb_puts(b, mz_plain(d->name)); sb_ch(b, '('); sb_show(b, mz_vf(v, 0), 0); sb_ch(b, ')'); }
        else { sb_puts(b, mz_plain(d->name)); sb_ch(b, '('); sb_fields(b, d, mz_vfs(v, &one)); sb_ch(b, ')'); }
        break;
    }
    case T_RANGE: sb_i64(b, RNG(v)->lo); sb_puts(b, "..<"); sb_i64(b, RNG(v)->hi); break;
    case T_BYTES: {
        MzBytes *o = BYT(v);
        sb_puts(b, "Bytes(");
        for (int64_t i = 0; i < o->len; i++) {
            if (i) sb_ch(b, ' ');
            sb_ch(b, "0123456789abcdef"[o->p[i] >> 4]);
            sb_ch(b, "0123456789abcdef"[o->p[i] & 15]);
        }
        sb_ch(b, ')');
        break;
    }
    case T_FUNC: sb_puts(b, "<fn>"); break;
    case T_DYN: sb_show(b, DYN(v)->v, top); break;
    case T_SCOPE: case T_TASK: case T_SEND: case T_RECV: case T_ACTOR: mz_conc_show(b, v); break;
    case T_NET: mz_net_show(b, v); break;
    case T_OS: mz_os_show(b, v); break;
    case T_DUR: if (v.u.i % 1000 == 0) { sb_i64(b, v.u.i / 1000); sb_ch(b, 's'); } else { sb_i64(b, v.u.i); sb_puts(b, "ms"); } break;
    case T_CAP: {
        /* as the interpreter's `Debug` output; the real environment's index is usize::MAX */
        static const char *const n[] = {"<System>", "<Out>", "<Fs>", "<FsRead>", "<Clock>", "<Env(18446744073709551615)>", "<Process>", "<SecureRandom>", "<In>", "<ErrOut>", "<Signals>"};
        sb_puts(b, n[v.u.i]); break;
    }
    case T_ARGS: {
        MzVec *o = VEC(v);
        sb_puts(b, "Args(");
        for (int64_t i = 0; i < o->len; i++) { if (i) sb_puts(b, ", "); sb_quote(b, STR(o->a[i])->s, STR(o->a[i])->len); }
        sb_ch(b, ')');
        break;
    }
    }
}
static char *mz_show_c(V v, int top) { MzSB b; sb_init(&b); sb_show(&b, v, top); return sb_cstr(&b); }

/* ---------- panics ---------- */
#if defined(__GNUC__) || defined(__clang__)
#define MZ_NORET __attribute__((noreturn))
#else
#define MZ_NORET
#endif
/* `b` (a rendered panic) gets the note that a `drop` block panicked while it unwound, from
 * that second panic's rendered text `t`: its message line and location. */
static void mz_unwind_note(MzSB *b, const char *t) {
    const char *m = t;
    if (!strncmp(m, "panic: ", 7)) m += 7;
    const char *me = strchr(m, '\n');
    const char *l = strstr(t, "--> ");
    sb_puts(b, "  = while unwinding, a `drop` block panicked: ");
    sb_put(b, m, me ? (size_t)(me - m) : strlen(m));
    if (l) {
        l += 4;
        const char *le = strchr(l, '\n');
        sb_puts(b, " (at "); sb_put(b, l, le ? (size_t)(le - l) : strlen(l)); sb_ch(b, ')');
    }
    sb_ch(b, '\n');
}
#ifdef __wasm__
/* wasm cannot leave a `drop` block that panics, so the unwinding it interrupted goes on from the
 * second panic's `mz_die` (which never returns): one level per drop in progress. */
typedef struct { MzSB *b; int64_t to, mark; MzCatch *ct; } MzUnw;
static MzUnw mz_unw[256];
static int mz_nunw;
#endif
/* A panic leaves the frames above the catcher (or every frame): drop what they still own,
 * innermost first. A drop that panics is stopped and noted on the first panic, and the other
 * drops still run. */
static void mz_unwind(int64_t to, MzSB *b) {
    while (mz_ds.n > to) {
        MzOwn o = mz_ds.a[--mz_ds.n];
        V v = *o.slot;
        *o.slot = MZ_UNIT;
        if (v.t != T_REC && MZ_KIND(v) != T_VAR && v.t != T_TUPLE && v.t != T_LIST) continue;
#ifdef __wasm__
        if (mz_nunw == 256) continue;
        mz_unw[mz_nunw++] = (MzUnw){b, to, mz_ds.n, mz_catch_top};
        mz_rdrop(v, o.site);
        mz_nunw--;
#else
        MzCatch c;
        mz_catch_push(&c);
        if (!setjmp(c.jb)) {
            mz_rdrop(v, o.site);
            mz_catch_pop(&c);
        } else {
            mz_unwind_note(b, mz_caught);
            free(mz_caught);
        }
#endif
    }
}
#ifdef MZ_WASM_TASKS
static MZ_NORET void mz_ss_unwind(MzCatch *c, char *text);
#endif
/* The line of `site`, the text `  --> file:line:col`, into `b`. */
static void mz_bt_site(MzSB *b, const char *site) {
    const char *p = strstr(site, "--> ");
    if (!p) return;
    p += 4;
    const char *e = strchr(p, '\n');
    sb_puts(b, " at ");
    sb_put(b, p, e ? (size_t)(e - p) : strlen(p));
}
/* The backtrace of the panic text `b`, when `MIZAN_BACKTRACE` asks for it: each function with
 * the line it had reached, which for the innermost is the line of the panic. A text that has one,
 * from the task where it happened, keeps that one. Of a deep stack the middle is left out. */
static void mz_backtrace(MzSB *b) {
    const char *want = getenv("MIZAN_BACKTRACE");
    if (!want || !*want || !strcmp(want, "0") || !mz_frames) return;
    sb_ch(b, 0); b->n--;
    if (strstr(b->p, "\nbacktrace:\n")) return;
    const char *at = strstr(b->p, "--> ");
    char *here = NULL;
    if (at) {
        const char *e = strchr(at, '\n');
        size_t n = e ? (size_t)(e - at) : strlen(at);
        here = mz_galloc(n + 1); memcpy(here, at, n); here[n] = 0;
    }
    int64_t depth = 0;
    for (const MzFrame *f = mz_frames; f; f = f->prev) depth++;
    sb_puts(b, "backtrace:\n");
    const char *site = here;
    int64_t i = 0;
    for (const MzFrame *f = mz_frames; f; f = f->prev, i++) {
        if (i < 20 || i >= depth - 10) {
            sb_puts(b, "  "); sb_i64(b, i); sb_puts(b, ": "); sb_puts(b, f->name);
            if (site) mz_bt_site(b, site);
            sb_ch(b, '\n');
        } else if (i == 20 && depth > 30) {
            sb_puts(b, "  ... "); sb_i64(b, depth - 30); sb_puts(b, " more\n");
        }
        site = f->site;
    }
    free(here);
}
/* Leave the screen that `Out.set_screen` set up, if any (os.c). */
static void (*mz_screen_leave)(void);

static MZ_NORET void mz_die(MzSB *b) {
    mz_unlock_all();
#ifndef __wasm__
    mz_backtrace(b);
#endif
#ifdef __wasm__
    /* A `drop` block panicked while a panic unwound (under the same catcher, so in the same
     * task): finish the unwinding it interrupted, then go on with the first panic. */
    while (mz_nunw > 0 && mz_unw[mz_nunw - 1].ct == mz_catch_top) {
        MzUnw u = mz_unw[mz_nunw - 1];
        mz_unwind(u.mark, b);
        mz_nunw--;
        mz_unwind_note(u.b, sb_cstr(b));
        b = u.b;
        mz_unwind(u.to, b);
    }
#endif
#ifdef MZ_WASM_TASKS
    /* No unwinding of the C stack: the innermost catcher that is not a `par_map` worker handles
       the panic where it happened (wasm_tasks.c), after the drops of what the frames above it
       own. */
    while (mz_catch_top && mz_catch_top->kind != MZ_CK_JUMP) {
        MzCatch *c = mz_catch_top;
        mz_reg = c->reg;
        mz_unwind(c->ds, b);
        mz_catch_top = c->prev;
        mz_depth = c->depth;
        mz_frames = c->frames;
        if (c->kind == MZ_CK_PAR) continue;
        mz_ss_unwind(c, mz_sb_keep(b));
    }
#endif
    if (mz_catch_top) {
        MzCatch *c = mz_catch_top;
        mz_reg = c->reg;
        mz_unwind(c->ds, b);
        mz_catch_top = c->prev;
        mz_depth = c->depth;
        mz_frames = c->frames;
        mz_caught = mz_sb_keep(b);
        longjmp(c->jb, 1);
    }
    mz_unwind(0, b);
    fflush(stdout);
    /* the message is to be read on the screen the program leaves behind */
    if (mz_screen_leave) mz_screen_leave();
    fwrite(b->p, 1, b->n, stderr);
    fflush(stderr);
    exit(1);
}
static MZ_NORET void __attribute__((unused)) mz_cb_raise(void) {
    MzSB b; sb_init(&b);
    sb_puts(&b, mz_cb_panic);
    free(mz_cb_panic);
    mz_cb_panic = NULL;
    mz_die(&b);
}
static MZ_NORET void __attribute__((unused)) mz_cb_lost(void) {
    fflush(stdout); /* what the program printed before this */
    fputs("fatal: C called a callback after the foreign call that passed it had returned, or from another thread; a function that keeps a callback needs `user_data` (docs/ffi.md)\n", stderr);
    abort();
}
static MZ_NORET void mz_panic(const char *site, const char *msg) {
    MzSB b; sb_init(&b);
    sb_puts(&b, "panic: "); sb_puts(&b, msg); sb_ch(&b, '\n'); sb_puts(&b, site);
    mz_die(&b);
}
static MZ_NORET void mz_panicf(const char *site, const char *fmt, ...) {
    char buf[512];
    va_list ap; va_start(ap, fmt); vsnprintf(buf, sizeof buf, fmt, ap); va_end(ap);
    mz_panic(site, buf);
}
static MZ_NORET void mz_contract(const char *site, const char *msg, int n, const char *const *names, const V *vals, const char *extra) {
    MzSB b; sb_init(&b);
    sb_puts(&b, "panic: "); sb_puts(&b, msg); sb_ch(&b, '\n'); sb_puts(&b, site);
    if (n > 0) {
        sb_puts(&b, "  = where ");
        for (int i = 0; i < n; i++) { if (i) sb_puts(&b, ", "); sb_puts(&b, names[i]); sb_puts(&b, " = "); sb_show(&b, vals[i], 0); }
        sb_ch(&b, '\n');
    }
    if (extra) { sb_puts(&b, "  = "); sb_puts(&b, extra); sb_ch(&b, '\n'); }
    mz_die(&b);
}
static MZ_NORET void mz_panic_v(const char *site, const char *pre, V v) {
    MzSB b; sb_init(&b);
    sb_puts(&b, "panic: "); sb_puts(&b, pre); sb_show(&b, v, 0); sb_ch(&b, '\n'); sb_puts(&b, site);
    mz_die(&b);
}
static MZ_NORET void mz_panic_refine(const char *site, V msg) {
    MzSB b; sb_init(&b);
    sb_puts(&b, "panic: refinement violated: "); sb_put(&b, STR(msg)->s, (size_t)STR(msg)->len); sb_ch(&b, '\n'); sb_puts(&b, site);
    mz_die(&b);
}
MZ_INLINE void mz_enter(MzFrame *frame, const char *name, const char *site) {
    if (mz_depth >= 10000) mz_panic(site, "call depth limit of 10000 exceeded (unbounded recursion?)");
    mz_depth++;
#ifdef __wasm__
    (void)frame; (void)name;
#else
    frame->prev = mz_frames; frame->name = name; frame->site = site;
    mz_frames = frame;
#endif
}
MZ_INLINE void mz_leave(void) {
    mz_depth--;
#ifndef __wasm__
    mz_frames = mz_frames->prev;
#endif
}
static MZ_NORET void mz_nomethod(const char *m, V r, const char *site) {
    MzSB b; sb_init(&b);
    sb_puts(&b, "internal error: no built-in method `"); sb_puts(&b, m); sb_puts(&b, "` for "); sb_show(&b, r, 0);
    mz_panic(site, sb_cstr(&b));
}

/* ---------- order and equality (the interpreter's cmp_values / values_eq) ---------- */
static int mz_rank(V v) {
    switch (MZ_KIND(v)) {
    case T_UNIT: return 0; case T_BOOL: return 1; case T_INT: return 2; case T_FLOAT: return 3; case T_STR: return 4;
    case T_TUPLE: return 5; case T_LIST: return 6; case T_MAP: return 7; case T_REC: return 8; case T_VAR: return 9;
    case T_RANGE: return 10; case T_DUR: return 11; case T_BYTES: return 13; default: return MZ_ISSIZED(v.t) ? 2 : 12;
    }
}
static int mz_c3(int64_t a, int64_t b) { return a < b ? -1 : a > b; }
static int mz_cmp(V a, V b);
static int mz_cmp_seq(const V *x, int64_t nx, const V *y, int64_t ny) {
    int64_t n = nx < ny ? nx : ny;
    for (int64_t i = 0; i < n; i++) { int c = mz_cmp(x[i], y[i]); if (c) return c; }
    return mz_c3(nx, ny);
}
static int mz_strcmp3(const char *a, const char *b) { int c = strcmp(a, b); return c < 0 ? -1 : c > 0; }
/* Variants in either form. */
static int mz_cmp_var(V a, V b) {
    const MzDesc *x = mz_vd(a), *y = mz_vd(b);
    int c = mz_strcmp3(x->ename, y->ename);
    /* variant ids follow the declaration; None < Some and Err < Ok */
    if (!c) c = mz_c3(x->vid, y->vid);
    V one, two;
    return c ? c : mz_cmp_seq(mz_vfs(a, &one), x->n, mz_vfs(b, &two), y->n);
}
static int mz_cmp(V a, V b) {
    if (a.t == T_VAR || MZ_INL(a)) {
        if (MZ_KIND(b) == T_VAR) return mz_cmp_var(a, b);
    } else if (a.t == b.t) {
        switch (a.t) {
        case T_BOOL: case T_INT: case T_DUR: return mz_c3(a.u.i, b.u.i);
        case T_I8: case T_I16: case T_I32: case T_I64: case T_U8: case T_U16: case T_U32: return mz_c3(a.u.i, b.u.i);
        case T_U64: { uint64_t x = (uint64_t)a.u.i, y = (uint64_t)b.u.i; return x < y ? -1 : x > y; }
        case T_FLOAT: {
            /* Every NaN is the same and comes last: its sign depends on how it was computed. */
            if (a.u.f != a.u.f || b.u.f != b.u.f) return (a.u.f != a.u.f) - (b.u.f != b.u.f);
            int64_t x, y;
            memcpy(&x, &a.u.f, 8); memcpy(&y, &b.u.f, 8);
            x ^= (int64_t)(((uint64_t)(x >> 63)) >> 1);
            y ^= (int64_t)(((uint64_t)(y >> 63)) >> 1);
            return mz_c3(x, y);
        }
        case T_STR: {
            MzStr *x = STR(a), *y = STR(b);
            int64_t n = x->len < y->len ? x->len : y->len;
            int c = n ? memcmp(x->s, y->s, (size_t)n) : 0;
            if (c) return c < 0 ? -1 : 1;
            return mz_c3(x->len, y->len);
        }
        case T_RANGE: { int c = mz_c3(RNG(a)->lo, RNG(b)->lo); return c ? c : mz_c3(RNG(a)->hi, RNG(b)->hi); }
        case T_BYTES: {
            MzBytes *x = BYT(a), *y = BYT(b);
            int64_t n = x->len < y->len ? x->len : y->len;
            int c = n ? memcmp(x->p, y->p, (size_t)n) : 0;
            if (c) return c < 0 ? -1 : 1;
            return mz_c3(x->len, y->len);
        }
        case T_TUPLE: case T_LIST: return mz_cmp_seq(VEC(a)->a, VEC(a)->len, VEC(b)->a, VEC(b)->len);
        case T_MAP: {
            MzCur x = mz_cur(MAP(a)), y = mz_cur(MAP(b));
            V *k, *v, *l, *w;
            while (mz_step(&x, &k, &v) && mz_step(&y, &l, &w)) {
                int c = mz_cmp(*k, *l); if (c) return c;
                c = mz_cmp(*v, *w); if (c) return c;
            }
            return mz_c3(MAP(a)->len, MAP(b)->len);
        }
        case T_REC: {
            int c = mz_strcmp3(AGG(a)->d->name, AGG(b)->d->name);
            return c ? c : mz_cmp_seq(AGG(a)->f, AGG(a)->d->n, AGG(b)->f, AGG(b)->d->n);
        }
        case T_DYN: {
            int c = mz_strcmp3(DYN(a)->vt->tname, DYN(b)->vt->tname);
            return c ? c : mz_cmp(DYN(a)->v, DYN(b)->v);
        }
        default: break;
        }
    }
    return mz_c3(mz_rank(a), mz_rank(b));
}
static int mz_eq(V a, V b) {
    if (a.t == T_INT && b.t == T_INT) return a.u.i == b.u.i;
    if (a.t == T_FLOAT && b.t == T_FLOAT) return a.u.f == b.u.f;
    if (a.t == T_FUNC || a.t == T_NET) return 0;
    if (a.t == T_VAR || MZ_INL(a)) {
        if (MZ_KIND(b) == T_VAR) {
            const MzDesc *x = mz_vd(a), *y = mz_vd(b);
            if (strcmp(x->name, y->name) || strcmp(x->ename, y->ename)) return 0;
            V one, two;
            const V *f = mz_vfs(a, &one), *g = mz_vfs(b, &two);
            int n = x->n < y->n ? x->n : y->n;
            for (int i = 0; i < n; i++) if (!mz_eq(f[i], g[i])) return 0;
            return 1;
        }
    } else if (a.t == b.t) {
        switch (a.t) {
        case T_TUPLE: case T_LIST: {
            MzVec *x = VEC(a), *y = VEC(b);
            if (x->len != y->len) return 0;
            for (int64_t i = 0; i < x->len; i++) if (!mz_eq(x->a[i], y->a[i])) return 0;
            return 1;
        }
        case T_MAP: {
            if (MAP(a)->len != MAP(b)->len) return 0;
            MzCur x = mz_cur(MAP(a)), y = mz_cur(MAP(b));
            V *k, *v, *l, *w;
            while (mz_step(&x, &k, &v) && mz_step(&y, &l, &w)) if (mz_cmp(*k, *l) || !mz_eq(*v, *w)) return 0;
            return 1;
        }
        case T_REC: {
            MzAgg *x = AGG(a), *y = AGG(b);
            if (strcmp(x->d->name, y->d->name)) return 0;
            int n = x->d->n < y->d->n ? x->d->n : y->d->n;
            for (int i = 0; i < n; i++) if (!mz_eq(x->f[i], y->f[i])) return 0;
            return 1;
        }
        case T_DYN: return !strcmp(DYN(a)->vt->tname, DYN(b)->vt->tname) && mz_eq(DYN(a)->v, DYN(b)->v);
        default: break;
        }
    }
    return mz_cmp(a, b) == 0 && mz_rank(a) == mz_rank(b);
}
/* `order_key` of the types that define one (`impl Ord`), registered before the program starts. */
typedef struct { const char *type; MzFnPtr key; } MzOrderKey;
static MzOrderKey *mz_order_keys;
static int mz_n_order_keys;
static void mz_order_key(const char *type, MzFnPtr key) {
    mz_order_keys = mz_realloc(mz_order_keys, (size_t)(mz_n_order_keys + 1) * sizeof(MzOrderKey));
    mz_order_keys[mz_n_order_keys++] = (MzOrderKey){type, key};
}
/* v (borrowed) with every value whose type defines an `order_key` replaced by its key, so that
 * mz_cmp gives the order of v's type; owned. The interpreter's `order_form`. */
static V mz_order_form(V v, const char *site) {
    if (!mz_n_order_keys) return mz_dup(v);
    switch (MZ_KIND(v)) {
    case T_LIST: case T_TUPLE: {
        MzVec *o = mz_vec_new(VEC(v)->len);
        for (int64_t i = 0; i < VEC(v)->len; i++) mz_vec_push(o, mz_order_form(VEC(v)->a[i], site));
        return mz_obj(v.t, o);
    }
    case T_MAP: {
        MzVec *o = mz_vec_new(MAP(v)->len * 2);
        MzCur c = mz_cur(MAP(v)); V *k, *x;
        while (mz_step(&c, &k, &x)) { mz_vec_push(o, mz_order_form(*k, site)); mz_vec_push(o, mz_order_form(*x, site)); }
        return mz_obj(T_LIST, o);
    }
    case T_REC: case T_VAR: {
        const MzDesc *d = mz_vd(v);
        const char *n = d->ename ? d->ename : d->name;
        for (int i = 0; i < mz_n_order_keys; i++) {
            if (strcmp(mz_order_keys[i].type, n)) continue;
            V args[1] = {mz_dup(v)};
            V k = mz_order_keys[i].key(NULL, args, site), f = mz_order_form(k, site);
            mz_drop(k);
            return f;
        }
        V one, c = mz_box(MZ_KIND(v), d, mz_vfs(v, &one));
        for (int i = 0; i < d->n; i++) AGG(c)->f[i] = mz_order_form(mz_vf(v, i), site);
        return c;
    }
    default: return mz_dup(v);
    }
}
/* the order of the type of a and b */
static int mz_order(V a, V b, const char *site) {
    if (!mz_n_order_keys) return mz_cmp(a, b);
    V x = mz_order_form(a, site), y = mz_order_form(b, site);
    int c = mz_cmp(x, y);
    mz_drop(x); mz_drop(y);
    return c;
}
static int mz_cmpop(int op, V a, V b) {
    if (a.t == T_INT && b.t == T_INT) {
        switch (op) { case 0: return a.u.i < b.u.i; case 1: return a.u.i <= b.u.i; case 2: return a.u.i > b.u.i; default: return a.u.i >= b.u.i; }
    }
    if (a.t == T_FLOAT && b.t == T_FLOAT && (isnan(a.u.f) || isnan(b.u.f))) return 0;
    int o = mz_order(a, b, "");
    switch (op) { case 0: return o < 0; case 1: return o <= 0; case 2: return o > 0; default: return o >= 0; }
}

/* ---------- maps ---------- */
/* Not inlined: the loops that search a map stay small, so two `Int` keys compare quickly. */
static __attribute__((noinline)) int mz_key_cmp_other(V a, V b) { return mz_cmp(a, b); }
MZ_INLINE int mz_key_cmp(V a, V b) {
    return __builtin_expect(a.t == T_INT && b.t == T_INT, 1) ? (a.u.i > b.u.i) - (a.u.i < b.u.i) : mz_key_cmp_other(a, b);
}
/* The order of the key `a` and `k`; `keyed`: `k` is an order form, and `a` is compared by its own. */
MZ_INLINE int mz_key_order(V a, V k, int keyed) {
    if (!keyed) return mz_key_cmp(a, k);
    V x = mz_order_form(a, "");
    int c = mz_cmp(x, k);
    mz_drop(x);
    return c;
}
MZ_INLINE int mz_map_seek_by(const MzMap *m, V k, int keyed, int64_t *i, int *j) {
    int64_t lo = 0, hi = m->nl;
    while (lo < hi) {
        int64_t mid = lo + (hi - lo) / 2;
        int c = mz_key_order(m->t[mid].key, k, keyed);
        if (c == 0) { *i = mid; *j = 0; return 1; }
        if (c < 0) lo = mid + 1; else hi = mid;
    }
    /* The last leaf that starts below `k` (or the first one). */
    *i = lo ? lo - 1 : 0; *j = 0;
    if (!lo) return 0;
    const MzLeaf *l = m->t[*i].l;
    int a = 1, b = l->n;
    while (a < b) {
        int mid = a + (b - a) / 2, c = mz_key_order(l->a[mid], k, keyed);
        if (c == 0) { *j = mid; return 1; }
        if (c < 0) a = mid + 1; else b = mid;
    }
    *j = a;
    return 0;
}
/* Where key `k` is (1), or where it would go (0): position `j` of leaf `i`. */
static int mz_map_seek(const MzMap *m, V k, int64_t *i, int *j) {
    if (!mz_n_order_keys || k.t == T_INT || k.t == T_STR) return mz_map_seek_by(m, k, 0, i, j);
    V f = mz_order_form(k, "");
    int found = mz_map_seek_by(m, f, 1, i, j);
    mz_drop(f);
    return found;
}
/* The value of key `k`, or NULL. */
static V *mz_map_find(const MzMap *m, V k) {
    int64_t i; int j;
    if (!mz_map_seek(m, k, &i, &j)) return NULL;
    MzLeaf *l = m->t[i].l;
    return &l->a[l->cap + j];
}
/* m unique; k and v owned */
static void mz_map_put(MzMap *m, V k, V v) {
    int64_t i; int j;
    if (mz_map_seek(m, k, &i, &j)) {
        MzLeaf *l = m->t[i].l;
        V old = l->a[l->cap + j];
        l->a[l->cap + j] = v;
        mz_drop(k); mz_drop(old);
        return;
    }
    mz_map_put_at(m, i, j, k, v);
}

/* ---------- arithmetic ---------- */
static const char *const mz_opsym[] = {"+", "-", "*", "/", "%", "+%", "-%", "*%", "+|", "-|", "*|"};
static V mz_concat(V a, V b) {
    MzStr *x = STR(a), *y = STR(b);
    MzStr *s = mz_str_alloc(x->len + y->len);
    memcpy(s->s, x->s, (size_t)x->len); memcpy(s->s + x->len, y->s, (size_t)y->len);
    return mz_obj(T_STR, s);
}
/* a + b, taking over `a`: text only `a` refers to grows in place, to twice its size when it is
 * full, so a loop that appends copies each byte a constant number of times. */
static V mz_append(V a, V b) {
    MzStr *x = STR(a), *y = STR(b);
    int64_t n = x->len, need = n + y->len;
    if (x != y && mz_uniq(&x->h)) {
        if (need > x->cap) {
            x = mz_str_grow(x, need > 2 * n ? need : 2 * n);
            a.u.o = &x->h;
        }
        mz_str_extend(x, y->s, y->len);
        return a;
    }
    V r = mz_concat(a, b);
    mz_drop(a);
    return r;
}
/* ---------- sized integers (docs/integers.md) ----------
   Arithmetic runs on the C fixed-width type of the operands' tag, with the compiler's overflow
   builtins: checked operators panic, wrapping ones keep the low bits, saturating ones clamp. */
static const char *const mz_szname[] = {"Int8", "Int16", "Int32", "Int64", "UInt8", "UInt16", "UInt32", "UInt64"};
static const int mz_szbits[] = {8, 16, 32, 64, 8, 16, 32, 64};
static const char *const mz_szlo_s[] = {"-128", "-32768", "-2147483648", "-9223372036854775808", "0", "0", "0", "0"};
static const char *const mz_szhi_s[] = {"127", "32767", "2147483647", "9223372036854775807", "255", "65535", "4294967295", "18446744073709551615"};
static const int64_t mz_szlo[] = {INT8_MIN, INT16_MIN, INT32_MIN, INT64_MIN, 0, 0, 0, 0};
/* upper bounds as stored bits (UInt64's is all ones) */
static const int64_t mz_szhi[] = {INT8_MAX, INT16_MAX, INT32_MAX, INT64_MAX, UINT8_MAX, UINT16_MAX, UINT32_MAX, -1};
#define MZ_SZK(t) ((t) - T_I8)
static const char *mz_sz_text(V v, char *buf) {
    if (v.t == T_U64) snprintf(buf, 24, "%llu", (unsigned long long)(uint64_t)v.u.i);
    else snprintf(buf, 24, "%lld", (long long)v.u.i);
    return buf;
}
/* x reduced modulo 2^bits of tag t, as stored */
MZ_INLINE int64_t mz_sz_wrap(int t, uint64_t x) {
    switch (t) {
    case T_I8: return (int8_t)(uint8_t)x;
    case T_I16: return (int16_t)(uint16_t)x;
    case T_I32: return (int32_t)(uint32_t)x;
    case T_U8: return (uint8_t)x;
    case T_U16: return (uint16_t)x;
    case T_U32: return (uint32_t)x;
    default: return (int64_t)x;
    }
}
static MZ_NORET void mz_sz_ovf(int op, V a, V b, const char *site) {
    char x[24], y[24];
    mz_panicf(site, "integer overflow: %s %s %s (%s)", mz_sz_text(a, x), mz_opsym[op], mz_sz_text(b, y), mz_szname[MZ_SZK(a.t)]);
}
static MZ_NORET void mz_sz_div0(int op, V a, const char *site) {
    char x[24];
    mz_panicf(site, "division by zero: %s %s 0", mz_sz_text(a, x), mz_opsym[op]);
}
#define MZ_SZ_SIGNED(CT, T, LO, HI) \
    MZ_INLINE V mz_sz_##T(int op, V a, V b, const char *site) { \
        CT x = (CT)a.u.i, y = (CT)b.u.i, r = 0; \
        int ovf = 0; \
        switch (op) { \
        case OP_ADD: case OP_ADDW: case OP_ADDS: ovf = __builtin_add_overflow(x, y, &r); if (ovf && op == OP_ADDS) r = y > 0 ? HI : LO; break; \
        case OP_SUB: case OP_SUBW: case OP_SUBS: ovf = __builtin_sub_overflow(x, y, &r); if (ovf && op == OP_SUBS) r = y < 0 ? HI : LO; break; \
        case OP_MUL: case OP_MULW: case OP_MULS: ovf = __builtin_mul_overflow(x, y, &r); if (ovf && op == OP_MULS) r = (x < 0) != (y < 0) ? LO : HI; break; \
        default: \
            if (y == 0) mz_sz_div0(op, a, site); \
            if (x == LO && y == -1) ovf = 1; else r = (CT)(op == OP_DIV ? x / y : x % y); \
        } \
        if (ovf && (op == OP_ADD || op == OP_SUB || op == OP_MUL || op == OP_DIV || op == OP_REM)) mz_sz_ovf(op, a, b, site); \
        return mz_sized(T, (int64_t)r); \
    }
#define MZ_SZ_UNSIGNED(CT, T, HI) \
    MZ_INLINE V mz_sz_##T(int op, V a, V b, const char *site) { \
        CT x = (CT)a.u.i, y = (CT)b.u.i, r = 0; \
        int ovf = 0; \
        switch (op) { \
        case OP_ADD: case OP_ADDW: case OP_ADDS: ovf = __builtin_add_overflow(x, y, &r); if (ovf && op == OP_ADDS) r = HI; break; \
        case OP_SUB: case OP_SUBW: case OP_SUBS: ovf = __builtin_sub_overflow(x, y, &r); if (ovf && op == OP_SUBS) r = 0; break; \
        case OP_MUL: case OP_MULW: case OP_MULS: ovf = __builtin_mul_overflow(x, y, &r); if (ovf && op == OP_MULS) r = HI; break; \
        default: \
            if (y == 0) mz_sz_div0(op, a, site); \
            r = (CT)(op == OP_DIV ? x / y : x % y); \
        } \
        if (ovf && (op == OP_ADD || op == OP_SUB || op == OP_MUL)) mz_sz_ovf(op, a, b, site); \
        return mz_sized(T, (int64_t)r); \
    }
MZ_SZ_SIGNED(int8_t, T_I8, INT8_MIN, INT8_MAX)
MZ_SZ_SIGNED(int16_t, T_I16, INT16_MIN, INT16_MAX)
MZ_SZ_SIGNED(int32_t, T_I32, INT32_MIN, INT32_MAX)
MZ_SZ_SIGNED(int64_t, T_I64, INT64_MIN, INT64_MAX)
MZ_SZ_UNSIGNED(uint8_t, T_U8, UINT8_MAX)
MZ_SZ_UNSIGNED(uint16_t, T_U16, UINT16_MAX)
MZ_SZ_UNSIGNED(uint32_t, T_U32, UINT32_MAX)
MZ_SZ_UNSIGNED(uint64_t, T_U64, UINT64_MAX)
static V mz_sz_arith(int op, V a, V b, const char *site) {
    switch (a.t) {
    case T_I8: return mz_sz_T_I8(op, a, b, site);
    case T_I16: return mz_sz_T_I16(op, a, b, site);
    case T_I32: return mz_sz_T_I32(op, a, b, site);
    case T_I64: return mz_sz_T_I64(op, a, b, site);
    case T_U8: return mz_sz_T_U8(op, a, b, site);
    case T_U16: return mz_sz_T_U16(op, a, b, site);
    case T_U32: return mz_sz_T_U32(op, a, b, site);
    default: return mz_sz_T_U64(op, a, b, site);
    }
}
static V mz_sz_neg(V v, const char *site) {
    if (v.u.i == mz_szlo[MZ_SZK(v.t)]) { char x[24]; mz_panicf(site, "integer overflow: -(%s) (%s)", mz_sz_text(v, x), mz_szname[MZ_SZK(v.t)]); }
    return mz_sized(v.t, -v.u.i);
}
/* Conversion targets: T_INT or a sized tag. Bounds of T_INT are Int64's. */
static int mz_sz_tk(int to) { return to == T_INT ? MZ_SZK(T_I64) : MZ_SZK(to); }
static int mz_sz_fits(V v, int to) {
    if (v.t == T_U64) return to == T_U64 || (uint64_t)v.u.i <= (uint64_t)mz_szhi[mz_sz_tk(to)];
    if (to == T_U64) return v.u.i >= 0;
    return v.u.i >= mz_szlo[mz_sz_tk(to)] && v.u.i <= mz_szhi[mz_sz_tk(to)];
}
static V mz_intv(int to, int64_t bits) { return to == T_INT ? mz_int(bits) : mz_sized(to, bits); }
static V mz_range_msg(V v, int to) {
    char x[24];
    MzSB b; sb_init(&b);
    sb_puts(&b, mz_sz_text(v, x)); sb_puts(&b, " is outside the range of "); sb_puts(&b, to == T_INT ? "Int" : mz_szname[MZ_SZK(to)]);
    sb_puts(&b, " ("); sb_puts(&b, mz_szlo_s[mz_sz_tk(to)]); sb_puts(&b, "..="); sb_puts(&b, mz_szhi_s[mz_sz_tk(to)]); sb_puts(&b, ")");
    return sb_done(&b);
}
/* mode: 0 from, 1 narrow, 2 try_from, 3 wrapping_from, 4 saturating_from */
static V mz_int_conv(V v, int to, int mode, const char *site) {
    if (mode == 3) return mz_intv(to, to == T_INT ? v.u.i : mz_sz_wrap(to, (uint64_t)v.u.i));
    int fits = mode == 0 || mz_sz_fits(v, to);
    if (fits) return mode == 2 ? mz_ok(mz_intv(to, v.u.i)) : mz_intv(to, v.u.i);
    if (mode == 4) return mz_intv(to, v.t != T_U64 && v.u.i < 0 ? mz_szlo[mz_sz_tk(to)] : mz_szhi[mz_sz_tk(to)]);
    V m = mz_range_msg(v, to);
    if (mode == 2) return mz_err(m);
    mz_panicf(site, "%s", STR(m)->s);
}
static MZ_NORET void mz_ovf(int op, int64_t x, int64_t y, const char *site) { mz_panicf(site, "integer overflow: %lld %s %lld", (long long)x, mz_opsym[op], (long long)y); }
static MZ_NORET void mz_div0(int op, int64_t x, const char *site) { mz_panicf(site, "division by zero: %lld %s 0", (long long)x, mz_opsym[op]); }
/* `Int`, `Float64` operators on unboxed operands; `op` is a constant in the generated code */
MZ_INLINE int64_t mz_iop(int op, int64_t x, int64_t y, const char *site) {
    int64_t r = 0;
    int ovf = 0;
    switch (op) {
    case OP_ADD: ovf = __builtin_add_overflow(x, y, &r); break;
    case OP_SUB: ovf = __builtin_sub_overflow(x, y, &r); break;
    case OP_MUL: ovf = __builtin_mul_overflow(x, y, &r); break;
    case OP_DIV: case OP_REM:
        if (y == 0) mz_div0(op, x, site);
        if (y == -1) {
            if (x == INT64_MIN) ovf = 1;
            else r = op == OP_DIV ? -x : 0;
        } else r = op == OP_DIV ? x / y : x % y;
        break;
    case OP_ADDW: r = (int64_t)((uint64_t)x + (uint64_t)y); break;
    case OP_SUBW: r = (int64_t)((uint64_t)x - (uint64_t)y); break;
    case OP_MULW: r = (int64_t)((uint64_t)x * (uint64_t)y); break;
    case OP_ADDS: if (__builtin_add_overflow(x, y, &r)) r = y > 0 ? INT64_MAX : INT64_MIN; break;
    case OP_SUBS: if (__builtin_sub_overflow(x, y, &r)) r = y < 0 ? INT64_MAX : INT64_MIN; break;
    default: if (__builtin_mul_overflow(x, y, &r)) r = (x < 0) != (y < 0) ? INT64_MIN : INT64_MAX; break;
    }
    if (ovf) mz_ovf(op, x, y, site);
    return r;
}
MZ_INLINE double mz_fop(int op, double x, double y) {
    switch (op) {
    case OP_ADD: return x + y;
    case OP_SUB: return x - y;
    case OP_MUL: return x * y;
    case OP_DIV: return x / y;
    case OP_REM: return fmod(x, y);
    default: return NAN;
    }
}
/* `mz_cmpop` on floats: false with a NaN, else the total order (-0.0 < 0.0) */
MZ_INLINE int mz_fcmp(int op, double x, double y) {
    int o;
    if (x < y) o = -1;
    else if (x > y) o = 1;
    else if (x == y) o = (signbit(y) != 0) - (signbit(x) != 0);
    else return 0;
    switch (op) { case 0: return o < 0; case 1: return o <= 0; case 2: return o > 0; default: return o >= 0; }
}
MZ_INLINE int64_t mz_ishl(int64_t x, int64_t k, const char *site) {
    if (k < 0 || k > 63) mz_panicf(site, "shift amount %lld is out of range 0..63", (long long)k);
    return (int64_t)((uint64_t)x << k);
}
MZ_INLINE int64_t mz_ishr(int64_t x, int64_t k, const char *site) {
    if (k < 0 || k > 63) mz_panicf(site, "shift amount %lld is out of range 0..63", (long long)k);
    return (int64_t)((uint64_t)x >> k);
}
static inline V mz_arith(int op, V a, V b, const char *site) {
    if (a.t == T_INT && b.t == T_INT) {
        int64_t x = a.u.i, y = b.u.i, r = 0;
        int ovf = 0;
        switch (op) {
#if defined(__GNUC__) || defined(__clang__)
        case OP_ADD: ovf = __builtin_add_overflow(x, y, &r); break;
        case OP_SUB: ovf = __builtin_sub_overflow(x, y, &r); break;
        case OP_MUL: ovf = __builtin_mul_overflow(x, y, &r); break;
#else
        case OP_ADD: ovf = (y > 0 && x > INT64_MAX - y) || (y < 0 && x < INT64_MIN - y); if (!ovf) r = x + y; break;
        case OP_SUB: ovf = (y < 0 && x > INT64_MAX + y) || (y > 0 && x < INT64_MIN + y); if (!ovf) r = x - y; break;
        case OP_MUL: if (x && y && ((x == -1 && y == INT64_MIN) || (y == -1 && x == INT64_MIN) || (x != -1 && y != -1 && (x * y) / y != x))) ovf = 1; else r = (int64_t)((uint64_t)x * (uint64_t)y); break;
#endif
        case OP_DIV: case OP_REM:
            if (y == 0) mz_panicf(site, "division by zero: %lld %s 0", (long long)x, mz_opsym[op]);
            if (x == INT64_MIN && y == -1) ovf = 1;
            else r = op == OP_DIV ? x / y : x % y;
            break;
        case OP_ADDW: r = (int64_t)((uint64_t)x + (uint64_t)y); break;
        case OP_SUBW: r = (int64_t)((uint64_t)x - (uint64_t)y); break;
        case OP_MULW: r = (int64_t)((uint64_t)x * (uint64_t)y); break;
        case OP_ADDS: if (__builtin_add_overflow(x, y, &r)) r = y > 0 ? INT64_MAX : INT64_MIN; break;
        case OP_SUBS: if (__builtin_sub_overflow(x, y, &r)) r = y < 0 ? INT64_MAX : INT64_MIN; break;
        default: if (__builtin_mul_overflow(x, y, &r)) r = (x < 0) != (y < 0) ? INT64_MIN : INT64_MAX; break;
        }
        if (ovf) mz_panicf(site, "integer overflow: %lld %s %lld", (long long)x, mz_opsym[op], (long long)y);
        return mz_int(r);
    }
    if (a.t == T_FLOAT && b.t == T_FLOAT) {
        double x = a.u.f, y = b.u.f;
        switch (op) {
        case OP_ADD: return mz_float(x + y);
        case OP_SUB: return mz_float(x - y);
        case OP_MUL: return mz_float(x * y);
        case OP_DIV: return mz_float(x / y);
        case OP_REM: return mz_float(fmod(x, y));
        default: return mz_float(NAN);
        }
    }
    if (a.t == T_STR && b.t == T_STR) return mz_concat(a, b);
    if (MZ_ISSIZED(a.t) && a.t == b.t) return mz_sz_arith(op, a, b, site);
    mz_panic(site, "internal error: bad operands");
}
static V mz_neg(V v, const char *site) {
    if (v.t == T_INT) {
        if (v.u.i == INT64_MIN) mz_panicf(site, "integer overflow: -(%lld)", (long long)v.u.i);
        return mz_int(-v.u.i);
    }
    if (v.t == T_FLOAT) return mz_float(-v.u.f);
    if (MZ_ISSIZED(v.t)) return mz_sz_neg(v, site);
    mz_panic(site, "internal error: bad unary operand");
}
static V mz_range_new(V lo, V hi, int incl, const char *site) {
    int64_t a = mz_toi(lo), b = mz_toi(hi);
    if (incl) {
        if (b == INT64_MAX) mz_panic(site, "integer overflow in range bound");
        b++;
    }
    return mz_range_v(a, b > a ? b : a);
}

/* ---------- access and places ---------- */
static int mz_fidx(const MzDesc *d, int fid) {
    for (int i = 0; i < d->n; i++) if (d->fids[i] == fid) return i;
    return -1;
}
static V mz_field(V r, int fid, const char *site) {
    if (r.t == T_REC) {
        int i = mz_fidx(AGG(r)->d, fid);
        if (i >= 0) return AGG(r)->f[i];
    } else if (r.t == T_CAP && r.u.i == CAP_SYSTEM) {
        const char *n = mz_fnames[fid];
        if (!strcmp(n, "out")) return mz_cap(CAP_OUT);
        if (!strcmp(n, "err")) return mz_cap(CAP_ERR);
        if (!strcmp(n, "fs")) return mz_cap(CAP_FS);
        return mz_args_v;
    }
    mz_panicf(site, "internal error: no field `%s`", mz_fnames[fid]);
}
static V mz_tup(V r, int64_t i, const char *site) {
    if (r.t == T_TUPLE && i < VEC(r)->len) return VEC(r)->a[i];
    mz_panicf(site, "internal error: no tuple field `%lld`", (long long)i);
}
static int64_t mz_bytes_at(V r, V k, const char *site) {
    int64_t i = mz_toi(k), n = BYT(r)->len;
    if (i < 0 || i >= n) mz_panicf(site, "index %lld is out of bounds for Bytes of length %lld", (long long)i, (long long)n);
    return i;
}
static unsigned char mz_to_byte(V v, const char *site) {
    int64_t x = mz_toi(v);
    if (x < 0 || x > 255) mz_panicf(site, "byte %lld is out of range 0..=255", (long long)x);
    return (unsigned char)x;
}
static V mz_index(V r, V k, const char *site) {
    if (r.t == T_LIST) {
        int64_t i = mz_toi(k), n = VEC(r)->len;
        if (i < 0 || i >= n) mz_panicf(site, "index %lld is out of bounds for a list of length %lld", (long long)i, (long long)n);
        return VEC(r)->a[i];
    }
    if (r.t == T_BYTES) return mz_int(BYT(r)->p[mz_bytes_at(r, k, site)]);
    if (r.t == T_MAP) {
        V *v = mz_map_find(MAP(r), k);
        if (!v) {
            MzSB b; sb_init(&b); sb_puts(&b, "key "); sb_show(&b, k, 0); sb_puts(&b, " not found in map");
            mz_panic(site, sb_cstr(&b));
        }
        return *v;
    }
    mz_panic(site, "invalid place");
}
static V *mz_mut_field(V *p, int fid, const char *site) {
    if (p->t == T_REC) {
        int i = mz_fidx(AGG(*p)->d, fid);
        if (i >= 0) return &mz_agg_uniq(p)->f[i];
        mz_panicf(site, "no field `%s`", mz_fnames[fid]);
    }
    mz_panic(site, "invalid place");
}
static V *mz_mut_tup(V *p, int64_t i, const char *site) {
    if (p->t == T_TUPLE && i < VEC(*p)->len) return &mz_vec_uniq(p)->a[i];
    if (p->t == T_TUPLE) mz_panicf(site, "no tuple field `%lld`", (long long)i);
    mz_panic(site, "invalid place");
}
static V *mz_mut_index(V *p, V k, const char *site) {
    if (p->t == T_LIST) {
        int64_t i = mz_toi(k), n = VEC(*p)->len;
        if (i < 0 || i >= n) mz_panicf(site, "index %lld is out of bounds for a list of length %lld", (long long)i, (long long)n);
        return &mz_vec_uniq(p)->a[i];
    }
    if (p->t == T_MAP) {
        mz_map_uniq(p);
        V *v = mz_map_find(MAP(*p), k);
        if (!v) {
            MzSB b; sb_init(&b); sb_puts(&b, "key "); sb_show(&b, k, 0); sb_puts(&b, " not found in map");
            mz_panic(site, sb_cstr(&b));
        }
        return v;
    }
    mz_panic(site, "invalid place");
}
/* key borrowed, val owned */
static void mz_set_index(V *p, V k, V val, const char *site) {
    if (p->t == T_MAP) { mz_map_put(mz_map_uniq(p), mz_dup(k), val); return; }
    if (p->t == T_BYTES) {
        int64_t i = mz_bytes_at(*p, k, site);
        unsigned char x = mz_to_byte(val, site);
        mz_bytes_grow(p, 0);
        BYT(*p)->p[i] = x;
        return;
    }
    V *s = mz_mut_index(p, k, site);
    mz_drop(*s);
    *s = val;
}
/* Places and elements of statically known type. The copy of a shared object is a call that takes
 * and gives the value, so a local's address never escapes and it can stay in registers. */
static V mz_vec_own_slow(V v) { mz_vec_uniq(&v); return v; }
static V mz_agg_own_slow(V v) { mz_agg_uniq(&v); return v; }
MZ_INLINE MzVec *mz_vec_own(V *p) { if (MZ_RC_LOAD(p->u.o) != 1) *p = mz_vec_own_slow(*p); return VEC(*p); }
MZ_INLINE MzAgg *mz_agg_own(V *p) { if (MZ_RC_LOAD(p->u.o) != 1) *p = mz_agg_own_slow(*p); return AGG(*p); }
static MZ_NORET void mz_list_oob(int64_t i, int64_t n, const char *site) { mz_panicf(site, "index %lld is out of bounds for a list of length %lld", (long long)i, (long long)n); }
static MZ_NORET void mz_bytes_oob(int64_t i, int64_t n, const char *site) { mz_panicf(site, "index %lld is out of bounds for Bytes of length %lld", (long long)i, (long long)n); }
static MZ_NORET void mz_bad_byte(int64_t x, const char *site) { mz_panicf(site, "byte %lld is out of range 0..=255", (long long)x); }
MZ_INLINE V *mz_list_at(V r, int64_t i, const char *site) {
    if ((uint64_t)i >= (uint64_t)VEC(r)->len) mz_list_oob(i, VEC(r)->len, site);
    return &VEC(r)->a[i];
}
MZ_INLINE V *mz_list_ref(V *p, int64_t i, const char *site) {
    if ((uint64_t)i >= (uint64_t)VEC(*p)->len) mz_list_oob(i, VEC(*p)->len, site);
    return &mz_vec_own(p)->a[i];
}
MZ_INLINE int64_t mz_byte_at(V r, int64_t i, const char *site) {
    if ((uint64_t)i >= (uint64_t)BYT(r)->len) mz_bytes_oob(i, BYT(r)->len, site);
    return BYT(r)->p[i];
}
static V mz_bytes_grow_slow(V v, int64_t extra) { mz_bytes_grow(&v, extra); return v; }
MZ_INLINE void mz_byte_set(V *p, int64_t i, int64_t x, const char *site) {
    if ((uint64_t)i >= (uint64_t)BYT(*p)->len) mz_bytes_oob(i, BYT(*p)->len, site);
    if ((uint64_t)x > 255) mz_bad_byte(x, site);
    if (MZ_RC_LOAD(p->u.o) != 1) *p = mz_bytes_grow_slow(*p, 0);
    BYT(*p)->p[i] = (unsigned char)x;
}
MZ_INLINE void mz_byte_push(V *p, int64_t x, const char *site) {
    if ((uint64_t)x > 255) mz_bad_byte(x, site);
    MzBytes *o = BYT(*p);
    if (MZ_RC_LOAD(&o->h) == 1 && o->len < o->cap) o->len++;
    else { *p = mz_bytes_grow_slow(*p, 1); o = BYT(*p); }
    o->p[o->len - 1] = (unsigned char)x;
}
static V mz_list_push_slow(V v, V x) { mz_vec_push(mz_vec_uniq(&v), x); return v; }
MZ_INLINE void mz_list_push(V *p, V x) {
    MzVec *o = VEC(*p);
    if (MZ_RC_LOAD(&o->h) == 1 && o->len < o->cap) o->a[o->len++] = x;
    else *p = mz_list_push_slow(*p, x);
}
static void mz_recheck(V v, const char *site) {
    if (v.t == T_REC && AGG(v)->d->inv) AGG(v)->d->inv(v, site);
}
static V mz_call(V f, V *args, const char *site) {
    if (f.t != T_FUNC) mz_panic(site, "internal error: not a function");
    MzFn *p = (MzFn *)f.u.o;
    return p->fn(p, args, site);
}
/* The field of an owned variant with one field: its reference moves out of a variant without an
 * object, so nothing is counted. */
static V mz_unwrap(V v) {
    if (MZ_INL(v)) { v.t = mz_inner_t(v.t); return v; }
    V x = mz_dup(AGG(v)->f[0]);
    mz_drop(v);
    return x;
}
static int mz_try_good(V v, const char *site) {
    if (MZ_KIND(v) == T_VAR) {
        int id = mz_vd(v)->vid;
        if (id == VID_OK || id == VID_SOME) return 1;
        if (id == VID_ERR || id == VID_NONE) return 0;
    }
    mz_panic(site, "internal error: `?` on a non-Result value");
}
MZ_INLINE int mz_is_var(V v, int vid) { return MZ_KIND(v) == T_VAR && mz_vd(v)->vid == vid; }
/* The variant name of `v`, read once by a `match` with many variant arms: the C compiler turns
 * the comparisons with it into a jump table. */
MZ_INLINE int mz_vid(V v) { return MZ_KIND(v) == T_VAR ? mz_vd(v)->vid : -1; }
MZ_INLINE int mz_var_has_at(V v, int i) { return MZ_KIND(v) == T_VAR && i < mz_vd(v)->n; }
static int mz_var_has(V v, int fid) { return MZ_KIND(v) == T_VAR && mz_fidx(mz_vd(v), fid) >= 0; }
static V mz_var_fld(V v, int fid) { return mz_vf(v, mz_fidx(mz_vd(v), fid)); }
static int mz_streq(V a, V b) { return a.t == T_STR && STR(a)->len == STR(b)->len && !memcmp(STR(a)->s, STR(b)->s, (size_t)STR(a)->len); }
/* `with`: an owned unique copy of a record or map */
static V mz_with_copy(V v, const char *site) {
    V c = mz_dup(v);
    if (c.t == T_REC) { if (!mz_uniq(&AGG(c)->h)) mz_agg_uniq(&c); return c; }
    if (c.t == T_MAP) { if (!mz_uniq(&MAP(c)->h)) mz_map_uniq(&c); return c; }
    mz_panic(site, "internal error: bad `with` receiver");
}
/* The same for a receiver the expression owns: changed in place when nothing else refers to it. */
static V mz_with_own(V v, const char *site) {
    if (v.t == T_REC) mz_agg_uniq(&v);
    else if (v.t == T_MAP) mz_map_uniq(&v);
    else mz_panic(site, "internal error: bad `with` receiver");
    return v;
}
static void mz_with_field(V *r, int fid, V val) {
    if (r->t == T_REC) {
        int i = mz_fidx(AGG(*r)->d, fid);
        if (i >= 0) { MzAgg *a = mz_agg_uniq(r); mz_drop(a->f[i]); a->f[i] = val; return; }
    }
    mz_drop(val);
}
static void mz_with_key(V *r, V k, V val) {
    if (r->t == T_MAP) { mz_map_put(mz_map_uniq(r), k, val); return; }
    mz_drop(k); mz_drop(val);
}
/* iteration source as a list: ranges, lists and maps (as (key, value) tuples). `Bytes` stays as
 * it is: the loops read it through mz_iter_len and mz_iter_at. */
static V mz_iter_list(V v, const char *site) {
    if (v.t == T_LIST || v.t == T_BYTES) return mz_dup(v);
    if (v.t == T_RANGE) {
        MzVec *o = mz_vec_new(RNG(v)->hi - RNG(v)->lo);
        for (int64_t i = RNG(v)->lo; i < RNG(v)->hi; i++) mz_vec_push(o, mz_int(i));
        return mz_obj(T_LIST, o);
    }
    if (v.t == T_MAP) {
        MzVec *o = mz_vec_new(MAP(v)->len);
        MzCur c = mz_cur(MAP(v)); V *k, *x;
        while (mz_step(&c, &k, &x)) mz_vec_push(o, mz_tuple2(mz_dup(*k), mz_dup(*x)));
        return mz_obj(T_LIST, o);
    }
    mz_panic(site, "internal error: not iterable");
}

/* ---------- refinements ---------- */
static V mz_refine_range(V v, const char *alias, const char *r) {
    MzSB b; sb_init(&b);
    sb_i64(&b, v.u.i); sb_puts(&b, " is outside the range of "); sb_puts(&b, mz_plain(alias)); sb_puts(&b, " ("); sb_puts(&b, r); sb_ch(&b, ')');
    return sb_done(&b);
}
static V mz_refine_pred(V v, const char *pred, const char *alias) {
    MzSB b; sb_init(&b);
    sb_show(&b, v, 0); sb_puts(&b, " does not satisfy `"); sb_puts(&b, pred); sb_puts(&b, "` required by "); sb_puts(&b, mz_plain(alias));
    return sb_done(&b);
}
/* Rust's `str::parse::<i64>` */
static int mz_parse_i64(V s, int64_t *out) {
    if (s.t != T_STR) return 0;
    const char *p = STR(s)->s; int64_t n = STR(s)->len, i = 0;
    int neg = 0;
    if (n > 0 && (p[0] == '+' || p[0] == '-')) { neg = p[0] == '-'; i = 1; }
    if (i >= n) return 0;
    uint64_t acc = 0, lim = neg ? (uint64_t)INT64_MAX + 1 : (uint64_t)INT64_MAX;
    for (; i < n; i++) {
        if (p[i] < '0' || p[i] > '9') return 0;
        uint64_t d = (uint64_t)(p[i] - '0');
        if (acc > (lim - d) / 10) return 0;
        acc = acc * 10 + d;
    }
    *out = neg ? (int64_t)(0 - acc) : (int64_t)acc;
    return 1;
}
static V mz_parse_err(V s) {
    MzSB b; sb_init(&b);
    sb_puts(&b, "invalid integer: \"");
    if (s.t == T_STR) sb_put(&b, STR(s)->s, (size_t)STR(s)->len);
    sb_ch(&b, '"');
    return mz_err(sb_done(&b));
}
/* `T.parse(text)` for a sized integer type `to` */
static V mz_sz_parse(int to, V s) {
    if (s.t != T_STR) return mz_parse_err(s);
    const char *p = STR(s)->s; int64_t n = STR(s)->len, i = 0;
    int neg = 0;
    if (n > 0 && (p[0] == '+' || p[0] == '-')) { neg = p[0] == '-'; i = 1; }
    if (i >= n) return mz_parse_err(s);
    uint64_t acc = 0;
    for (; i < n; i++) {
        if (p[i] < '0' || p[i] > '9') return mz_parse_err(s);
        uint64_t d = (uint64_t)(p[i] - '0');
        if (acc > (UINT64_MAX - d) / 10) return mz_parse_err(s);
        acc = acc * 10 + d;
    }
    if (neg && acc > (uint64_t)INT64_MAX + 1) return mz_parse_err(s);
    V v = neg ? mz_int((int64_t)(0 - acc)) : acc > (uint64_t)INT64_MAX ? mz_sized(T_U64, (int64_t)acc) : mz_int((int64_t)acc);
    if (!mz_sz_fits(v, to)) return mz_err(mz_range_msg(v, to));
    return mz_ok(mz_intv(to, v.u.i));
}

/* ---------- unicode helpers ---------- */
static int64_t mz_u8len(unsigned char c) { return c < 0x80 ? 1 : c < 0xE0 ? 2 : c < 0xF0 ? 3 : 4; }
static uint32_t mz_u8dec(const unsigned char *s, int64_t n) {
    if (n == 1) return s[0];
    if (n == 2) return ((uint32_t)(s[0] & 0x1F) << 6) | (s[1] & 0x3F);
    if (n == 3) return ((uint32_t)(s[0] & 0x0F) << 12) | ((uint32_t)(s[1] & 0x3F) << 6) | (s[2] & 0x3F);
    return ((uint32_t)(s[0] & 0x07) << 18) | ((uint32_t)(s[1] & 0x3F) << 12) | ((uint32_t)(s[2] & 0x3F) << 6) | (s[3] & 0x3F);
}
static int mz_isws(uint32_t c) {
    return (c >= 9 && c <= 13) || c == 32 || c == 0x85 || c == 0xA0 || c == 0x1680 || (c >= 0x2000 && c <= 0x200A) ||
           c == 0x2028 || c == 0x2029 || c == 0x202F || c == 0x205F || c == 0x3000;
}
/* The length of the longest valid UTF-8 prefix of `s`. */
static int64_t mz_utf8_prefix(const unsigned char *s, int64_t n) {
    int64_t i = 0;
    while (i < n) {
        /* eight ASCII bytes at a time */
        for (uint64_t w; i + 8 <= n; i += 8) {
            memcpy(&w, s + i, 8);
            if (w & UINT64_C(0x8080808080808080)) break;
        }
        if (i >= n) break;
        unsigned char c = s[i];
        int64_t k = c < 0x80 ? 1 : (c >= 0xC2 && c < 0xE0) ? 2 : (c >= 0xE0 && c < 0xF0) ? 3 : (c >= 0xF0 && c < 0xF5) ? 4 : 0;
        if (!k || i + k > n) return i;
        for (int64_t j = 1; j < k; j++) if ((s[i + j] & 0xC0) != 0x80) return i;
        if (k == 3) {
            uint32_t cp = mz_u8dec(s + i, 3);
            if (cp < 0x800 || (cp >= 0xD800 && cp <= 0xDFFF)) return i;
        }
        if (k == 4) {
            uint32_t cp = mz_u8dec(s + i, 4);
            if (cp < 0x10000 || cp > 0x10FFFF) return i;
        }
        i += k;
    }
    return n;
}
static int mz_utf8_valid(const unsigned char *s, int64_t n) { return mz_utf8_prefix(s, n) == n; }
/* Where the maximal suffix of `x` starts, less one, in the byte order or the reverse one, and
 * its period: the two halves of the factorisation that the search below needs. */
static int64_t mz_max_suffix(const unsigned char *x, int64_t m, int reverse, int64_t *period) {
    int64_t ms = -1, j = 0, k = 1, p = 1;
    while (j + k < m) {
        unsigned char a = x[j + k], b = x[ms + k];
        if (reverse ? a > b : a < b) { j += k; k = 1; p = j - ms; }
        else if (a == b) { if (k != p) k++; else { j += p; k = 1; } }
        else { ms = j; j = ms + 1; k = p = 1; }
    }
    *period = p;
    return ms;
}
/* Two-way search (Crochemore and Perrin): linear in `n` whatever the texts are, without memory. */
static const char *mz_two_way(const char *h, int64_t n, const char *needle, int64_t m) {
    const unsigned char *x = (const unsigned char *)needle, *y = (const unsigned char *)h;
    int64_t p, q, a = mz_max_suffix(x, m, 0, &p), b = mz_max_suffix(x, m, 1, &q);
    int64_t ell = a > b ? a : b, per = a > b ? p : q, pos = 0, i;
    int periodic = !memcmp(x, x + per, (size_t)(ell + 1));
    int64_t memory = -1;
    if (!periodic) per = (ell + 1 > m - ell - 1 ? ell + 1 : m - ell - 1) + 1;
    while (pos <= n - m) {
        i = (ell > memory ? ell : memory) + 1;
        while (i < m && x[i] == y[pos + i]) i++;
        if (i < m) { pos += i - ell; memory = -1; continue; }
        i = ell;
        while (i > memory && x[i] == y[pos + i]) i--;
        if (i <= memory) return h + pos;
        pos += per;
        if (periodic) memory = m - per - 1;
    }
    return NULL;
}
/* The first place of `n` in `h`. A short needle is compared at each place that has its first
 * byte, which is the fastest for usual texts and at most 32 times the length of `h`; a long one
 * would make that quadratic, which a client of a server could use against it. */
static const char *mz_memmem(const char *h, int64_t hn, const char *n, int64_t nn) {
    if (nn == 0) return h;
    if (nn > hn) return NULL;
    if (nn > 32) return mz_two_way(h, hn, n, nn);
    const char *end = h + (hn - nn) + 1;
    for (const char *p = h; (p = memchr(p, n[0], (size_t)(end - p))) != NULL; p++)
        if (!memcmp(p, n, (size_t)nn)) return p;
    return NULL;
}

/* ---------- built-in methods: receiver and arguments borrowed, result owned ---------- */
static inline int64_t mz_iter_len(V v) { return v.t == T_BYTES ? BYT(v)->len : VEC(v)->len; }
static inline V mz_iter_at(V v, int64_t i) { return v.t == T_BYTES ? mz_int(BYT(v)->p[i]) : VEC(v)->a[i]; }

#define BI(name) static V mz_b_##name(V r, V a0, V a1, const char *site)
#define UNUSED (void)a0; (void)a1; (void)site
static V mz_strs_push(MzVec *o, const char *p, int64_t n) { mz_vec_push(o, mz_str(p, n)); return MZ_UNIT; }

BI(len) {
    UNUSED;
    switch (r.t) {
    case T_STR: return mz_int(mz_str_count(STR(r)));
    case T_LIST: case T_ARGS: return mz_int(VEC(r)->len);
    case T_MAP: return mz_int(MAP(r)->len);
    case T_RANGE: return mz_int(RNG(r)->hi - RNG(r)->lo);
    default: mz_nomethod("len", r, site);
    }
}
BI(is_empty) {
    UNUSED;
    if (r.t == T_STR) return mz_bool(STR(r)->len == 0);
    if (r.t == T_LIST) return mz_bool(VEC(r)->len == 0);
    if (r.t == T_MAP) return mz_bool(MAP(r)->len == 0);
    mz_nomethod("is_empty", r, site);
}
BI(split) {
    UNUSED;
    if (r.t != T_STR) mz_nomethod("split", r, site);
    const char *s = STR(r)->s; int64_t n = STR(r)->len;
    const char *sep = a0.t == T_STR ? STR(a0)->s : ""; int64_t sn = a0.t == T_STR ? STR(a0)->len : 0;
    MzVec *o = mz_vec_new(4);
    if (sn == 0) {
        mz_strs_push(o, "", 0);
        for (int64_t i = 0; i < n;) { int64_t k = mz_u8len((unsigned char)s[i]); mz_strs_push(o, s + i, k); i += k; }
        mz_strs_push(o, "", 0);
    } else {
        int64_t start = 0;
        for (;;) {
            const char *f = mz_memmem(s + start, n - start, sep, sn);
            if (!f) { mz_strs_push(o, s + start, n - start); break; }
            mz_strs_push(o, s + start, f - (s + start));
            start = (f - s) + sn;
        }
    }
    return mz_obj(T_LIST, o);
}
BI(words) {
    UNUSED;
    if (r.t != T_STR) mz_nomethod("words", r, site);
    const unsigned char *s = (const unsigned char *)STR(r)->s; int64_t n = STR(r)->len, i = 0, start = -1;
    MzVec *o = mz_vec_new(4);
    while (i < n) {
        int64_t k = mz_u8len(s[i]);
        int ws = mz_isws(mz_u8dec(s + i, k));
        if (ws && start >= 0) { mz_strs_push(o, (const char *)s + start, i - start); start = -1; }
        else if (!ws && start < 0) start = i;
        i += k;
    }
    if (start >= 0) mz_strs_push(o, (const char *)s + start, n - start);
    return mz_obj(T_LIST, o);
}
BI(lines) {
    UNUSED;
    if (r.t != T_STR) mz_nomethod("lines", r, site);
    const char *s = STR(r)->s; int64_t n = STR(r)->len, start = 0;
    MzVec *o = mz_vec_new(4);
    while (start < n) {
        const char *f = memchr(s + start, '\n', (size_t)(n - start));
        int64_t end = f ? f - s : n, len = end - start;
        if (f && len > 0 && s[end - 1] == '\r') len--;
        mz_strs_push(o, s + start, len);
        start = f ? end + 1 : n;
    }
    return mz_obj(T_LIST, o);
}
static V mz_ucase_str(V r, int up);
/* Unicode case mapping, the same as Rust's `str::to_uppercase` / `to_lowercase` (std.c). */
static V mz_case(V r, int up) { return mz_ucase_str(r, up); }
BI(lowercase) { UNUSED; if (r.t != T_STR) mz_nomethod("lowercase", r, site); return mz_case(r, 0); }
BI(uppercase) { UNUSED; if (r.t != T_STR) mz_nomethod("uppercase", r, site); return mz_case(r, 1); }
BI(trim) {
    UNUSED;
    if (r.t != T_STR) mz_nomethod("trim", r, site);
    const unsigned char *s = (const unsigned char *)STR(r)->s; int64_t n = STR(r)->len, i = 0, first = -1, last = 0;
    while (i < n) {
        int64_t k = mz_u8len(s[i]);
        if (!mz_isws(mz_u8dec(s + i, k))) { if (first < 0) first = i; last = i + k; }
        i += k;
    }
    if (first < 0) return mz_str("", 0);
    return mz_str((const char *)s + first, last - first);
}
BI(to_string) {
    UNUSED;
    if (r.t == T_STR) return mz_dup(r);
    if (MZ_ISINT(r.t) || r.t == T_FLOAT || r.t == T_BOOL) { MzSB b; sb_init(&b); sb_show(&b, r, 1); return sb_done(&b); }
    mz_nomethod("to_string", r, site);
}
BI(contains) {
    UNUSED;
    if (r.t == T_STR) { int64_t sn = a0.t == T_STR ? STR(a0)->len : 0; return mz_bool(mz_memmem(STR(r)->s, STR(r)->len, sn ? STR(a0)->s : "", sn) != NULL); }
    if (r.t == T_LIST) { for (int64_t i = 0; i < VEC(r)->len; i++) if (mz_eq(VEC(r)->a[i], a0)) return mz_bool(1); return mz_bool(0); }
    if (r.t == T_RANGE) { int64_t x = mz_toi(a0); return mz_bool(RNG(r)->lo <= x && x < RNG(r)->hi); }
    mz_nomethod("contains", r, site);
}
BI(starts_with) {
    UNUSED;
    if (r.t != T_STR) mz_nomethod("starts_with", r, site);
    int64_t sn = a0.t == T_STR ? STR(a0)->len : 0;
    return mz_bool(sn <= STR(r)->len && (!sn || !memcmp(STR(r)->s, STR(a0)->s, (size_t)sn)));
}
BI(ends_with) {
    UNUSED;
    if (r.t != T_STR) mz_nomethod("ends_with", r, site);
    int64_t sn = a0.t == T_STR ? STR(a0)->len : 0;
    return mz_bool(sn <= STR(r)->len && (!sn || !memcmp(STR(r)->s + STR(r)->len - sn, STR(a0)->s, (size_t)sn)));
}
BI(abs) {
    UNUSED;
    if (r.t == T_INT) { if (r.u.i == INT64_MIN) mz_panicf(site, "integer overflow: abs(%lld)", (long long)r.u.i); return mz_int(r.u.i < 0 ? -r.u.i : r.u.i); }
    if (r.t == T_FLOAT) return mz_float(fabs(r.u.f));
    if (MZ_ISSIZED(r.t)) {
        if (r.u.i == mz_szlo[MZ_SZK(r.t)] && r.t <= T_I64) { char x[24]; mz_panicf(site, "integer overflow: abs(%s) (%s)", mz_sz_text(r, x), mz_szname[MZ_SZK(r.t)]); }
        return r.t <= T_I64 && r.u.i < 0 ? mz_sized(r.t, -r.u.i) : r;
    }
    mz_nomethod("abs", r, site);
}
BI(min) {
    UNUSED;
    if (r.t == T_INT) { int64_t y = mz_toi(a0); return mz_int(r.u.i < y ? r.u.i : y); }
    if (r.t == T_FLOAT) return mz_float(fmin(r.u.f, a0.t == T_FLOAT ? a0.u.f : 0.0));
    if (MZ_ISSIZED(r.t)) return mz_cmp(r, a0) <= 0 ? r : a0;
    mz_nomethod("min", r, site);
}
BI(max) {
    UNUSED;
    if (r.t == T_INT) { int64_t y = mz_toi(a0); return mz_int(r.u.i > y ? r.u.i : y); }
    if (r.t == T_FLOAT) return mz_float(fmax(r.u.f, a0.t == T_FLOAT ? a0.u.f : 0.0));
    if (MZ_ISSIZED(r.t)) return mz_cmp(r, a0) >= 0 ? r : a0;
    mz_nomethod("max", r, site);
}
BI(to_float) {
    UNUSED;
    if (r.t == T_U64) return mz_float((double)(uint64_t)r.u.i);
    if (MZ_ISINT(r.t)) return mz_float((double)r.u.i);
    mz_nomethod("to_float", r, site);
}
BI(float_bits) { UNUSED; int64_t n; if (r.t != T_FLOAT) mz_nomethod("to_bits", r, site); memcpy(&n, &r.u.f, sizeof n); return mz_int(n); }
static V mz_s_float_from_bits(V a0, V a1, const char *site) { (void)a1; (void)site; double f; int64_t n = a0.u.i; memcpy(&f, &n, sizeof f); return mz_float(f); }
BI(sqrt) { UNUSED; if (r.t == T_FLOAT) return mz_float(sqrt(r.u.f)); mz_nomethod("sqrt", r, site); }
BI(floor) { UNUSED; if (r.t == T_FLOAT) return mz_float(floor(r.u.f)); mz_nomethod("floor", r, site); }
BI(ceil) { UNUSED; if (r.t == T_FLOAT) return mz_float(ceil(r.u.f)); mz_nomethod("ceil", r, site); }
BI(round) { UNUSED; if (r.t == T_FLOAT) return mz_float(round(r.u.f)); mz_nomethod("round", r, site); }
BI(to_int) {
    UNUSED;
    if (r.t != T_FLOAT) mz_nomethod("to_int", r, site);
    double f = r.u.f;
    if (!isfinite(f) || f >= 9.223372036854775807e18 || f < -9.223372036854775807e18) {
        MzSB b; sb_init(&b); sb_float(&b, f); sb_puts(&b, " does not fit in Int");
        mz_panic(site, sb_cstr(&b));
    }
    return mz_int((int64_t)trunc(f));
}
BI(get) {
    UNUSED;
    if (r.t == T_LIST) { int64_t i = mz_toi(a0); return i < 0 || i >= VEC(r)->len ? mz_none() : mz_some(mz_dup(VEC(r)->a[i])); }
    if (r.t == T_MAP) { V *v = mz_map_find(MAP(r), a0); return v ? mz_some(mz_dup(*v)) : mz_none(); }
    mz_nomethod("get", r, site);
}
BI(contains_key) { UNUSED; if (r.t == T_MAP) return mz_bool(mz_map_find(MAP(r), a0) != NULL); mz_nomethod("contains_key", r, site); }
BI(entries) { UNUSED; if (r.t == T_MAP) return mz_iter_list(r, site); mz_nomethod("entries", r, site); }
BI(keys) {
    UNUSED;
    if (r.t != T_MAP) mz_nomethod("keys", r, site);
    MzVec *o = mz_vec_new(MAP(r)->len);
    MzCur c = mz_cur(MAP(r)); V *k, *v;
    while (mz_step(&c, &k, &v)) mz_vec_push(o, mz_dup(*k));
    return mz_obj(T_LIST, o);
}
BI(values) {
    UNUSED;
    if (r.t != T_MAP) mz_nomethod("values", r, site);
    MzVec *o = mz_vec_new(MAP(r)->len);
    MzCur c = mz_cur(MAP(r)); V *k, *v;
    while (mz_step(&c, &k, &v)) mz_vec_push(o, mz_dup(*v));
    return mz_obj(T_LIST, o);
}
BI(fold) {
    V acc = mz_dup(a0);
    if (r.t == T_LIST) {
        for (int64_t i = 0; i < VEC(r)->len; i++) { V args[2] = {acc, mz_dup(VEC(r)->a[i])}; acc = mz_call(a1, args, site); }
        return acc;
    }
    if (r.t == T_MAP) {
        MzCur c = mz_cur(MAP(r)); V *k, *v;
        while (mz_step(&c, &k, &v)) { V args[3] = {acc, mz_dup(*k), mz_dup(*v)}; acc = mz_call(a1, args, site); }
        return acc;
    }
    mz_nomethod("fold", r, site);
}
static int mz_good(V r, const char *m, const char *site) {
    if (!mz_is_optres(r)) mz_nomethod(m, r, site);
    return mz_vd(r)->vid == VID_SOME || mz_vd(r)->vid == VID_OK;
}
static V mz_inner(V r) { return mz_vd(r)->n ? mz_vf(r, 0) : MZ_UNIT; }
BI(is_some) { UNUSED; return mz_bool(mz_good(r, "is_some", site)); }
BI(is_ok) { UNUSED; return mz_bool(mz_good(r, "is_ok", site)); }
BI(is_none) { UNUSED; return mz_bool(!mz_good(r, "is_none", site)); }
BI(is_err) { UNUSED; return mz_bool(!mz_good(r, "is_err", site)); }
BI(or) { UNUSED; return mz_good(r, "or", site) ? mz_dup(mz_inner(r)) : mz_dup(a0); }
/* `or` at its place: the built-in variants are told apart without a call. */
MZ_INLINE V mz_or(V r, V a0, const char *site) {
    if (MZ_KIND(r) == T_VAR) {
        const MzDesc *d = mz_vd(r);
        if (d == &MZ_D_SOME || d == &MZ_D_OK) return mz_dup(mz_vf(r, 0));
        if (d == &MZ_D_NONE) return mz_dup(a0);
    }
    return mz_b_or(r, a0, MZ_UNIT, site);
}
BI(ok) { UNUSED; return mz_good(r, "ok", site) ? mz_some(mz_dup(mz_inner(r))) : mz_none(); }
BI(ok_or) { UNUSED; return mz_good(r, "ok_or", site) ? mz_ok(mz_dup(mz_inner(r))) : mz_err(mz_dup(a0)); }
BI(and_then) {
    UNUSED;
    if (mz_good(r, "and_then", site)) { V args[1] = {mz_dup(mz_inner(r))}; return mz_call(a0, args, site); }
    return mz_dup(r);
}
BI(map_err) {
    UNUSED;
    if (!mz_good(r, "map_err", site)) { V args[1] = {mz_dup(mz_inner(r))}; return mz_err(mz_call(a0, args, site)); }
    return mz_dup(r);
}
BI(map) {
    UNUSED;
    if (r.t == T_SCOPE) return mz_c_smap(r, a0, a1, site, 0);
    if (r.t == T_LIST) {
        MzVec *o = mz_vec_new(VEC(r)->len);
        for (int64_t i = 0; i < VEC(r)->len; i++) { V args[1] = {mz_dup(VEC(r)->a[i])}; mz_vec_push(o, mz_call(a0, args, site)); }
        return mz_obj(T_LIST, o);
    }
    if (mz_good(r, "map", site)) { V args[1] = {mz_dup(mz_inner(r))}; V x = mz_call(a0, args, site); return mz_agg(T_VAR, mz_vd(r), &x); }
    return mz_dup(r);
}
/* The pair at the start or the end of a map. */
static V mz_map_end(const MzMap *m, int last) {
    if (!m->len) return mz_none();
    const MzLeaf *l = m->t[last ? m->nl - 1 : 0].l;
    int j = last ? l->n - 1 : 0;
    return mz_some(mz_tuple2(mz_dup(l->a[j]), mz_dup(l->a[l->cap + j])));
}
BI(first) { UNUSED; if (r.t == T_LIST) return VEC(r)->len ? mz_some(mz_dup(VEC(r)->a[0])) : mz_none(); if (r.t == T_MAP) return mz_map_end(MAP(r), 0); mz_nomethod("first", r, site); }
BI(last) { UNUSED; if (r.t == T_LIST) return VEC(r)->len ? mz_some(mz_dup(VEC(r)->a[VEC(r)->len - 1])) : mz_none(); if (r.t == T_MAP) return mz_map_end(MAP(r), 1); mz_nomethod("last", r, site); }
BI(map_range) {
    if (r.t != T_MAP) mz_nomethod("range", r, site);
    const MzMap *m = MAP(r);
    MzMap *out = mz_map_new();
    int64_t i; int j;
    mz_map_seek(m, a0, &i, &j);
    MzCur c = {m, i, j};
    if (m->nl && j == m->t[i].l->n) { c.i++; c.j = 0; }
    V *k, *v;
    while (mz_step(&c, &k, &v) && mz_order(*k, a1, site) < 0) mz_map_put(out, mz_dup(*k), mz_dup(*v));
    return mz_obj(T_MAP, out);
}
BI(filter) {
    UNUSED;
    if (r.t != T_LIST) mz_nomethod("filter", r, site);
    MzVec *o = mz_vec_new(0);
    for (int64_t i = 0; i < VEC(r)->len; i++) {
        V args[1] = {mz_dup(VEC(r)->a[i])};
        V b = mz_call(a0, args, site);
        if (mz_truth(b)) mz_vec_push(o, mz_dup(VEC(r)->a[i]));
        mz_drop(b);
    }
    return mz_obj(T_LIST, o);
}
static V mz_anyall(V r, V f, int want, const char *site) {
    for (int64_t i = 0; i < VEC(r)->len; i++) {
        V args[1] = {mz_dup(VEC(r)->a[i])};
        V b = mz_call(f, args, site);
        int hit = b.t == T_BOOL && (b.u.i != 0) == want;
        mz_drop(b);
        if (hit) return mz_bool(want);
    }
    return mz_bool(!want);
}
BI(any) { UNUSED; if (r.t == T_LIST) return mz_anyall(r, a0, 1, site); mz_nomethod("any", r, site); }
BI(all) {
    UNUSED;
    if (r.t == T_LIST) return mz_anyall(r, a0, 0, site);
    if (r.t == T_ARGS) {
        MzVec *o = mz_vec_new(VEC(r)->len);
        for (int64_t i = 0; i < VEC(r)->len; i++) mz_vec_push(o, mz_dup(VEC(r)->a[i]));
        return mz_obj(T_LIST, o);
    }
    mz_nomethod("all", r, site);
}
typedef struct { V key, val; } MzKV;
static void mz_msort(MzKV *a, MzKV *tmp, int64_t n) {
    if (n < 2) return;
    int64_t h = n / 2;
    mz_msort(a, tmp, h); mz_msort(a + h, tmp, n - h);
    int64_t i = 0, j = h, k = 0;
    while (i < h && j < n) tmp[k++] = mz_cmp(a[j].key, a[i].key) < 0 ? a[j++] : a[i++];
    while (i < h) tmp[k++] = a[i++];
    while (j < n) tmp[k++] = a[j++];
    memcpy(a, tmp, (size_t)n * sizeof(MzKV));
}
/* Write the elements of `r` to `to` in order; the references are not counted again. Finding the
 * keys may panic, before anything is written. */
static void mz_sort_to(V r, V f, int by, V *to, const char *site) {
    int64_t n = VEC(r)->len;
    MzKV *kv = mz_alloc((size_t)n * sizeof(MzKV)), *tmp = mz_alloc((size_t)n * sizeof(MzKV));
    for (int64_t i = 0; i < n; i++) {
        kv[i].val = VEC(r)->a[i];
        if (by) { V args[1] = {mz_dup(kv[i].val)}; kv[i].key = mz_call(f, args, site); } else kv[i].key = kv[i].val;
        if (mz_n_order_keys) { V k = mz_order_form(kv[i].key, site); if (by) mz_drop(kv[i].key); kv[i].key = k; }
    }
    mz_msort(kv, tmp, n);
    for (int64_t i = 0; i < n; i++) { to[i] = kv[i].val; if (by || mz_n_order_keys) mz_drop(kv[i].key); }
    free(kv); free(tmp);
}
static V mz_sorted(V r, V f, int by, const char *site) {
    int64_t n = VEC(r)->len;
    MzVec *o = mz_vec_new(n);
    mz_sort_to(r, f, by, o->a, site);
    for (int64_t i = 0; i < n; i++) mz_dup(o->a[i]);
    o->len = n;
    return mz_obj(T_LIST, o);
}
BI(compare) { UNUSED; return mz_int(mz_order(r, a0, site)); }
/* FNV-1a (64 bit) of the value's text */
BI(hash) {
    UNUSED;
    MzSB b; sb_init(&b); sb_show(&b, r, 1);
    uint64_t h = 0xcbf29ce484222325u;
    for (size_t i = 0; i < b.n; i++) h = (h ^ (unsigned char)b.p[i]) * 0x100000001b3u;
    free(b.p);
    return mz_int((int64_t)h);
}
BI(sorted) { UNUSED; if (r.t == T_LIST) return mz_sorted(r, MZ_UNIT, 0, site); mz_nomethod("sorted", r, site); }
BI(sorted_by) { UNUSED; if (r.t == T_LIST) return mz_sorted(r, a0, 1, site); mz_nomethod("sorted_by", r, site); }
static V mz_slice(V r, int64_t from, int64_t to) {
    MzVec *o = mz_vec_new(to - from);
    for (int64_t i = from; i < to; i++) mz_vec_push(o, mz_dup(VEC(r)->a[i]));
    return mz_obj(T_LIST, o);
}
BI(reversed) {
    UNUSED;
    if (r.t != T_LIST) mz_nomethod("reversed", r, site);
    MzVec *o = mz_vec_new(VEC(r)->len);
    for (int64_t i = VEC(r)->len - 1; i >= 0; i--) mz_vec_push(o, mz_dup(VEC(r)->a[i]));
    return mz_obj(T_LIST, o);
}
BI(take) {
    UNUSED;
    if (r.t != T_LIST) mz_nomethod("take", r, site);
    int64_t k = mz_toi(a0); if (k < 0) k = 0; if (k > VEC(r)->len) k = VEC(r)->len;
    return mz_slice(r, 0, k);
}
BI(skip) {
    UNUSED;
    if (r.t != T_LIST) mz_nomethod("skip", r, site);
    int64_t k = mz_toi(a0); if (k < 0) k = 0; if (k > VEC(r)->len) k = VEC(r)->len;
    return mz_slice(r, k, VEC(r)->len);
}
BI(concat) {
    UNUSED;
    if (r.t != T_LIST) mz_nomethod("concat", r, site);
    MzVec *o = mz_vec_new(VEC(r)->len);
    for (int64_t i = 0; i < VEC(r)->len; i++) mz_vec_push(o, mz_dup(VEC(r)->a[i]));
    if (a0.t == T_LIST) for (int64_t i = 0; i < VEC(a0)->len; i++) mz_vec_push(o, mz_dup(VEC(a0)->a[i]));
    return mz_obj(T_LIST, o);
}
BI(indices) { UNUSED; if (r.t == T_LIST) return mz_range_v(0, VEC(r)->len); mz_nomethod("indices", r, site); }
BI(join) {
    UNUSED;
    if (r.t == T_TASK) return mz_c_join(r, site);
    if (r.t != T_LIST) mz_nomethod("join", r, site);
    MzSB b; sb_init(&b);
    for (int64_t i = 0; i < VEC(r)->len; i++) {
        if (i && a0.t == T_STR) sb_put(&b, STR(a0)->s, (size_t)STR(a0)->len);
        V x = VEC(r)->a[i];
        if (x.t == T_STR) sb_put(&b, STR(x)->s, (size_t)STR(x)->len);
    }
    return sb_done(&b);
}
BI(to_list) { UNUSED; if (r.t == T_RANGE) return mz_iter_list(r, site); mz_nomethod("to_list", r, site); }
/* Printing is buffered and never fails itself: the errno of the first failed write is kept until
 * `sys.out.flush()` returns it. If the program never asks, mz_out_end reports it. */
static int mz_out_errno, mz_out_told;
/* What may be in the buffer, and how much it takes before anything is written (0: a terminal, where
 * each line is). `mz_out_busy`: the thread that holds the lock may be writing, and so blocked. */
static size_t mz_out_used, mz_out_cap;
static int mz_out_busy;
static int mz_out_waits(void) { return __atomic_load_n(&mz_out_used, __ATOMIC_RELAXED) != 0; }
static void mz_out_note(size_t used) { __atomic_store_n(&mz_out_used, used, __ATOMIC_RELAXED); }
#ifdef MZ_THREADS
static pthread_mutex_t mz_out_mu = PTHREAD_MUTEX_INITIALIZER;
#endif
static void mz_out_lock(void) {
#ifdef MZ_THREADS
    pthread_mutex_lock(&mz_out_mu); /* a line printed by one task is never split by another's */
    __atomic_store_n(&mz_out_busy, 1, __ATOMIC_RELEASE);
#endif
}
static void mz_out_unlock(void) {
#ifdef MZ_THREADS
    __atomic_store_n(&mz_out_busy, 0, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&mz_out_mu);
#endif
}
#ifdef MZ_THREADS
static void mz_far(void (*fn)(void *), void *arg); /* conc.c: `fn(arg)`, which may block */
#else
static void mz_far(void (*fn)(void *), void *arg) { fn(arg); }
#endif
/* `sys.err` is written through at once, after what `sys.out` has buffered. */
static int mz_err_errno;
typedef struct { V to; const char *p; size_t n; int nl; } MzWrite;
static void mz_out_put(const char *p, size_t n, int nl) {
    int bad = n && fwrite(p, 1, n, stdout) < n;
    if (nl) bad |= fputc('\n', stdout) == EOF;
    if (bad && !mz_out_errno) mz_out_errno = errno ? errno : EIO;
}
static void mz_out_push(void) {
    if (fflush(stdout) != 0 && !mz_out_errno) mz_out_errno = errno ? errno : EIO;
    mz_out_note(0);
}
/* Print to `sys.out` if that needs no write to the descriptor. */
static int mz_out_fits(const char *p, size_t n, int nl) {
#ifdef MZ_THREADS
    if (n >= mz_out_cap) return 0;
    while (pthread_mutex_trylock(&mz_out_mu)) {
        if (__atomic_load_n(&mz_out_busy, __ATOMIC_ACQUIRE)) return 0;
        sched_yield();
    }
    size_t used = mz_out_used + n + (size_t)nl;
    int fits = used < mz_out_cap;
    if (fits) { mz_out_put(p, n, nl); mz_out_note(used); }
    pthread_mutex_unlock(&mz_out_mu);
    return fits;
#else
    mz_out_put(p, n, nl);
    return 1;
#endif
}
static void mz_write_now(void *arg) {
    MzWrite *w = arg;
    const char *p = w->p;
    size_t n = w->n;
    int nl = w->nl;
    mz_out_lock();
    if (w->to.u.i == CAP_OUT) {
        size_t used = mz_out_used + n + (size_t)nl;
        if (mz_out_cap && mz_out_used && used >= mz_out_cap) { mz_out_push(); used = n + (size_t)nl; }
        mz_out_put(p, n, nl);
        mz_out_note(used);
        if (mz_out_cap && used >= mz_out_cap) mz_out_push();
    } else {
        mz_out_push();
        /* a short line is one write, so that other processes do not split it */
        char line[1024];
        int bad;
        if (nl && n < sizeof line) {
            memcpy(line, p, n); line[n] = '\n';
            bad = fwrite(line, 1, n + 1, stderr) < n + 1;
        } else {
            bad = n && fwrite(p, 1, n, stderr) < n;
            if (nl) bad |= fputc('\n', stderr) == EOF;
        }
        bad |= fflush(stderr) != 0;
        if (bad && !mz_err_errno) mz_err_errno = errno ? errno : EIO;
    }
    mz_out_unlock();
}
static void mz_write(V r, const char *p, size_t n, int nl) {
    if (r.u.i == CAP_OUT && mz_out_fits(p, n, nl)) return;
    MzWrite w = {r, p, n, nl};
    mz_far(mz_write_now, &w);
}
static int mz_is_out(V r) { return r.t == T_CAP && (r.u.i == CAP_OUT || r.u.i == CAP_ERR); }
static V mz_print(V r, V a0, int nl, const char *site) {
    if (!mz_is_out(r)) mz_nomethod(nl ? "print_line" : "print", r, site);
    if (a0.t == T_STR) mz_write(r, STR(a0)->s, (size_t)STR(a0)->len, nl);
    else mz_write(r, "", 0, nl);
    return MZ_UNIT;
}
/* Write what is buffered; the errno of this or an earlier write, or 0. */
static int mz_out_flush(int tell) {
    mz_out_lock();
    mz_out_push();
    int e = mz_out_errno;
    if (tell && e) { mz_out_errno = 0; mz_out_told = 1; clearerr(stdout); }
    if (!tell && mz_out_told) e = 0;
    mz_out_unlock();
    return e;
}
static void mz_out_flush_now(void *e) { *(int *)e = mz_out_flush(1); }
#ifdef MZ_THREADS
static int mz_out_hand(void); /* conc.c: a helper thread writes it, if there can be one */
#else
static int mz_out_hand(void) { return 0; }
#endif
/* What was printed is seen before a wait. The task does not wait for that itself: it may be the output
 * of others, to a pipe that is full. */
static void mz_out_show(void) { if (mz_out_waits() && !mz_out_hand()) mz_out_flush(0); }
BI(print_line) { UNUSED; return mz_print(r, a0, 1, site); }
BI(print) { UNUSED; return mz_print(r, a0, 0, site); }
BI(out_write_bytes) {
    UNUSED;
    if (!mz_is_out(r) || a0.t != T_BYTES) mz_nomethod("write_bytes", r, site);
    mz_write(r, (const char *)BYT(a0)->p, (size_t)BYT(a0)->len, 0);
    return MZ_UNIT;
}
#if (defined(__unix__) || defined(__APPLE__)) && !defined(__wasm__)
#include <sys/ioctl.h>
#endif
#if defined(_WIN32)
#include <fcntl.h>
#include <io.h>
#define mz_isatty _isatty
#else
#define mz_isatty isatty
#endif
BI(out_is_terminal) {
    UNUSED;
    if (!mz_is_out(r)) mz_nomethod("is_terminal", r, site);
    return mz_bool(mz_isatty(r.u.i == CAP_OUT ? 1 : 2) != 0);
}
static V mz_terminal_size(V r, int rows, const char *name, const char *site) {
    if (!mz_is_out(r)) mz_nomethod(name, r, site);
#ifdef TIOCGWINSZ
    struct winsize w;
    if (ioctl(r.u.i == CAP_OUT ? 1 : 2, TIOCGWINSZ, &w) == 0 && (rows ? w.ws_row : w.ws_col) > 0) return mz_some(mz_int(rows ? w.ws_row : w.ws_col));
#else
    (void)rows;
#endif
    return mz_none();
}
BI(out_width) { UNUSED; return mz_terminal_size(r, 0, "width", site); }
BI(out_height) { UNUSED; return mz_terminal_size(r, 1, "height", site); }
/* the OS capabilities (os.c) exist on Unix only */
#if !((defined(__unix__) || defined(__APPLE__) || defined(MZ_WIN)) && !defined(__wasm__))
#define MZ_OS_CAPS 0
#else
#define MZ_OS_CAPS 1
static V mz_os_read_only(V r);
#endif
BI(read_only) {
    UNUSED;
    if (r.t == T_CAP && r.u.i == CAP_FS) return mz_cap(CAP_FSREAD);
#if MZ_OS_CAPS
    if (r.t == T_OS) return mz_os_read_only(r);
#endif
    mz_nomethod("read_only", r, site);
}
static V mz_io_error(const char *msg);
BI(flush) {
    UNUSED;
    if (!mz_is_out(r)) mz_nomethod("flush", r, site);
    int e;
    if (r.u.i == CAP_OUT) mz_far(mz_out_flush_now, &e);
    else {
        mz_out_lock();
        e = mz_err_errno;
        mz_err_errno = 0;
        if (e) clearerr(stderr);
        mz_out_unlock();
    }
    char why[128];
    if (e) snprintf(why, sizeof why, "%s (os error %d)", strerror(e), e);
    return e ? mz_err(mz_io_error(why)) : mz_ok(MZ_UNIT);
}
/* The exit code of a program that would end with `code`. */
static int mz_out_end(int code) {
    int e = mz_out_flush(0);
    if (!e || code != 0) return code;
    fprintf(stderr, "error: cannot write to standard output: %s (os error %d)\n", strerror(e), e);
    return 1;
}
static V mz_io_error(const char *msg) { V m = mz_cstr(msg); return mz_agg(T_REC, mz_ioerror_desc, &m); }
BI(flag) {
    UNUSED;
    if (r.t != T_ARGS) mz_nomethod("flag", r, site);
    MzSB w; sb_init(&w); sb_puts(&w, "--"); if (a0.t == T_STR) sb_put(&w, STR(a0)->s, (size_t)STR(a0)->len);
    int64_t wn = (int64_t)w.n;
    MzVec *a = VEC(r);
    V res = mz_none();
    for (int64_t i = 0; i < a->len; i++) {
        MzStr *s = STR(a->a[i]);
        if (s->len == wn && !memcmp(s->s, w.p, (size_t)wn)) {
            if (i + 1 < a->len) { mz_drop(res); res = mz_some(mz_dup(a->a[i + 1])); }
            break;
        }
        if (s->len > wn && !memcmp(s->s, w.p, (size_t)wn) && s->s[wn] == '=') { mz_drop(res); res = mz_some(mz_str(s->s + wn + 1, s->len - wn - 1)); break; }
    }
    free(w.p);
    return res;
}
BI(positional) {
    UNUSED;
    if (r.t != T_ARGS) mz_nomethod("positional", r, site);
    MzVec *a = VEC(r), *o = mz_vec_new(0);
    int64_t i = 0;
    while (i < a->len) {
        MzStr *s = STR(a->a[i]);
        if (s->len >= 2 && s->s[0] == '-' && s->s[1] == '-') { i += memchr(s->s, '=', (size_t)s->len) ? 1 : 2; continue; }
        mz_vec_push(o, mz_dup(a->a[i]));
        i++;
    }
    return mz_obj(T_LIST, o);
}
/* mutating built-ins: arguments owned */
static V mz_bm_push(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_LIST) mz_panic(site, "internal error: bad mutating method `push`");
    mz_vec_push(mz_vec_uniq(p), a0);
    return MZ_UNIT;
}
static V mz_bm_pop(V *p, V a0, V a1, const char *site) {
    mz_drop(a0); mz_drop(a1);
    if (p->t != T_LIST) mz_panic(site, "internal error: bad mutating method `pop`");
    MzVec *o = VEC(*p);
    if (o->len == 0) return mz_none();
    if (MZ_RC_LOAD(&o->h) != 1) o = mz_vec_uniq(p);
    return mz_some(o->a[--o->len]);
}
static V mz_bm_remove(V *p, V a0, V a1, const char *site) {
    mz_drop(a1);
    if (p->t != T_MAP) mz_panic(site, "internal error: bad mutating method `remove`");
    int64_t i; int j;
    int found = mz_map_seek(MAP(*p), a0, &i, &j);
    mz_drop(a0);
    if (!found) return mz_none();
    MzMap *m = mz_map_uniq(p); /* a copy has the same leaves */
    MzLeaf *l = m->t[i].l;
    V k = l->a[j], v = l->a[l->cap + j];
    mz_map_cut(m, i, j);
    mz_drop(k);
    return mz_some(v);
}
static V mz_bm_insert(V *p, V a0, V a1, const char *site) {
    if (p->t != T_MAP) mz_panic(site, "internal error: bad mutating method `insert`");
    mz_map_put(mz_map_uniq(p), a0, a1);
    return MZ_UNIT;
}
/* properties: `xs.indices`, `5.seconds`, ... */
static V mz_prop(const char *b, V v, const char *site) {
    if (!strcmp(b, "indices") && v.t == T_LIST) return mz_range_v(0, VEC(v)->len);
    if (v.t == T_INT) {
        int64_t n = v.u.i, m = !strcmp(b, "seconds") ? 1000 : !strcmp(b, "minutes") ? 60000 : 1, r;
        if (m == 1) return mz_dur(n);
#if defined(__GNUC__) || defined(__clang__)
        if (__builtin_mul_overflow(n, m, &r)) r = (n < 0) ? INT64_MIN : INT64_MAX;
#else
        r = (n > INT64_MAX / m) ? INT64_MAX : (n < INT64_MIN / m) ? INT64_MIN : n * m;
#endif
        return mz_dur(r);
    }
    mz_panic(site, "internal error: bad property");
}
static V mz_args_from(V l) {
    MzVec *o = mz_vec_new(0);
    if (l.t == T_LIST)
        for (int64_t i = 0; i < VEC(l)->len; i++) mz_vec_push(o, VEC(l)->a[i].t == T_STR ? mz_dup(VEC(l)->a[i]) : mz_str("", 0));
    return mz_obj(T_ARGS, o);
}
static void mz_main_result(V r) {
    if (mz_is_var(r, VID_ERR)) {
        MzSB b; sb_init(&b);
        sb_puts(&b, "error: main returned Err("); sb_show(&b, mz_vf(r, 0), 0); sb_puts(&b, ")\n");
        fflush(stdout);
        fwrite(b.p, 1, b.n, stderr);
        free(b.p);
        mz_exit_code = 1;
    }
    mz_drop(r);
}

#ifdef MZ_THREADS
static void *mz_thread(void *p) {
    (void)p;
    mz_program();
    free(mz_ds.a);
    mz_ds = (MzDS){0};
    return NULL;
}
#endif
#if defined(MZ_WIN) && !defined(MZ_LIB)
#include <shellapi.h>
/* What `main` is given is in the system's code page. These are the arguments as UTF-8, from the
 * UTF-16 that Windows has, without expanding wildcards, as `mizan run` sees them. */
static char **mz_win_args(int *argc) {
    int n = 0;
    wchar_t **w = CommandLineToArgvW(GetCommandLineW(), &n);
    if (!w) return NULL;
    char **out = mz_galloc(((size_t)n + 1) * sizeof *out);
    for (int i = 0; i < n; i++) {
        int k = WideCharToMultiByte(CP_UTF8, 0, w[i], -1, NULL, 0, NULL, NULL);
        out[i] = mz_galloc((size_t)k + 1);
        WideCharToMultiByte(CP_UTF8, 0, w[i], -1, out[i], k, NULL, NULL);
        out[i][k] = 0;
    }
    out[n] = NULL;
    LocalFree(w);
    *argc = n;
    return out;
}
/* A console reads the bytes it is written in its own code page: UTF-8 while the program runs. */
static UINT mz_win_code_page;
static void mz_win_code_page_back(void) { SetConsoleOutputCP(mz_win_code_page); }
static void mz_win_console(void) {
    mz_win_code_page = GetConsoleOutputCP(); /* 0 without a console */
    if (mz_win_code_page && mz_win_code_page != CP_UTF8 && SetConsoleOutputCP(CP_UTF8)) atexit(mz_win_code_page_back);
}
#endif
#ifndef MZ_LIB
int main(int argc, char **argv) {
    static char outbuf[1 << 16];
#ifdef _WIN32
    /* bytes as written: the C library would turn every \n into \r\n, which `mizan run` does not */
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
#endif
#ifdef MZ_WIN
    AddVectoredExceptionHandler(0, mz_win_overflow);
    mz_win_stack_reserve();
    mz_win_console();
    /* Winsock, before anything can use it: sockets, name lookup and `WSAPoll` fail without it on
     * Windows, though wine lets them work. Here, so that no call can come first. */
    WSADATA wsa;
    WSAStartup(MAKEWORD(2, 2), &wsa);
    char **wide = mz_win_args(&argc);
    if (wide) argv = wide;
#endif
    /* a terminal shows each line at once; elsewhere output is flushed before a wait and at the end */
#if (defined(__unix__) || defined(__APPLE__)) && !defined(__wasm__)
    int tty = isatty(1);
    setvbuf(stdout, outbuf, tty ? _IOLBF : _IOFBF, sizeof outbuf);
    if (!tty) mz_out_cap = sizeof outbuf;
#else
    setvbuf(stdout, outbuf, _IOFBF, sizeof outbuf);
    mz_out_cap = sizeof outbuf;
#endif
    MzVec *a = mz_vec_new(argc);
    for (int i = 1; i < argc; i++) mz_vec_push(a, mz_str_imm(argv[i], (int64_t)strlen(argv[i])));
    a->h.rc = -1;
    mz_args_v = mz_obj(T_ARGS, a);
    /* The list lives as long as the program. The compiler drops `mz_args_v` when nothing reads
     * it, and a leak checker would then report the list. */
    static void *volatile args_root;
    args_root = a;
    (void)args_root;
#ifdef MZ_THREADS
    pthread_attr_t at;
    pthread_t th;
    pthread_attr_init(&at);
    pthread_attr_setstacksize(&at, (size_t)1 << 30);
    if (pthread_create(&th, &at, mz_thread, NULL) == 0) pthread_join(th, NULL);
    else mz_program();
#else
    mz_program();
#endif
    return mz_out_end(mz_exit_code);
}
#endif
static V mz_s_ptr_null(V a0, V a1, const char *site) { (void)a0; (void)a1; (void)site; return mz_int(0); }
static V mz_b_ptr_is_null(V r, V a0, V a1, const char *site) { (void)a0; (void)a1; (void)site; return mz_bool(r.u.i == 0); }
/* Copies of memory that C owns, for trusted modules (docs/ffi.md). */
static V mz_b_ptr_copy_bytes(V r, V a0, V a1, const char *site) {
    (void)a1;
    if (a0.u.i < 0) mz_panicf(site, "`copy_bytes` of %lld bytes: a length cannot be negative", (long long)a0.u.i);
    if (!r.u.i && a0.u.i) mz_panic(site, "`copy_bytes` of a null pointer");
    return mz_bytes_from((const void *)(intptr_t)r.u.i, a0.u.i);
}
static V mz_b_ptr_copy_cstr(V r, V a0, V a1, const char *site) {
    (void)a0; (void)a1;
    if (!r.u.i) mz_panic(site, "`copy_cstr` of a null pointer");
    const char *p = (const char *)(intptr_t)r.u.i;
    return mz_bytes_from(p, (int64_t)strlen(p));
}
/* ---------- generated program follows ---------- */
