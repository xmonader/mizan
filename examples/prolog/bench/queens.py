# All solutions of N queens, placed the way bench/queens.pl places them.
import sys, time


def attacks(q, safe):
    return any(q == y + n or q == y - n for n, y in enumerate(safe, 1))


def solve(unplaced, safe):
    if not unplaced:
        return 1
    return sum(
        solve(unplaced[:i] + unplaced[i + 1 :], [q] + safe)
        for i, q in enumerate(unplaced)
        if not attacks(q, safe)
    )


start = time.time()
print(solve(list(range(1, int(sys.argv[1]) + 1)), []))
print("ms", round((time.time() - start) * 1000))
