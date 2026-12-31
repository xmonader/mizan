//! `embed_text!("path")` and `embed_bytes!("path")`: which files of a project may be put into
//! a program, and which ones the sources of a package name.

use mizan_syntax::lexer::{self, StrPart, Tok, Token};
use std::path::{Component, Path};

/// The built-in macros, with whether the file is taken as text.
pub const MACROS: [(&str, bool); 2] = [("embed_text", true), ("embed_bytes", false)];

/// The largest file that can be embedded.
pub const LIMIT: u64 = 16 << 20;

/// Whether `path` may name an embedded file: relative, with `/`, inside the project, and nothing
/// hidden (`.env`, `.git`).
pub fn allowed(path: &str) -> bool {
    !path.is_empty() && !path.contains(['\\', ':', '\0']) && path.split('/').all(|c| !c.is_empty() && !c.starts_with('.'))
}

fn hidden(path: &Path) -> bool {
    path.components().any(|c| !matches!(c, Component::Normal(n) if !n.to_string_lossy().starts_with('.')))
}

/// The contents of the file `path` of the project in `root`. Symbolic links are followed only to
/// files that are inside the project too.
pub fn read(root: &Path, path: &str) -> Result<Vec<u8>, String> {
    if !allowed(path) {
        return Err(format!("`{path}` must be a relative path inside the project, written with `/`, without `..` and hidden files"));
    }
    let root = if root.as_os_str().is_empty() { Path::new(".") } else { root };
    let missing = |_| format!("there is no file `{path}` in the project");
    let full = root.join(path).canonicalize().map_err(missing)?;
    let base = root.canonicalize().map_err(missing)?;
    match full.strip_prefix(&base) {
        Ok(rel) if !hidden(rel) => {}
        _ => return Err(format!("`{path}` is a link that leads outside the project or to a hidden file")),
    }
    let meta = full.metadata().map_err(missing)?;
    if !meta.is_file() {
        return Err(format!("`{path}` is not a file"));
    }
    if meta.len() > LIMIT {
        return Err(format!("`{path}` is larger than the {} MiB that can be embedded", LIMIT >> 20));
    }
    std::fs::read(&full).map_err(|e| format!("cannot read `{path}`: {e}"))
}

fn scan(tokens: &[Token], out: &mut Vec<String>) {
    for (i, t) in tokens.iter().enumerate() {
        match &t.tok {
            Tok::Str(parts) => {
                for p in parts {
                    if let StrPart::Expr(inner) = p {
                        scan(inner, out);
                    }
                }
            }
            Tok::Ident(name) if MACROS.iter().any(|(m, _)| m == name) => {
                let rest: Vec<&Tok> = tokens[i + 1..].iter().map(|t| &t.tok).filter(|t| **t != Tok::Newline).take(3).collect();
                if let [Tok::Bang, Tok::LParen, Tok::Str(parts)] = rest.as_slice() {
                    if let [StrPart::Lit(path)] = parts.as_slice() {
                        out.push(path.clone());
                    }
                }
            }
            _ => {}
        }
    }
}

/// The paths that `source` embeds, as written.
pub fn named(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    scan(&lexer::lex(0, source).0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_inside_the_project_are_read() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(read(root, "src/embed.rs").is_ok());
        for path in ["", "/etc/hostname", "src/../Cargo.toml", "../mizan-check/Cargo.toml", "./Cargo.toml", "src\\embed.rs", "c:/x", ".gitignore", "src", "src/none"] {
            assert!(read(root, path).is_err(), "{path}");
        }
    }

    #[test]
    fn the_paths_a_source_embeds() {
        let source = "const A: String = embed_text!(\"a.txt\")\n// embed_text!(\"no\")\nfn f() -> String = \"${embed_bytes!(\"b/c.bin\")} embed_text!(x)\"\n";
        assert_eq!(named(source), ["a.txt", "b/c.bin"]);
    }

    #[test]
    fn a_package_holds_what_it_embeds() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/projects/24_embed/theme");
        assert_eq!(crate::pkg::package_files(&dir), ["assets/site.css", "mizan.toml", "src/style.mz"]);
        let archive = crate::registry::pack_dir(&dir).unwrap();
        assert_eq!(crate::registry::read_archive(&archive).unwrap().len(), 3);
        let mut more = archive.clone();
        more.extend_from_slice(b"zz.txt\n1\nx\n");
        assert!(crate::registry::read_archive(&more).unwrap_err().contains("unexpected path"));
    }
}
