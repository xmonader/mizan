#!/usr/bin/env python3
"""Static checks for the site: well-formed HTML, working internal links, no external assets.

    python3 site/tools/check_site.py

For every page in site/: tags are balanced, ids are unique, there is one <h1> and headings
do not skip a level, every internal link and #anchor resolves to a file and an id, links and
assets are relative (so the site works from a subpath such as /mizan/), scripts, stylesheets
and images come from the site itself, and images have alt text. Exits 1 on any problem.
"""

import posixpath
import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urlsplit, unquote

SITE = Path(__file__).resolve().parent.parent
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
        "track", "wbr"}


class Page(HTMLParser):
    def __init__(self, name):
        super().__init__(convert_charrefs=True)
        self.name = name
        self.stack = []
        self.errors = []
        self.ids = {}
        self.links = []  # (attr, value, line)
        self.headings = []  # (level, line)
        self.lang = None
        self.title = False

    def error(self, msg):
        self.errors.append(f"{self.name}:{self.getpos()[0]}: {msg}")

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        line = self.getpos()[0]
        if tag == "html":
            self.lang = a.get("lang")
        if tag == "title":
            self.title = True
        if "id" in a:
            if a["id"] in self.ids:
                self.error(f"duplicate id {a['id']!r} (first on line {self.ids[a['id']]})")
            self.ids[a["id"]] = line
        for attr in ("href", "src"):
            if attr in a:
                self.links.append((tag, attr, a[attr], line))
        if tag == "img" and not a.get("alt"):
            self.error("<img> without alt text")
        if len(tag) == 2 and tag[0] == "h" and tag[1].isdigit():
            self.headings.append((int(tag[1]), line))
        if tag not in VOID:
            self.stack.append((tag, line))

    def handle_startendtag(self, tag, attrs):
        # <path ... /> inside inline SVG
        self.handle_starttag(tag, attrs)
        if tag not in VOID:
            self.stack.pop()

    def handle_endtag(self, tag):
        if tag in VOID:
            self.error(f"end tag for void element </{tag}>")
            return
        if not self.stack:
            self.error(f"</{tag}> with nothing open")
            return
        open_tag, line = self.stack[-1]
        if open_tag != tag:
            self.error(f"</{tag}> closes <{open_tag}> opened on line {line}")
            # Recover: pop to the matching tag if there is one.
            for i in range(len(self.stack) - 1, -1, -1):
                if self.stack[i][0] == tag:
                    del self.stack[i:]
                    break
            return
        self.stack.pop()


def check():
    problems = []
    pages = {}
    # The library pages (site/api) are generated; they are checked when they are there.
    for path in sorted([*SITE.glob("*.html"), *SITE.glob("api/*.html")]):
        p = Page(path.relative_to(SITE).as_posix())
        p.feed(path.read_text())
        p.close()
        for tag, line in p.stack:
            p.errors.append(f"{p.name}:{line}: <{tag}> is never closed")
        if p.lang is None:
            p.errors.append(f"{p.name}: <html> has no lang")
        if not p.title:
            p.errors.append(f"{p.name}: no <title>")
        h1 = [h for h in p.headings if h[0] == 1]
        if len(h1) != 1:
            p.errors.append(f"{p.name}: {len(h1)} <h1> elements, expected 1")
        prev = 0
        for level, line in p.headings:
            if level > prev + 1:
                p.errors.append(f"{p.name}:{line}: <h{level}> after <h{prev}> skips a level")
            prev = level
        pages[p.name] = p
        problems += p.errors

    checked = 0
    for name, p in pages.items():
        for tag, attr, value, line in p.links:
            where = f"{name}:{line}"
            u = urlsplit(value)
            if u.scheme in ("http", "https"):
                if tag in ("script", "link", "img", "source", "iframe"):
                    problems.append(f"{where}: external asset {value}")
                continue
            if u.scheme in ("mailto",):
                continue
            if u.scheme:
                problems.append(f"{where}: unexpected link scheme in {value}")
                continue
            if value.startswith("/"):
                problems.append(f"{where}: absolute path {value} breaks under a subpath; use a relative link")
                continue
            # A link is relative to the folder of its page.
            target = name if not u.path else posixpath.normpath(posixpath.join(posixpath.dirname(name), unquote(u.path)))
            tpath = SITE / target
            if not tpath.is_file():
                problems.append(f"{where}: {value} points to a missing file")
                continue
            if u.fragment:
                if target not in pages:
                    problems.append(f"{where}: {value} has an anchor into a non-HTML file")
                elif u.fragment not in pages[target].ids:
                    problems.append(f"{where}: {value}: no id {u.fragment!r} in {target}")
            checked += 1

    for p in problems:
        print(p)
    print(f"{len(pages)} pages, {checked} internal links checked, {len(problems)} problem(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(check())
