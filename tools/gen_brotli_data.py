#!/usr/bin/env python3
"""Writes the constant data of pkg/brotli (RFC 7932: the static dictionary, the context lookup
table and the word transforms), as the system's libbrotlicommon holds it.

    python3 tools/gen_brotli_data.py
"""
import ctypes
import pathlib
import zlib

lib = ctypes.CDLL("libbrotlicommon.so.1")
out = pathlib.Path(__file__).resolve().parent.parent / "pkg/brotli/src"
u8p = ctypes.POINTER(ctypes.c_uint8)


class Dictionary(ctypes.Structure):
    _fields_ = [("size_bits", ctypes.c_uint8 * 32), ("offsets", ctypes.c_uint32 * 32),
                ("size", ctypes.c_size_t), ("data", u8p)]


class Transforms(ctypes.Structure):
    _fields_ = [("affix_size", ctypes.c_uint16), ("affixes", u8p), ("affix_at", ctypes.POINTER(ctypes.c_uint16)),
                ("count", ctypes.c_uint32), ("triples", u8p)]


lib.BrotliGetDictionary.restype = ctypes.POINTER(Dictionary)
lib.BrotliGetTransforms.restype = ctypes.POINTER(Transforms)
d = lib.BrotliGetDictionary().contents
words = ctypes.string_at(d.data, d.size)
# RFC 7932, Appendix A: the length and the CRC-32 of the dictionary.
assert len(words) == 122784 and zlib.crc32(words) == 0x5136CB04
(out / "dictionary.bin").write_bytes(words)
(out / "contexts.bin").write_bytes(bytes((ctypes.c_uint8 * 2048).in_dll(lib, "_kBrotliContextLookupTable")))

t = lib.BrotliGetTransforms().contents
assert t.count == 121
# For each transform: the prefix, the kind, the suffix; each text with its length before it.
table = bytearray()
for i in range(t.count):
    prefix, kind, suffix = (t.triples[3 * i + k] for k in range(3))
    for part in (prefix, None, suffix):
        if part is None:
            table.append(kind)
        else:
            at = t.affix_at[part]
            table += bytes(t.affixes[at:at + 1 + t.affixes[at]])
(out / "transforms.bin").write_bytes(bytes(table))
print(len(words), len(table), list(d.size_bits)[:25], list(d.offsets)[:25])
