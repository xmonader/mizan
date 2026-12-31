text = ""
for i in range(60000): text = text + f"word{i % 1000} "
longest = 0
for w in text.split(" "):
    if w.startswith("word9") and len(w) > longest: longest = len(w)
spaces = 0
for i in range(200000):
    if text[i:i + 1] == " ": spaces += 1
print(len(text), longest, spaces)
