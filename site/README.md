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
api/                the library pages, made by `mizan doc` in the Pages workflow (not committed)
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

The library pages are not committed. Make them before previewing or checking links:

```sh
mizan doc --std pkg/*/ -o site/api --home ../index.html
```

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

There are two ways. Pick one in **Settings > Pages > Build and deployment > Source**.

### With GitHub Actions (recommended)

`.github/workflows/pages.yml` uploads `site/` as the Pages artifact and deploys it on every push to
`main` that changes `site/` (or when run by hand from the Actions tab). Set **Source: GitHub
Actions** once; no `gh-pages` branch is needed, and an existing one can be deleted after the first
deployment. The workflow publishes exactly what is committed under `site/`, so run the checks in
"The samples are real" before pushing; the CI workflow's `site checks` job runs them too.

### From the `gh-pages` branch

1. Push the contents of `site/` (not the directory itself) to the root of a `gh-pages` branch,
   including `.nojekyll`. For example, from the repository root:

   ```sh
   git subtree split --prefix site -b gh-pages
   git push origin gh-pages
   ```

2. On GitHub: **Settings > Pages > Build and deployment > Source: Deploy from a branch**, then pick
   the branch `gh-pages` and the folder `/ (root)`, and save. The branch has to be pushed again
   after every change to `site/`.

3. The site appears at `https://<owner>.github.io/<repository>/` after a minute or two; for this
   repository that is https://xmonader.github.io/mizan/.

The `samples/` and `tools/` directories are published too. They are small, and they let a reader
see exactly how each output on the site was produced.
