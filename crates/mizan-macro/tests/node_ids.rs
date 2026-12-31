//! Every expression of a program, imported std modules, macro expansions and desugared constants included, has its
//! own node id: the checker's results are keyed by it.
use mizan_syntax::ast::{item_exprs_mut, visit_mut, Expr};
use mizan_syntax::SourceMap;
use std::collections::HashMap;

#[test]
fn node_ids_are_unique_with_every_std_module() {
    mizan_macro::install();
    let mut bad = Vec::new();
    for (name, src) in mizan_check::STD_SOURCES {
        let item = src.lines().find_map(|l| l.strip_prefix("pub record ").or(l.strip_prefix("pub enum "))).map(|l| l.split([' ', '[']).next().unwrap());
        let import = item.unwrap_or("Path");
        let user = format!("module main\nimport {name}.{{{import}}}\nconst XS: List[Int] = [3, 1, 2]\nfn f() -> List[Int] = XS\n");
        let mut sm = SourceMap::default();
        let (mut mods, diags) = mizan_check::parse_program(&mut sm, "main.mz", &user);
        assert!(diags.is_empty(), "{name}: {diags:?}");
        let mut seen: HashMap<u32, String> = HashMap::new();
        for m in &mut mods {
            for it in &mut m.items {
                item_exprs_mut(it, &mut |e: &mut Expr| {
                    visit_mut(e, &mut |x: &mut Expr| {
                        let at = format!("{} {}..{}", sm.files[x.span.file as usize].name, x.span.start, x.span.end);
                        if let Some(other) = seen.insert(x.id, at.clone()) {
                            if other != at || bad.len() < 3 {
                                bad.push(format!("{name}: id {} at {other} and {at}", x.id));
                            }
                        }
                    })
                });
            }
        }
    }
    assert!(bad.is_empty(), "{} clashes:\n{}", bad.len(), bad[..bad.len().min(12)].join("\n"));
}
