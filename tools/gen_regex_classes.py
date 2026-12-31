#!/usr/bin/env python3
"""Writes the tables of the Unicode classes of std.regex: everything after the marker line of
crates/mizan-check/src/std/regex.mz is replaced.

    python3 -I tools/gen_regex_classes.py UCD_DIR

UCD_DIR holds Scripts.txt and DerivedGeneralCategory.txt (the latter is in `extracted/`) of one
version (https://www.unicode.org/Public/VERSION/ucd/). Use the version of gen_unicode.py.
"""

import pathlib
import sys

MARKER = "// ---------------------------------------------------------------- tables (generated)\n"


def ranges(path):
    """The sorted, merged ranges of each value of a UCD property file."""
    found = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.split("#")[0].strip()
        if not line:
            continue
        span, name = [field.strip() for field in line.split(";")]
        ends = span.split("..")
        found.setdefault(name, []).append((int(ends[0], 16), int(ends[-1], 16)))
    for name, spans in found.items():
        merged = []
        for lo, hi in sorted(spans):
            if merged and lo <= merged[-1][1] + 1:
                merged[-1] = (merged[-1][0], max(hi, merged[-1][1]))
            else:
                merged.append((lo, hi))
        found[name] = merged
    return found


def number(n):
    """Base 32, the last digit from `]` on and the others from `0` on."""
    out = chr(93 + n % 32)
    while n >= 32:
        n //= 32
        out = chr(48 + n % 32) + out
    return out


def packed(spans):
    """For each range the gap from the end of the one before, and its length less one."""
    out, end = [], 0
    for lo, hi in spans:
        out.append(number(lo - end) + number(hi - lo))
        end = hi + 1
    return "".join(out)


def main():
    ucd, target = pathlib.Path(sys.argv[1]), pathlib.Path("crates/mizan-check/src/std/regex.mz")
    tables = ranges(ucd / "DerivedGeneralCategory.txt")
    del tables["Cn"]
    tables.update(ranges(ucd / "Scripts.txt"))
    lines = [MARKER, "// The ranges of a general category or a script, packed; empty for no such name.\n",
             "fn rx_table(name: String) -> String {\n", "  match name {\n"]
    for name in sorted(tables):
        lines.append(f'    "{name}" => "{packed(tables[name])}"\n')
    lines += ['    _ => ""\n', "  }\n", "}\n"]
    source = target.read_text(encoding="utf-8").split(MARKER)[0].rstrip("\n")
    target.write_text(source + "\n\n" + "".join(lines), encoding="utf-8")


if __name__ == "__main__":
    main()
