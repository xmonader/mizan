/* A function that blocks its thread, and then calls back. */
#include <time.h>

long mzb_later(int ms, void *data, long (*f)(void *data, long x)) {
    struct timespec ts = {ms / 1000, (ms % 1000) * 1000000L};
    nanosleep(&ts, 0);
    return f(data, 5);
}
