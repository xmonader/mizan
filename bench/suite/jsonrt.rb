# JSON: build a document of 20 000 objects, serialize it, parse it back and read every
# field, three times (the standard json library).
require "json"

def document(n)
  { "items" => (0...n).map { |i|
    { "id" => i, "name" => "item-#{i}", "price" => i * 1.5, "tags" => ["a", "b\"q"], "ok" => i % 3 == 0 }
  } }
end

doc = document(20_000)
nbytes = ids = oks = 0
price = 0.0
3.times do
  text = JSON.generate(doc)
  nbytes += text.empty? ? 1 : 0
  back = JSON.parse(text)
  back["items"].each do |it|
    ids += it["id"]
    price += it["price"]
    oks += 1 if it["ok"]
    nbytes += it["name"].size
  end
end
printf("%d %d %.1f %d\n", nbytes, ids, price, oks)
