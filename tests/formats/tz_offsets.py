from zoneinfo import ZoneInfo
import datetime as dt
zones = ["Europe/Berlin", "America/New_York", "Australia/Lord_Howe", "Asia/Kolkata", "America/Sao_Paulo", "Europe/Dublin", "America/Nuuk", "Pacific/Chatham", "Africa/Casablanca", "UTC"]
ts = [-2208988800, 0, 946684800, 1711846800, 1711850400, 1729990800, 1729994400, 1767225600, 2147483647, 2524608000, 3155760000, 4102444800, 4118000000, 4133980800]
for n in zones:
    z = ZoneInfo(n)
    for t in ts:
        l = dt.datetime.fromtimestamp(t, z)
        off = int(l.utcoffset().total_seconds())
        iso = l.isoformat()
        if off == 0: iso = iso[:-6] + "Z"
        print(n, t, off, l.tzname(), "true" if l.dst() else "false", iso)
