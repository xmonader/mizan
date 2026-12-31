#include <stdarg.h>
#include <string.h>
#include "mzffi.h"
#include <stdlib.h>
#include <string.h>

struct mzt_counter { int total; };
static int live;

int mzt_open(const char *name, mzt_counter **out) {
    if (!*name) { *out = NULL; return MZT_FULL; }
    *out = calloc(1, sizeof **out);
    __atomic_add_fetch(&live, 1, __ATOMIC_SEQ_CST);
    return MZT_OK;
}
void mzt_close(mzt_counter *c) {
    if (!c) return;
    __atomic_sub_fetch(&live, 1, __ATOMIC_SEQ_CST);
    free(c);
}
int mzt_live(void) { return __atomic_load_n(&live, __ATOMIC_SEQ_CST); }
int mzt_add(mzt_counter *c, int n) { c->total += n; return c->total; }
int mzt_total(const mzt_counter *c) { return c->total; }
void mzt_divide(int a, int b, int *quotient, int *remainder) { *quotient = a / b; *remainder = a % b; }
void mzt_wide(double *x, float *y, unsigned int *u, char *c, int64_t *i, uint8_t *b) {
    *x = 0.1; *y = 1.5f; *u = 4000000000u; *c = (char)200; *i = MZT_BIG * 3; *b = 250;
}
int64_t mzt_checksum(const void *data, int n, const void *text, size_t text_n) {
    int64_t sum = 0;
    for (int i = 0; i < n; i++) sum = sum * 31 + ((const unsigned char *)data)[i] + 1;
    for (size_t i = 0; i < text_n; i++) sum = sum * 31 + ((const unsigned char *)text)[i] + 1;
    return sum;
}
int mzt_is_null(const void *data, const char *s) { return (data == NULL) * 2 + (s == NULL); }
const char *mzt_name(int which) { return which == 0 ? NULL : "mzt"; }
const void *mzt_blob(int *n) { *n = 5; return "a\0b\0c"; }
const char *mzt_cstring(void) { return "up to the NUL"; }
float mzt_scale(float x, double y) { return (float)(x * y); }
unsigned int mzt_next(unsigned int x) { return x + 1u; }
char mzt_upper(char c) { return c >= 'a' && c <= 'z' ? (char)(c - 32) : c; }
int64_t mzt_many(int a, int b, int c, int d, int e, int f, int g, int h, int i, int j, double x, double y) {
    int v[] = {a, b, c, d, e, f, g, h, i, j};
    int64_t r = 0;
    for (int k = 0; k < 10; k++) r = r * 10 + v[k];
    return r * 100 + (int64_t)(x * 10 + y);
}
int64_t mzt_fold(const char *format, ...) {
    va_list ap;
    int64_t r = 0;
    va_start(ap, format);
    for (const char *f = format; *f; f++) {
        if (*f == 'i') r = r * 100 + va_arg(ap, int);
        else if (*f == 'l') r = r * 100 + va_arg(ap, int64_t);
        else if (*f == 'd') r = r * 100 + (int64_t)(va_arg(ap, double) * 10);
        else if (*f == 's') r = r * 100 + (int64_t)strlen(va_arg(ap, const char *));
        else if (*f == 'o') *va_arg(ap, int *) = (int)(r % 1000);
    }
    va_end(ap);
    return r;
}
void mzt_name_out(const char **some, const char **none) { *some = "mzt"; *none = NULL; }
