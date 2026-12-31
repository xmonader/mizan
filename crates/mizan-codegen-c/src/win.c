/* ---------- Windows ----------
 * The first part of the runtime, compiled on Windows only: the system headers, and under the
 * POSIX names the little of pthreads and time that the runtime uses (docs/platforms.md). */
#if defined(_WIN32) && !defined(__wasm__)
#define MZ_WIN 1
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h> /* before windows.h */
#include <windows.h>
#include <ws2tcpip.h>
#include <process.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
/* MinGW's `longjmp` unwinds the stack with the system's exception machinery, which walks frames
 * it need not: a panic only has to restore the registers, as on Unix. */
#if defined(__MINGW32__) && defined(__x86_64__)
#undef setjmp
#define setjmp(b) _setjmp((b), NULL)
#endif
/* words of the Windows headers that are names in the runtime */
#undef near
#undef far
#undef small
#undef interface
#ifndef CLOCK_MONOTONIC
#define CLOCK_REALTIME 0
#define CLOCK_MONOTONIC 1
#endif
#ifndef CREATE_WAITABLE_TIMER_HIGH_RESOLUTION
#define CREATE_WAITABLE_TIMER_HIGH_RESOLUTION 2
#endif

static int mz_win_clock_gettime(int clock, struct timespec *ts) {
    if (clock == CLOCK_MONOTONIC) {
        LARGE_INTEGER f, c;
        QueryPerformanceFrequency(&f);
        QueryPerformanceCounter(&c);
        ts->tv_sec = (time_t)(c.QuadPart / f.QuadPart);
        ts->tv_nsec = (long)((c.QuadPart % f.QuadPart) * 1000000000 / f.QuadPart);
    } else {
        FILETIME t;
        GetSystemTimePreciseAsFileTime(&t);
        /* in 100 ns units since 1601; the Unix epoch is 11644473600 s later */
        int64_t n = (int64_t)(((uint64_t)t.dwHighDateTime << 32) | t.dwLowDateTime) - 116444736000000000;
        ts->tv_sec = (time_t)(n / 10000000);
        ts->tv_nsec = (long)(n % 10000000) * 100;
        if (ts->tv_nsec < 0) { ts->tv_sec--; ts->tv_nsec += 1000000000; }
    }
    return 0;
}
/* `Sleep` rounds up to the system's tick of 16 ms; a high-resolution timer does not. */
static int mz_win_nanosleep(const struct timespec *d, struct timespec *left) {
    (void)left;
    int64_t n = (int64_t)d->tv_sec * 10000000 + (d->tv_nsec + 99) / 100;
    HANDLE t = CreateWaitableTimerExW(NULL, NULL, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
    LARGE_INTEGER due;
    due.QuadPart = -n;
    if (t && SetWaitableTimer(t, &due, 0, NULL, NULL, FALSE)) WaitForSingleObject(t, INFINITE);
    else Sleep((DWORD)(n / 10000 + 1));
    if (t) CloseHandle(t);
    return 0;
}
#define clock_gettime mz_win_clock_gettime
#define nanosleep mz_win_nanosleep

#define _SC_NPROCESSORS_ONLN 84
static long mz_win_sysconf(int name) {
    (void)name;
    SYSTEM_INFO i;
    GetSystemInfo(&i);
    return (long)i.dwNumberOfProcessors;
}
#define sysconf mz_win_sysconf

/* A stack overflow ends the process without a word; this says what happened. It needs room on the
 * overflowed stack, which each thread and fiber sets aside. */
static LONG CALLBACK mz_win_overflow(EXCEPTION_POINTERS *e) {
    if (e->ExceptionRecord->ExceptionCode == EXCEPTION_STACK_OVERFLOW) {
        static const char m[] = "fatal: stack overflow\n";
        DWORD n;
        WriteFile(GetStdHandle(STD_ERROR_HANDLE), m, sizeof m - 1, &n, NULL);
    }
    return EXCEPTION_CONTINUE_SEARCH;
}
static void mz_win_stack_reserve(void) {
    ULONG n = 1 << 16;
    SetThreadStackGuarantee(&n);
}

static inline int sched_yield(void) { SwitchToThread(); return 0; }

typedef SRWLOCK pthread_mutex_t;
#define PTHREAD_MUTEX_INITIALIZER SRWLOCK_INIT
static inline void pthread_mutex_init(pthread_mutex_t *m, void *a) { (void)a; InitializeSRWLock(m); }
static inline void pthread_mutex_destroy(pthread_mutex_t *m) { (void)m; }
static inline void pthread_mutex_lock(pthread_mutex_t *m) { AcquireSRWLockExclusive(m); }
static inline int pthread_mutex_trylock(pthread_mutex_t *m) { return !TryAcquireSRWLockExclusive(m); }
static inline void pthread_mutex_unlock(pthread_mutex_t *m) { ReleaseSRWLockExclusive(m); }

typedef CONDITION_VARIABLE pthread_cond_t;
typedef int pthread_condattr_t;
static inline void pthread_condattr_init(pthread_condattr_t *a) { (void)a; }
static inline void pthread_condattr_setclock(pthread_condattr_t *a, int clock) { (void)a; (void)clock; }
static inline void pthread_condattr_destroy(pthread_condattr_t *a) { (void)a; }
static inline void pthread_cond_init(pthread_cond_t *c, const pthread_condattr_t *a) { (void)a; InitializeConditionVariable(c); }
static inline void pthread_cond_signal(pthread_cond_t *c) { WakeConditionVariable(c); }
static inline void pthread_cond_wait(pthread_cond_t *c, pthread_mutex_t *m) { SleepConditionVariableSRW(c, m, INFINITE, 0); }
/* `ts` is a time on the monotonic clock. */
static inline void pthread_cond_timedwait(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *ts) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    int64_t ms = ((int64_t)(ts->tv_sec - now.tv_sec) * 1000000000 + ts->tv_nsec - now.tv_nsec + 999999) / 1000000;
    SleepConditionVariableSRW(c, m, ms <= 0 ? 0 : ms > 1000000000 ? 1000000000 : (DWORD)ms, 0);
}

typedef HANDLE pthread_t;
typedef struct { size_t stack; int detached; } pthread_attr_t;
#define PTHREAD_CREATE_DETACHED 1
static inline void pthread_attr_init(pthread_attr_t *a) { a->stack = 0; a->detached = 0; }
static inline void pthread_attr_destroy(pthread_attr_t *a) { (void)a; }
static inline void pthread_attr_setstacksize(pthread_attr_t *a, size_t n) { a->stack = n; }
static inline void pthread_attr_setdetachstate(pthread_attr_t *a, int d) { a->detached = d; }
typedef struct { void *(*fn)(void *); void *arg; } MzWinStart;
static unsigned __stdcall mz_win_thread(void *p) {
    MzWinStart s = *(MzWinStart *)p;
    free(p);
    mz_win_stack_reserve();
    s.fn(s.arg);
    return 0;
}
static int pthread_create(pthread_t *t, const pthread_attr_t *a, void *(*fn)(void *), void *arg) {
    MzWinStart *s = malloc(sizeof *s);
    if (!s) return 1;
    s->fn = fn;
    s->arg = arg;
    /* the size is what is reserved, as for a Unix thread; pages are committed as they are used */
    uintptr_t h = _beginthreadex(NULL, a ? (unsigned)a->stack : 0, mz_win_thread, s, STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    if (!h) { free(s); return 1; }
    if (a && a->detached) CloseHandle((HANDLE)h);
    else *t = (HANDLE)h;
    return 0;
}
static inline void pthread_join(pthread_t t, void **r) {
    (void)r;
    WaitForSingleObject(t, INFINITE);
    CloseHandle(t);
}
#endif
