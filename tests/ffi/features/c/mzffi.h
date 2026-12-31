/* A small library for the FFI tests (crates/mizan-cli/tests/ffi.rs). */
#include <stddef.h>
#include <stdint.h>

#define MZT_OK 0
#define MZT_FULL 13
#define MZT_NEGATIVE (-7)
#define MZT_BIG 0x100000000LL

typedef struct mzt_counter mzt_counter;

int mzt_open(const char *name, mzt_counter **out);
void mzt_close(mzt_counter *c);
int mzt_live(void);
int mzt_add(mzt_counter *c, int n);
int mzt_total(const mzt_counter *c);
void mzt_divide(int a, int b, int *quotient, int *remainder);
void mzt_wide(double *x, float *y, unsigned int *u, char *c, int64_t *i, uint8_t *b);
int64_t mzt_checksum(const void *data, int n, const void *text, size_t text_n);
int mzt_is_null(const void *data, const char *s);
const char *mzt_name(int which);
const void *mzt_blob(int *n);
const char *mzt_cstring(void);
float mzt_scale(float x, double y);
unsigned int mzt_next(unsigned int x);
char mzt_upper(char c);
int64_t mzt_many(int a, int b, int c, int d, int e, int f, int g, int h, int i, int j, double x, double y);
void mzt_name_out(const char **some, const char **none);
/* Folds its arguments as `format` says: i int, l int64_t, d double, s string, o int * to set. */
int64_t mzt_fold(const char *format, ...);
