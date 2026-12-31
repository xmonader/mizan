#!/usr/bin/env python3
"""Check the Mizan samples in the Markdown docs.

Scanned files: README.md, docs/*.md, pkg/*/README.md, examples/*/README.md.

A fenced block is treated by its info string:

  ```mizan            a complete program: `mizan check` must pass
  ```mizan run        a complete program: `mizan check` must pass, then `mizan run`
                      must finish within the timeout. If the block is directly
                      followed by a ```output block, the stdout must equal it.
  ```mizan fragment   a fragment that is not meant to compile: not checked
                      (counted and listed in the report)

Every command gets the timeout, empty input and no terminal.
Exit status is 1 when any sample fails, 0 otherwise.

Usage: python3 docs/check_samples.py [--mizan PATH] [--timeout SECONDS] [--verbose]
"""

import argparse
import glob
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DOC_GLOBS = [
    "README.md",
    "docs/*.md",
    "pkg/*/README.md",
    "examples/*/README.md",
]
FENCE_RE = re.compile(r"^(\s*)```(.*)$")


def doc_files():
    found = []
    for pattern in DOC_GLOBS:
        found.extend(sorted(glob.glob(os.path.join(ROOT, pattern))))
    return found


def blocks(path):
    """Yield (line, info, body, next_info, next_body) for each fenced block."""
    with open(path, encoding="utf-8") as f:
        lines = f.read().split("\n")
    out = []
    i = 0
    while i < len(lines):
        m = FENCE_RE.match(lines[i])
        if not m or not m.group(2).strip():
            i += 1
            continue
        indent, info = m.group(1), m.group(2).strip()
        start = i + 1
        body = []
        i += 1
        while i < len(lines) and not lines[i].strip().startswith("```"):
            body.append(lines[i][len(indent):] if lines[i].startswith(indent) else lines[i])
            i += 1
        out.append({"line": start, "info": info, "body": "\n".join(body) + "\n"})
        i += 1
    for k, b in enumerate(out):
        b["next"] = out[k + 1] if k + 1 < len(out) and out[k + 1]["info"] == "output" else None
    return out


def dependencies(name, body):
    """The packages a sample in the README of pkg/<name> needs."""
    used = {name}
    for other in re.findall(r"^import\s+([a-z0-9_]+)\.", body, re.M):
        if os.path.isfile(os.path.join(ROOT, "pkg", other, "mizan.toml")):
            used.add(other)
    return sorted(used)


def write_sample(tmp, rel, b):
    """Write a sample to disk and return the path `mizan` takes.

    A sample in pkg/<name>/README.md imports modules of that package, so it
    becomes a project in which <name>, and any other package it imports, is a
    path dependency. Other samples are single files.
    """
    name = b["line"]
    m = re.match(r"pkg/([^/]+)/README\.md$", rel)
    if m:
        proj = os.path.join(tmp, "proj_%s_%d" % (m.group(1), name))
        os.makedirs(os.path.join(proj, "src"))
        deps = ""
        for dep in dependencies(m.group(1), b["body"]):
            pkg = os.path.join(ROOT, "pkg", dep)
            # The package's own manifest lists the capabilities its API uses; the
            # sample's project must allow them.
            with open(os.path.join(pkg, "mizan.toml"), encoding="utf-8") as f:
                uses = re.search(r"^uses\s*=\s*\[([^\]]*)\]", f.read(), re.M)
            allow = uses.group(1) if uses else ""
            deps += '%s = { path = "%s", allow = [%s] }\n' % (dep, os.path.relpath(pkg, proj), allow)
        with open(os.path.join(proj, "mizan.toml"), "w", encoding="utf-8") as f:
            f.write('[package]\nname = "sample"\nversion = "0.1.0"\nauthors = ["docs"]\n'
                    'license = "Apache-2.0"\n\n[dependencies]\n' + deps)
        with open(os.path.join(proj, "src", "main.mz"), "w", encoding="utf-8") as f:
            f.write(b["body"])
        return proj
    src = os.path.join(tmp, "sample_%d.mz" % name)
    with open(src, "w", encoding="utf-8") as f:
        f.write(b["body"])
    return src


def run(cmd, timeout, cwd):
    """Run a command with no input and no terminal, and stop all it started after `timeout`."""
    try:
        # A session of its own has no terminal to read from, and is a group that can be killed.
        p = subprocess.Popen(cmd, cwd=cwd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, text=True, start_new_session=True)
    except OSError as e:
        return None, "cannot run %s: %s" % (cmd[0], e)
    try:
        out, err = p.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        # Killing `mizan` alone would leave its children holding the pipes open.
        if hasattr(os, "killpg"):
            os.killpg(p.pid, signal.SIGKILL)
        else:
            p.kill()
        p.communicate()
        return None, "timed out after %d s" % timeout
    return subprocess.CompletedProcess(cmd, p.returncode, out, err), None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--mizan", default=os.environ.get("MIZAN") or shutil.which("mizan") or "mizan")
    ap.add_argument("--timeout", type=int, default=60, help="seconds per command (default 60)")
    ap.add_argument("--verbose", action="store_true", help="print every sample, not only failures")
    args = ap.parse_args()

    checked = ran = fragments = 0
    failures = []
    with tempfile.TemporaryDirectory(prefix="mizan-samples-") as tmp:
        for path in doc_files():
            rel = os.path.relpath(path, ROOT)
            for b in blocks(path):
                parts = b["info"].split()
                if not parts or parts[0] != "mizan":
                    continue
                kind = parts[1] if len(parts) > 1 else "check"
                where = "%s:%d" % (rel, b["line"])
                if kind == "fragment":
                    fragments += 1
                    continue
                if kind not in ("check", "run"):
                    failures.append((where, "unknown sample kind %r" % kind))
                    continue
                src = write_sample(tmp, rel, b)
                if os.path.isdir(src):
                    p, err = run([args.mizan, "pkg", "lock", src], args.timeout, ROOT)
                    if err or p.returncode != 0:
                        failures.append((where, err or (p.stdout + p.stderr).strip()))
                        continue
                p, err = run([args.mizan, "check", src], args.timeout, ROOT)
                checked += 1
                if err or p.returncode != 0:
                    failures.append((where, err or (p.stdout + p.stderr).strip()))
                    continue
                if kind == "run":
                    p, err = run([args.mizan, "run", src], args.timeout, ROOT)
                    ran += 1
                    if err or p.returncode != 0:
                        failures.append((where, err or "run failed: " + (p.stdout + p.stderr).strip()))
                        continue
                    if b["next"] is not None and p.stdout != b["next"]["body"]:
                        failures.append((where, "output differs\n--- expected\n%s--- got\n%s"
                                         % (b["next"]["body"], p.stdout)))
                        continue
                if args.verbose:
                    print("ok  %s (%s)" % (where, kind))

    for where, msg in failures:
        print("FAIL %s\n  %s" % (where, msg.replace("\n", "\n  ")))
    print("samples checked: %d, run: %d, fragments skipped: %d, failed: %d"
          % (checked, ran, fragments, len(failures)))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
