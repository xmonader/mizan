"""Benchmarks of the interpreter (`mizan run`).

    python3 bench/interp/run.py MIZAN... [--reps N] [--only NAME,...]

Runs every program here with each `mizan`, and its Python counterpart where there is one, compares
the outputs, and prints the smallest user time in seconds and, where `perf` can count them, the
millions of user instructions. Instructions hardly depend on how busy the machine is.
"""
import argparse, os, re, resource, shutil, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
SMALL = ["calls", "loop", "records", "variants", "lists", "maps", "strings", "closures", "start"]
STD = ["381_text_case_slug", "382_text_diff", "386_template_errors", "387_template_html"]
PERF = shutil.which("perf")


def expected(path):
    """The `// expect-output:` lines of a conformance test."""
    with open(path) as f:
        return "".join(m.group(1) + "\n" for m in re.finditer(r"^// expect-output: ?(.*)$", f.read(), re.M))


def programs():
    for n in SMALL:
        yield n, ["run", f"{HERE}/{n}.mz"], ["python3", f"{HERE}/{n}.py"], None
    for n, ext in (("scheme", "scm"), ("monkey", "monkey")):
        yield n, ["run", f"{ROOT}/examples/{n}", f"{HERE}/fib.{ext}"], None, "1597\n"
    for n in STD:
        path = f"{ROOT}/tests/stdlib/{n}.mz"
        yield n[:3], ["run", path], None, expected(path)


def measure(cmd):
    """Output, user seconds and millions of user instructions of one run."""
    count = [PERF, "stat", "-x,", "-e", "instructions:u", "-o", "/dev/fd/2", "--"] if PERF else []
    before = resource.getrusage(resource.RUSAGE_CHILDREN).ru_utime
    p = subprocess.run(count + cmd, capture_output=True, text=True)
    t = resource.getrusage(resource.RUSAGE_CHILDREN).ru_utime - before
    m = re.search(r"^(\d+),+instructions", p.stderr, re.M)
    if p.returncode != 0:
        sys.exit(f"{' '.join(cmd)}: exit {p.returncode}\n{p.stderr}")
    return p.stdout, t, int(m.group(1)) / 1e6 if m else None


def main():
    a = argparse.ArgumentParser()
    a.add_argument("mizan", nargs="+")
    a.add_argument("--reps", type=int, default=3)
    a.add_argument("--only", default="")
    a = a.parse_args()
    only = [x for x in a.only.split(",") if x]
    bad = 0
    for name, args, python, want in programs():
        if only and name not in only:
            continue
        row = [f"{name:9}"]
        cmds = [[m] + args for m in a.mizan] + ([python] if python else [])
        best = [None] * len(cmds)
        for _ in range(a.reps):
            for i, c in enumerate(cmds):
                out, t, n = measure(c)
                want = out if want is None else want
                if out != want:
                    bad += 1
                    print(f"{name}: wrong output of {' '.join(c)}")
                b = best[i]
                best[i] = (t, n) if b is None else (min(t, b[0]), n if b[1] is None else min(n, b[1]))
        for i, (t, n) in enumerate(best):
            label = " py" if i == len(a.mizan) else ""
            row.append(f"{label} {t:7.3f} s" + (f" {n:9.1f} Mi" if n is not None else ""))
        print(" |".join(row), flush=True)
    return bad > 0


if __name__ == "__main__":
    sys.exit(main())
