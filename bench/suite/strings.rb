# Strings: build a 200 000-line text by appending, split it into lines and fields, replace,
# search, join, and sum the numbers a regular expression finds in the first 20 000 lines.
text = +""
200_000.times do |i|
  text << "line #{i}: key#{i % 97}=value#{i * 7 % 1000};\n"
end
fields = sevens = 0
lines = []
text.each_line(chomp: true) do |line|
  fields += line.split("=", -1).size
  sevens += 1 if line.include?("777")
  lines << line.gsub("value", "v").upcase
end
joined = lines.join("|")
total = 0
lines.first(20_000).join("\n").scan(/V(\d+)/) { total += Regexp.last_match(0)[1..].to_i }
puts [text.size, fields, sevens, joined.size, total].join(" ")
