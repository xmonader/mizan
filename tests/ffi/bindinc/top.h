/* For `mizan bind`: headers of one library, and one of the system. */
#include <stdlib.h>
#include "bits/inner.h"
#include "more.h"

struct twice {
    int n;
};
int twice(struct twice *t);
