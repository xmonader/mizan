# The spectral-norm benchmark of the Computer Language Benchmarks Game, n = 400.
def a(i, j)
  ij = i + j
  1.0 / (ij * (ij + 1) / 2 + i + 1)
end

def mul_av(v)
  n = v.size
  Array.new(n) do |i|
    s = 0.0
    j = 0
    while j < n
      s += a(i, j) * v[j]
      j += 1
    end
    s
  end
end

def mul_atv(v)
  n = v.size
  Array.new(n) do |i|
    s = 0.0
    j = 0
    while j < n
      s += a(j, i) * v[j]
      j += 1
    end
    s
  end
end

def mul_atav(v)
  mul_atv(mul_av(v))
end

n = 400
u = Array.new(n, 1.0)
v = []
10.times do
  v = mul_atav(u)
  u = mul_atav(v)
end
vbv = 0.0
vv = 0.0
n.times do |i|
  vbv += u[i] * v[i]
  vv += v[i] * v[i]
end
printf("%.9f\n", Math.sqrt(vbv / vv))
