/* The C side of tests/ffi/structs: structs, structs by value and callbacks. */
#include <stddef.h>
#include <stdint.h>

#define MZS_NAME 8

typedef struct { int x; int y; } mzs_point;
struct mzs_box {
    char tag;
    mzs_point lo;
    mzs_point corners[2];
    double weight;
    float scale;
    long count;
    uint16_t codes[3];
    char name[MZS_NAME];
    const unsigned char *in;
    unsigned int avail_in;
    unsigned char *out;
    unsigned int avail_out;
};

typedef struct { float x, y, z; } mzs_vec3;
typedef struct { double re, im; } mzs_complex;
typedef struct { long n; double d; } mzs_mixed;
typedef struct { double d; int32_t n; } mzs_tagged;
typedef struct { uint8_t r, g, b; } mzs_rgb;

void mzs_fill(struct mzs_box *b);
long mzs_sum(const struct mzs_box *b);
/* Copy up to avail_out bytes of in to out, each plus one; returns how many. */
int mzs_step(struct mzs_box *b);

mzs_point mzs_add(mzs_point a, mzs_point b);
mzs_vec3 mzs_scaled(mzs_vec3 v, float by);
mzs_complex mzs_times(mzs_complex a, mzs_complex b);
mzs_mixed mzs_swap(mzs_tagged t);
mzs_tagged mzs_unswap(mzs_mixed m);
mzs_rgb mzs_invert(mzs_rgb c);
mzs_point mzs_divide(int a, int b, int *ok);

typedef int (*mzs_compare)(const mzs_point *a, const mzs_point *b);
void mzs_sort(mzs_point *ps, size_t n, mzs_compare cmp);
typedef double (*mzs_map)(void *state, double x);
typedef int (*mzs_done)(const char *label, int n);
double mzs_fold(mzs_map f, mzs_done g, void *state, int n);

/* Registered callbacks: C keeps them and calls them later. */
typedef struct mzs_context mzs_context;
typedef void (*mzs_fn)(mzs_context *ctx, int arg);
void mzs_register(int slot, mzs_fn f, void *data);
void *mzs_data(mzs_context *ctx);
void mzs_result(mzs_context *ctx, int value);
int mzs_invoke(int slot, int arg);
typedef long (*mzs_hook)(void *data, long x);
void mzs_set_hook(mzs_hook h, void *data);
long mzs_run_hook(long x);
int mzs_remember(int (*f)(int));
int mzs_replay(int (*f)(int));
