# The binary-trees benchmark of the Computer Language Benchmarks Game, max depth 16.
# A node is an array [left, right]; a leaf is nil.
def make(d)
  d == 0 ? nil : [make(d - 1), make(d - 1)]
end

def check(t)
  t.nil? ? 1 : 1 + check(t[0]) + check(t[1])
end

max_depth = 16
stretch = max_depth + 1
puts "stretch tree of depth #{stretch}\t check: #{check(make(stretch))}"
long_lived = make(max_depth)
4.step(max_depth, 2) do |d|
  iters = 1 << (max_depth - d + 4)
  s = 0
  iters.times { s += check(make(d)) }
  puts "#{iters}\t trees of depth #{d}\t check: #{s}"
end
puts "long lived tree of depth #{max_depth}\t check: #{check(long_lived)}"
