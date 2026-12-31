//! `mizan doc --json`, for other tools.
use super::model::{Code, Decl, Docs, Target};
use mizan_lsp::Json;

fn target(t: &Target) -> Json {
    Json::obj([("module", t.module.as_str().into()), ("anchor", t.anchor.as_str().into())])
}

/// The text of a declaration, and the names in it that lead somewhere.
fn code(c: &Code) -> Json {
    let mut text = String::new();
    let mut links = Vec::new();
    for p in c {
        if let Some(t) = &p.link {
            // Offsets count characters from the start of `text`.
            let start = text.chars().count();
            links.push(Json::obj([("start", start.into()), ("end", (start + p.text.chars().count()).into()), ("target", target(t))]));
        }
        text.push_str(&p.text);
    }
    Json::obj([("text", text.into()), ("links", links.into())])
}

fn codes(c: &[Code]) -> Json {
    Json::Arr(c.iter().map(code).collect())
}

fn decl(d: &Decl) -> Json {
    let needs = d.needs.iter().map(|(c, via)| Json::obj([("capability", c.as_str().into()), ("via", via.as_deref().map_or(Json::Null, Json::from))])).collect::<Vec<_>>();
    let members = d.members.iter().map(|m| Json::obj([("name", m.name.as_str().into()), ("anchor", m.anchor.as_str().into()), ("signature", code(&m.code)), ("doc", m.doc.as_str().into())])).collect::<Vec<_>>();
    let implemented = d.implemented.iter().map(|(title, t)| Json::obj([("impl", title.as_str().into()), ("target", target(t))])).collect::<Vec<_>>();
    Json::obj([
        ("kind", d.kind.word().into()),
        ("name", d.name.as_str().into()),
        ("anchor", d.anchor.as_str().into()),
        ("doc", d.doc.as_str().into()),
        ("signature", code(&d.code)),
        ("requires", codes(&d.requires)),
        ("ensures", codes(&d.ensures)),
        ("decreases", d.decreases.as_ref().map_or(Json::Null, code)),
        ("invariants", codes(&d.invariants)),
        ("needs", needs.into()),
        ("members", members.into()),
        ("methods", Json::Arr(d.methods.iter().map(decl).collect())),
        ("implementations", implemented.into()),
    ])
}

pub fn of(docs: &Docs) -> Json {
    let modules = docs
        .modules
        .iter()
        .map(|m| Json::obj([("name", m.name.as_str().into()), ("package", m.package.as_str().into()), ("doc", m.doc.as_str().into()), ("declarations", Json::Arr(m.decls.iter().map(decl).collect()))]))
        .collect::<Vec<_>>();
    Json::obj([("format", 1usize.into()), ("modules", modules.into())])
}
