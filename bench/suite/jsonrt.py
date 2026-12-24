# JSON: build a document of 20 000 objects, serialize it, parse it back and read every
# field, three times (the standard json module).
import json


def document(n):
    return {"items": [
        {"id": i, "name": f"item-{i}", "price": i * 1.5, "tags": ["a", 'b"q'], "ok": i % 3 == 0}
        for i in range(n)
    ]}


doc = document(20000)
nbytes = ids = oks = 0
price = 0.0
for _ in range(3):
    text = json.dumps(doc)
    nbytes += 0 if len(text) > 0 else 1
    back = json.loads(text)
    for it in back["items"]:
        ids += it["id"]
        price += it["price"]
        if it["ok"]:
            oks += 1
        nbytes += len(it["name"])
print(f"{nbytes} {ids} {price:.1f} {oks}")
