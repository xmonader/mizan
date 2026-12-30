/* Freestanding C library subset for Mizan programs on wasm32-wasi (see mzlibc.h).
 *
 * The host is reached only through WASI preview1 imports: fd_write, proc_exit, args_get,
 * args_sizes_get, clock_time_get, poll_oneoff, and for files fd_prestat_get,
 * fd_prestat_dir_name, path_open, fd_fdstat_get, fd_read and fd_close. Floating-point text conversion is exact (big-integer
 * arithmetic, round half to even), so `%.*e`, `%.*f` and `strtod` agree bit for bit with glibc,
 * which is what the native backend and the interpreter print. */
#include "mzlibc.h"

#define WASI(name) __attribute__((import_module("wasi_snapshot_preview1"), import_name(#name)))
WASI(fd_write) int32_t mz_wasi_fd_write(int32_t fd, const void *iovs, int32_t n, int32_t *written);
WASI(proc_exit) _Noreturn void mz_wasi_proc_exit(int32_t code);
WASI(args_sizes_get) int32_t mz_wasi_args_sizes_get(int32_t *argc, int32_t *size);
WASI(args_get) int32_t mz_wasi_args_get(char **argv, char *buf);
WASI(clock_time_get) int32_t mz_wasi_clock_time_get(int32_t id, int64_t precision, uint64_t *time);
WASI(fd_prestat_get) int32_t mz_wasi_fd_prestat_get(int32_t fd, void *prestat);
WASI(fd_prestat_dir_name) int32_t mz_wasi_fd_prestat_dir_name(int32_t fd, char *buf, int32_t len);
WASI(path_open) int32_t mz_wasi_path_open(int32_t dirfd, int32_t dirflags, const char *path, int32_t path_len, int32_t oflags, int64_t rights, int64_t inheriting, int32_t fdflags, int32_t *fd);
WASI(fd_read) int32_t mz_wasi_fd_read(int32_t fd, const void *iovs, int32_t n, int32_t *nread);
WASI(fd_close) int32_t mz_wasi_fd_close(int32_t fd);
WASI(fd_fdstat_get) int32_t mz_wasi_fd_fdstat_get(int32_t fd, void *stat);
WASI(poll_oneoff) int32_t mz_wasi_poll_oneoff(const void *in, void *out, int32_t n, int32_t *nevents);

int errno;

/* ---------- memory ---------- */
extern unsigned char __heap_base;
static uintptr_t heap_top, heap_end;
static void *free_lists[32];
#define HDR 16

static void *morecore(size_t n) {
    if (!heap_top) {
        heap_top = ((uintptr_t)&__heap_base + 15) & ~(uintptr_t)15;
        heap_end = (uintptr_t)__builtin_wasm_memory_size(0) * 65536u;
    }
    if (n > heap_end - heap_top) {
        size_t need = n - (heap_end - heap_top);
        size_t pages = (need + 65535) / 65536;
        if (__builtin_wasm_memory_grow(0, pages) == (size_t)-1) return NULL;
        heap_end += pages * 65536;
    }
    void *p = (void *)heap_top;
    heap_top += n;
    return p;
}

/* Power-of-two size classes with a 16-byte header holding the class; freed blocks go on the
 * class's free list. */
void *malloc(size_t n) {
    if (n > ((size_t)1 << 30)) return NULL;
    int c = 5;
    while (((size_t)1 << c) < n + HDR) c++;
    char *b = free_lists[c];
    if (b) free_lists[c] = *(void **)b;
    else if (!(b = morecore((size_t)1 << c))) return NULL;
    *(size_t *)b = (size_t)c;
    return b + HDR;
}
void free(void *p) {
    if (!p) return;
    char *b = (char *)p - HDR;
    int c = (int)*(size_t *)b;
    *(void **)b = free_lists[c];
    free_lists[c] = b;
}
void *calloc(size_t n, size_t size) {
    if (size && n > ((size_t)1 << 30) / size) return NULL;
    void *p = malloc(n * size);
    if (p) memset(p, 0, n * size);
    return p;
}
void *realloc(void *p, size_t n) {
    if (!p) return malloc(n);
    size_t have = ((size_t)1 << *(size_t *)((char *)p - HDR)) - HDR;
    if (n <= have) return p;
    void *q = malloc(n);
    if (!q) return NULL;
    memcpy(q, p, have);
    free(p);
    return q;
}

/* ---------- strings ---------- */
void *memcpy(void *restrict d, const void *restrict s, size_t n) {
    unsigned char *a = d;
    const unsigned char *b = s;
    while (n--) *a++ = *b++;
    return d;
}
void *memmove(void *d, const void *s, size_t n) {
    unsigned char *a = d;
    const unsigned char *b = s;
    if (a < b) while (n--) *a++ = *b++;
    else if (a > b) while (n--) a[n] = b[n];
    return d;
}
void *memset(void *d, int c, size_t n) {
    unsigned char *a = d;
    while (n--) *a++ = (unsigned char)c;
    return d;
}
int memcmp(const void *x, const void *y, size_t n) {
    const unsigned char *a = x, *b = y;
    for (size_t i = 0; i < n; i++) if (a[i] != b[i]) return a[i] < b[i] ? -1 : 1;
    return 0;
}
void *memchr(const void *s, int c, size_t n) {
    const unsigned char *a = s;
    for (size_t i = 0; i < n; i++) if (a[i] == (unsigned char)c) return (void *)(a + i);
    return NULL;
}
size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}
int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return (unsigned char)*a - (unsigned char)*b;
}
int strncmp(const char *a, const char *b, size_t n) {
    for (; n; n--, a++, b++) {
        if (*a != *b || !*a) return (unsigned char)*a - (unsigned char)*b;
    }
    return 0;
}
char *strchr(const char *s, int c) {
    for (;; s++) {
        if (*s == (char)c) return (char *)s;
        if (!*s) return NULL;
    }
}
char *strstr(const char *h, const char *n) {
    size_t k = strlen(n);
    for (; *h; h++) if (!strncmp(h, n, k)) return (char *)h;
    return k ? NULL : (char *)h;
}
char *strerror(int e) {
    switch (e) {
    case 0: return "Success";
    case ENOENT: return "No such file or directory";
    case EIO: return "Input/output error";
    case EACCES: return "Permission denied";
    case EISDIR: return "Is a directory";
    case EINVAL: return "Invalid argument";
    case ERANGE: return "Numerical result out of range";
    case ENOSYS: return "Function not implemented";
    case EPERM: return "Operation not permitted";
    case ENOMEM: return "Cannot allocate memory";
    case EBADF: return "Bad file descriptor";
    case ENOTDIR: return "Not a directory";
    case ENAMETOOLONG: return "File name too long";
    case ELOOP: return "Too many levels of symbolic links";
    case EFBIG: return "File too large";
    case ENOSPC: return "No space left on device";
    case EPIPE: return "Broken pipe";
    case ENOTCAPABLE: return "Capabilities insufficient";
    default: return "Unknown error";
    }
}
char *getenv(const char *name) { (void)name; return NULL; }
long labs(long x) { return x < 0 ? -x : x; }
long long llabs(long long x) { return x < 0 ? -x : x; }

/* ---------- process ---------- */
struct MzFile { int fd; char *buf; size_t cap, len; int unbuffered, err, isdir; };
static char stdout_buf[4096];
static struct MzFile f_in = {0, NULL, 0, 0, 1, 0, 0}, f_out = {1, stdout_buf, sizeof stdout_buf, 0, 0, 0, 0}, f_err = {2, NULL, 0, 0, 1, 0, 0};
FILE *stdin = &f_in, *stdout = &f_out, *stderr = &f_err;

_Noreturn void _Exit(int code) { mz_wasi_proc_exit(code); }
_Noreturn void exit(int code) {
    fflush(stdout);
    fflush(stderr);
    mz_wasi_proc_exit(code);
}
_Noreturn void abort(void) {
    fflush(stdout);
    fputs("abort\n", stderr);
    mz_wasi_proc_exit(134);
}
_Noreturn void longjmp(jmp_buf b, int v) {
    (void)b, (void)v;
    fflush(stdout);
    fputs("internal error: a caught panic needs unwinding, which the wasm32-wasi target lacks\n", stderr);
    mz_wasi_proc_exit(70);
}

int main(int argc, char **argv);
void _start(void) {
    int32_t argc = 0, size = 0;
    char **argv = NULL;
    if (mz_wasi_args_sizes_get(&argc, &size) == 0) {
        argv = malloc(sizeof(char *) * (size_t)(argc + 1));
        char *buf = malloc((size_t)size + 1);
        if (!argv || !buf || mz_wasi_args_get(argv, buf) != 0) argc = 0;
        if (argv) argv[argc] = NULL;
    }
    exit(main((int)argc, argv));
}

/* ---------- time ---------- */
int clock_gettime(clockid_t id, struct timespec *ts) {
    uint64_t t = 0;
    if (mz_wasi_clock_time_get(id == CLOCK_MONOTONIC ? 1 : 0, 1, &t) != 0) { errno = EINVAL; return -1; }
    ts->tv_sec = (time_t)(t / 1000000000u);
    ts->tv_nsec = (long)(t % 1000000000u);
    return 0;
}
int nanosleep(const struct timespec *req, struct timespec *rem) {
    struct timespec a, b;
    if (rem) rem->tv_sec = 0, rem->tv_nsec = 0;
    if (clock_gettime(CLOCK_MONOTONIC, &a)) return -1;
    int64_t d = (int64_t)req->tv_sec * 1000000000 + req->tv_nsec;
    int64_t until = (int64_t)a.tv_sec * 1000000000 + a.tv_nsec + d;
    /* One relative clock subscription (WASI preview1 layout); busy-wait if the host refuses. */
    struct { uint64_t userdata; uint8_t tag; uint8_t pad[7]; uint32_t id; uint32_t pad2; uint64_t timeout, precision; uint16_t flags; uint8_t pad3[6]; } sub;
    memset(&sub, 0, sizeof sub);
    sub.tag = 0; sub.id = 1; sub.timeout = d > 0 ? (uint64_t)d : 0; sub.precision = 1000;
    uint64_t ev[4];
    int32_t n = 0;
    if (d > 0 && mz_wasi_poll_oneoff(&sub, ev, 1, &n) == 0) return 0;
    do {
        if (clock_gettime(CLOCK_MONOTONIC, &b)) return -1;
    } while ((int64_t)b.tv_sec * 1000000000 + b.tv_nsec < until);
    return 0;
}

/* ---------- stdio ---------- */
static int wasi_errno(int e);
/* Write all of `p`; on failure mark `f`, set errno and return EOF. */
static int raw_write(FILE *f, const char *p, size_t n) {
    while (n) {
        struct { const char *b; size_t l; } iov = {p, n};
        int32_t w = 0;
        int32_t e = mz_wasi_fd_write(f->fd, &iov, 1, &w);
        if (e != 0 || w <= 0) { errno = e ? wasi_errno(e) : EIO; f->err = 1; return EOF; }
        p += w;
        n -= (size_t)w;
    }
    return 0;
}
int fflush(FILE *f) {
    if (!f) { int bad = fflush(stdout); return fflush(stderr) | bad; }
    size_t n = f->len;
    f->len = 0;
    return n ? raw_write(f, f->buf, n) : 0;
}
size_t fwrite(const void *p, size_t size, size_t n, FILE *f) {
    size_t t = size * n;
    if (f->unbuffered || !f->buf) return raw_write(f, p, t) ? 0 : n;
    if (f->len + t > f->cap) {
        if (fflush(f)) return 0;
        if (t >= f->cap) return raw_write(f, p, t) ? 0 : n;
    }
    memcpy(f->buf + f->len, p, t);
    f->len += t;
    return n;
}
int fputc(int c, FILE *f) { char ch = (char)c; return fwrite(&ch, 1, 1, f) == 1 ? (unsigned char)c : EOF; }
int putc(int c, FILE *f) { return fputc(c, f); }
int putchar(int c) { return fputc(c, stdout); }
int fputs(const char *s, FILE *f) { size_t n = strlen(s); return fwrite(s, 1, n, f) == n ? 0 : EOF; }
int puts(const char *s) { fputs(s, stdout); return fputc('\n', stdout) < 0 ? EOF : 0; }
int setvbuf(FILE *f, char *buf, int mode, size_t size) {
    fflush(f);
    if (mode == _IONBF) { f->unbuffered = 1; return 0; }
    if (buf && size) { f->buf = buf; f->cap = size; }
    f->unbuffered = 0;
    return 0;
}
/* ---------- files: read-only, through the directories the host preopened ----------
 *
 * `wasmtime run --dir DIR` preopens DIR as fd 3, 4, ...; a path is opened relative to the
 * preopen whose name is its longest prefix ("." for a relative path). WASI error numbers are
 * mapped to the Linux ones, so messages read as they do natively (`... (os error 2)`). A path no
 * preopen covers fails with "Capabilities insufficient (os error 76)". */
static int wasi_errno(int e) {
    switch (e) {
    case 2: return EACCES;
    case 8: return EBADF;
    case 22: return EFBIG;
    case 28: return EINVAL;
    case 29: return EIO;
    case 31: return EISDIR;
    case 32: return ELOOP;
    case 37: return ENAMETOOLONG;
    case 44: return ENOENT;
    case 51: return ENOSPC;
    case 52: return ENOSYS;
    case 54: return ENOTDIR;
    case 63: return EPERM;
    case 64: return EPIPE;
    case 76: return ENOTCAPABLE;
    default: return EIO;
    }
}
typedef struct { int fd; char *name; size_t len; } Preopen;
static Preopen *preopens;
static int npreopens = -1;
static void find_preopens(void) {
    if (npreopens >= 0) return;
    npreopens = 0;
    for (int fd = 3;; fd++) {
        struct { uint8_t tag; uint32_t len; } ps;
        if (mz_wasi_fd_prestat_get(fd, &ps) != 0) break;
        if (ps.tag != 0) continue;
        char *name = malloc(ps.len + 1);
        if (!name || mz_wasi_fd_prestat_dir_name(fd, name, (int32_t)ps.len) != 0) { free(name); continue; }
        name[ps.len] = 0;
        size_t n = ps.len;
        while (n > 1 && name[n - 1] == '/') name[--n] = 0;
        preopens = realloc(preopens, sizeof(Preopen) * (size_t)(npreopens + 1));
        preopens[npreopens].fd = fd; preopens[npreopens].name = name; preopens[npreopens].len = n;
        npreopens++;
    }
}
/* The preopen that covers `path`, and the rest of the path relative to it. */
static int resolve(const char *path, const char **rest) {
    find_preopens();
    int best = -1;
    size_t blen = 0;
    const char *p = path;
    int abs = path[0] == '/';
    if (!abs) while (p[0] == '.' && p[1] == '/') p += 2;
    for (int i = 0; i < npreopens; i++) {
        const char *n = preopens[i].name;
        size_t k = preopens[i].len;
        if (!abs) {
            if (!strcmp(n, ".") && best < 0) { best = i; *rest = p; }
            continue;
        }
        if (k == 1 && n[0] == '/') { if (best < 0 || blen < 1) { best = i; blen = 1; *rest = path + 1; } continue; }
        if (!strncmp(path, n, k) && (path[k] == '/' || path[k] == 0) && k > blen) {
            best = i; blen = k;
            *rest = path[k] ? path + k + 1 : ".";
        }
    }
    if (best >= 0 && !**rest) *rest = ".";
    return best;
}
static struct MzFile *mz_file_new(int fd) {
    struct MzFile *f = malloc(sizeof *f);
    if (!f) return NULL;
    f->fd = fd; f->buf = NULL; f->cap = 0; f->len = 0; f->unbuffered = 1; f->err = 0; f->isdir = 0;
    return f;
}
FILE *fopen(const char *path, const char *mode) {
    if (!mode || mode[0] != 'r') { errno = EACCES; return NULL; }
    const char *rest = NULL;
    int i = resolve(path, &rest);
    if (i < 0) { errno = ENOTCAPABLE; return NULL; }
    int32_t fd = -1;
    /* rights: fd_read, fd_seek, fd_tell, fd_filestat_get, fd_readdir */
    int64_t rights = (1 << 1) | (1 << 2) | (1 << 5) | (1 << 21) | (1 << 14);
    int32_t e = mz_wasi_path_open(preopens[i].fd, 1, rest, (int32_t)strlen(rest), 0, rights, rights, 0, &fd);
    if (e != 0) { errno = wasi_errno(e); return NULL; }
    FILE *f = mz_file_new(fd);
    if (!f) { mz_wasi_fd_close(fd); errno = ENOMEM; return NULL; }
    /* Opening a directory succeeds natively and the read fails: the same here. */
    struct { uint8_t filetype; uint8_t pad[7]; uint64_t rights[2]; } st;
    if (mz_wasi_fd_fdstat_get(fd, &st) == 0 && st.filetype == 3) f->isdir = 1;
    return f;
}
/* As wasi-libc: a character device that cannot seek. */
int isatty(int fd) {
    struct { uint8_t filetype; uint8_t pad[7]; uint64_t rights[2]; } st;
    return mz_wasi_fd_fdstat_get(fd, &st) == 0 && st.filetype == 2 && !(st.rights[0] & ((1 << 2) | (1 << 5)));
}
size_t fread(void *p, size_t size, size_t n, FILE *f) {
    size_t want = size * n, got = 0;
    if (!want || f->err) return 0;
    if (f->isdir) { errno = EISDIR; f->err = 1; return 0; }
    while (got < want) {
        struct { void *b; size_t l; } iov = {(char *)p + got, want - got};
        int32_t k = 0;
        int32_t e = mz_wasi_fd_read(f->fd, &iov, 1, &k);
        if (e != 0) { errno = wasi_errno(e); f->err = 1; break; }
        if (k == 0) break;
        got += (size_t)k;
    }
    return size ? got / size : 0;
}
int fclose(FILE *f) {
    if (!f || f == stdin || f == stdout || f == stderr) return 0;
    mz_wasi_fd_close(f->fd);
    free(f);
    return 0;
}
int ferror(FILE *f) { return f ? f->err : 0; }
void clearerr(FILE *f) { f->err = 0; }

/* ---------- big integers (for exact float <-> text) ---------- */
#define BIG_LIMBS 330
typedef struct { uint32_t d[BIG_LIMBS]; int n; } Big;
static void big_set(Big *b, uint64_t v) { b->n = 0; while (v) { b->d[b->n++] = (uint32_t)v; v >>= 32; } }
static void big_mul_small(Big *b, uint32_t m, uint32_t add) {
    uint64_t carry = add;
    for (int i = 0; i < b->n; i++) {
        uint64_t t = (uint64_t)b->d[i] * m + carry;
        b->d[i] = (uint32_t)t;
        carry = t >> 32;
    }
    if (carry && b->n < BIG_LIMBS) b->d[b->n++] = (uint32_t)carry;
}
static uint32_t big_div_small(Big *b, uint32_t m) {
    uint64_t r = 0;
    for (int i = b->n - 1; i >= 0; i--) {
        uint64_t t = (r << 32) | b->d[i];
        b->d[i] = (uint32_t)(t / m);
        r = t % m;
    }
    while (b->n && !b->d[b->n - 1]) b->n--;
    return (uint32_t)r;
}
static void big_shl(Big *b, int k) {
    int w = k / 32, s = k % 32;
    if (!b->n) return;
    if (b->n + w + 1 > BIG_LIMBS) w = BIG_LIMBS - b->n - 1;
    b->d[b->n + w] = 0;
    for (int i = b->n - 1; i >= 0; i--) {
        uint64_t v = (uint64_t)b->d[i] << s;
        b->d[i + w + 1] |= (uint32_t)(v >> 32);
        b->d[i + w] = (uint32_t)v;
    }
    for (int i = 0; i < w; i++) b->d[i] = 0;
    b->n += w + 1;
    while (b->n && !b->d[b->n - 1]) b->n--;
}
static int big_bits(const Big *b) {
    if (!b->n) return 0;
    return (b->n - 1) * 32 + (32 - __builtin_clz(b->d[b->n - 1]));
}
static int big_bit(const Big *b, int i) { return (b->d[i / 32] >> (i % 32)) & 1; }

static double bits_double(uint64_t u) { double f; memcpy(&f, &u, 8); return f; }
static uint64_t double_bits(double f) { uint64_t u; memcpy(&u, &f, 8); return u; }

/* The double nearest to N * 2^e (N > 0), where `sticky` says N was truncated (the true value is
 * slightly larger). Round half to even. */
static double big_to_double(const Big *N, int e, int sticky) {
    int L = big_bits(N);
    uint64_t t = 0;
    for (int i = 0; i < 64 && i < L; i++) t = (t << 1) | (uint64_t)big_bit(N, L - 1 - i);
    if (L > 64) {
        for (int i = 0; i < L - 64 && !sticky; i++) if (big_bit(N, i)) sticky = 1;
        e += L - 64;
    } else {
        t <<= 64 - L;
        e -= 64 - L;
    }
    int top = e + 63;
    if (top > 1023) { errno = ERANGE; return INFINITY; }
    int drop = top >= -1022 ? 11 : 11 + (-1022 - top);
    if (drop > 64) { errno = ERANGE; return 0.0; }
    uint64_t mant = drop == 64 ? 0 : t >> drop;
    uint64_t rem = drop == 64 ? t : t & (((uint64_t)1 << drop) - 1);
    uint64_t half = (uint64_t)1 << (drop - 1);
    if (rem > half || (rem == half && (sticky || (mant & 1)))) mant++;
    if (top >= -1022) {
        if (mant == ((uint64_t)1 << 53)) { mant >>= 1; top++; }
        if (top > 1023) { errno = ERANGE; return INFINITY; }
        return bits_double(((uint64_t)(top + 1023) << 52) | (mant & (((uint64_t)1 << 52) - 1)));
    }
    return bits_double(mant);
}

static int lower(int c) { return c >= 'A' && c <= 'Z' ? c + 32 : c; }
static int prefix_ci(const char *s, const char *w) {
    int i = 0;
    for (; w[i]; i++) if (lower((unsigned char)s[i]) != w[i]) return 0;
    return i;
}

double strtod(const char *s, char **end) {
    const char *p = s;
    while (*p == ' ' || (*p >= '\t' && *p <= '\r')) p++;
    int neg = 0;
    if (*p == '+' || *p == '-') neg = *p++ == '-';
    int k;
    if ((k = prefix_ci(p, "infinity")) || (k = prefix_ci(p, "inf"))) {
        if (end) *end = (char *)p + k;
        return neg ? -INFINITY : INFINITY;
    }
    if ((k = prefix_ci(p, "nan"))) {
        if (end) *end = (char *)p + k;
        return neg ? -NAN : NAN;
    }
    static Big N;
    big_set(&N, 0);
    int ndig = 0, any = 0, sticky = 0;
    long e10 = 0;
    for (; *p >= '0' && *p <= '9'; p++) {
        any = 1;
        if (ndig < 800) { if (ndig || *p != '0') { big_mul_small(&N, 10, (uint32_t)(*p - '0')); ndig++; } }
        else { e10++; if (*p != '0') sticky = 1; }
    }
    if (*p == '.') {
        const char *q = p + 1;
        if (any || (*q >= '0' && *q <= '9')) {
            p++;
            for (; *p >= '0' && *p <= '9'; p++) {
                any = 1;
                if (ndig < 800) {
                    if (ndig || *p != '0') { big_mul_small(&N, 10, (uint32_t)(*p - '0')); ndig++; }
                    e10--;
                } else if (*p != '0') sticky = 1;
            }
        }
    }
    if (!any) { if (end) *end = (char *)s; return 0.0; }
    if (*p == 'e' || *p == 'E') {
        const char *q = p + 1;
        int eneg = 0;
        if (*q == '+' || *q == '-') eneg = *q++ == '-';
        if (*q >= '0' && *q <= '9') {
            long x = 0;
            for (; *q >= '0' && *q <= '9'; q++) if (x < 100000) x = x * 10 + (*q - '0');
            e10 += eneg ? -x : x;
            p = q;
        }
    }
    if (end) *end = (char *)p;
    if (N.n == 0) return neg ? -0.0 : 0.0;
    double r;
    if (ndig + e10 > 310) { errno = ERANGE; r = INFINITY; }
    else if (ndig + e10 < -330) { errno = ERANGE; r = 0.0; }
    else if (e10 >= 0) {
        for (long i = 0; i < e10; i++) big_mul_small(&N, 10, 0);
        r = big_to_double(&N, 0, sticky);
    } else {
        long m = -e10;
        int sh = (int)(70 + (m * 3322) / 1000 + 2) - big_bits(&N);
        if (sh < 0) sh = 0;
        big_shl(&N, sh);
        for (; m >= 9; m -= 9) if (big_div_small(&N, 1000000000u)) sticky = 1;
        uint32_t pw = 1;
        while (m--) pw *= 10;
        if (pw > 1 && big_div_small(&N, pw)) sticky = 1;
        r = big_to_double(&N, -sh, sticky);
    }
    return neg ? -r : r;
}

long long strtoll(const char *s, char **end, int base) {
    const char *p = s;
    while (*p == ' ' || (*p >= '\t' && *p <= '\r')) p++;
    int neg = 0;
    if (*p == '+' || *p == '-') neg = *p++ == '-';
    if ((base == 0 || base == 16) && p[0] == '0' && (p[1] == 'x' || p[1] == 'X')) { p += 2; base = 16; }
    else if (base == 0) base = p[0] == '0' ? 8 : 10;
    unsigned long long v = 0;
    const char *start = p;
    for (;; p++) {
        int c = lower((unsigned char)*p), d;
        if (c >= '0' && c <= '9') d = c - '0';
        else if (c >= 'a' && c <= 'z') d = c - 'a' + 10;
        else break;
        if (d >= base) break;
        v = v * (unsigned)base + (unsigned)d;
    }
    if (end) *end = (char *)(p == start ? s : p);
    return neg ? -(long long)v : (long long)v;
}
long strtol(const char *s, char **end, int base) { return (long)strtoll(s, end, base); }
int atoi(const char *s) { return (int)strtoll(s, NULL, 10); }

/* Exact decimal digits of a finite v > 0: value = 0.d[0..n) * 10^pt, no leading or trailing
 * zeros. `d` holds at least 800 bytes. */
static int exact_digits(double v, char *d, int *pt) {
    static Big N;
    uint64_t u = double_bits(v);
    int be = (int)((u >> 52) & 0x7ff);
    uint64_t m = u & (((uint64_t)1 << 52) - 1);
    int e;
    if (be) { m |= (uint64_t)1 << 52; e = be - 1075; } else e = -1074;
    big_set(&N, m);
    int dexp = 0;
    if (e >= 0) big_shl(&N, e);
    else {
        int k = -e;
        for (; k >= 13; k -= 13) big_mul_small(&N, 1220703125u, 0);
        uint32_t p5 = 1;
        while (k--) p5 *= 5;
        big_mul_small(&N, p5, 0);
        dexp = e;
    }
    char tmp[820];
    int n = 0;
    while (N.n) {
        uint32_t r = big_div_small(&N, 1000000000u);
        for (int i = 0; i < 9; i++) { tmp[n++] = (char)('0' + r % 10); r /= 10; }
    }
    while (n > 1 && tmp[n - 1] == '0') n--;
    for (int i = 0; i < n; i++) d[i] = tmp[n - 1 - i];
    *pt = n + dexp;
    while (n > 1 && d[n - 1] == '0') n--;
    return n;
}

/* Round d[0..n) to k >= 0 digits, half to even. Returns the new length (k, or k + 1 when the
 * rounding carried into a new leading digit, in which case *pt grows by one). */
static int round_digits(char *d, int n, int k, int *pt) {
    if (k >= n) { for (int i = n; i < k; i++) d[i] = '0'; return k; }
    int up;
    if (d[k] > '5') up = 1;
    else if (d[k] < '5') up = 0;
    else {
        up = 0;
        for (int i = k + 1; i < n; i++) if (d[i] != '0') { up = 1; break; }
        if (!up) up = k > 0 && ((d[k - 1] - '0') & 1);
    }
    if (!up) return k;
    int i = k - 1;
    while (i >= 0 && d[i] == '9') d[i--] = '0';
    if (i >= 0) { d[i]++; return k; }
    memmove(d + 1, d, (size_t)k);
    d[0] = '1';
    (*pt)++;
    return k + 1;
}

typedef struct { char *p; size_t n, cap; } Out;
static void o_ch(Out *o, char c) { if (o->n + 1 < o->cap) o->p[o->n] = c; o->n++; }
static void o_str(Out *o, const char *s, size_t k) { for (size_t i = 0; i < k; i++) o_ch(o, s[i]); }
static void o_rep(Out *o, char c, int k) { while (k-- > 0) o_ch(o, c); }
static void o_field(Out *o, const char *sign, const char *body, size_t len, int width, int left, int zero) {
    int total = (int)(strlen(sign) + len);
    if (left) { o_str(o, sign, strlen(sign)); o_str(o, body, len); o_rep(o, ' ', width - total); }
    else if (zero) { o_str(o, sign, strlen(sign)); o_rep(o, '0', width - total); o_str(o, body, len); }
    else { o_rep(o, ' ', width - total); o_str(o, sign, strlen(sign)); o_str(o, body, len); }
}

/* Body of a %e / %f / %g conversion of finite v >= 0 into buf (no sign). */
static size_t fmt_float(char *buf, double v, int prec, char conv, int alt) {
    int up = conv >= 'A' && conv <= 'Z';
    char c = (char)lower(conv);
    char *d = malloc((size_t)prec + 1700);
    if (!d) abort();
    int pt = 0, n = 0;
    if (v != 0) n = exact_digits(v, d, &pt);
    size_t k = 0;
    int strip = 0;
    if (c == 'g') {
        int P = prec < 0 ? 6 : prec == 0 ? 1 : prec;
        int x = 0;
        if (v != 0) {
            int pt2 = pt;
            char *d2 = malloc((size_t)P + 1700);
            if (!d2) abort();
            memcpy(d2, d, (size_t)n);
            round_digits(d2, n, P, &pt2);
            free(d2);
            x = pt2 - 1;
        }
        if (P > x && x >= -4) { c = 'f'; prec = P - 1 - x; } else { c = 'e'; prec = P - 1; }
        strip = !alt;
    }
    if (prec < 0) prec = 6;
    if (c == 'e') {
        int x = 0;
        if (v == 0) { for (int i = 0; i <= prec; i++) d[i] = '0'; }
        else { round_digits(d, n, prec + 1, &pt); x = pt - 1; }
        buf[k++] = d[0];
        if (prec > 0 || alt) buf[k++] = '.';
        for (int i = 1; i <= prec; i++) buf[k++] = d[i];
        if (strip && prec > 0) { while (buf[k - 1] == '0') k--; if (buf[k - 1] == '.') k--; }
        buf[k++] = up ? 'E' : 'e';
        buf[k++] = x < 0 ? '-' : '+';
        int ax = x < 0 ? -x : x;
        char t[8];
        int tn = 0;
        do { t[tn++] = (char)('0' + ax % 10); ax /= 10; } while (ax);
        if (tn < 2) t[tn++] = '0';
        while (tn) buf[k++] = t[--tn];
    } else {
        int keep = pt + prec, len = 0;
        if (v != 0 && keep >= 0) len = round_digits(d, n, keep, &pt);
        if (v == 0 || keep < 0) pt = 0;
        if (pt <= 0) buf[k++] = '0';
        for (int i = 0; i < pt; i++) buf[k++] = i < len ? d[i] : '0';
        if (prec > 0 || alt) buf[k++] = '.';
        for (int i = 0; i < prec; i++) {
            int idx = pt + i;
            buf[k++] = idx >= 0 && idx < len ? d[idx] : '0';
        }
        if (strip && prec > 0) { while (buf[k - 1] == '0') k--; if (buf[k - 1] == '.') k--; }
    }
    free(d);
    return k;
}

int vsnprintf(char *buf, size_t cap, const char *fmt, va_list ap) {
    Out o = {buf, 0, cap};
    char num[72];
    for (; *fmt; fmt++) {
        if (*fmt != '%') { o_ch(&o, *fmt); continue; }
        fmt++;
        int left = 0, zero = 0, plus = 0, space = 0, alt = 0;
        for (;; fmt++) {
            if (*fmt == '-') left = 1;
            else if (*fmt == '0') zero = 1;
            else if (*fmt == '+') plus = 1;
            else if (*fmt == ' ') space = 1;
            else if (*fmt == '#') alt = 1;
            else break;
        }
        int width = 0, prec = -1;
        if (*fmt == '*') { width = va_arg(ap, int); if (width < 0) { left = 1; width = -width; } fmt++; }
        else while (*fmt >= '0' && *fmt <= '9') width = width * 10 + (*fmt++ - '0');
        if (*fmt == '.') {
            fmt++;
            prec = 0;
            if (*fmt == '*') { prec = va_arg(ap, int); fmt++; }
            else while (*fmt >= '0' && *fmt <= '9') prec = prec * 10 + (*fmt++ - '0');
        }
        int ll = 0, l = 0;
        for (;; fmt++) {
            if (*fmt == 'l') { if (l) ll = 1; l = 1; }
            else if (*fmt == 'j') ll = 1;
            else if (*fmt == 'z' || *fmt == 't') l = 1;
            else if (*fmt == 'h' || *fmt == 'L') { }
            else break;
        }
        char cv = *fmt;
        if (!cv) break;
        const char *sign = "";
        switch (cv) {
        case 'd': case 'i': {
            long long v = ll ? va_arg(ap, long long) : l ? (long long)va_arg(ap, long) : (long long)va_arg(ap, int);
            unsigned long long u = v < 0 ? 0ull - (unsigned long long)v : (unsigned long long)v;
            sign = v < 0 ? "-" : plus ? "+" : space ? " " : "";
            int k = 0;
            char t[24];
            do { t[k++] = (char)('0' + u % 10); u /= 10; } while (u);
            int nd = 0;
            if (prec == 0 && v == 0) k = 0;
            while (k + nd < prec) num[nd++] = '0';
            while (k) num[nd++] = t[--k];
            o_field(&o, sign, num, (size_t)nd, width, left, zero && prec < 0);
            break;
        }
        case 'u': case 'x': case 'X': case 'o': case 'p': {
            unsigned long long u;
            if (cv == 'p') { u = (uintptr_t)va_arg(ap, void *); alt = 1; }
            else u = ll ? va_arg(ap, unsigned long long) : l ? (unsigned long long)va_arg(ap, unsigned long) : (unsigned long long)va_arg(ap, unsigned);
            unsigned b = cv == 'o' ? 8 : cv == 'u' ? 10 : 16;
            const char *dig = cv == 'X' ? "0123456789ABCDEF" : "0123456789abcdef";
            char t[24];
            int k = 0, nd = 0;
            do { t[k++] = dig[u % b]; u /= b; } while (u);
            while (k + nd < prec) num[nd++] = '0';
            while (k) num[nd++] = t[--k];
            if (alt && b == 16) sign = cv == 'X' ? "0X" : "0x";
            o_field(&o, sign, num, (size_t)nd, width, left, zero && prec < 0);
            break;
        }
        case 'c': { char ch = (char)va_arg(ap, int); o_field(&o, "", &ch, 1, width, left, 0); break; }
        case 's': {
            const char *s = va_arg(ap, const char *);
            if (!s) s = "(null)";
            size_t k = 0;
            while ((prec < 0 || k < (size_t)prec) && s[k]) k++;
            o_field(&o, "", s, k, width, left, 0);
            break;
        }
        case 'f': case 'F': case 'e': case 'E': case 'g': case 'G': {
            double v = va_arg(ap, double);
            int neg = signbit(v);
            if (neg) v = -v;
            sign = neg ? "-" : plus ? "+" : space ? " " : "";
            int up = cv == 'F' || cv == 'E' || cv == 'G';
            if (isnan(v) || isinf(v)) {
                o_field(&o, sign, isnan(v) ? (up ? "NAN" : "nan") : (up ? "INF" : "inf"), 3, width, left, 0);
                break;
            }
            char *body = malloc((size_t)(prec < 0 ? 6 : prec) + 400);
            if (!body) abort();
            size_t k = fmt_float(body, v, prec, cv, alt);
            o_field(&o, sign, body, k, width, left, zero);
            free(body);
            break;
        }
        case '%': o_ch(&o, '%'); break;
        default: o_ch(&o, '%'); o_ch(&o, cv); break;
        }
    }
    if (cap) buf[o.n < cap ? o.n : cap - 1] = 0;
    return (int)o.n;
}
int snprintf(char *buf, size_t cap, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int r = vsnprintf(buf, cap, fmt, ap);
    va_end(ap);
    return r;
}
int sprintf(char *buf, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int r = vsnprintf(buf, (size_t)-1 / 2, fmt, ap);
    va_end(ap);
    return r;
}
static int vfprintf_(FILE *f, const char *fmt, va_list ap) {
    char small[512];
    va_list ap2;
    va_copy(ap2, ap);
    int n = vsnprintf(small, sizeof small, fmt, ap);
    if (n < (int)sizeof small) fwrite(small, 1, (size_t)n, f);
    else {
        char *big = malloc((size_t)n + 1);
        if (!big) abort();
        vsnprintf(big, (size_t)n + 1, fmt, ap2);
        fwrite(big, 1, (size_t)n, f);
        free(big);
    }
    va_end(ap2);
    return n;
}
int fprintf(FILE *f, const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vfprintf_(f, fmt, ap); va_end(ap); return r; }
int printf(const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vfprintf_(stdout, fmt, ap); va_end(ap); return r; }

/* ---------- math ---------- */
double sqrt(double x) { return __builtin_sqrt(x); }
double floor(double x) { return __builtin_floor(x); }
double ceil(double x) { return __builtin_ceil(x); }
double trunc(double x) { return __builtin_trunc(x); }
double fabs(double x) { return __builtin_fabs(x); }
double copysign(double a, double b) { return __builtin_copysign(a, b); }
double round(double x) {
    if (!isfinite(x) || fabs(x) >= 4503599627370496.0) return x;
    double t = trunc(x);
    if (fabs(x - t) >= 0.5) t += x > 0 ? 1.0 : -1.0;
    return t;
}
double fmin(double a, double b) { if (isnan(a)) return b; if (isnan(b)) return a; return a < b ? a : b; }
double fmax(double a, double b) { if (isnan(a)) return b; if (isnan(b)) return a; return a > b ? a : b; }

double fmod(double x, double y) {
    uint64_t ux = double_bits(x), uy = double_bits(y), i;
    int ex = (int)(ux >> 52 & 0x7ff), ey = (int)(uy >> 52 & 0x7ff);
    uint64_t sx = ux >> 63;
    if (uy << 1 == 0 || isnan(y) || ex == 0x7ff) return (x * y) / (x * y);
    if (ux << 1 <= uy << 1) {
        if (ux << 1 == uy << 1) return 0 * x;
        return x;
    }
    if (!ex) { for (i = ux << 12; i >> 63 == 0; ex--, i <<= 1) { } ux <<= -ex + 1; }
    else { ux &= -1ULL >> 12; ux |= 1ULL << 52; }
    if (!ey) { for (i = uy << 12; i >> 63 == 0; ey--, i <<= 1) { } uy <<= -ey + 1; }
    else { uy &= -1ULL >> 12; uy |= 1ULL << 52; }
    for (; ex > ey; ex--) {
        i = ux - uy;
        if (i >> 63 == 0) { if (i == 0) return 0 * x; ux = i; }
        ux <<= 1;
    }
    i = ux - uy;
    if (i >> 63 == 0) { if (i == 0) return 0 * x; ux = i; }
    for (; ux >> 52 == 0; ux <<= 1, ex--) { }
    if (ex > 0) { ux -= 1ULL << 52; ux |= (uint64_t)ex << 52; }
    else ux >>= -ex + 1;
    ux |= sx << 63;
    return bits_double(ux);
}

double ldexp(double x, int e) {
    if (x == 0 || !isfinite(x)) return x;
    while (e > 1023) { x *= 0x1p1023; e -= 1023; if (isinf(x)) return x; }
    while (e < -1074) { x *= 0x1p-1022; e += 1022; if (x == 0) return x; }
    if (e < -1022) return x * bits_double((uint64_t)1 << (e + 1074));
    return x * bits_double((uint64_t)(e + 1023) << 52);
}

/* Double-double arithmetic for an accurately rounded pow. */
typedef struct { double hi, lo; } DD;
static DD dd_qsum(double a, double b) { double s = a + b; DD r = {s, b - (s - a)}; return r; }
static DD dd_tsum(double a, double b) { double s = a + b, bb = s - a; DD r = {s, (a - (s - bb)) + (b - bb)}; return r; }
static void dd_split(double a, double *h, double *l) { double t = 134217729.0 * a; *h = t - (t - a); *l = a - *h; }
static DD dd_tprod(double a, double b) {
    double p = a * b, ah, al, bh, bl;
    dd_split(a, &ah, &al);
    dd_split(b, &bh, &bl);
    DD r = {p, ((ah * bh - p) + ah * bl + al * bh) + al * bl};
    return r;
}
static DD dd_add(DD a, DD b) {
    DD s = dd_tsum(a.hi, b.hi), t = dd_tsum(a.lo, b.lo);
    s.lo += t.hi;
    s = dd_qsum(s.hi, s.lo);
    s.lo += t.lo;
    return dd_qsum(s.hi, s.lo);
}
static DD dd_mul(DD a, DD b) { DD p = dd_tprod(a.hi, b.hi); p.lo += a.hi * b.lo + a.lo * b.hi; return dd_qsum(p.hi, p.lo); }
static DD dd_muld(DD a, double b) { DD p = dd_tprod(a.hi, b); p.lo += a.lo * b; return dd_qsum(p.hi, p.lo); }
static DD dd_neg(DD a) { DD r = {-a.hi, -a.lo}; return r; }
static DD dd_div(DD a, DD b) {
    double q1 = a.hi / b.hi;
    DD r = dd_add(a, dd_neg(dd_muld(b, q1)));
    double q2 = r.hi / b.hi;
    r = dd_add(r, dd_neg(dd_muld(b, q2)));
    double q3 = r.hi / b.hi;
    DD q = dd_qsum(q1, q2);
    DD c = {q3, 0};
    return dd_add(q, c);
}
static const DD DD_LN2 = {6.93147180559945286227e-01, 2.31904681384629955842e-17};

static DD dd_log(double x) {
    uint64_t u = double_bits(x);
    int k = 0;
    if (!(u >> 52)) { x *= 18014398509481984.0; u = double_bits(x); k = -54; }
    k += (int)(u >> 52) - 1023;
    double m = bits_double((u & ((1ULL << 52) - 1)) | (1023ULL << 52));
    if (m > 1.4142135623730951) { m *= 0.5; k++; }
    DD num = {m - 1.0, 0}, den = dd_tsum(m, 1.0);
    DD s = dd_div(num, den), s2 = dd_mul(s, s), term = s, sum = s;
    for (int i = 1; i < 40; i++) {
        term = dd_mul(term, s2);
        DD t = dd_div(term, (DD){2.0 * i + 1.0, 0});
        sum = dd_add(sum, t);
        if (fabs(t.hi) < 1e-36 * fabs(sum.hi) || t.hi == 0) break;
    }
    sum = dd_muld(sum, 2.0);
    return dd_add(sum, dd_muld(DD_LN2, (double)k));
}
static double dd_exp(DD z) {
    if (z.hi > 709.8) return INFINITY;
    if (z.hi < -745.2) return 0.0;
    double n = round(z.hi / DD_LN2.hi);
    DD r = dd_add(z, dd_neg(dd_muld(DD_LN2, n)));
    r.hi *= 1.0 / 512; r.lo *= 1.0 / 512;
    DD sum = {1.0, 0}, term = {1.0, 0};
    for (int i = 1; i < 30; i++) {
        term = dd_div(dd_mul(term, r), (DD){(double)i, 0});
        sum = dd_add(sum, term);
        if (fabs(term.hi) < 1e-36) break;
    }
    for (int i = 0; i < 9; i++) sum = dd_mul(sum, sum);
    int e = (int)n;
    return ldexp(sum.hi + sum.lo, e);
}
static int is_int(double y) { return trunc(y) == y; }
static int is_odd_int(double y) { return fabs(y) < 9007199254740992.0 && is_int(y) && fmod(y, 2.0) != 0; }

double pow(double x, double y) {
    if (y == 0 || x == 1.0) return 1.0;
    if (isnan(x) || isnan(y)) return x + y;
    if (isinf(y)) {
        double ax = fabs(x);
        if (ax == 1.0) return 1.0;
        return (ax < 1.0) == (y < 0) ? INFINITY : 0.0;
    }
    if (x == 0 || isinf(x)) {
        int odd = is_odd_int(y);
        double mag = (x == 0) == (y < 0) ? INFINITY : 0.0;
        return odd && signbit(x) ? -mag : mag;
    }
    double sign = 1.0;
    if (x < 0) {
        if (!is_int(y)) return NAN;
        if (is_odd_int(y)) sign = -1.0;
        x = -x;
    }
    if (is_int(y) && fabs(y) <= 1048576.0) {
        long long k = (long long)fabs(y);
        DD r = {1.0, 0}, b = {x, 0};
        int plain = 0;
        double pr = 1.0, pb = x;
        while (k) {
            if (!plain && (fabs(b.hi) > 1e150 || fabs(r.hi) > 1e150 || (b.hi != 0 && fabs(b.hi) < 1e-150))) { plain = 1; pr = r.hi + r.lo; pb = b.hi + b.lo; }
            if (k & 1) { if (plain) pr *= pb; else r = dd_mul(r, b); }
            k >>= 1;
            if (k) { if (plain) pb *= pb; else b = dd_mul(b, b); }
        }
        if (!plain) {
            if (y < 0) r = dd_div((DD){1.0, 0}, r);
            return sign * (r.hi + r.lo);
        }
        if (y < 0) {
            DD q = dd_div((DD){1.0, 0}, (DD){pr, 0});
            return sign * (q.hi + q.lo);
        }
        return sign * pr;
    }
    DD l = dd_log(x);
    DD z = dd_mul(l, (DD){y, 0});
    if (fabs(y) > 1e300 || isinf(z.hi)) return sign * (z.hi > 0 ? INFINITY : 0.0);
    return sign * dd_exp(z);
}

/* ---------- compiler support ---------- */
/* 128-bit multiply, used by clang for 64-bit overflow checks; wasm32 has no i128 instructions. */
__int128 __multi3(__int128 a, __int128 b) {
    uint64_t al = (uint64_t)a, ah = (uint64_t)((unsigned __int128)a >> 64);
    uint64_t bl = (uint64_t)b, bh = (uint64_t)((unsigned __int128)b >> 64);
    uint64_t a0 = al & 0xffffffffu, a1 = al >> 32, b0 = bl & 0xffffffffu, b1 = bl >> 32;
    uint64_t p00 = a0 * b0, p01 = a0 * b1, p10 = a1 * b0, p11 = a1 * b1;
    uint64_t mid = (p00 >> 32) + (p01 & 0xffffffffu) + (p10 & 0xffffffffu);
    uint64_t lo = (mid << 32) | (p00 & 0xffffffffu);
    uint64_t hi = p11 + (p01 >> 32) + (p10 >> 32) + (mid >> 32) + al * bh + ah * bl;
    return (__int128)(((unsigned __int128)hi << 64) | lo);
}
