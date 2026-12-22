# The Mizan website

A static site: plain HTML, one stylesheet, one small script for copy buttons. No build step, no
external fonts, scripts or trackers. Every link is relative, so it works from a subpath such as
`https://xmonader.github.io/mizan/`.

```
index.html          home: what Mizan brings, verification, concurrency, comparison, toolchain, status
tour.html           a guided tour of the language
start.html          building from source, commands, editors, REPL, packages
proof.html          the Lean 4 proof of Mizan Core
assets/             style.css, site.js, favicon.svg
samples/            every program the pages show, with its expected output in samples/out/
tools/              highlight.py, check_samples.sh, check_site.py
.nojekyll           tells GitHub Pages to serve the files as they are
```

## Preview locally

From the repository root:

```sh
python3 -m http.server -d site
```

and open http://localhost:8000/. The pages also work opened straight from disk.

## The samples are real

Every code block and every output on the site comes from `samples/`. The pages hold marker
comments, and `tools/highlight.py` fills the blocks between them with highlighted source and
output:

```html
<!-- code:hero.mz --> ... <!-- /code -->            the whole file
<!-- code:values.mz#L10-L13 --> ... <!-- /code -->  an exact excerpt
<!-- out:hero.run --> ... <!-- /out -->             the command and its output
```

`samples/manifest.txt` lists each output with the command that produces it and its exit status.
`tools/check_samples.sh` runs them all with the real `mizan`, including `mizan prove` (needs Z3)
and, where listed, native builds with the C and LLVM backends and wasm32-wasi under `wasmtime`.
It fails on any difference, on a sample that is not formatted with `mizan fmt`, or on a page that
does not embed the current samples.

```sh
cargo build --release
site/tools/check_samples.sh             # must pass before publishing
python3 site/tools/check_site.py        # HTML structure, internal links and anchors
```

To change a sample: edit `samples/<name>.mz`, run `site/tools/check_samples.sh --update` to record
the new output, review the diff of `samples/out/`, then run `python3 site/tools/highlight.py` to
refresh the pages. A missing C compiler, LLVM or wasmtime makes the checker skip those builds;
`STRICT=1` makes that a failure.

## Publish on GitHub Pages

1. Push the contents of `site/` (not the directory itself) to the root of a `gh-pages` branch,
   including `.nojekyll`. For example, from the repository root:

   ```sh
   git subtree split --prefix site -b gh-pages
   git push origin gh-pages
   ```

2. On GitHub: **Settings > Pages > Build and deployment > Source: Deploy from a branch**, then pick
   the branch `gh-pages` and the folder `/ (root)`, and save.

3. The site appears at `https://<owner>.github.io/<repository>/` after a minute or two.

GitHub Pages on a private repository needs a paid GitHub plan (Pro, Team or Enterprise), and the
published site is public even when the repository is private (only GitHub Enterprise Cloud
organizations can restrict who sees a Pages site).

The `samples/` and `tools/` directories are published too. They are small, and they let a reader
see exactly how each output on the site was produced.
