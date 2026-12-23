import sys, tomllib, json, datetime, math
def canon(v):
    if isinstance(v, bool): return "b" + ("true" if v else "false")
    if isinstance(v, int): return "i%d" % v
    if isinstance(v, float):
        if math.isnan(v): return "fnan"
        if math.isinf(v): return "finf" if v > 0 else "f-inf"
        return "f%.6f" % v
    if isinstance(v, str): return "s" + json.dumps(v, ensure_ascii=False)
    if isinstance(v, (datetime.datetime, datetime.date, datetime.time)):
        s = v.isoformat()
        return "d" + s[:16]
    if isinstance(v, list): return "[" + ",".join(canon(x) for x in v) + "]"
    if isinstance(v, dict): return "{" + ",".join(json.dumps(k, ensure_ascii=False) + ":" + canon(v[k]) for k in sorted(v)) + "}"
for f in sys.argv[1:]:
    try:
        with open(f, "rb") as fh: d = tomllib.load(fh)
        print(f, canon(d))
    except tomllib.TOMLDecodeError:
        print(f, "ERR")
