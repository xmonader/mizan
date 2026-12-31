"""Writes pkg/image/tests/data: small pictures, and beside each the pixels that Pillow reads from it
(width and height as 32-bit little-endian numbers, then RGBA). Deterministic for one Pillow.

    python3 -I pkg/image/tools/gen_testdata.py [folder that holds Pillow]
"""
import io
import os
import struct
import sys
import zlib

sys.path[0:0] = sys.argv[1:2]
from PIL import Image, ImageDraw, ImageOps  # noqa: E402

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "data")


def picture(w, h):
    im = Image.new("RGB", (w, h))
    im.putdata([(x * 255 // w, y * 255 // h, (x * y * 7) % 256) for y in range(h) for x in range(w)])
    d = ImageDraw.Draw(im)
    d.ellipse([w // 5, h // 5, w * 3 // 5, h * 4 // 5], fill=(250, 20, 30))
    d.rectangle([w // 2, h // 3, w - 3, h // 2], fill=(10, 240, 90))
    return im


def pixels(im):
    return struct.pack("<II", *im.size) + im.convert("RGBA").tobytes()


def keep(name, data, expected):
    with open(os.path.join(OUT, name), "wb") as f:
        f.write(data)
    with open(os.path.join(OUT, name + ".rgba"), "wb") as f:
        f.write(expected)


def save(name, im, **options):
    out = io.BytesIO()
    im.save(out, **options)
    read = Image.open(io.BytesIO(out.getvalue()))
    keep(name, out.getvalue(), pixels(ImageOps.exif_transpose(read)))


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


def interlaced(name, w, h, depth):
    """Pillow does not write interlaced PNG: grey, in the seven passes."""
    value = lambda x, y: (x * 3 + y * 5) % (1 << depth)
    raw = b""
    for x0, y0, dx, dy in [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]:
        xs = range(x0, w, dx)
        for y in range(y0, h, dy) if xs else []:
            bits = "".join(format(value(x, y), f"0{depth}b") for x in xs)
            bits += "0" * (-len(bits) % 8)
            raw += b"\0" + bytes(int(bits[i : i + 8], 2) for i in range(0, len(bits), 8))
    head = struct.pack(">IIBBBBB", w, h, depth, 0, 0, 0, 1)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
    scale = {4: 17, 8: 1, 16: 1}[depth]
    grey = bytes((value(x, y) >> 8 if depth == 16 else value(x, y) * scale) for y in range(h) for x in range(w))
    keep(name, data, pixels(Image.frombytes("L", (w, h), grey)))


os.makedirs(OUT, exist_ok=True)
im = picture(31, 23)
for mode in ["RGB", "RGBA", "L", "LA", "1", "P"]:
    save(f"{mode.lower()}.png", im.convert(mode), format="PNG")
save("p4.png", im.quantize(16), format="PNG", bits=4)
save("key.png", im.quantize(16), format="PNG", transparency=1)
save("grey16.png", Image.new("I;16", (5, 3), 0x8000), format="PNG")
with open(os.path.join(OUT, "grey16.png.rgba"), "wb") as f:
    f.write(struct.pack("<II", 5, 3) + bytes([128, 128, 128, 255]) * 15)
interlaced("lace4.png", 13, 11, 4)
interlaced("lace8.png", 9, 17, 8)
for sub, name in enumerate(["444", "422", "420"]):
    save(f"{name}.jpg", im, format="JPEG", quality=85, subsampling=sub)
save("progressive.jpg", im, format="JPEG", quality=85, progressive=True)
save("restart.jpg", im, format="JPEG", restart_marker_blocks=2)
save("grey.jpg", im.convert("L"), format="JPEG")
save("cmyk.jpg", im.convert("CMYK"), format="JPEG")
exif = Image.Exif()
exif[0x0112] = 6
save("turned.jpg", im, format="JPEG", exif=exif.tobytes())
save("turned.png", im, format="PNG", exif=exif.tobytes())
save("plain.gif", im, format="GIF")
save("interlaced.gif", im, format="GIF", interlace=True)

frames = [picture(16, 12), ImageOps.mirror(picture(16, 12)), ImageOps.flip(picture(16, 12))]
out = io.BytesIO()
frames[0].save(out, format="GIF", save_all=True, append_images=frames[1:], duration=[100, 200, 300])
read = Image.open(io.BytesIO(out.getvalue()))
shown = b""
for i in range(3):
    read.seek(i)
    shown += pixels(read)
keep("moving.gif", out.getvalue(), shown)

# Resizing, with and without transparency.
save("source.png", picture(48, 36), format="PNG")
for w, h in [(20, 15), (70, 50)]:
    for name, how in [("lanczos", Image.LANCZOS), ("box", Image.BOX)]:
        with open(os.path.join(OUT, f"source-{w}x{h}-{name}.rgba"), "wb") as f:
            f.write(pixels(picture(48, 36).resize((w, h), how)))
