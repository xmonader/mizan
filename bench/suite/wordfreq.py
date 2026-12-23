# Word frequency: read a text file, split it into words on whitespace, lowercase them,
# count them and print the ten most frequent (ties by word).
import sys
from collections import Counter

with open(sys.argv[1], encoding="utf-8") as f:
    text = f.read()
counts = Counter(w.lower() for w in text.split())
top = sorted(counts.items(), key=lambda e: (-e[1], e[0]))[:10]
print(f"{counts.total()} words, {len(counts)} distinct")
for w, n in top:
    print(n, w)
