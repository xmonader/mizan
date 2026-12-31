#!/usr/bin/env python3
"""Writes the tables of crates/mizan-check/src/std/unicode.mz from the Unicode character
database: everything after the marker line of that file is replaced.

    python3 -I tools/gen_unicode.py UCD_DIR

UCD_DIR holds UnicodeData.txt, CaseFolding.txt, DerivedNormalizationProps.txt,
DerivedCoreProperties.txt, GraphemeBreakProperty.txt and emoji-data.txt, all of one version
(https://www.unicode.org/Public/VERSION/ucd/). Use the version of the Rust toolchain
(`char::UNICODE_VERSION`), which `to_lower` follows.
"""

import pathlib
import re
import sys

MARKER = "// ---------------------------------------------------------------- tables (generated)\n"
# The classes of Grapheme_Cluster_Break, as unicode.mz numbers them; LV and LVT are computed.
CLASSES = {"CR": 1, "LF": 2, "Control": 3, "Extend": 4, "ZWJ": 5, "Regional_Indicator": 6,
           "Prepend": 7, "SpacingMark": 8, "L": 9, "V": 10, "T": 11}
PICTOGRAPHIC = 12


def rows(path):
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.split("#")[0].strip()
        if line:
            yield [field.strip() for field in line.split(";")]


def span(field):
    ends = field.split("..")
    return range(int(ends[0], 16), int(ends[-1], 16) + 1)


def number(n):
    """Base 32, the last digit from `]` on and the others from `0` on."""
    out = chr(93 + n % 32)
    while n >= 32:
        n //= 32
        out = chr(48 + n % 32) + out
    return out


def ranges(values):
    """(start, end, value) for the runs of equal values of a map from code points."""
    out = []
    for c in sorted(values):
        if out and out[-1][1] == c - 1 and out[-1][2] == values[c]:
            out[-1][1] = c
        else:
            out.append([c, c, values[c]])
    return out


def packed_ranges(values):
    text, before = "", 0
    for start, end, value in ranges(values):
        text += number(start - before) + number(end - start) + number(value)
        before = start
    return text


def packed_mappings(table):
    text, before = "", 0
    for key in sorted(table):
        text += number(key - before) + number(len(table[key])) + "".join(map(number, table[key]))
        before = key
    return text


def constant(name, text):
    lines = "".join(f'  "{text[i:i + 92]}",\n' for i in range(0, len(text), 92))
    return f"const {name}: List[String] = [\n{lines}]\n"


def main():
    ucd = pathlib.Path(sys.argv[1])
    ccc, canonical, compatible, lower = {}, {}, {}, {}
    for f in rows(ucd / "UnicodeData.txt"):
        c = int(f[0], 16)
        if f[3] != "0":
            ccc[c] = int(f[3])
        if f[5]:
            parts = f[5].split()
            if parts[0].startswith("<"):
                compatible[c] = [int(p, 16) for p in parts[1:]]
            else:
                canonical[c] = [int(p, 16) for p in parts]
        if f[13]:
            lower[c] = [int(f[13], 16)]
    lower[0x130] = [0x69, 0x307]

    excluded = set()
    for f in rows(ucd / "DerivedNormalizationProps.txt"):
        if f[1] == "Full_Composition_Exclusion":
            excluded.update(span(f[0]))
    excluded = {c for c in excluded if len(canonical.get(c, [])) == 2}

    folds = {int(f[0], 16): [int(p, 16) for p in f[2].split()]
             for f in rows(ucd / "CaseFolding.txt") if f[1] in ("C", "F")}
    # Only where folding differs from `to_lower`; a capital sigma too, which `to_lower` turns
    # into the final form at the end of a word.
    fold = {c: folds.get(c, [c]) for c in set(folds) | set(lower)
            if folds.get(c, [c]) != lower.get(c, [c]) or c == 0x3A3}

    breaks = {}
    for f in rows(ucd / "GraphemeBreakProperty.txt"):
        if f[1] in CLASSES:
            breaks.update((c, CLASSES[f[1]]) for c in span(f[0]))
    for f in rows(ucd / "emoji-data.txt"):
        if f[1] == "Extended_Pictographic":
            for c in span(f[0]):
                assert c not in breaks, hex(c)
                breaks[c] = PICTOGRAPHIC

    conjunct = {}
    for f in rows(ucd / "DerivedCoreProperties.txt"):
        if f[1] == "InCB":
            conjunct.update((c, f[2]) for c in span(f[0]))
    # InCB=Extend follows from the classes above, so only the other two are kept.
    extend = {c for c, v in breaks.items() if v in (4, 5)} - {0x200C}
    kept = {c: {"Linker": 1, "Consonant": 2}[v] for c, v in conjunct.items() if v != "Extend"}
    assert {c for c, v in conjunct.items() if v == "Extend"} == extend - set(kept)

    version = re.search(r"DerivedCoreProperties-(\d+\.\d+\.\d+)",
                        (ucd / "DerivedCoreProperties.txt").read_text(encoding="utf-8")).group(1)
    tables = "\n".join(constant(name, text) for name, text in [
        ("UC_CCC_DATA", packed_ranges(ccc)),
        ("UC_CANONICAL_DATA", packed_mappings(canonical)),
        ("UC_COMPATIBLE_DATA", packed_mappings(compatible)),
        ("UC_EXCLUDED_DATA", packed_mappings({c: [] for c in excluded})),
        ("UC_FOLD_DATA", packed_mappings(fold)),
        ("UC_BREAK_DATA", packed_ranges(breaks)),
        ("UC_CONJUNCT_DATA", packed_ranges(kept)),
    ])
    target = pathlib.Path(__file__).resolve().parent.parent / "crates/mizan-check/src/std/unicode.mz"
    head = target.read_text(encoding="utf-8").split(MARKER)[0]
    target.write_text(f"{head}{MARKER}\n// Unicode {version}.\n{tables}", encoding="utf-8")


if __name__ == "__main__":
    main()
