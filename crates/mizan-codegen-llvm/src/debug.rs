//! DWARF metadata (docs/debugging.md): a subprogram for each Mizan function, a location for each
//! instruction and a description of each variable, so that a debugger shows the Mizan source.
use mizan_syntax::{SourceMap, Span};
use std::collections::HashMap;
use std::fmt::Write as _;

/// The metadata of one module. Node `!n` is `nodes[n]`.
#[derive(Default)]
pub struct Debug {
    nodes: Vec<String>,
    files: HashMap<u16, usize>,
    types: HashMap<String, usize>,
    locations: HashMap<(usize, u32, u32), usize>,
}

/// The compile unit is the first node.
const UNIT: usize = 0;

/// `s` as an LLVM metadata string.
fn string(s: &str) -> String {
    let mut o = String::from("\"");
    for b in s.bytes() {
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            o.push(b as char);
        } else {
            let _ = write!(o, "\\{b:02X}");
        }
    }
    o + "\""
}

impl Debug {
    pub fn new() -> Debug {
        let mut d = Debug::default();
        d.node(String::new());
        let file = d.node(format!("!DIFile(filename: {}, directory: \"\")", string("<mizan>")));
        d.nodes[UNIT] = format!("distinct !DICompileUnit(language: DW_LANG_C11, file: !{file}, producer: \"mizan\", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)");
        d
    }

    fn node(&mut self, text: String) -> usize {
        self.nodes.push(text);
        self.nodes.len() - 1
    }

    fn file(&mut self, sm: &SourceMap, id: u16) -> usize {
        if let Some(f) = self.files.get(&id) {
            return *f;
        }
        let name = &sm.file(id).name;
        // A module of the standard library is not a file.
        let full = std::path::Path::new(name).is_file().then(|| std::path::absolute(name).ok()).flatten();
        let path = full.map_or_else(|| name.clone(), |p| p.to_string_lossy().into_owned());
        let f = self.node(format!("!DIFile(filename: {}, directory: \"\")", string(&path)));
        self.files.insert(id, f);
        f
    }

    /// The subprogram of the function with the symbol `name`, which starts at `at`.
    pub fn function(&mut self, sm: &SourceMap, name: &str, at: Span) -> usize {
        let file = self.file(sm, at.file);
        let types = self.kind("types", "!{null}".into());
        let ty = self.kind("subroutine", format!("!DISubroutineType(types: !{types})"));
        let (name, line) = (string(name), at.line);
        self.node(format!("distinct !DISubprogram(name: {name}, scope: !{file}, file: !{file}, line: {line}, type: !{ty}, scopeLine: {line}, spFlags: DISPFlagDefinition, unit: !{UNIT})"))
    }

    /// The location of code of the subprogram `scope` that comes from `at`.
    pub fn location(&mut self, scope: usize, at: Span) -> usize {
        if let Some(n) = self.locations.get(&(scope, at.line, at.col)) {
            return *n;
        }
        let n = self.node(format!("!DILocation(line: {}, column: {}, scope: !{scope})", at.line, at.col));
        self.locations.insert((scope, at.line, at.col), n);
        n
    }

    /// A node described once, found again by `key`.
    fn kind(&mut self, key: &str, text: String) -> usize {
        if let Some(n) = self.types.get(key) {
            return *n;
        }
        let n = self.node(text);
        self.types.insert(key.to_string(), n);
        n
    }

    fn basic(&mut self, name: &str, bits: u32, encoding: &str) -> usize {
        self.kind(name, format!("!DIBasicType(name: \"{name}\", size: {bits}, encoding: DW_ATE_{encoding})"))
    }

    /// The 16-byte tagged value, `struct V` as the C runtime declares it.
    pub fn value_type(&mut self) -> usize {
        if let Some(n) = self.types.get("V") {
            return *n;
        }
        let tag = self.basic("int", 32, "signed");
        let int = self.basic("long", 64, "signed");
        let float = self.basic("double", 64, "float");
        let object = self.kind("object", "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: null, size: 64)".into());
        let member = |d: &mut Debug, name: &str, ty: usize, bits: u32, offset: u32| d.node(format!("!DIDerivedType(tag: DW_TAG_member, name: \"{name}\", baseType: !{ty}, size: {bits}, offset: {offset})"));
        let (i, f, o) = (member(self, "i", int, 64, 0), member(self, "f", float, 64, 0), member(self, "o", object, 64, 0));
        let fields = self.node(format!("!{{!{i}, !{f}, !{o}}}"));
        let union = self.node(format!("distinct !DICompositeType(tag: DW_TAG_union_type, size: 64, elements: !{fields})"));
        let (t, u) = (member(self, "t", tag, 32, 0), member(self, "u", union, 64, 64));
        let fields = self.node(format!("!{{!{t}, !{u}}}"));
        self.kind("V", format!("distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"V\", size: 128, elements: !{fields})"))
    }

    /// The type of an unboxed scalar held as the IR type `ll`.
    pub fn scalar_type(&mut self, ll: &str, signed: bool) -> usize {
        match ll {
            "double" => self.basic("double", 64, "float"),
            "i1" => self.basic("bool", 8, "boolean"),
            _ => {
                let bits: u32 = ll[1..].parse().unwrap_or(64);
                let name = format!("{}{bits}", if signed { "int" } else { "uint" });
                self.basic(&name, bits, if signed { "signed" } else { "unsigned" })
            }
        }
    }

    /// The variable `name` of `scope`; `arg` counts the parameters from 1, and is 0 for others.
    pub fn variable(&mut self, sm: &SourceMap, scope: usize, name: &str, arg: usize, ty: usize, at: Span) -> usize {
        let file = self.file(sm, at.file);
        let arg = if arg > 0 { format!("arg: {arg}, ") } else { String::new() };
        let (name, line) = (string(name), at.line);
        self.node(format!("!DILocalVariable(name: {name}, {arg}scope: !{scope}, file: !{file}, line: {line}, type: !{ty})"))
    }

    /// The metadata section of the module.
    pub fn finish(&self) -> String {
        let n = self.nodes.len();
        let mut out = format!("declare void @llvm.dbg.declare(metadata, metadata, metadata)\n!llvm.dbg.cu = !{{!{UNIT}}}\n!llvm.module.flags = !{{!{n}, !{}}}\n", n + 1);
        for (i, t) in self.nodes.iter().enumerate() {
            let _ = writeln!(out, "!{i} = {t}");
        }
        let _ = writeln!(out, "!{n} = !{{i32 2, !\"Debug Info Version\", i32 3}}\n!{} = !{{i32 7, !\"Dwarf Version\", i32 4}}", n + 1);
        out
    }
}
