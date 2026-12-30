/* The freestanding C library subset used by Mizan programs built for wasm32-wasi.
 *
 * There is no wasi-libc sysroot here, so `mizan build --target wasm32-wasi` compiles the runtime
 * against this header (installed as stdio.h, stdlib.h, string.h, math.h, setjmp.h, errno.h and
 * time.h) and links `libc.c`, which talks to the host only through WASI preview1 imports. */
#ifndef MZLIBC_H
#define MZLIBC_H
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>

/* stdio */
typedef struct MzFile FILE;
extern FILE *stdin, *stdout, *stderr;
#define EOF (-1)
#define _IOFBF 0
#define _IOLBF 1
#define _IONBF 2
int fflush(FILE *f);
size_t fwrite(const void *p, size_t size, size_t n, FILE *f);
size_t fread(void *p, size_t size, size_t n, FILE *f);
int fputc(int c, FILE *f);
int putc(int c, FILE *f);
int putchar(int c);
int fputs(const char *s, FILE *f);
int puts(const char *s);
int setvbuf(FILE *f, char *buf, int mode, size_t size);
FILE *fopen(const char *path, const char *mode);
int fclose(FILE *f);
int ferror(FILE *f);
void clearerr(FILE *f);
int isatty(int fd); /* unistd.h has it elsewhere */
int snprintf(char *buf, size_t cap, const char *fmt, ...);
int vsnprintf(char *buf, size_t cap, const char *fmt, va_list ap);
int sprintf(char *buf, const char *fmt, ...);
int printf(const char *fmt, ...);
int fprintf(FILE *f, const char *fmt, ...);

/* stdlib */
void *malloc(size_t n);
void *calloc(size_t n, size_t size);
void *realloc(void *p, size_t n);
void free(void *p);
_Noreturn void exit(int code);
_Noreturn void _Exit(int code);
_Noreturn void abort(void);
double strtod(const char *s, char **end);
long strtol(const char *s, char **end, int base);
long long strtoll(const char *s, char **end, int base);
int atoi(const char *s);
long labs(long x);
long long llabs(long long x);
char *getenv(const char *name);
#define EXIT_SUCCESS 0
#define EXIT_FAILURE 1

/* string */
void *memcpy(void *restrict d, const void *restrict s, size_t n);
void *memmove(void *d, const void *s, size_t n);
void *memset(void *d, int c, size_t n);
int memcmp(const void *a, const void *b, size_t n);
void *memchr(const void *s, int c, size_t n);
size_t strlen(const char *s);
int strcmp(const char *a, const char *b);
int strncmp(const char *a, const char *b, size_t n);
char *strchr(const char *s, int c);
char *strstr(const char *h, const char *n);
char *strerror(int e);

/* math */
#define NAN (__builtin_nan(""))
#define INFINITY (__builtin_inf())
#define HUGE_VAL (__builtin_huge_val())
#define isnan(x) __builtin_isnan(x)
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
#define signbit(x) __builtin_signbit(x)
double sqrt(double x);
double floor(double x);
double ceil(double x);
double trunc(double x);
double round(double x);
double fabs(double x);
double fmod(double x, double y);
double fmin(double a, double b);
double fmax(double a, double b);
double pow(double x, double y);
double ldexp(double x, int e);
double copysign(double a, double b);

/* setjmp: WebAssembly without the exception-handling proposal cannot unwind, so the wasm
 * target rejects every construct that catches a panic (M1200-M1202) and a panic always ends
 * the program. `setjmp` never returns twice; `longjmp` is an internal error. */
typedef long jmp_buf[1];
#define setjmp(b) ((void)(b), 0)
_Noreturn void longjmp(jmp_buf b, int v);

/* errno */
extern int errno;
#define ENOENT 2
#define EIO 5
#define EACCES 13
#define EEXIST 17
#define EISDIR 21
#define EINVAL 22
#define EFBIG 27
#define ENOSPC 28
#define EPIPE 32
#define ERANGE 34
#define ENOSYS 38
#define EPERM 1
#define EBADF 9
#define ENOMEM 12
#define ENOTDIR 20
#define ENAMETOOLONG 36
#define ELOOP 40
/* WASI's own: no preopened directory grants access to the path */
#define ENOTCAPABLE 76

/* time */
typedef long long time_t;
typedef int clockid_t;
struct timespec { time_t tv_sec; long tv_nsec; };
#define CLOCK_REALTIME 0
#define CLOCK_MONOTONIC 1
int clock_gettime(clockid_t id, struct timespec *ts);
int nanosleep(const struct timespec *req, struct timespec *rem);
#endif
