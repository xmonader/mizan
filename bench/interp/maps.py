m = {}
for i in range(30000): m[i * 7919 % 100003] = i
hits = 0
for i in range(200000):
    v = m.get(i)
    if v is not None: hits += v % 2
counts = {}
for i in range(60000):
    k = f"key{i * 31 % 5000}"
    counts[k] = counts.get(k, 0) + 1
print(len(m), hits, len(counts), counts["key31"])
