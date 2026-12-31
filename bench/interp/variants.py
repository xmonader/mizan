def insert(t, k):
    if t is None: return (None, k, None)
    left, key, right = t
    if k < key: return (insert(left, k), key, right)
    if k > key: return (left, key, insert(right, k))
    return t
def total(t):
    if t is None: return 0
    left, key, right = t
    return total(left) + key + total(right)
t = None
for i in range(10000): t = insert(t, i * 7919 % 10007)
print(sum(total(t) for i in range(10)))
