# Strings: build a 200 000-line text by appending, split it into lines and fields, replace,
# search, join, and sum the numbers a regular expression finds in the first 20 000 lines.
import re

parts = []
for i in range(200000):
    parts.append(f"line {i}: key{i % 97}=value{i * 7 % 1000};\n")
text = "".join(parts)
fields = sevens = 0
lines = []
for line in text.splitlines():
    fields += len(line.split("="))
    if "777" in line:
        sevens += 1
    lines.append(line.replace("value", "v").upper())
joined = "|".join(lines)
total = 0
for m in re.finditer(r"V(\d+)", "\n".join(lines[:20000])):
    total += int(m.group(0)[1:])
print(len(text), fields, sevens, len(joined), total)
