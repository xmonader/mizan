"""Writes tests/src/vectors.mz: header blocks made by the Python library `hpack` (pip install
hpack), one encoder per run of blocks, so that the dynamic table is used.

    python3 pkg/http2/tests/vectors.py
"""
import os
import random

from hpack import Encoder

NAMES = [":method", ":path", ":status", ":authority", "accept", "content-type", "cookie",
         "authorization", "x-a", "x-long-header-name", "user-agent", "te"]
VALUES = ["", "GET", "/", "200", "text/plain", "a" * 40, "trailers", "é ü 漢", "0123456789",
          "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~", "x" * 200]


def text(s):
    out = ""
    for c in s:
        if c in '"\\$':
            out += "\\" + c
        else:
            out += c
    return '"' + out + '"'


random.seed(7)
runs = []
for run in range(12):
    encoder = Encoder()
    blocks = []
    for n in range(8):
        if run % 3 == 2 and n == 4:
            encoder.header_table_size = random.choice([0, 64, 256])
        headers = []
        for _ in range(random.randrange(1, 9)):
            value = random.choice(VALUES)
            if random.random() < 0.3:
                value = "".join(chr(random.randrange(32, 127)) for _ in range(random.randrange(30)))
            headers.append((random.choice(NAMES), value))
        block = encoder.encode(headers, huffman=random.random() < 0.8)
        blocks.append((block.hex(), headers))
    runs.append(blocks)

out = ["// Written by vectors.py: blocks of the Python library hpack and what they say.",
       "module vectors", "",
       "pub fn vectors() -> List[List[(String, List[(String, String)])]] = ["]
for blocks in runs:
    out.append("  [")
    for block, headers in blocks:
        fields = ", ".join("(%s, %s)" % (text(n), text(v)) for n, v in headers)
        out.append('    ("%s", [%s]),' % (block, fields))
    out.append("  ],")
out.append("]")
out.append("")
path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "src", "vectors.mz")
with open(path, "w", encoding="utf-8") as f:
    f.write("\n".join(out))
