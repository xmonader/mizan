# Writes the input of the word-frequency benchmark: about 8 MB of text, 1.2 million words
# from a 5 000-word vocabulary with a Zipf-like distribution, mixed case and punctuation.
# Deterministic (a fixed linear congruential generator), so every run counts the same words.
import sys

out = sys.argv[1] if len(sys.argv) > 1 else "words.txt"
state = 12345


def rnd():
    global state
    state = (state * 1103515245 + 12345) % 2147483648
    return state


syll = ["ka", "lo", "mi", "zan", "ta", "re", "qu", "sh", "on", "el", "ar", "ip", "um", "ve", "do"]
vocab = []
for i in range(5000):
    w, k = "", i
    while True:
        w += syll[k % len(syll)]
        k //= len(syll)
        if k == 0:
            break
    vocab.append(w + str(i % 7) if i % 11 == 0 else w)
lines, line = [], []
for n in range(1200000):
    r = rnd() % 1000000
    idx = int(5000 * (r / 1000000.0) ** 3)
    w = vocab[idx]
    if rnd() % 10 == 0:
        w = w.capitalize()
    if rnd() % 17 == 0:
        w += ","
    line.append(w)
    if len(line) == 12:
        lines.append(" ".join(line))
        line = []
lines.append(" ".join(line))
with open(out, "w") as f:
    f.write("\n".join(lines) + "\n")
