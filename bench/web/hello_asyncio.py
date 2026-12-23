# A minimal keep-alive HTTP/1.1 server on Python's asyncio (standard library only), with the
# same response as hello.mz, for bench/web/run.sh. Not a framework: it parses only what the
# benchmark sends.
import asyncio
import sys

BODY = b"Hello, World!"
RESP = b"HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: %d\r\n\r\n%s" % (len(BODY), BODY)


class Http(asyncio.Protocol):
    def connection_made(self, transport):
        self.t = transport
        self.buf = b""

    def data_received(self, data):
        self.buf += data
        while True:
            i = self.buf.find(b"\r\n\r\n")
            if i < 0:
                return
            self.buf = self.buf[i + 4:]
            self.t.write(RESP)


async def main(port):
    loop = asyncio.get_running_loop()
    srv = await loop.create_server(Http, "127.0.0.1", port, backlog=4096)
    async with srv:
        await srv.serve_forever()


asyncio.run(main(int(sys.argv[1]) if len(sys.argv) > 1 else 8096))
