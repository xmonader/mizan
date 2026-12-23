# Open N keep-alive connections to a server, send one request on each, keep them all open and
# idle, and report the server's resident memory, threads and CPU time while they stay open.
# Usage: python3 idle_conns.py PORT N SERVER_PID [SECONDS]
import asyncio
import sys
import time


def proc(pid):
    st = open(f"/proc/{pid}/status").read().split("\n")
    rss = next(int(l.split()[1]) for l in st if l.startswith("VmRSS:"))
    threads = next(int(l.split()[1]) for l in st if l.startswith("Threads:"))
    f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    cpu = (int(f[11]) + int(f[12])) / 100.0
    return rss, threads, cpu


async def one(port, held):
    r, w = await asyncio.open_connection("127.0.0.1", port)
    w.write(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
    await w.drain()
    head = await r.readuntil(b"\r\n\r\n")
    n = int([l for l in head.split(b"\r\n") if l.lower().startswith(b"content-length:")][0].split(b":")[1])
    await r.readexactly(n)
    held.append((r, w))


async def main():
    port, n, pid = int(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
    secs = float(sys.argv[4]) if len(sys.argv) > 4 else 5.0
    rss0, th0, _ = proc(pid)
    held = []
    start = time.time()
    sem = asyncio.Semaphore(500)

    async def guarded():
        async with sem:
            await one(port, held)

    await asyncio.gather(*(guarded() for _ in range(n)))
    opened = time.time() - start
    rss1, th1, cpu1 = proc(pid)
    await asyncio.sleep(secs)
    rss2, th2, cpu2 = proc(pid)
    alive = 0
    for r, w in held:
        w.write(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
    for r, w in held:
        try:
            await asyncio.wait_for(r.readuntil(b"\r\n\r\n"), 10)
            alive += 1
        except Exception:
            pass
    print(f"{len(held)} connections opened in {opened:.2f} s; still served after {secs:.0f} s idle: {alive}")
    print(f"server before: {rss0 / 1024:.1f} MiB RSS, {th0} threads")
    print(f"server with them open: {rss2 / 1024:.1f} MiB RSS ({(rss2 - rss0) / max(len(held), 1):.1f} KiB per connection), {th2} threads")
    print(f"server CPU while they were idle: {cpu2 - cpu1:.2f} s over {secs:.0f} s")
    for r, w in held:
        w.close()


asyncio.run(main())
