#!/usr/bin/env python3
"""pkg/sqlite against Python's sqlite3 on the same database files.

    mizan build pkg/sqlite/tests -o /some/dir/t
    python3 -I pkg/sqlite/tests/compare.py /some/dir/t /some/dir

The program is the test project of the package; the second argument is a directory for the
database files. Exit status 0 means every check passed.
"""
import os
import random
import signal
import sqlite3
import subprocess
import sys

PROGRAM, DIR = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
FAILED = []

VALUES = [
    None, 0, -(2**63), 2**63 - 1, 0.1, -2.5e300, 1.0, "", "a\0b é 🦀", b"",
    bytes.fromhex("00ff0000017f80"), "long " * 300_000, b"\0" * 1_000_000,
]


def check(name, ok):
    print(("ok " if ok else "FAIL ") + name)
    if not ok:
        FAILED.append(name)


def fresh(name):
    path = os.path.join(DIR, name)
    for suffix in ("", "-journal", "-wal", "-shm"):
        if os.path.exists(path + suffix):
            os.remove(path + suffix)
    return path


def mizan(*args, timeout=200):
    return subprocess.run([PROGRAM, *args], capture_output=True, text=True, timeout=timeout)


def parse(line):
    kind, _, text = line.partition(" ")
    if kind == "null":
        return None
    if kind == "int":
        return int(text)
    if kind == "float":
        return float(text)
    if kind == "text":
        return bytes.fromhex(text).decode()
    if kind == "blob":
        return bytes.fromhex(text)
    raise ValueError(line[:80])


def same(a, b):
    return len(a) == len(b) and all(type(x) is type(y) and x == y for x, y in zip(a, b))


def values():
    path = fresh("from-mizan.db")
    r = mizan("create", path)
    check("mizan writes", r.returncode == 0 and "FAIL" not in r.stdout)
    db = sqlite3.connect(path)
    check("python reads what mizan wrote", same([x for (x,) in db.execute("SELECT x FROM v ORDER BY id")], VALUES))
    check("the file is sound", db.execute("PRAGMA integrity_check").fetchone() == ("ok",))
    db.close()

    path = fresh("from-python.db")
    db = sqlite3.connect(path)
    with db:
        db.execute("CREATE TABLE v (id INTEGER PRIMARY KEY, x)")
        db.executemany("INSERT INTO v (x) VALUES (?)", [(v,) for v in VALUES])
    db.close()
    r = mizan("dump", path)
    check("mizan reads what python wrote", r.returncode == 0 and same([parse(x) for x in r.stdout.splitlines()], VALUES))


def table(path):
    db = sqlite3.connect(path)
    with db:
        db.execute("CREATE TABLE w (who INT, i INT, pad TEXT)")
    db.close()


def writers():
    path = fresh("writers.db")
    table(path)
    procs = [subprocess.Popen([PROGRAM, "write", path, str(who), "300"], stdout=subprocess.PIPE, text=True) for who in (1, 2)]
    db = sqlite3.connect(path, timeout=20, isolation_level=None)
    for n in range(30):
        db.execute("BEGIN IMMEDIATE")
        for i in range(10):
            db.execute("INSERT INTO w VALUES (3, ?, '')", (n * 10 + i,))
        db.execute("COMMIT")
    outs = [p.communicate(timeout=200)[0] for p in procs]
    check("concurrent writers finish", all(p.returncode == 0 for p in procs) and not any("FAIL" in o for o in outs))
    got = db.execute("SELECT who, count(*), count(DISTINCT i) FROM w GROUP BY who ORDER BY who").fetchall()
    check("no row of concurrent writers is lost or doubled", got == [(1, 300, 300), (2, 300, 300), (3, 300, 300)])
    db.close()


def killed():
    path = fresh("killed.db")
    table(path)
    good = True
    acknowledged = 0
    random.seed(1)
    for round_ in range(8):
        p = subprocess.Popen([PROGRAM, "write", path, str(round_), "100000"], stdout=subprocess.PIPE, text=True)
        said = 0
        for _ in range(random.randint(1, 40)):
            line = p.stdout.readline()
            if not line.startswith("committed "):
                good = False
                break
            said = int(line.split()[1])
        p.send_signal(signal.SIGKILL)
        p.wait()
        p.stdout.close()
        db = sqlite3.connect(path)
        sound = db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        n = db.execute("SELECT count(*) FROM w WHERE who = ?", (round_,)).fetchone()[0]
        total = db.execute("SELECT count(*) FROM w").fetchone()[0]
        db.close()
        # Whole transactions only, and every one that was reported.
        good = good and sound and n % 10 == 0 and n >= said and total >= acknowledged + said
        acknowledged += said
    check("kill -9 during writes loses no committed transaction and leaves no half one", good)


def damaged():
    path = fresh("sound.db")
    db = sqlite3.connect(path)
    with db:
        db.execute("CREATE TABLE v (id INTEGER PRIMARY KEY, x)")
        db.executemany("INSERT INTO v (x) VALUES (?)", [("row %d " % i * 20,) for i in range(2000)])
    db.close()
    with open(path, "rb") as f:
        sound = f.read()
    random.seed(2)
    bad = []
    errors = 0
    for n in range(40):
        data = bytearray(sound)
        if n % 4 == 0:
            del data[random.randrange(1, len(data)):]
        else:
            for _ in range(random.choice((1, 8, 200))):
                data[random.randrange(len(data))] = random.randrange(256)
        damaged_path = fresh("damaged.db")
        with open(damaged_path, "wb") as f:
            f.write(data)
        r = mizan("dump", damaged_path)
        errors += "FAIL " in r.stdout
        # Rows or an error value: never a crash or a panic.
        if r.returncode != 0 or "panic" in r.stderr:
            bad.append((n, r.returncode, r.stderr[-300:]))
    for b in bad[:3]:
        print(b)
    check("damaged files give errors, not crashes (%d of 40 refused)" % errors, not bad and errors > 0)


os.makedirs(DIR, exist_ok=True)
values()
writers()
killed()
damaged()
sys.exit(1 if FAILED else 0)
