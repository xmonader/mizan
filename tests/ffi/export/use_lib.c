#include <stdio.h>
#include "export.h"

int main(void) {
    printf("add(40, 2) = %lld\n", (long long)add(40, 2));
    printf("norm(3, 4) = %.1f\n", norm(3.0, 4.0));
    printf("is_even(7) = %d, is_even(8) = %d\n", is_even(7), is_even(8));
    printf("fib(50) = %lld\n", (long long)fib(50));
    printf("add_bytes(200, 100) = %u\n", (unsigned)add_bytes(200, 100));
    printf("widen(4000000000) = %llu\n", (unsigned long long)widen(4000000000u));
    return 0;
}
