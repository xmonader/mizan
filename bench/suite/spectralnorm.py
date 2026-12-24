# The spectral-norm benchmark of the Computer Language Benchmarks Game, n = 400.
import math


def a(i, j):
    ij = i + j
    return 1.0 / (ij * (ij + 1) // 2 + i + 1)


def mul_av(v):
    n = len(v)
    return [sum(a(i, j) * v[j] for j in range(n)) for i in range(n)]


def mul_atv(v):
    n = len(v)
    return [sum(a(j, i) * v[j] for j in range(n)) for i in range(n)]


def mul_atav(v):
    return mul_atv(mul_av(v))


n = 400
u = [1.0] * n
v = []
for _ in range(10):
    v = mul_atav(u)
    u = mul_atav(v)
vbv = sum(x * y for x, y in zip(u, v))
vv = sum(x * x for x in v)
print(f"{math.sqrt(vbv / vv):.9f}")
