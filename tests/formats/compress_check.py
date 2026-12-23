# Run by crates/mizan-cli/tests/formats.rs. `make DIR`: write test inputs and Python's zlib, gzip
# and raw DEFLATE files of them. `verify DIR`: decompress the files std.compress wrote and print
# the size ratio of zlib level 6 (Mizan over Python).
import gzip, os, random, sys, zlib

def raw(data, level):
    c = zlib.compressobj(level, zlib.DEFLATED, -15)
    return c.compress(data) + c.flush()

mode, d = sys.argv[1], sys.argv[2]
if mode == "make":
    rnd = random.Random(7)
    words = [b"alpha", b"beta", b"gamma", b"delta", b"compression", b"mizan", b"\n", b" ", b", "]
    inputs = {
        "empty": b"",
        "one": b"x",
        "bytes": bytes(range(256)) * 3,
        "random": bytes(rnd.getrandbits(8) for _ in range(300)),
        "zeros": bytes(40000),
        "text": b"".join(rnd.choice(words) for _ in range(4000)),
        "mixed": b"".join(bytes(rnd.getrandbits(8) for _ in range(rnd.randrange(1, 40))) + rnd.choice(words) * rnd.randrange(1, 9) for _ in range(300)),
    }
    for name, data in inputs.items():
        open(os.path.join(d, name + ".bin"), "wb").write(data)
        for lv in (1, 6, 9):
            open(os.path.join(d, "%s.%d.zz" % (name, lv)), "wb").write(zlib.compress(data, lv))
            open(os.path.join(d, "%s.%d.gz" % (name, lv)), "wb").write(gzip.compress(data, lv, mtime=0))
            open(os.path.join(d, "%s.%d.raw" % (name, lv)), "wb").write(raw(data, lv))
else:
    for f in sorted(os.listdir(d)):
        if not f.endswith(".bin"):
            continue
        name = f[:-4]
        data = open(os.path.join(d, f), "rb").read()
        bad = []
        for lv in (0, 1, 6, 9):
            p = os.path.join(d, "%s.mz%d" % (name, lv))
            if zlib.decompress(open(p + ".zz", "rb").read()) != data: bad.append("zz%d" % lv)
            if gzip.decompress(open(p + ".gz", "rb").read()) != data: bad.append("gz%d" % lv)
            if zlib.decompress(open(p + ".raw", "rb").read(), -15) != data: bad.append("raw%d" % lv)
        mine = len(open(os.path.join(d, "%s.mz6.zz" % name), "rb").read())
        theirs = len(zlib.compress(data, 6))
        print(name, "BAD " + " ".join(bad) if bad else "ok", "%.2f" % (mine / theirs))
