"""Runs the command given on a new pseudo terminal of 42 columns and 11 rows, once for each way of
ending, and checks what was written and that the terminal's modes are what they were."""
import fcntl
import os
import pty
import select
import signal
import struct
import sys
import termios
import time


def too_long(*_):
    raise TimeoutError("the program did not do what was waited for in five minutes")


# A program that hangs fails the test; without this it holds up every test after it.
signal.signal(signal.SIGALRM, too_long)
signal.alarm(300)

command = sys.argv[1:]


class Program:
    def __init__(self):
        self.master, self.slave = pty.openpty()
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 11, 42, 0, 0))
        self.before = termios.tcgetattr(self.slave)
        self.out = b""
        self.pid = os.fork()
        if self.pid == 0:
            os.setsid()
            fcntl.ioctl(self.slave, termios.TIOCSCTTY, 0)
            for fd in range(3):
                os.dup2(self.slave, fd)
            os.execv(command[0], command)

    def read(self, seconds):
        if select.select([self.master], [], [], seconds)[0]:
            self.out += os.read(self.master, 4096)

    def expect(self, text):
        """Wait until `text` has been written, and forget what came up to it."""
        end = time.time() + 60
        while text not in self.out:
            assert time.time() < end, f"no {text!r} in {self.out!r}"
            self.read(0.05)
        self.out = self.out.split(text, 1)[1]

    def raw(self):
        return not termios.tcgetattr(self.slave)[3] & termios.ICANON

    def key(self, key):
        os.write(self.master, key)

    def ends(self):
        end = time.time() + 30
        while True:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                break
            assert time.time() < end, f"still running: {self.out!r}"
            self.read(0.05)
        while select.select([self.master], [], [], 0.1)[0]:
            self.read(0)
        assert termios.tcgetattr(self.slave) == self.before, "the terminal's modes were not restored"
        return os.WTERMSIG(status) if os.WIFSIGNALED(status) else -os.WEXITSTATUS(status)


def started():
    p = Program()
    p.expect(b"<ENTER>size 42 11")
    p.expect(b"idle")
    assert p.raw()
    return p


p = started()
p.key(b"q")
p.expect(b"<LEAVE>")
assert p.ends() == 0

for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGQUIT, signal.SIGTERM):
    p = started()
    os.kill(p.pid, sig)
    p.expect(b"<LEAVE>")
    assert p.ends() == sig, sig

# Stopped by its own request and from outside: left while stopped, set up again after.
for how in ("key", "signal"):
    p = started()
    if how == "key":
        p.key(b"z")
    else:
        os.kill(p.pid, signal.SIGTSTP)
    p.expect(b"<LEAVE>")
    assert os.waitpid(p.pid, os.WUNTRACED)[1] >> 8 == signal.SIGSTOP
    assert not p.raw()
    os.kill(p.pid, signal.SIGCONT)
    p.expect(b"<ENTER>")
    assert p.raw()
    # The screen is entered first and the resume counted right after (so what a program draws once
    # it sees the count stays): a key in between still sees the old count.
    resumes = b"0"
    while resumes == b"0":
        p.key(b"a")
        p.expect(b"got a resumes ")
        while b"\n" not in p.out:
            p.read(0.05)
        resumes = p.out.split(b"\n", 1)[0].strip()
    assert resumes == b"1", resumes
    p.key(b"q")
    p.expect(b"<LEAVE>")
    assert p.ends() == 0

# A panic leaves the screen before it says why.
p = started()
p.key(b"p")
p.expect(b"<LEAVE>")
p.expect(b"panic: index 0 is out of bounds")
assert p.ends() == -1

# Leaving on purpose writes `leave` once.
p = started()
p.key(b"l")
p.expect(b"<LEAVE>")
p.key(b"q")
p.expect(b"got q")
assert p.ends() == 0
assert b"<LEAVE>" not in p.out
