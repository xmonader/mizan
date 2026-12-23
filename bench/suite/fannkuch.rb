# The fannkuch-redux benchmark of the Computer Language Benchmarks Game, n = 9.
def fannkuch(n)
  perm1 = (0...n).to_a
  count = Array.new(n, 0)
  max_flips = checksum = perm_count = 0
  r = n
  loop do
    while r != 1
      count[r - 1] = r
      r -= 1
    end
    perm = perm1.dup
    flips = 0
    k = perm[0]
    while k != 0
      i = 0
      j = k
      while i < j
        perm[i], perm[j] = perm[j], perm[i]
        i += 1
        j -= 1
      end
      flips += 1
      k = perm[0]
    end
    max_flips = flips if flips > max_flips
    checksum += perm_count.even? ? flips : -flips
    done = true
    while r != n
      p0 = perm1[0]
      i = 0
      while i < r
        perm1[i] = perm1[i + 1]
        i += 1
      end
      perm1[r] = p0
      count[r] -= 1
      if count[r] > 0
        done = false
        break
      end
      r += 1
    end
    return [checksum, max_flips] if done
    perm_count += 1
  end
end

c, m = fannkuch(9)
puts "#{c}\nPfannkuchen(9) = #{m}"
