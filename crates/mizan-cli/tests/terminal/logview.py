"""Runs pkg/tui's log viewer on a new pseudo terminal and plays the terminal: what the screen shows
is checked after keys, mouse reports, a paste, a change of size and a stop.

    logview.py EXECUTABLE LOGFILE
"""
import codecs
import fcntl
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import time
import unicodedata


def too_long(*_):
    raise TimeoutError("the program did not do what was waited for in five minutes")


# A program that hangs fails the test; without this it holds up every test after it.
signal.signal(signal.SIGALRM, too_long)
signal.alarm(300)

exe, log = sys.argv[1:]
with open(log, "w", encoding="utf-8") as f:
    for i in range(1, 101):
        f.write(f"INFO request {i}\n")
    f.write("ERROR disk 漢字 full \x1b[2J\x07 " + "x" * 60 + " end\n")

SEQUENCE = re.compile(r"\x1b\[([0-9;?]*)([@-~])")


class Screen:
    def __init__(self, width, height):
        self.width, self.height = width, height
        self.cells = [[" "] * width for _ in range(height)]
        self.x = self.y = 0
        self.pending = ""

    def write(self, text):
        text = self.pending + text
        i = 0
        while i < len(text):
            if text[i] == "\x1b":
                m = SEQUENCE.match(text, i)
                if not m:
                    break
                params, final = m.groups()
                if final == "H":
                    row, column = params.split(";")
                    self.y, self.x = int(row) - 1, int(column) - 1
                elif final == "J":
                    self.cells = [[" "] * self.width for _ in range(self.height)]
                i = m.end()
                continue
            c = text[i]
            i += 1
            assert c >= " " and c != "\x7f", f"a control character was written: {c!r}"
            wide = 2 if unicodedata.east_asian_width(c) in "WF" else 0 if unicodedata.combining(c) else 1
            assert self.x + wide <= self.width, f"written past the edge at {self.x},{self.y}: {c!r}"
            if wide:
                self.cells[self.y][self.x] = c
                if wide == 2:
                    self.cells[self.y][self.x + 1] = ""
                self.x += wide
        self.pending = text[i:]

    def rows(self):
        return ["".join(r).rstrip() for r in self.cells]


master, slave = pty.openpty()


def size(width, height):
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))


size(50, 8)
before = termios.tcgetattr(slave)
pid = os.fork()
if pid == 0:
    os.setsid()
    fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
    for fd in range(3):
        os.dup2(slave, fd)
    os.execv(exe, [exe, log])

screen = Screen(50, 8)
decoder = codecs.getincrementaldecoder("utf-8")()


def read(seconds):
    if select.select([master], [], [], seconds)[0]:
        data = os.read(master, 65536)
        screen.write(decoder.decode(data))
        return len(data)
    return 0


def until(what, holds):
    end = time.time() + 60
    while not holds(screen.rows()):
        assert time.time() < end, f"{what}: " + "\n".join(screen.rows())
        read(0.05)


def key(data):
    os.write(master, data)


until("the end of the file", lambda r: "101/101 lines  following" in r[0] and r[6].startswith("ERROR disk 漢字 full  x"))
assert screen.rows()[1] == "INFO request 96", screen.rows()

# Nothing is written while nothing changes.
while read(0.3):
    pass
assert read(0.6) == 0, "an idle screen was written again"

with open(log, "a") as f:
    f.write("WARN late line\n")
until("a new line", lambda r: r[6] == "WARN late line" and "102/102" in r[0])

# One line down writes little, not the screen.
key(b"\x1b[H")
until("Home", lambda r: r[1] == "INFO request 1" and "paused" in r[0])
while read(0.3):
    pass
key(b"\x1b[B")
written = 0
while True:
    n = read(0.5)
    if not n:
        break
    written += n
assert 0 < written < 200, f"{written} bytes to move the mark"

key(b"\x1b[<65;3;3M")
until("the wheel", lambda r: r[0].startswith(" ") and r[1] == "INFO request 1")
key(b"/request 1")
until("a filter", lambda r: r[7] == "/request 1" and "12/102" in r[0])
key(b"\x1b[200~0\x1b[201~")
until("a paste", lambda r: r[7] == "/request 10" and "2/102" in r[0])
key(b"\x7f" * 20)
key(b"disk")
until("another filter", lambda r: "1/102" in r[0] and r[1].startswith("ERROR disk"))
key(b"\r\r")
until("details", lambda r: any("line 101" in row for row in r) and r[5].startswith("│"))

size(100, 12)
screen = Screen(100, 12)
until("a new size", lambda r: r[11] == "/disk" and any(row.startswith("│ERROR disk") and "end" in row for row in r))

key(b"\x1a")
end = time.time() + 30
while os.waitpid(pid, os.WUNTRACED | os.WNOHANG)[0] == 0:
    assert time.time() < end, "did not stop"
    read(0.05)
assert termios.tcgetattr(slave) == before, "the terminal's modes were not restored while stopped"
while read(0.3):
    pass
screen = Screen(100, 12)
os.kill(pid, signal.SIGCONT)
until("drawn again after a stop", lambda r: r[11] == "/disk" and "1/102" in r[0])

key(b"\x1b")
until("details closed", lambda r: not any("line 101" in row for row in r))
key(b"\x1b")
until("no filter", lambda r: "102/102" in r[0])
key(b"q")
while True:
    done, status = os.waitpid(pid, os.WNOHANG)
    if done:
        break
    assert time.time() < end + 60, "did not end"
    read(0.05)
assert os.waitstatus_to_exitcode(status) == 0, status
assert termios.tcgetattr(slave) == before, "the terminal's modes were not restored"
