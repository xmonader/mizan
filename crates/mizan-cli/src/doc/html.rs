//! The HTML pages of `mizan doc`: one per module, an index, and a search that works from
//! `file://`. Everything taken from the sources is escaped; nothing is loaded from elsewhere.
use super::model::{Code, Decl, Docs, Kind, ModuleDoc, Target};
use std::collections::BTreeMap;

const STYLE: &str = include_str!("../../../../site/assets/style.css");
const DOC_STYLE: &str = include_str!("doc.css");
const SEARCH: &str = include_str!("search.js");

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// The file of a module's page. Module names are identifiers and dots.
fn page(module: &str) -> String {
    let safe: String = module.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' }).collect();
    // `index.html` is the list of modules.
    if safe == "index" { "index_.html".into() } else { format!("{safe}.html") }
}

fn href(t: &Target) -> String {
    if t.anchor.is_empty() {
        page(&t.module)
    } else {
        format!("{}#{}", page(&t.module), esc(&t.anchor))
    }
}

fn code(c: &Code) -> String {
    c.iter()
        .map(|p| match &p.link {
            Some(t) => format!("<a href=\"{}\">{}</a>", href(t), esc(&p.text)),
            None => esc(&p.text),
        })
        .collect()
}

/// Backquoted words of a line, linked when they name a declaration.
fn inline(line: &str, m: &ModuleDoc, docs: &Docs) -> String {
    let parts: Vec<&str> = line.split('`').collect();
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i % 2 == 0 {
            out.push_str(&esc(p));
        } else if i + 1 == parts.len() {
            // An unmatched backquote is an ordinary character.
            out.push('`');
            out.push_str(&esc(p));
        } else {
            match m.resolve(p, &docs.anchors) {
                Some(t) => out.push_str(&format!("<a href=\"{}\"><code>{}</code></a>", href(&t), esc(p))),
                None => out.push_str(&format!("<code>{}</code>", esc(p))),
            }
        }
    }
    out
}

/// A doc comment: paragraphs, `- ` lists, fenced samples and indented blocks.
fn prose(doc: &str, m: &ModuleDoc, docs: &Docs) -> String {
    #[derive(PartialEq)]
    enum Block {
        None,
        Para,
        List,
        Indented,
    }
    fn close(out: &mut String, b: &mut Block) {
        out.push_str(match b {
            Block::None => "",
            Block::Para => "</p>\n",
            Block::List => "</li></ul>\n",
            Block::Indented => "</code></pre>\n",
        });
        *b = Block::None;
    }
    let mut out = String::new();
    let mut block = Block::None;
    let mut lines = doc.lines();
    while let Some(l) = lines.next() {
        let t = l.trim_start();
        if t.starts_with("```") {
            close(&mut out, &mut block);
            out.push_str("<pre class=\"code\" tabindex=\"0\"><code>");
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                out.push_str(&esc(l));
                out.push('\n');
            }
            out.push_str("</code></pre>\n");
        } else if t.is_empty() {
            close(&mut out, &mut block);
        } else if let Some(item) = t.strip_prefix("- ") {
            if block == Block::List {
                out.push_str("</li><li>");
            } else {
                close(&mut out, &mut block);
                out.push_str("<ul><li>");
                block = Block::List;
            }
            out.push_str(&inline(item, m, docs));
        } else if l.starts_with("    ") && matches!(block, Block::None | Block::Indented) {
            if block == Block::None {
                out.push_str("<pre class=\"code\" tabindex=\"0\"><code>");
                block = Block::Indented;
            }
            out.push_str(&esc(&l[4..]));
            out.push('\n');
        } else {
            match block {
                Block::Para | Block::List => out.push('\n'),
                _ => {
                    close(&mut out, &mut block);
                    out.push_str("<p>");
                    block = Block::Para;
                }
            }
            out.push_str(&inline(t, m, docs));
        }
    }
    close(&mut out, &mut block);
    out
}

/// The first sentence of a doc comment, for lists and the search.
pub fn summary(doc: &str) -> String {
    let para: Vec<&str> = doc.lines().take_while(|l| !l.trim().is_empty() && !l.trim_start().starts_with("```")).map(str::trim).collect();
    let text = para.join(" ");
    match text.find(". ") {
        Some(i) => text[..=i].to_string(),
        None => text,
    }
}

fn contracts(out: &mut String, d: &Decl) {
    let mut rows = Vec::new();
    rows.extend(d.requires.iter().map(|c| ("requires", c)));
    rows.extend(d.ensures.iter().map(|c| ("ensures", c)));
    rows.extend(d.decreases.iter().map(|c| ("decreases", c)));
    rows.extend(d.invariants.iter().map(|c| ("invariant", c)));
    if !rows.is_empty() {
        out.push_str("<pre class=\"code contracts\"><code>");
        for (w, c) in rows {
            out.push_str(&format!("<span class=\"c-kw\">{w}</span> {}\n", code(c)));
        }
        out.push_str("</code></pre>\n");
    }
    if !d.needs.is_empty() {
        let needs: Vec<String> = d
            .needs
            .iter()
            .map(|(c, via)| match via {
                Some(v) => format!("<code>{}</code> (held by <code>{}</code>)", esc(c), esc(v)),
                None => format!("<code>{}</code>", esc(c)),
            })
            .collect();
        out.push_str(&format!("<p class=\"needs\">Capabilities needed: {}</p>\n", needs.join(", ")));
    }
}

fn declaration(out: &mut String, d: &Decl, level: u8, m: &ModuleDoc, docs: &Docs) {
    let anchor = esc(&d.anchor);
    let title = if d.kind == Kind::Impl { d.name.clone() } else { format!("{} {}", d.kind.word(), d.name) };
    let title = if d.kind == Kind::Impl && !d.name.starts_with("impl ") { format!("impl {}", d.name) } else { title };
    out.push_str(&format!("<section class=\"decl\" id=\"{anchor}\">\n<h{level}>{}<a class=\"anchor\" href=\"#{anchor}\" aria-label=\"Link to {}\">#</a></h{level}>\n", esc(&title), esc(&d.name)));
    out.push_str(&format!("<pre class=\"code sig\" tabindex=\"0\"><code>{}</code></pre>\n", code(&d.code)));
    contracts(out, d);
    out.push_str(&prose(&d.doc, m, docs));
    if !d.members.is_empty() || d.hidden_fields {
        out.push_str("<dl class=\"members\">\n");
        for mm in &d.members {
            out.push_str(&format!("<dt id=\"{}\"><code>{}</code></dt>\n<dd>{}</dd>\n", esc(&mm.anchor), code(&mm.code), prose(&mm.doc, m, docs)));
        }
        out.push_str("</dl>\n");
        if d.hidden_fields {
            out.push_str("<p class=\"needs\">It has private fields too.</p>\n");
        }
    }
    for method in &d.methods {
        declaration(out, method, (level + 1).min(4), m, docs);
    }
    if !d.implemented.is_empty() {
        out.push_str("<p class=\"impls\">Implementations: ");
        let list: Vec<String> = d.implemented.iter().map(|(t, to)| format!("<a href=\"{}\"><code>{}</code></a>", href(to), esc(t))).collect();
        out.push_str(&list.join(", "));
        out.push_str("</p>\n");
    }
    out.push_str("</section>\n");
}

fn frame(title: &str, home: Option<&str>, side: &str, body: &str) -> String {
    let home = home.map(|h| format!("<li><a href=\"{}\">Mizan</a></li>", esc(h))).unwrap_or_default();
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>{title}</title>\n<link rel=\"stylesheet\" href=\"assets/style.css\">\n</head>\n<body>\n<a class=\"skip\" href=\"#main\">Skip to content</a>\n\
<header class=\"site-header\">\n<div class=\"wrap\">\n<a class=\"brand\" href=\"index.html\"><span>Documentation</span></a>\n\
<div class=\"search\" role=\"search\"><input type=\"search\" id=\"q\" placeholder=\"Search (press /)\" aria-label=\"Search the documentation\" autocomplete=\"off\"><ul id=\"hits\" hidden></ul></div>\n\
<nav class=\"site-nav\" aria-label=\"Main\"><ul>{home}<li><a href=\"index.html\">Modules</a></li></ul></nav>\n</div>\n</header>\n\
<div class=\"wrap doc\">\n<nav class=\"toc\" aria-label=\"On this page\">\n{side}</nav>\n<main id=\"main\"><article>\n{body}</article></main>\n</div>\n\
<script src=\"assets/search-index.js\"></script>\n<script src=\"assets/search.js\"></script>\n</body>\n</html>\n",
        title = esc(title)
    )
}

fn module_page(m: &ModuleDoc, home: Option<&str>, docs: &Docs) -> String {
    let mut body = format!("<p class=\"eyebrow\">module of {}</p>\n<h1>{}</h1>\n", esc(&m.package), esc(&m.name));
    let builtin = m.package == super::builtins::PACKAGE;
    if !builtin {
        body.push_str(&format!("<pre class=\"code sig\"><code><span class=\"c-kw\">import</span> {}.{{...}}</code></pre>\n", esc(&m.name)));
    }
    body.push_str(&prose(&m.doc, m, docs));
    let groups: [(&str, &[Kind]); 4] = [("Types", &[Kind::Type, Kind::Record, Kind::Enum, Kind::Actor]), ("Traits", &[Kind::Trait]), ("Functions", &[Kind::Fn]), ("Implementations", &[Kind::Impl])];
    let mut side = String::from("<p class=\"title\">On this page</p>\n");
    for (title, kinds) in groups {
        let ds: Vec<&Decl> = m.decls.iter().filter(|d| kinds.contains(&d.kind)).collect();
        if ds.is_empty() {
            continue;
        }
        side.push_str(&format!("<p class=\"part\">{title}</p>\n<ul>\n"));
        body.push_str(&format!("<h2 class=\"group\">{title}</h2>\n"));
        for d in ds {
            side.push_str(&format!("<li><a href=\"#{}\">{}</a></li>\n", esc(&d.anchor), esc(&d.name)));
            declaration(&mut body, d, 3, m, docs);
        }
        side.push_str("</ul>\n");
    }
    if builtin {
        side.push_str("<p class=\"part\">Methods</p>\n<ul>\n");
        for x in m.decls.iter().flat_map(|d| &d.methods) {
            side.push_str(&format!("<li><a href=\"#{}\">{}</a></li>\n", esc(&x.anchor), esc(&x.name)));
        }
        side.push_str("</ul>\n");
    }
    let others: Vec<&ModuleDoc> = docs.modules.iter().filter(|o| o.package == m.package).collect();
    side.push_str(&format!("<p class=\"part\">Modules of {}</p>\n<ul>\n", esc(&m.package)));
    for o in others {
        let current = if o.name == m.name { " aria-current=\"page\"" } else { "" };
        side.push_str(&format!("<li><a href=\"{}\"{current}>{}</a></li>\n", page(&o.name), esc(&o.local)));
    }
    side.push_str("</ul>\n");
    frame(&m.name, home, &side, &body)
}

fn index_page(packages: &BTreeMap<&str, Vec<&ModuleDoc>>, about: &BTreeMap<String, String>, home: Option<&str>) -> String {
    let mut body = String::from("<h1>Modules</h1>\n");
    let mut side = String::from("<p class=\"title\">Packages</p>\n<ul>\n");
    for (p, ms) in packages {
        side.push_str(&format!("<li><a href=\"#{0}\">{0}</a></li>\n", esc(p)));
        body.push_str(&format!("<section id=\"{0}\">\n<h2>{0}</h2>\n", esc(p)));
        if let Some(a) = about.get(*p) {
            body.push_str(&format!("<p>{}</p>\n", esc(a)));
        }
        body.push_str("<dl class=\"members\">\n");
        for m in ms {
            body.push_str(&format!("<dt><a href=\"{}\"><code>{}</code></a></dt>\n<dd>{}</dd>\n", page(&m.name), esc(&m.name), esc(&summary(&m.doc)).replace('`', "")));
        }
        body.push_str("</dl>\n</section>\n");
    }
    side.push_str("</ul>\n");
    frame("Modules", home, &side, &body)
}

/// A JavaScript string literal that cannot end the script.
fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => o.push_str(&format!("\\u{:04x}", u32::from(c))),
            c if u32::from(c) < 0x20 => o.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// `[name, module, kind, address, summary]` of everything that can be searched for.
fn search_index(docs: &Docs) -> String {
    fn walk(out: &mut Vec<String>, m: &ModuleDoc, d: &Decl) {
        if d.kind != Kind::Impl {
            let name = if d.kind == Kind::Method { d.anchor.clone() } else { d.name.clone() };
            let to = Target { module: m.name.clone(), anchor: d.anchor.clone() };
            out.push(entry(&name, &m.name, d.kind.word(), &to, &d.doc));
        }
        for mm in &d.members {
            let to = Target { module: m.name.clone(), anchor: mm.anchor.clone() };
            let what = if d.kind == Kind::Enum { "variant" } else { "member" };
            out.push(entry(&mm.anchor, &m.name, what, &to, &mm.doc));
        }
        d.methods.iter().for_each(|x| walk(out, m, x));
    }
    // The address is not HTML here: the script assigns it to `href`.
    fn entry(name: &str, module: &str, kind: &str, to: &Target, doc: &str) -> String {
        let url = if to.anchor.is_empty() { page(&to.module) } else { format!("{}#{}", page(&to.module), to.anchor) };
        format!("[{},{},{},{},{}]", js(name), js(module), js(kind), js(&url), js(&summary(doc).replace('`', "")))
    }
    let mut out = Vec::new();
    for m in &docs.modules {
        let to = Target { module: m.name.clone(), anchor: String::new() };
        out.push(entry(&m.name, &m.name, "module", &to, &m.doc));
        m.decls.iter().for_each(|d| walk(&mut out, m, d));
    }
    format!("window.MIZAN_DOCS=[\n{}\n];\n", out.join(",\n"))
}

/// Every file of the site, by its path inside the output directory. `about` describes packages.
pub fn render(docs: &Docs, about: &BTreeMap<String, String>, home: Option<&str>) -> Vec<(String, String)> {
    let mut packages: BTreeMap<&str, Vec<&ModuleDoc>> = BTreeMap::new();
    for m in &docs.modules {
        packages.entry(&m.package).or_default().push(m);
    }
    let mut files = vec![
        ("index.html".to_string(), index_page(&packages, about, home)),
        ("assets/style.css".to_string(), format!("{STYLE}\n{DOC_STYLE}")),
        ("assets/search.js".to_string(), SEARCH.to_string()),
        ("assets/search-index.js".to_string(), search_index(docs)),
    ];
    files.extend(docs.modules.iter().map(|m| (page(&m.name), module_page(m, home, docs))));
    files
}
