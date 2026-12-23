"""Benchmark driver behind bench/run.sh (docs/performance.md).

Builds every program in bench/suite/ for every engine, checks that all of them print exactly
the same output, times them (hyperfine when installed, else a small timer of its own), and
writes bench/RESULTS.md. Usage:

    bench/run.sh [--runs N] [--only fib,nbody] [--engines python,go,...] [--no-write]
"""
import argparse
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SUITE = os.path.join(HERE, "suite")
OUT = os.path.join(HERE, "out")
MIZAN = os.environ.get("MIZAN", os.path.join(ROOT, "target", "release", "mizan"))

# name, description, arguments (relative to bench/suite; @words is the generated input)
BENCHMARKS = [
    ("fib", "recursive calls, fib(32)", []),
    ("nbody", "Float64 records, 200 000 steps", []),
    ("spectralnorm", "Float64 loops over lists, n = 400", []),
    ("binarytrees", "allocation, depth 16", []),
    ("fannkuch", "small list permutations, n = 9", []),
    ("jsonrt", "JSON serialize and parse, 20 000 objects x 3", []),
    ("strings", "append, split, replace, join, regex", []),
    ("wordfreq", "word counts of an 8 MB file", ["@words"]),
]

ENGINES = ["python", "ruby", "go", "mizan-interp", "mizan-run", "mizan-run-cold", "mizan-c", "mizan-llvm"]
LABELS = {
    "python": "Python 3",
    "ruby": "Ruby",
    "go": "Go",
    "mizan-interp": "`mizan run --engine interp`",
    "mizan-run": "`mizan run` (cached)",
    "mizan-run-cold": "`mizan run` (cold cache)",
    "mizan-c": "`mizan build` (C)",
    "mizan-llvm": "`mizan build --backend llvm`",
}
SLOW = 20.0  # seconds: a program slower than this in its checking run is timed once


def sh(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def version(cmd):
    try:
        r = sh(cmd)
        return (r.stdout or r.stderr).strip().splitlines()[0]
    except (OSError, IndexError):
        return None


def machine():
    cpu = platform.processor() or platform.machine()
    try:
        with open("/proc/cpuinfo") as f:
            for line in f:
                if line.startswith("model name"):
                    cpu = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    rev = sh(["git", "-C", ROOT, "rev-parse", "--short", "HEAD"]).stdout.strip()
    return {
        "cpu": f"{cpu}, {os.cpu_count()} cores",
        "os": f"{platform.system()} {platform.release()}",
        "python": version(["python3", "--version"]),
        "ruby": version(["ruby", "--version"]),
        "go": version(["go", "version"]),
        "cc": version(["cc", "--version"]),
        "clang": version(["clang", "--version"]),
        "mizan": f"mizan at {rev}" if rev else "mizan",
        "hyperfine": version(["hyperfine", "--version"]),
        "load": load(),
    }


def load():
    """The 1, 5 and 15 minute load averages: other work on the machine makes timings noisier."""
    try:
        return " ".join(f"{x:.2f}" for x in os.getloadavg())
    except (OSError, AttributeError):
        return None


def command(engine, name, args):
    src = os.path.join(SUITE, name)
    if engine == "python":
        return ["python3", src + ".py"] + args
    if engine == "ruby":
        return ["ruby", src + ".rb"] + args
    if engine == "go":
        return [os.path.join(OUT, "go", name)] + args
    if engine == "mizan-interp":
        return [MIZAN, "run", "--engine", "interp", src + ".mz"] + args
    if engine in ("mizan-run", "mizan-run-cold"):
        return [MIZAN, "run", src + ".mz"] + args
    if engine == "mizan-c":
        return [os.path.join(OUT, "c", name)] + args
    if engine == "mizan-llvm":
        return [os.path.join(OUT, "llvm", name)] + args
    raise ValueError(engine)


def env_for(engine):
    e = dict(os.environ)
    e.pop("MIZAN_ENGINE", None)
    if engine == "mizan-run":
        e["MIZAN_CACHE_DIR"] = os.path.join(OUT, "cache")
    if engine == "mizan-run-cold":
        e["MIZAN_CACHE_DIR"] = os.path.join(OUT, "cache-cold")
    return e


def build(engines, names):
    """Build what needs building; returns {(engine, name): seconds} for compile times."""
    times = {}
    for d in ("go", "c", "llvm"):
        os.makedirs(os.path.join(OUT, d), exist_ok=True)
    if "go" in engines:  # warm Go's build cache (the standard library) before timing builds
        sh(["go", "build", "-o", os.path.join(OUT, "go", "probe"), os.path.join(SUITE, "fib.go")], env=dict(os.environ, GOCACHE=os.path.join(OUT, "gocache")))
    for name in names:
        jobs = []
        if "go" in engines:
            jobs.append(("go", ["go", "build", "-o", os.path.join(OUT, "go", name), os.path.join(SUITE, name + ".go")]))
        if "mizan-c" in engines:
            jobs.append(("mizan-c", [MIZAN, "build", "--release", os.path.join(SUITE, name + ".mz"), "-o", os.path.join(OUT, "c", name)]))
        if "mizan-llvm" in engines:
            jobs.append(("mizan-llvm", [MIZAN, "build", "--backend", "llvm", "--release", os.path.join(SUITE, name + ".mz"), "-o", os.path.join(OUT, "llvm", name)]))
        for engine, cmd in jobs:
            t0 = time.perf_counter()
            r = sh(cmd, env=dict(os.environ, GOCACHE=os.path.join(OUT, "gocache")) if engine == "go" else None)
            times[(engine, name)] = time.perf_counter() - t0
            if r.returncode != 0:
                sys.exit(f"build failed: {' '.join(cmd)}\n{r.stderr}")
    return times


def resolve(args):
    return [os.path.join(OUT, "words.txt") if a == "@words" else a for a in args]


def own_timer(cmd, env, runs, prepare=None):
    ts = []
    for _ in range(runs):
        if prepare:
            prepare()
        t0 = time.perf_counter()
        subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env, check=True)
        ts.append(time.perf_counter() - t0)
    return statistics.median(ts), ts


def hyperfine(cmd, env, runs, prepare=None):
    js = os.path.join(OUT, "hf.json")
    hf = ["hyperfine", "-N", "--style", "none", "--runs", str(runs), "--export-json", js]
    if prepare:
        hf += ["--prepare", prepare]
    else:
        hf += ["--warmup", "1"]
    r = subprocess.run(hf + [" ".join(cmd)], env=env, capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"hyperfine failed for {' '.join(cmd)}:\n{r.stderr}")
    with open(js) as f:
        res = json.load(f)["results"][0]
    return res["median"], res["times"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--only", default="")
    ap.add_argument("--engines", default=",".join(ENGINES))
    ap.add_argument("--no-write", action="store_true")
    o = ap.parse_args()
    names = [b[0] for b in BENCHMARKS if not o.only or b[0] in o.only.split(",")]
    engines = [e for e in ENGINES if e in o.engines.split(",")]
    have = {"python": shutil.which("python3"), "ruby": shutil.which("ruby"), "go": shutil.which("go")}
    engines = [e for e in engines if have.get(e, True)]
    if not os.path.exists(MIZAN):
        sys.exit(f"{MIZAN} not found: run `cargo build --release` first")
    os.makedirs(OUT, exist_ok=True)
    if "mizan-llvm" in engines and sh([MIZAN, "build", "--backend", "llvm", "-o", os.path.join(OUT, "probe"), os.path.join(SUITE, "fib.mz")]).returncode != 0:
        engines.remove("mizan-llvm")
    os.makedirs(OUT, exist_ok=True)
    words = os.path.join(OUT, "words.txt")
    if not os.path.exists(words):
        subprocess.run([sys.executable, os.path.join(SUITE, "gen_words.py"), words], check=True)
    use_hf = shutil.which("hyperfine") is not None
    print(f"timing with {'hyperfine' if use_hf else 'the built-in timer'}, {o.runs} runs, engines: {', '.join(engines)}")
    load_start = load()
    compile_times = build(engines, names)
    shutil.rmtree(os.path.join(OUT, "cache"), ignore_errors=True)
    results = {}
    for name in names:
        args = resolve(next(b[2] for b in BENCHMARKS if b[0] == name))
        want = None
        for engine in engines:
            cmd, env = command(engine, name, args), env_for(engine)
            if engine == "mizan-run-cold":
                shutil.rmtree(env["MIZAN_CACHE_DIR"], ignore_errors=True)
            t0 = time.perf_counter()
            r = subprocess.run(cmd, capture_output=True, text=True, env=env)
            first = time.perf_counter() - t0
            if r.returncode != 0:
                sys.exit(f"{engine} {name} failed (exit {r.returncode}):\n{r.stderr}")
            if want is None:
                want = r.stdout
            elif r.stdout != want:
                sys.exit(f"{engine} {name}: output differs\n--- first engine\n{want}--- {engine}\n{r.stdout}")
            cold = engine == "mizan-run-cold"
            cache = env.get("MIZAN_CACHE_DIR", "")
            if first > SLOW:
                med, ts = first, [first]
            elif use_hf:
                med, ts = hyperfine(cmd, env, o.runs, prepare=f"rm -rf {cache}" if cold else None)
            else:
                med, ts = own_timer(cmd, env, o.runs, prepare=(lambda: shutil.rmtree(cache, ignore_errors=True)) if cold else None)
            results[(engine, name)] = (med, len(ts))
            print(f"{name:13} {engine:15} {med * 1000:10.1f} ms  ({len(ts)} run{'s' if len(ts) > 1 else ''})", flush=True)
    if not o.no_write:
        m = machine()
        m["load"] = f"{load_start} at the start, {m['load']} at the end"
        write(m, names, engines, results, compile_times, o.runs, use_hf)


def fmt(s):
    if s is None:
        return "-"
    return f"{s * 1000:.0f} ms" if s < 10 else f"{s:.1f} s"


def write(m, names, engines, results, compile_times, runs, use_hf):
    lines = ["# Benchmark results", "",
             "Written by `bench/run.sh` (bench/bench.py); see docs/performance.md for what each column means",
             "and how to reproduce. Wall time of the whole process, median of "
             f"{runs} runs ({'hyperfine' if use_hf else 'built-in timer'}; a program slower than {SLOW:.0f} s is timed once, marked `*`).",
             "Every implementation printed the same output. Lower is better.", "", "## Machine", ""]
    for k in ("cpu", "os", "python", "ruby", "go", "cc", "clang", "mizan", "hyperfine", "load"):
        if m.get(k):
            lines.append(f"- {k}: {m[k]}")
    desc = {b[0]: b[1] for b in BENCHMARKS}
    lines += ["", "## Run time", "", "| benchmark | " + " | ".join(LABELS[e] for e in engines) + " |",
              "|---|" + "---|" * len(engines)]
    for n in names:
        cells = []
        for e in engines:
            med, k = results.get((e, n), (None, 0))
            cells.append(fmt(med) + ("*" if k == 1 else ""))
        lines.append(f"| {n} ({desc[n]}) | " + " | ".join(cells) + " |")
    if "python" in engines and "mizan-run" in engines:
        lines += ["", "## `mizan run` (cached) against the others", "",
                  "Ratio of the other engine's time to `mizan run`'s: above 1 means `mizan run` is faster.", "",
                  "| benchmark | " + " | ".join(LABELS[e] for e in ("python", "ruby", "go") if e in engines) + " |",
                  "|---|" + "---|" * len([e for e in ("python", "ruby", "go") if e in engines])]
        for n in names:
            base = results[("mizan-run", n)][0]
            cells = [f"{results[(e, n)][0] / base:.2f}" for e in ("python", "ruby", "go") if e in engines]
            lines.append(f"| {n} | " + " | ".join(cells) + " |")
    ce = [e for e in ("go", "mizan-c", "mizan-llvm") if e in engines]
    if ce:
        lines += ["", "## Build time", "", "One build of each program (Go with a warm build cache; Mizan `--release`).", "",
                  "| benchmark | " + " | ".join(LABELS[e] for e in ce) + " |", "|---|" + "---|" * len(ce)]
        for n in names:
            lines.append(f"| {n} | " + " | ".join(fmt(compile_times.get((e, n))) for e in ce) + " |")
    with open(os.path.join(HERE, "RESULTS.md"), "w") as f:
        f.write("\n".join(lines) + "\n")
    print("wrote bench/RESULTS.md")


if __name__ == "__main__":
    main()
