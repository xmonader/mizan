/* ---------- LLVM backend bridge ----------
 * The generated LLVM IR never passes a `V` by value to the runtime: it calls these wrappers
 * with pointers, so the IR does not depend on how the C ABI passes a 16-byte struct. The only
 * by-value crossings are function values (`MzFnPtr`, called by the runtime) and record
 * invariants (`MzDesc.inv`), whose IR definitions use the x86-64/AArch64 lowering
 * `{i64, i64}` for a returned `V` and two `i64` arguments for a `V` parameter. */
/* Inlined into the program above -O0: a slot whose address reaches a call that is not inlined
 * stays in memory and is cleared at the function's entry (80% of the time of a large `match`
 * went into that). */
#define MZL __attribute__((always_inline))
/* Only the test is inlined: most values are not on the heap. */
static __attribute__((noinline)) void mzl_dup_heap(V v) { mz_dup(v); }
static __attribute__((noinline)) void mzl_drop_heap(V v) { mz_drop(v); }
MZL void mzl_dup(V *p) { V v = *p; if (ISHEAP(v)) mzl_dup_heap(v); }
MZL void mzl_drop(V *p) { V v = *p; if (ISHEAP(v)) mzl_drop_heap(v); }
/* Resource types (docs/resources.md): run the `drop` blocks inside a value, and register or
 * forget the owners a panic unwinds. */
MZL void mzl_rdrop(V *p, const char *s) { mz_rdrop(*p, s); }
MZL void mzl_own(V *p, const char *s) { mz_own(p, s); }
MZL void mzl_disown(int64_t k) { mz_disown(k); }
MZL void mzl_enter(MzFrame *f, const char *name, const char *s) { mz_enter(f, name, s); }
MZL void mzl_leave(void) { mz_leave(); }
MZL void mzl_kstr(V *o, const char *s, int64_t n) { *o = mz_str_imm(s, n); }
MZL void mzl_kbytes(V *o, const char *s, int64_t n) { *o = mz_bytes_imm(s, n); }
MZL void *mzl_sb_new(void) { MzSB *b = mz_alloc(sizeof *b); sb_init(b); return b; }
MZL void mzl_sb_put(void *b, const char *s, int64_t n) { sb_put((MzSB *)b, s, (size_t)n); }
MZL void mzl_sb_show(void *b, V *v) { sb_show((MzSB *)b, *v, 1); }
MZL void mzl_sb_done(void *b, V *o) { *o = sb_done((MzSB *)b); free(b); }
MZL void mzl_vec_from(V *o, int t, V *xs, int64_t n) { *o = mz_vec_from(t, xs, n); }
MZL void mzl_neg(V *o, V *a, const char *s) { *o = mz_neg(*a, s); }
MZL void mzl_arith(V *o, int op, V *a, V *b, const char *s) { *o = mz_arith(op, *a, *b, s); }
MZL void mzl_append(V *p, V *b) { *p = mz_append(*p, *b); }
MZ_NORET void mzl_panic(const char *s, const char *m) { mz_panic(s, m); }
MZ_NORET void mzl_ovf(int op, int64_t x, int64_t y, const char *s) { mz_panicf(s, "integer overflow: %lld %s %lld", (long long)x, mz_opsym[op], (long long)y); }
MZ_NORET void mzl_divzero(int op, int64_t x, const char *s) { mz_panicf(s, "division by zero: %lld %s 0", (long long)x, mz_opsym[op]); }
MZL int mzl_eq(V *a, V *b) { return mz_eq(*a, *b); }
MZL int mzl_cmpop(int op, V *a, V *b) { return mz_cmpop(op, *a, *b); }
MZL void mzl_range(V *o, V *lo, V *hi, int incl, const char *s) { *o = mz_range_new(*lo, *hi, incl, s); }
MZL void mzl_index(V *o, V *r, V *k, const char *s) { *o = mz_index(*r, *k, s); }
/* A list read whose bounds check was proved (`--elide-proved-checks`). */
MZL void mzl_index_nc(V *o, V *r, V *k) { *o = VEC(*r)->a[mz_toi(*k)]; }
MZL void mzl_field(V *o, V *r, int fid, const char *s) { *o = mz_field(*r, fid, s); }
MZL void mzl_tup(V *o, V *r, int64_t i, const char *s) { *o = mz_tup(*r, i, s); }
MZL void mzl_prop(V *o, const char *b, V *v, const char *s) { *o = mz_prop(b, *v, s); }
MZL V *mzl_mut_field(V *p, int fid, const char *s) { return mz_mut_field(p, fid, s); }
MZL V *mzl_mut_tup(V *p, int64_t i, const char *s) { return mz_mut_tup(p, i, s); }
MZL V *mzl_mut_index(V *p, V *k, const char *s) { return mz_mut_index(p, *k, s); }
MZL void mzl_set_index(V *p, V *k, V *val, const char *s) { mz_set_index(p, *k, *val, s); }
/* Elements and places of statically known type (see the C backend). */
MZL V *mzl_list_at(V *r, int64_t i, const char *s) { return mz_list_at(*r, i, s); }
MZL V *mzl_list_ref(V *p, int64_t i, const char *s) { return mz_list_ref(p, i, s); }
MZL void mzl_list_push(V *p, V *x) { mz_list_push(p, *x); }
MZL int64_t mzl_list_len(V *r) { return VEC(*r)->len; }
MZL V *mzl_vec_fld(V *v, int64_t i) { return &VEC(*v)->a[i]; }
MZL V *mzl_vec_ref(V *p, int64_t i) { return &mz_vec_own(p)->a[i]; }
MZL V *mzl_agg_ref(V *p, int64_t i) { return &mz_agg_own(p)->f[i]; }
MZL int64_t mzl_byte_at(V *r, int64_t i, const char *s) { return mz_byte_at(*r, i, s); }
MZL void mzl_byte_set(V *p, int64_t i, int64_t x, const char *s) { mz_byte_set(p, i, x, s); }
MZL void mzl_byte_push(V *p, int64_t x, const char *s) { mz_byte_push(p, x, s); }
MZL int64_t mzl_bytes_len(V *r) { return BYT(*r)->len; }
MZL int64_t mzl_byte(V *r, int64_t i) { return BYT(*r)->p[i]; }
MZL int64_t mzl_map_len(V *r) { return MAP(*r)->len; }
MZL int64_t mzl_str_len0(V *r) { return STR(*r)->len; }
MZL int64_t mzl_ishl(int64_t x, int64_t n, const char *s) { return mz_ishl(x, n, s); }
MZL int64_t mzl_ishr(int64_t x, int64_t n, const char *s) { return mz_ishr(x, n, s); }
MZL void mzl_shift(V *o, V *r, V *n, const char *s, int left) { *o = mz_shift(*r, *n, s, left); }
MZL int mzl_streq(V *a, V *b) { return mz_streq(*a, *b); }
/* A loop over the entries of a map: `c` is the position, `h` holds the map. */
MZL void mzl_cur(MzCur *c, V *h) { *c = mz_cur(MAP(*h)); }
MZL int mzl_step(MzCur *c, V **k, V **v) { return mz_step(c, k, v); }
/* The one object of a variant without fields. */
MZL void mzl_variant0(V *o, const MzDesc *d) { *o = mz_agg(T_VAR, d, NULL); o->u.o->rc = -1; }
MZL void mzl_recheck(V *p, const char *s) { mz_recheck(*p, s); }
MZL void mzl_call(V *o, V *f, V *args, const char *s) { *o = mz_call(*f, args, s); }
MZL int mzl_try_good(V *v, const char *s) { return mz_try_good(*v, s); }
MZL void mzl_unwrap0(V *o, V *v) { *o = mz_unwrap(*v); }
MZL void mzl_with_copy(V *o, V *v, const char *s) { *o = mz_with_copy(*v, s); }
MZL void mzl_with_own(V *o, V *v, const char *s) { *o = mz_with_own(*v, s); }
MZL void mzl_with_field(V *r, int fid, V *val) { mz_with_field(r, fid, *val); }
MZL void mzl_with_key(V *r, V *k, V *val) { mz_with_key(r, *k, *val); }
MZL void mzl_iter_list(V *o, V *v, const char *s) { *o = mz_iter_list(*v, s); }
MZL int64_t mzl_len(V *h) { return mz_iter_len(*h); }
/* A loop element is read through a pointer; the bytes of `Bytes` are not stored values, so they
 * point into a table of the 256 of them (only ever read). */
#define MZL_B4(x) {T_INT, {.i = (x)}}, {T_INT, {.i = (x) + 1}}, {T_INT, {.i = (x) + 2}}, {T_INT, {.i = (x) + 3}}
#define MZL_B16(x) MZL_B4(x), MZL_B4((x) + 4), MZL_B4((x) + 8), MZL_B4((x) + 12)
#define MZL_B64(x) MZL_B16(x), MZL_B16((x) + 16), MZL_B16((x) + 32), MZL_B16((x) + 48)
static const V mzl_bytes[256] = {MZL_B64(0), MZL_B64(64), MZL_B64(128), MZL_B64(192)};
MZL V *mzl_elem(V *h, int64_t i) { return h->t == T_BYTES ? (V *)&mzl_bytes[BYT(*h)->p[i]] : &VEC(*h)->a[i]; }
MZL V *mzl_fld(V *v, int64_t i) { return &AGG(*v)->f[i]; }
/* The field of a variant, borrowed: a variant without an object puts it in `t`. */
MZL V *mzl_var_at(V *v, int64_t i, V *t) { if (!MZ_INL(*v)) return &AGG(*v)->f[i]; *t = mz_vf(*v, 0); return t; }
MZL V *mzl_var_fld(V *v, int fid, V *t) { return mzl_var_at(v, mz_fidx(mz_vd(*v), fid), t); }
MZL void mzl_range_lohi(V *v, int64_t *lo, int64_t *hi, const char *s) {
    if (v->t != T_RANGE) mz_panic(s, "internal error: not iterable");
    *lo = RNG(*v)->lo; *hi = RNG(*v)->hi;
}
MZL void mzl_agg(V *o, int t, const MzDesc *d, V *f) { *o = mz_agg(t, d, f); }
MZL void mzl_some(V *o, V *x) { *o = mz_some(*x); }
MZL void mzl_ok(V *o, V *x) { *o = mz_ok(*x); }
MZL void mzl_err(V *o, V *x) { *o = mz_err(*x); }
MZL void mzl_closure(V *o, MzFnPtr fn, int n, V *env) { *o = mz_closure(fn, n, env); }
MZL int mzl_const_claim(int *state) { int none = 0; return __atomic_compare_exchange_n(state, &none, 1, 0, __ATOMIC_ACQ_REL, __ATOMIC_RELAXED); }
MZL void mzl_const_keep(V *c, int *state, V *v) { *v = mz_const_keep(c, state, *v); }
MZL void mzl_order_key(const char *type, MzFnPtr key) { mz_order_key(type, key); }
MZL void mzl_fn_imm(V *o, MzFnPtr fn) { *o = mz_fn_imm(fn); }
MZL V *mzl_env(MzFn *self, int i) { return &self->env[i]; }
MZ_NORET void mzl_contract(const char *site, const char *msg, int n, const char *const *names, V *vals, const char *extra) { mz_contract(site, msg, n, names, vals, extra); }
MZ_NORET void mzl_panic_v(const char *s, const char *pre, V *v) { mz_panic_v(s, pre, *v); }
MZ_NORET void mzl_panic_refine(const char *s, V *m) { mz_panic_refine(s, *m); }
MZL int mzl_pat_int(V *v, int64_t n) { return MZ_ISINT(v->t) && v->u.i == n; }
MZL int mzl_pat_range(V *v, int64_t a, int64_t b) { return MZ_ISINT(v->t) && v->u.i >= a && v->u.i <= b; }
MZL void mzl_int_conv(V *o, V *v, int to, int mode, const char *s) { *o = mz_int_conv(*v, to, mode, s); }
MZL void mzl_sz_parse(V *o, int to, V *s) { *o = mz_sz_parse(to, *s); }
MZL int mzl_pat_str(V *v, V *k) { return mz_streq(*v, *k); }
MZL int mzl_pat_bool(V *v, int b) { return v->t == T_BOOL && v->u.i == b; }
MZL int mzl_pat_tuple(V *v, int64_t n) { return v->t == T_TUPLE && VEC(*v)->len >= n; }
MZL int mzl_pat_var(V *v, int vid) { return mz_is_var(*v, vid); }
MZL int mzl_vid(V *v) { return mz_vid(*v); }
MZL int mzl_var_has_at(V *v, int i) { return mz_var_has_at(*v, i); }
MZL int mzl_var_has(V *v, int fid) { return mz_var_has(*v, fid); }
MZL void mzl_refine_range(V *o, V *v, const char *alias, const char *r) { *o = mz_refine_range(*v, alias, r); }
MZL void mzl_refine_pred(V *o, V *v, const char *pred, const char *alias) { *o = mz_refine_pred(*v, pred, alias); }
MZL int mzl_parse_i64(V *s, int64_t *out) { return mz_parse_i64(*s, out); }
MZL void mzl_parse_err(V *o, V *s) { *o = mz_parse_err(*s); }
MZL void mzl_map_empty(V *o) { *o = mz_map_empty(); }
MZL void mzl_list_empty(V *o) { *o = mz_list_empty(); }
MZL void mzl_args_from(V *o, V *l) { *o = mz_args_from(*l); }
static _Thread_local char mzl_nb[160];
MZL const char *mzl_fmt_neg(int64_t mv) { snprintf(mzl_nb, sizeof mzl_nb, "`decreases` must stay >= 0, but it is %lld", (long long)mv); return mzl_nb; }
MZL const char *mzl_fmt_nodec(int64_t p, int64_t mv) { snprintf(mzl_nb, sizeof mzl_nb, "it was %lld on the previous iteration and is %lld now", (long long)p, (long long)mv); return mzl_nb; }
MZL void mzl_main_result(V *r) { mz_main_result(*r); }
MZL int64_t mzl_ms(V *v) { return mz_ms(*v); }
MZL void *mzl_scope_begin(int64_t dl) { return mz_scope_begin(dl); }
MZL void mzl_scope_obj(V *o, void *sc) { *o = mz_dup(mz_obj(T_SCOPE, sc)); }
MZL void mzl_catch_push(void *c) { mz_catch_push((MzCatch *)c); }
MZL void mzl_catch_pop(void *c) { mz_catch_pop((MzCatch *)c); }
MZL void mzl_scope_end(V *o, void *sc, V *v, int caught, const char *s) { *o = mz_scope_end((MzScope *)sc, *v, caught ? mz_caught : NULL, s); }
MZL void mzl_channel(V *o, V *cap, const char *cs, const char *s) { *o = mz_channel(*cap, cs, s); }
MZL int mzl_select(V *chs, int n, int64_t sel, int64_t after_ms, int closed_arm, int after_arm, V *out, const char *s) { return mz_select(chs, n, mz_turn(sel), after_ms, closed_arm, after_arm, out, s); }
MZL void mzl_actor_msg(V *o, V *r, const char *h, V *args, int n, const char *s, int ask) { *o = mz_actor_msg(*r, h, args, n, s, ask); }
