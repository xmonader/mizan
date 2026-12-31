#include "mzs.h"
#include <string.h>

void mzs_fill(struct mzs_box *b) {
    b->tag = 'k';
    b->lo.x = -1;
    b->lo.y = -2;
    for (int i = 0; i < 2; i++) { b->corners[i].x = i + 10; b->corners[i].y = i + 20; }
    b->weight = 2.5;
    b->scale = 0.5f;
    b->count = 123456;
    for (int i = 0; i < 3; i++) b->codes[i] = (uint16_t)(65534 + i);
    strcpy(b->name, "boxed");
}
long mzs_sum(const struct mzs_box *b) {
    long s = b->tag + b->lo.x + b->lo.y + b->count;
    for (int i = 0; i < 2; i++) s += b->corners[i].x + b->corners[i].y;
    for (int i = 0; i < 3; i++) s += b->codes[i];
    return s + (long)strlen(b->name);
}
int mzs_step(struct mzs_box *b) {
    int n = 0;
    while (b->avail_in && b->avail_out) {
        *b->out++ = (unsigned char)(*b->in++ + 1);
        b->avail_in--;
        b->avail_out--;
        n++;
    }
    return n;
}

mzs_point mzs_add(mzs_point a, mzs_point b) { mzs_point r = {a.x + b.x, a.y + b.y}; return r; }
mzs_vec3 mzs_scaled(mzs_vec3 v, float by) { mzs_vec3 r = {v.x * by, v.y * by, v.z * by}; return r; }
mzs_complex mzs_times(mzs_complex a, mzs_complex b) {
    mzs_complex r = {a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re};
    return r;
}
mzs_mixed mzs_swap(mzs_tagged t) { mzs_mixed m = {t.n, t.d}; return m; }
mzs_tagged mzs_unswap(mzs_mixed m) { mzs_tagged t = {m.d, (int32_t)m.n}; return t; }
mzs_rgb mzs_invert(mzs_rgb c) { mzs_rgb r = {255 - c.r, 255 - c.g, 255 - c.b}; return r; }
mzs_point mzs_divide(int a, int b, int *ok) {
    mzs_point r = {0, 0};
    *ok = b != 0;
    if (b) { r.x = a / b; r.y = a % b; }
    return r;
}

void mzs_sort(mzs_point *ps, size_t n, mzs_compare cmp) {
    for (size_t i = 1; i < n; i++)
        for (size_t j = i; j > 0 && cmp(&ps[j - 1], &ps[j]) > 0; j--) {
            mzs_point t = ps[j];
            ps[j] = ps[j - 1];
            ps[j - 1] = t;
        }
}
double mzs_fold(mzs_map f, mzs_done g, void *state, int n) {
    double s = 0;
    for (int i = 0; i < n; i++) s += f(state, i);
    g("done", n);
    return s;
}

struct mzs_context { void *data; int result; };
static struct { mzs_fn f; void *data; } slots[8];
void mzs_register(int slot, mzs_fn f, void *data) { slots[slot].f = f; slots[slot].data = data; }
void *mzs_data(mzs_context *ctx) { return ctx->data; }
void mzs_result(mzs_context *ctx, int value) { ctx->result = value; }
int mzs_invoke(int slot, int arg) {
    mzs_context c = {slots[slot].data, -1};
    slots[slot].f(&c, arg);
    return c.result;
}
static mzs_hook hook;
static void *hook_data;
void mzs_set_hook(mzs_hook h, void *data) { hook = h; hook_data = data; }
long mzs_run_hook(long x) { return hook(hook_data, x); }

static int (*remembered)(int);
int mzs_remember(int (*f)(int)) { remembered = f; return f(1); }
/* A library that goes on calling the function it was given before. */
int mzs_replay(int (*f)(int)) { (void)f; return remembered(1); }
