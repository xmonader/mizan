def sieve(n):
    xs = []
    for i in range(n): xs.append(True)
    count = 0
    for i in range(2, n):
        if xs[i]:
            count += 1
            k = i * i
            while k < n:
                xs[k] = False
                k += i
    return count
def sort(xs):
    for i in range(1, len(xs)):
        k = i
        while k > 0 and xs[k - 1] > xs[k]:
            t = xs[k]
            xs[k] = xs[k - 1]
            xs[k - 1] = t
            k -= 1
xs = [i * 7919 % 601 for i in range(600)]
sort(xs)
print(sieve(200000), xs[0], xs[599])
