#!/usr/bin/env python3
"""Fill the code and output blocks of the site's pages from site/samples.

The pages are plain HTML. Between marker comments they hold generated <pre> blocks:

    <!-- code:hero.mz -->...<!-- /code -->          the whole file, highlighted
    <!-- code:hero.mz#L3-L12 -->...<!-- /code -->   lines 3 to 12 of it, exactly
    <!-- out:hero.run -->...<!-- /out -->           the command and output of sample `hero.run`
    <!-- out:hero.run#L1-L2 noprompt -->...         part of the output, without the command line

Sources are site/samples/<file>; outputs are site/samples/out/<id>.out, which
site/tools/check_samples.sh compares with what the real `mizan` prints. The command shown
above an output is the first manifest.txt line for that id.

    python3 site/tools/highlight.py           rewrite the pages
    python3 site/tools/highlight.py --check   exit 1 if a page is not up to date
"""

import html
import re
import sys
from pathlib import Path

SITE = Path(__file__).resolve().parent.parent
SAMPLES = SITE / "samples"
OUT = SAMPLES / "out"

KEYWORDS = {
    # crates/mizan-syntax/src/lexer.rs KEYWORDS
    "module", "import", "pub", "fn", "let", "var", "if", "else", "match", "while", "for", "in",
    "loop", "break", "continue", "return", "record", "enum", "type", "trait", "impl", "law",
    "requires", "ensures", "invariant", "decreases", "test", "actor", "on", "scope", "with",
    "and", "or", "not", "inout", "assert", "forall", "exists", "distinct", "range", "where",
    "select",
    # contextual words (editors/vscode grammar and the docs)
    "after", "closed", "from", "ghost", "lemma", "macro", "quote", "resource", "sink", "drop",
    "channel", "as", "dyn", "const", "foreign",
}
CONSTANTS = {"true", "false", "self", "result", "none"}

IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
NUMBER = re.compile(r"0[xX][0-9A-Fa-f][0-9A-Fa-f_]*|0[bB][01][01_]*|0[oO][0-7][0-7_]*|[0-9][0-9_]*(?:\.[0-9][0-9_]*)?(?:[eE][+-]?[0-9]+)?")
OPERATOR = re.compile(r"\|>|=>|->|\.\.=|\.\.<|\.\.|[-+*]%|[-+*]\|(?!>)|==|!=|<=|>=|\+=|-=|\*=|[-+*/%<>=|?]")


def span(cls, text):
    return f'<span class="{cls}">{html.escape(text, quote=False)}</span>'


class Mizan:
    """A small highlighter for Mizan source: one pass, no parsing."""

    def __init__(self, src):
        self.s = src
        self.i = 0
        self.out = []
        self.prev_word = ""

    def run(self):
        self.code(stop_at_brace=False)
        return "".join(self.out)

    def emit(self, text, cls=None):
        self.out.append(span(cls, text) if cls else html.escape(text, quote=False))

    def code(self, stop_at_brace):
        """Highlight code; inside an interpolation, stop at the `}` that closes it."""
        depth = 0
        s = self.s
        while self.i < len(s):
            c = s[self.i]
            if s.startswith("//", self.i):
                end = s.find("\n", self.i)
                end = len(s) if end < 0 else end
                self.emit(s[self.i:end], "c-com")
                self.i = end
            elif c == '"':
                self.string()
            elif s.startswith('r"', self.i):
                quotes = '"""' if s.startswith('r"""', self.i) else '"'
                end = s.find(quotes, self.i + 1 + len(quotes))
                end = len(s) if end < 0 else end + len(quotes)
                self.emit(s[self.i:end], "c-str")
                self.i = end
            elif c == "{":
                depth += 1
                self.emit(c)
                self.i += 1
            elif c == "}":
                if stop_at_brace and depth == 0:
                    return
                depth -= 1
                self.emit(c)
                self.i += 1
            elif c in "@$":
                m = IDENT.match(s, self.i + 1)
                if m:
                    self.emit(c + m.group(0), "c-at")
                    self.i = m.end()
                else:
                    self.emit(c)
                    self.i += 1
            elif c.isdigit():
                m = NUMBER.match(s, self.i)
                self.emit(m.group(0), "c-num")
                self.i = m.end()
            elif c.isalpha() or c == "_":
                self.word()
            else:
                m = OPERATOR.match(s, self.i)
                if m:
                    self.emit(m.group(0), "c-op")
                    self.i = m.end()
                else:
                    self.emit(c)
                    self.i += 1

    def word(self):
        s = self.s
        m = IDENT.match(s, self.i)
        w = m.group(0)
        end = m.end()
        nxt = s[end] if end < len(s) else ""
        after_dot = self.i > 0 and s[self.i - 1] == "."
        if after_dot:
            # A field or method: `Meters.from(x)` is a call, not the keyword `from`.
            self.emit(w, "c-fn" if nxt == "(" else None)
        elif nxt == "!" and not s.startswith("!=", end):
            self.emit(w + "!", "c-at")
            end += 1
        elif w in KEYWORDS:
            self.emit(w, "c-kw")
        elif w in CONSTANTS:
            self.emit(w, "c-con")
        elif w[0].isupper():
            self.emit(w, "c-ty")
        elif self.prev_word in ("fn", "on", "law", "lemma") or nxt == "(":
            self.emit(w, "c-fn")
        else:
            self.emit(w)
        self.prev_word = w
        self.i = end

    def string(self):
        s = self.s
        quotes = '"""' if s.startswith('"""', self.i) else '"'
        self.i += len(quotes)
        buf = quotes
        while self.i < len(s):
            c = s[self.i]
            if c == "\\" and self.i + 1 < len(s):
                if buf:
                    self.emit(buf, "c-str")
                    buf = ""
                self.emit(s[self.i:self.i + 2], "c-esc")
                self.i += 2
            elif s.startswith("${", self.i):
                if buf:
                    self.emit(buf, "c-str")
                    buf = ""
                self.emit("${", "c-int")
                self.i += 2
                self.code(stop_at_brace=True)
                if self.i < len(s):
                    self.emit("}", "c-int")
                    self.i += 1
            elif s.startswith(quotes, self.i):
                buf += quotes
                self.i += len(quotes)
                break
            else:
                buf += c
                self.i += 1
        if buf:
            self.emit(buf, "c-str")


def highlight_toml(src):
    out = []
    for line in src.split("\n"):
        stripped = line.strip()
        if stripped.startswith("#"):
            out.append(span("c-com", line))
        elif stripped.startswith("["):
            out.append(span("c-ty", line))
        elif "=" in line:
            key, rest = line.split("=", 1)
            parts = re.split(r'("(?:[^"\\]|\\.)*")', rest)
            body = "".join(span("c-str", p) if p.startswith('"') else html.escape(p, quote=False)
                           for p in parts)
            out.append(span("c-kw", key) + "=" + body)
        else:
            out.append(html.escape(line, quote=False))
    return "\n".join(out)


def esc(text):
    return html.escape(text, quote=False)


def highlight_output(text):
    out = []
    for line in text.split("\n"):
        e = esc(line)
        m = re.match(r"^((?:error|warning)\[[A-Z0-9]+\]:)(.*)$", line)
        if m:
            cls = "t-err" if line.startswith("error") else "t-warn"
            e = span(cls, m.group(1)) + esc(m.group(2))
        elif line.startswith("panic:"):
            e = span("t-err", "panic:") + esc(line[len("panic:"):])
        elif re.match(r"^\s*-->", line):
            e = span("t-loc", line)
        elif re.match(r"^\s*=\s", line):
            e = span("t-note", line)
        elif re.match(r"^\s*\d*\s*\|", line):
            m = re.match(r"^(\s*\d*\s*\|)(.*)$", line)
            rest = m.group(2)
            if re.fullmatch(r"\s*\^+\s*", rest):
                e = span("t-gut", m.group(1)) + span("t-err", rest)
            else:
                e = span("t-gut", m.group(1)) + esc(rest)
        elif re.search(r"\.\.\. ok\b", line):
            head, _, tail = line.rpartition("... ok")
            e = esc(head) + span("t-ok", "... ok") + esc(tail)
        elif "FAILED" in line:
            head, _, tail = line.partition("FAILED")
            e = esc(head) + span("t-err", "FAILED") + esc(tail)
        elif re.search(r"\d+ obligations, ", line):
            ok = ", 0 failed, 0 unknown" in line
            e = span("t-ok" if ok else "t-err", line)
        elif re.match(r"^\d+ passed, \d+ failed", line):
            e = span("t-ok" if ", 0 failed" in line else "t-err", line)
        out.append(e)
    return "\n".join(out)


def read_manifest():
    first = {}
    for line in (SAMPLES / "manifest.txt").read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        ident, _directory, _exit, cmd = line.split(None, 3)
        if ident not in first:
            first[ident] = cmd.split()
    return first


def shown_command(args):
    """The command line as a reader would type it."""
    if args[0] == "@stdin":
        return "mizan " + " ".join(args[2:]) + " < " + args[1]
    if args[0] == "@new":
        return "mizan new " + args[1]
    if args[0] == "@native":
        raise ValueError("a @native line cannot be the first line of an id")
    # check_samples.sh runs proofs with --no-cache so that the output does not depend on an
    # earlier run; a first run prints the same without it.
    return "mizan " + " ".join(a for a in args if a != "--no-cache")


def select_lines(text, rng, what):
    if not rng:
        return text
    m = re.fullmatch(r"L(\d+)-L(\d+)", rng)
    if not m:
        raise ValueError(f"bad line range #{rng} in {what}")
    lo, hi = int(m.group(1)), int(m.group(2))
    lines = text.split("\n")
    if not (1 <= lo <= hi <= len(lines)):
        raise ValueError(f"line range #{rng} is outside {what} ({len(lines)} lines)")
    return "\n".join(lines[lo - 1:hi])


def render_code(spec):
    name, _, rng = spec.partition("#")
    path = SAMPLES / name
    if not path.is_file():
        raise ValueError(f"no sample {path}")
    src = path.read_text()
    if src.endswith("\n"):
        src = src[:-1]
    src = select_lines(src, rng, name)
    if name.endswith(".toml"):
        body, lang = highlight_toml(src), "toml"
    else:
        body, lang = Mizan(src).run(), "mizan"
    return f'<pre class="code" data-lang="{lang}" tabindex="0"><code>{body}</code></pre>'


def render_out(spec, manifest):
    words = spec.split()
    ident, _, rng = words[0].partition("#")
    flags = set(words[1:])
    if ident not in manifest:
        raise ValueError(f"no manifest line for output {ident}")
    path = OUT / f"{ident}.out"
    if not path.is_file():
        raise ValueError(f"no expected output {path}")
    text = path.read_text()
    if text.endswith("\n"):
        text = text[:-1]
    text = select_lines(text, rng, path.name)
    body = highlight_output(text)
    if "noprompt" not in flags:
        cmd = esc(shown_command(manifest[ident]))
        prompt = f'<span class="t-prompt" aria-hidden="true">$ </span><span class="t-cmd">{cmd}</span>'
        body = prompt + ("\n" + body if body else "")
    return f'<pre class="term" tabindex="0"><code>{body}</code></pre>'


MARKER = re.compile(r"<!-- (code|out):([^>]*?) -->(.*?)<!-- /\1 -->", re.S)


def render_page(text, manifest, page):
    def repl(m):
        kind, spec = m.group(1), m.group(2).strip()
        try:
            inner = render_code(spec) if kind == "code" else render_out(spec, manifest)
        except ValueError as e:
            raise SystemExit(f"{page}: {e}")
        return f"<!-- {kind}:{spec} -->{inner}<!-- /{kind} -->"

    return MARKER.sub(repl, text)


def main():
    check = "--check" in sys.argv[1:]
    manifest = read_manifest()
    stale = []
    for page in sorted(SITE.glob("*.html")):
        old = page.read_text()
        new = render_page(old, manifest, page.name)
        if new != old:
            stale.append(page.name)
            if not check:
                page.write_text(new)
    if check and stale:
        print("not up to date: " + ", ".join(stale), file=sys.stderr)
        return 1
    if not check:
        print(f"updated {len(stale)} page(s)" + (": " + ", ".join(stale) if stale else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
