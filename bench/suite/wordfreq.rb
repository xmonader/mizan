# Word frequency: read a text file, split it into words on whitespace, lowercase them,
# count them in a hash and print the ten most frequent (ties by word).
text = File.read(ARGV[0], encoding: "UTF-8")
counts = Hash.new(0)
total = 0
text.split.each do |w|
  counts[w.downcase] += 1
  total += 1
end
top = counts.sort_by { |w, n| [-n, w] }.first(10)
puts "#{total} words, #{counts.size} distinct"
top.each { |w, n| puts "#{n} #{w}" }
