from functools import reduce
def compose(f, g): return lambda x: g(f(x))
def half(n): return n // 2 if n % 2 == 0 else None
xs = list(range(20000))
total = 0
for r in range(5):
    f = compose(lambda x: x + r, lambda x: x * 3)
    total += reduce(lambda a, x: (a + x) % 1000003, filter(lambda x: x % 2 == 0, map(f, xs)), 0)
found = 0
for x in xs:
    h = half(x)
    h = half(h) if h is not None else None
    found += h if h is not None else 1
print(total, found)
