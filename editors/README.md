# Editor setup

`mizan lsp` is a language server (LSP 3.17 over stdin/stdout). Put the `mizan` binary on your `PATH`
(`cargo install --path crates/mizan-cli`, or copy `target/release/mizan`). Every editor below starts it as
`mizan lsp` for files ending in `.mz`; a project is found by its `mizan.toml`, and a file outside a project is
analyzed on its own.

What the server does is listed in the main [README](../README.md#language-server-mizan-lsp). The server is
tested by `cargo test` (scripted JSON-RPC sessions and the real binary over pipes). The editor configurations
below follow each editor's documented format but were not run in an editor here, since none was available.

## Neovim

Neovim 0.11 and later, with the built-in client (`init.lua`):

```lua
vim.filetype.add({ extension = { mz = "mizan" } })

vim.lsp.config("mizan", {
  cmd = { "mizan", "lsp" },
  filetypes = { "mizan" },
  root_markers = { "mizan.toml", ".git" },
})
vim.lsp.enable("mizan")

-- Comments for `gc`, and format on save.
vim.api.nvim_create_autocmd("FileType", {
  pattern = "mizan",
  callback = function() vim.bo.commentstring = "// %s" end,
})
vim.api.nvim_create_autocmd("BufWritePre", {
  pattern = "*.mz",
  callback = function() vim.lsp.buf.format({ async = false }) end,
})
```

Older Neovim with [nvim-lspconfig](https://github.com/neovim/nvim-lspconfig), as a custom server:

```lua
vim.filetype.add({ extension = { mz = "mizan" } })

local lspconfig = require("lspconfig")
local configs = require("lspconfig.configs")
if not configs.mizan then
  configs.mizan = {
    default_config = {
      cmd = { "mizan", "lsp" },
      filetypes = { "mizan" },
      root_dir = lspconfig.util.root_pattern("mizan.toml", ".git"),
      single_file_support = true,
    },
  }
end
lspconfig.mizan.setup({})
```

## Helix

`~/.config/helix/languages.toml` (or `.helix/languages.toml` in a project):

```toml
[language-server.mizan]
command = "mizan"
args = ["lsp"]

[[language]]
name = "mizan"
scope = "source.mizan"
file-types = ["mz"]
roots = ["mizan.toml"]
comment-token = "//"
indent = { tab-width = 2, unit = "  " }
language-servers = ["mizan"]
auto-format = true
```

Helix highlights with tree-sitter grammars; there is no Mizan grammar yet, so files are not highlighted, while
diagnostics, hover, go to definition, references, symbols, completion, formatting and rename work.

## Emacs (eglot)

Emacs 29 and later ship eglot. In `init.el`:

```elisp
(defvar mizan-mode-syntax-table
  (let ((st (make-syntax-table)))
    (modify-syntax-entry ?/ ". 12" st)
    (modify-syntax-entry ?\n ">" st)
    (modify-syntax-entry ?_ "_" st)
    (modify-syntax-entry ?\" "\"" st)
    st))

(defvar mizan-font-lock-keywords
  `((,(regexp-opt '("module" "import" "pub" "fn" "let" "var" "if" "else" "match" "while" "for" "in"
                    "loop" "break" "continue" "return" "record" "enum" "type" "trait" "impl" "law"
                    "requires" "ensures" "invariant" "decreases" "test" "actor" "on" "scope" "with"
                    "and" "or" "not" "inout" "sink" "resource" "drop" "assert" "forall" "exists" "distinct" "range" "where"
                    "select" "ghost" "lemma" "channel" "after" "closed")
                  'symbols)
     . font-lock-keyword-face)
    ("@\\(total\\|proved\\)\\_>" . font-lock-preprocessor-face)
    ("\\_<\\(true\\|false\\)\\_>" . font-lock-constant-face)
    ("\\_<[A-Z][A-Za-z0-9_]*\\_>" . font-lock-type-face)))

(define-derived-mode mizan-mode prog-mode "Mizan"
  "Major mode for Mizan."
  :syntax-table mizan-mode-syntax-table
  (setq-local comment-start "// ")
  (setq-local comment-start-skip "//+\\s-*")
  (setq-local indent-tabs-mode nil)
  (setq-local tab-width 2)
  (setq-local font-lock-defaults '(mizan-font-lock-keywords)))

(add-to-list 'auto-mode-alist '("\\.mz\\'" . mizan-mode))

(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs '(mizan-mode "mizan" "lsp")))
(add-hook 'mizan-mode-hook #'eglot-ensure)
```

eglot finds the project root through `project.el` (a version-control root); the server finds the Mizan
project itself from `mizan.toml`, so either works.

## VS Code

[vscode/](vscode) is a minimal extension: the `mizan` language for `.mz` files, brackets and comments, a
TextMate grammar (keywords, `@total`/`@proved`, strings with `${}` interpolation, comments, numbers, types) and
a client that starts `mizan lsp` through `vscode-languageclient`. To use it from a checkout:

```
cd editors/vscode
npm install
npx @vscode/vsce package     # produces mizan-0.1.0.vsix
code --install-extension mizan-0.1.0.vsix
```

or open `editors/vscode` in VS Code and press F5 to run it in an Extension Development Host. The setting
`mizan.server.path` chooses the `mizan` binary (default: `mizan` from `PATH`). This client has not been run in
VS Code here (no editor was available); the server it starts is the tested one.

### Debugging

The extension registers a debugger of type `mizan` whose adapter is `mizan dap` (the Debug Adapter Protocol
over stdin/stdout, [docs/tooling.md](../docs/tooling.md#the-debugger)). Press F5 in a `.mz` file to debug it
without a `launch.json`, or add one:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "type": "mizan",
      "request": "launch",
      "name": "Debug the current file",
      "program": "${file}",
      "args": [],
      "cwd": "${workspaceFolder}",
      "stopOnEntry": false
    }
  ]
}
```

`program` is a `.mz` file or a project directory. Breakpoints in the gutter, function breakpoints, step
over/into/out, pause, the call stack, locals (records, lists, maps and tuples expand) and hovers and watches on
variable paths (`acc.items[0]`, `m["k"]`, `xs.len()`) work; conditional breakpoints, setting values and
"run to cursor" do not. The adapter is tested by `cargo test` with scripted sessions
(`crates/mizan-cli/tests/tooling.rs`); the extension's debug wiring has not been run in VS Code here.

Other editors with a DAP client (Neovim's nvim-dap, Emacs dape, Helix) can start `mizan dap` the same way,
with a launch request whose arguments are `program`, `args`, `cwd` and `stopOnEntry`.
