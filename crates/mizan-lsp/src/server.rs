//! The JSON-RPC loop and the LSP methods.
use crate::index::{analyze_file, analyze_project, type_name, Analysis, Kind, Loc, Sym};
use crate::json::Json;
use crate::pos::LineIndex;
use mizan_check::names::plain;
use mizan_syntax::ast::ItemKind;
use mizan_syntax::Diagnostic;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const NOT_INITIALIZED: i64 = -32002;
const REQUEST_FAILED: i64 = -32803;
/// Messages larger than this are read and dropped.
const MAX_MESSAGE: usize = 64 << 20;

type RpcResult = Result<Json, (i64, String)>;

/// One analysis unit: a project (keyed by its root) or a lone file (keyed by its name).
struct Unit {
    cur: Rc<Analysis>,
    /// The latest analysis that got through type checking, for features while the buffer
    /// does not parse.
    good: Option<Rc<Analysis>>,
    published: HashSet<String>,
}

pub struct Server {
    out: Box<dyn Write>,
    docs: HashMap<String, String>,
    units: HashMap<String, Unit>,
    utf8: bool,
    initialized: bool,
    shutdown: bool,
    exit: bool,
}

/// Serve LSP over `input`/`output` until `exit` or end of input. Returns the process exit
/// code: 0 after `shutdown` then `exit`, 1 otherwise (as the specification asks).
pub fn serve<R: BufRead>(mut input: R, output: Box<dyn Write>) -> i32 {
    let mut s = Server { out: output, docs: HashMap::new(), units: HashMap::new(), utf8: false, initialized: false, shutdown: false, exit: false };
    loop {
        match read_message(&mut input) {
            Frame::Eof => break,
            Frame::Bad(why) => s.send(error_msg(Json::Null, PARSE_ERROR, &why)),
            Frame::Body(body) => match Json::parse(&body) {
                Err(e) => s.send(error_msg(Json::Null, PARSE_ERROR, &format!("invalid JSON: {e}"))),
                Ok(msg) => {
                    let id = msg.get("id").cloned();
                    let is_request = msg.get("method").is_some() && id.is_some();
                    if catch_unwind(AssertUnwindSafe(|| s.handle(msg))).is_err() && is_request {
                        s.send(error_msg(id.unwrap_or(Json::Null), INTERNAL_ERROR, "internal error while handling the request"));
                    }
                    if s.exit {
                        break;
                    }
                }
            },
        }
    }
    i32::from(!s.shutdown)
}

enum Frame {
    Eof,
    Bad(String),
    Body(String),
}

fn read_message<R: BufRead>(input: &mut R) -> Frame {
    let mut len: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let mut line = String::new();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return Frame::Eof,
            Ok(_) => {}
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if !saw_header {
                continue;
            }
            break;
        }
        saw_header = true;
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().ok();
            }
        }
    }
    let Some(n) = len else { return Frame::Bad("missing or invalid Content-Length header".into()) };
    if n > MAX_MESSAGE {
        let _ = std::io::copy(&mut input.take(n as u64), &mut std::io::sink());
        return Frame::Bad("message too large".into());
    }
    let mut buf = Vec::with_capacity(n);
    if input.take(n as u64).read_to_end(&mut buf).is_err() || buf.len() < n {
        return Frame::Eof;
    }
    Frame::Body(String::from_utf8_lossy(&buf).into_owned())
}

/// Semantic token types, in legend order.
const TOKEN_TYPES: &[&str] = &["function", "method", "struct", "enum", "enumMember", "property", "type", "interface", "class", "variable", "parameter"];

fn error_msg(id: Json, code: i64, msg: &str) -> Json {
    Json::obj([("jsonrpc", "2.0".into()), ("id", id), ("error", Json::obj([("code", code.into()), ("message", msg.into())]))])
}

fn bad(msg: &str) -> (i64, String) {
    (INVALID_PARAMS, msg.to_string())
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    let path = String::from_utf8(out).ok()?;
    Some(PathBuf::from(if cfg!(windows) { windows_path(&path) } else { path }))
}

/// The decoded path of a `file:` URI as Windows writes it: `/c:/a` is `c:\a`, and `server/a` (the
/// URI had a host) is `\\server\a`.
fn windows_path(p: &str) -> String {
    let drive = |s: &str| s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':';
    let p = match p.strip_prefix('/') {
        Some(rest) if drive(rest) => rest.to_string(),
        Some(_) => p.to_string(),
        None if drive(p) || p.is_empty() => p.to_string(),
        None => format!("//{p}"),
    };
    p.replace('/', "\\")
}

pub fn path_to_uri(p: &str) -> String {
    let p = if cfg!(windows) { windows_uri_path(p) } else { p.to_string() };
    let mut s = String::from("file://");
    for (i, &c) in p.as_bytes().iter().enumerate() {
        // The colon of a drive, `/c:`, stays as it is.
        if c.is_ascii_alphanumeric() || b"-._~/".contains(&c) || (cfg!(windows) && c == b':' && i == 2) {
            s.push(c as char);
        } else {
            s.push_str(&format!("%{c:02X}"));
        }
    }
    s
}

/// The inverse of [`windows_path`], before percent encoding; `\\?\` is dropped.
fn windows_uri_path(p: &str) -> String {
    let p = match p.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => p.strip_prefix(r"\\?\").unwrap_or(p).to_string(),
    };
    let p = p.replace('\\', "/");
    match p.strip_prefix("//") {
        Some(host_and_path) => host_and_path.to_string(),
        None if p.starts_with('/') => p,
        None => format!("/{p}"),
    }
}

/// The doc comment of a declared symbol (locals and parameters have none).
fn doc_of(a: &Analysis, s: &Sym) -> String {
    if matches!(s.kind, Kind::Local | Kind::Param) {
        return String::new();
    }
    let comments = mizan_syntax::doc::Comments::new(a.text(s.full.file));
    match s.kind {
        Kind::Field | Kind::Variant => comments.member(s.full.start as usize),
        _ => comments.above(s.full.start as usize),
    }
}

/// The source-map name of a document: its path, or the URI itself when it has none.
fn doc_name(uri: &str) -> String {
    uri_to_path(uri).map(|p| p.display().to_string()).unwrap_or_else(|| uri.to_string())
}

fn name_uri(name: &str) -> Option<String> {
    if Path::new(name).is_absolute() {
        Some(path_to_uri(name))
    } else if name.contains(':') && !name.starts_with('<') {
        Some(name.to_string())
    } else {
        None
    }
}

/// The project root of a file: the nearest ancestor with `mizan.toml` that has the file under `src/`.
fn find_root(path: &Path) -> Option<PathBuf> {
    path.ancestors().skip(1).find(|d| d.join("mizan.toml").is_file()).map(Path::to_path_buf).filter(|r| path.starts_with(r.join("src")))
}

fn is_ident(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_keyword(s: &str) -> bool {
    mizan_syntax::lexer::KEYWORDS.iter().any(|(k, _)| *k == s) || s == "self" || s == "result"
}

/// `j` with the names of declarations as in the source (`mizan_check::names`).
fn as_written(j: Json) -> Json {
    match j {
        Json::Str(s) => Json::Str(mizan_check::names::shown(&s)),
        Json::Arr(xs) => Json::Arr(xs.into_iter().map(as_written).collect()),
        Json::Obj(ms) => Json::Obj(ms.into_iter().map(|(k, v)| (k, as_written(v))).collect()),
        other => other,
    }
}

impl Server {
    /// The URI to report the file `name` under: the one the editor opened it with, if it did,
    /// since one file has several spellings (`c%3A`, `C:`).
    fn uri_of(&self, name: &str) -> Option<String> {
        self.docs.keys().find(|u| doc_name(u) == name).cloned().or_else(|| name_uri(name))
    }

    fn send(&mut self, msg: Json) {
        let body = msg.to_string();
        let _ = write!(self.out, "Content-Length: {}\r\n\r\n{body}", body.len());
        let _ = self.out.flush();
    }

    fn handle(&mut self, msg: Json) {
        let method = msg.get("method").and_then(Json::as_str).map(str::to_string);
        let id = msg.get("id").cloned();
        let params = msg.get("params").cloned().unwrap_or(Json::Null);
        match (method, id) {
            (Some(m), Some(id)) => {
                let r = self.request(&m, &params);
                let reply = match r {
                    Ok(v) => Json::obj([("jsonrpc", "2.0".into()), ("id", id), ("result", v)]),
                    Err((c, e)) => error_msg(id, c, &e),
                };
                self.send(reply);
            }
            (Some(m), None) => self.notify(&m, &params),
            (None, Some(id)) if msg.get("result").is_none() && msg.get("error").is_none() => {
                self.send(error_msg(id, INVALID_REQUEST, "a request needs a string `method`"))
            }
            (None, None) if !matches!(msg, Json::Obj(_)) => self.send(error_msg(Json::Null, INVALID_REQUEST, "a message must be a JSON object")),
            _ => {} // a response to a request we never send, or a stray object
        }
    }

    fn request(&mut self, method: &str, p: &Json) -> RpcResult {
        if method == "initialize" {
            if self.initialized {
                return Err((INVALID_REQUEST, "initialize was already received".into()));
            }
            return Ok(self.initialize(p));
        }
        if !self.initialized {
            return Err((NOT_INITIALIZED, "the server is not initialized".into()));
        }
        if self.shutdown {
            return Err((INVALID_REQUEST, "the server is shutting down".into()));
        }
        match method {
            "shutdown" => {
                self.shutdown = true;
                Ok(Json::Null)
            }
            "textDocument/hover" => self.hover(p).map(as_written),
            "textDocument/definition" => self.definition(p),
            "textDocument/references" => self.references(p),
            "textDocument/documentSymbol" => self.symbols(p).map(as_written),
            "textDocument/completion" => self.completion(p).map(as_written),
            "textDocument/signatureHelp" => self.signature_help(p).map(as_written),
            "workspace/symbol" => self.workspace_symbols(p).map(as_written),
            "textDocument/semanticTokens/full" => self.semantic_tokens(p),
            "textDocument/formatting" => self.formatting(p),
            "textDocument/codeAction" => self.code_action(p),
            "textDocument/prepareRename" => self.prepare_rename(p),
            "textDocument/rename" => self.rename(p),
            _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
        }
    }

    fn notify(&mut self, method: &str, p: &Json) {
        if method == "exit" {
            self.exit = true;
            return;
        }
        if !self.initialized {
            return;
        }
        let Some(uri) = p.at(&["textDocument", "uri"]).and_then(Json::as_str).map(str::to_string) else { return };
        match method {
            "textDocument/didOpen" => {
                let text = p.at(&["textDocument", "text"]).and_then(Json::as_str).unwrap_or("").to_string();
                self.docs.insert(uri.clone(), text);
                self.refresh(&uri, false);
            }
            "textDocument/didChange" => {
                let Some(mut text) = self.docs.get(&uri).cloned() else { return };
                for c in p.get("contentChanges").and_then(Json::as_arr).unwrap_or(&[]) {
                    let Some(new) = c.get("text").and_then(Json::as_str) else { continue };
                    match c.get("range") {
                        Some(r) => {
                            let ix = LineIndex::new(&text);
                            let (Some(a), Some(b)) = (self.offset(&ix, &text, r.get("start")), self.offset(&ix, &text, r.get("end"))) else { continue };
                            let (a, b) = (a.min(b), a.max(b));
                            text.replace_range(a..b, new);
                        }
                        None => text = new.to_string(),
                    }
                }
                self.docs.insert(uri.clone(), text);
                self.refresh(&uri, false);
            }
            "textDocument/didSave" => {
                if let Some(t) = p.get("text").and_then(Json::as_str) {
                    self.docs.insert(uri.clone(), t.to_string());
                }
                self.refresh(&uri, true);
            }
            "textDocument/didClose" => {
                self.docs.remove(&uri);
                let (key, root, _) = self.unit_key(&uri);
                if root.is_some() {
                    self.refresh(&uri, false);
                } else if let Some(u) = self.units.remove(&key) {
                    for d in u.published {
                        self.publish(&d, Vec::new());
                    }
                }
            }
            _ => {}
        }
    }

    fn initialize(&mut self, p: &Json) -> Json {
        self.initialized = true;
        let encs = p.at(&["capabilities", "general", "positionEncodings"]).and_then(Json::as_arr).unwrap_or(&[]);
        self.utf8 = encs.iter().any(|e| e.as_str() == Some("utf-8"));
        let caps = Json::obj([
            ("positionEncoding", if self.utf8 { "utf-8" } else { "utf-16" }.into()),
            (
                "textDocumentSync",
                Json::obj([("openClose", true.into()), ("change", 2i64.into()), ("save", Json::obj([("includeText", false.into())]))]),
            ),
            ("hoverProvider", true.into()),
            ("definitionProvider", true.into()),
            ("referencesProvider", true.into()),
            ("documentSymbolProvider", true.into()),
            ("completionProvider", Json::obj([("triggerCharacters", vec![Json::from(".")].into())])),
            ("documentFormattingProvider", true.into()),
            ("codeActionProvider", Json::obj([("codeActionKinds", vec![Json::from("quickfix")].into())])),
            ("signatureHelpProvider", Json::obj([("triggerCharacters", vec![Json::from("("), Json::from(",")].into())])),
            ("workspaceSymbolProvider", true.into()),
            (
                "semanticTokensProvider",
                Json::obj([
                    (
                        "legend",
                        Json::obj([
                            ("tokenTypes", TOKEN_TYPES.iter().map(|t| Json::from(*t)).collect::<Vec<_>>().into()),
                            ("tokenModifiers", vec![Json::from("declaration")].into()),
                        ]),
                    ),
                    ("full", true.into()),
                ]),
            ),
            ("renameProvider", Json::obj([("prepareProvider", true.into())])),
        ]);
        Json::obj([
            ("capabilities", caps),
            ("serverInfo", Json::obj([("name", "mizan-lsp".into()), ("version", env!("CARGO_PKG_VERSION").into())])),
        ])
    }

    // ---- positions ----

    fn offset(&self, ix: &LineIndex, text: &str, pos: Option<&Json>) -> Option<usize> {
        let pos = pos?;
        let l = pos.get("line")?.as_i64()?;
        let c = pos.get("character")?.as_i64()?;
        if l < 0 || c < 0 {
            return None;
        }
        Some(ix.offset(text, l.min(u32::MAX as i64) as u32, c.min(u32::MAX as i64) as u32, self.utf8))
    }

    fn pos_json(&self, ix: &LineIndex, text: &str, off: usize) -> Json {
        let (l, c) = ix.position(text, off, self.utf8);
        Json::obj([("line", l.into()), ("character", c.into())])
    }

    fn range_json(&self, text: &str, a: usize, b: usize) -> Json {
        let ix = LineIndex::new(text);
        Json::obj([("start", self.pos_json(&ix, text, a)), ("end", self.pos_json(&ix, text, b.max(a)))])
    }

    fn loc_range(&self, a: &Analysis, l: Loc) -> Json {
        self.range_json(a.text(l.file), l.start as usize, l.end as usize)
    }

    fn location(&self, a: &Analysis, l: Loc) -> Option<Json> {
        let uri = self.uri_of(&a.sm.file(l.file).name)?;
        Some(Json::obj([("uri", uri.into()), ("range", self.loc_range(a, l))]))
    }

    // ---- analysis and diagnostics ----

    fn unit_key(&self, uri: &str) -> (String, Option<PathBuf>, String) {
        let name = doc_name(uri);
        let root = uri_to_path(uri).and_then(|p| find_root(&p));
        let key = root.as_ref().map(|r| r.display().to_string()).unwrap_or_else(|| name.clone());
        (key, root, name)
    }

    fn analyze(&self, uri: &str, replace: Option<&str>) -> Rc<Analysis> {
        let (_, root, name) = self.unit_key(uri);
        let text_of = |u: &str| -> Option<String> {
            if u == uri {
                if let Some(t) = replace {
                    return Some(t.to_string());
                }
            }
            self.docs.get(u).cloned()
        };
        Rc::new(match root {
            Some(r) => {
                let mut overlay: HashMap<PathBuf, String> = HashMap::new();
                for u in self.docs.keys().map(String::as_str).chain([uri]) {
                    if let (Some(p), Some(t)) = (uri_to_path(u), text_of(u)) {
                        if p.starts_with(&r) {
                            overlay.insert(p, t);
                        }
                    }
                }
                analyze_project(&r, &overlay)
            }
            None => {
                let text = text_of(uri).or_else(|| uri_to_path(uri).and_then(|p| std::fs::read_to_string(p).ok())).unwrap_or_default();
                analyze_file(&name, &text)
            }
        })
    }

    fn refresh(&mut self, uri: &str, verify: bool) {
        let (key, root, _) = self.unit_key(uri);
        let a = self.analyze(uri, None);
        let mut diags: Vec<Diagnostic> = a.diags.clone();
        if verify && a.checked && diags.is_empty() && a.has_verified() {
            let base = root.clone().or_else(|| uri_to_path(uri).and_then(|p| p.parent().map(Path::to_path_buf)));
            let cache_dir = base.map(|b| b.join(".mizan-cache").join("proofs"));
            let o = mizan_verify::prove(&a.mods, &a.out, &a.sm, &mizan_verify::Options::new(mizan_verify::DEFAULT_RLIMIT, cache_dir));
            diags.extend(o.diags);
        }
        let mut by_uri: HashMap<String, Vec<Json>> = HashMap::new();
        for (i, f) in a.sm.files.iter().enumerate() {
            if a.module_of(i as u16).is_some() {
                if let Some(u) = self.uri_of(&f.name) {
                    by_uri.entry(u).or_default();
                }
            }
        }
        by_uri.entry(uri.to_string()).or_default();
        for d in &diags {
            let f = a.sm.file(d.span.file);
            let (u, range) = match self.uri_of(&f.name) {
                Some(u) if d.span.line > 0 => (u, self.range_json(&f.text, d.span.start as usize, d.span.end as usize)),
                Some(u) => (u, self.range_json("", 0, 0)),
                None => (uri.to_string(), self.range_json("", 0, 0)),
            };
            let mut message = d.message.clone();
            for n in &d.notes {
                message.push_str("\nnote: ");
                message.push_str(n);
            }
            by_uri.entry(u).or_default().push(Json::obj([
                ("range", range),
                ("severity", 1i64.into()),
                ("code", d.code.into()),
                ("source", "mizan".into()),
                ("message", message.into()),
            ]));
        }
        let old = self.units.remove(&key);
        let mut published: HashSet<String> = by_uri.keys().cloned().collect();
        if let Some(o) = &old {
            for u in o.published.difference(&published) {
                by_uri.entry(u.clone()).or_default();
            }
        }
        let mut uris: Vec<_> = by_uri.into_iter().collect();
        uris.sort_by(|x, y| x.0.cmp(&y.0));
        for (u, ds) in uris {
            self.publish(&u, ds);
        }
        published.retain(|u| self.docs.contains_key(u) || root.is_some());
        let good = if a.checked { Some(a.clone()) } else { old.and_then(|o| o.good) };
        self.units.insert(key, Unit { cur: a, good, published });
    }

    fn publish(&mut self, uri: &str, diags: Vec<Json>) {
        self.send(Json::obj([
            ("jsonrpc", "2.0".into()),
            ("method", "textDocument/publishDiagnostics".into()),
            ("params", Json::obj([("uri", uri.into()), ("diagnostics", diags.into())])),
        ]));
    }

    /// The analysis to answer a request about `uri` with, and the document's file id in it.
    fn analysis_for(&mut self, uri: &str) -> Result<(Rc<Analysis>, u16), (i64, String)> {
        let (key, _, name) = self.unit_key(uri);
        if !self.units.contains_key(&key) {
            self.refresh(uri, false);
        }
        let u = &self.units[&key];
        let a = if u.cur.checked { u.cur.clone() } else { u.good.clone().unwrap_or_else(|| u.cur.clone()) };
        let f = a.file_id(&name).ok_or_else(|| (REQUEST_FAILED, format!("`{name}` is not part of its analysis")))?;
        Ok((a, f))
    }

    fn doc_pos(&mut self, p: &Json) -> Result<(Rc<Analysis>, u16, usize), (i64, String)> {
        let uri = p.at(&["textDocument", "uri"]).and_then(Json::as_str).ok_or_else(|| bad("missing textDocument.uri"))?.to_string();
        let (a, f) = self.analysis_for(&uri)?;
        let text = a.text(f);
        let ix = LineIndex::new(text);
        let off = self.offset(&ix, text, p.get("position")).ok_or_else(|| bad("missing or invalid position"))?;
        Ok((a, f, off))
    }

    // ---- features ----

    fn hover_text(&self, a: &Analysis, si: usize, at: Loc) -> String {
        let s = &a.index.syms[si];
        let mut out = String::new();
        let ty = match s.kind {
            Kind::Local | Kind::Param => a.expr_at(at.file, at.start as usize).filter(|(l, _)| *l == at).map(|(_, t)| t.clone()).or_else(|| s.ty.clone()),
            _ => None,
        };
        let code = match s.kind {
            Kind::Local => format!("let {}: {}", s.name, ty.as_ref().map(|t| t.to_string()).unwrap_or_else(|| "?".into())),
            Kind::Param => match &ty {
                Some(t) => format!("{}: {t}", s.name),
                None => s.detail.clone(),
            },
            _ => s.detail.clone(),
        };
        out.push_str(&format!("```mizan\n{code}\n```"));
        let doc = doc_of(a, s);
        if !doc.is_empty() {
            out.push_str(&format!("\n\n{doc}"));
        }
        if let Some(c) = &s.container {
            let what = match s.kind {
                Kind::Method => "method of",
                Kind::Handler => "handler of actor",
                Kind::Variant => "variant of",
                _ => "field of",
            };
            out.push_str(&format!("\n\n{what} `{c}`"));
        }
        if let Some(tn) = ty.as_ref().and_then(type_name) {
            let def = a.index.visible.get(s.module).and_then(|v| v.get(tn)).map(|&d| &a.index.syms[d]);
            if let Some(d) = def.filter(|d| d.kind.is_type()) {
                out.push_str(&format!("\n\n```mizan\n{}\n```", d.detail));
            }
        }
        out
    }

    fn hover(&mut self, p: &Json) -> RpcResult {
        let (a, f, off) = self.doc_pos(p)?;
        let mac = a.expansion_at(f, off);
        let (range, value) = if let Some((e, true)) = mac {
            (Loc::of(e.span), format!("```mizan\n{}\n```\n\nexpansion of `{}`", e.text, e.what))
        } else if let Some((l, si)) = a.ref_at(f, off) {
            (l, self.hover_text(&a, si, l))
        } else if let Some((l, t)) = a.expr_at(f, off) {
            (l, format!("```mizan\n{t}\n```"))
        } else if let Some((e, _)) = mac {
            (Loc::of(e.span), format!("```mizan\n{}\n```\n\nexpansion of `{}`", e.text, e.what))
        } else {
            return Ok(Json::Null);
        };
        Ok(Json::obj([
            ("contents", Json::obj([("kind", "markdown".into()), ("value", value.into())])),
            ("range", self.loc_range(&a, range)),
        ]))
    }

    fn definition(&mut self, p: &Json) -> RpcResult {
        let (a, f, off) = self.doc_pos(p)?;
        if let Some((e, true)) = a.expansion_at(f, off) {
            return Ok(e.def.and_then(|d| self.location(&a, Loc::of(d))).unwrap_or(Json::Null));
        }
        let Some((_, si)) = a.ref_at(f, off) else { return Ok(Json::Null) };
        Ok(self.location(&a, a.index.syms[si].def).unwrap_or(Json::Null))
    }

    fn refs_of(a: &Analysis, si: usize, with_decl: bool) -> Vec<Loc> {
        let def = a.index.syms[si].def;
        let mut v: Vec<Loc> = a.index.refs.iter().filter(|(l, s)| *s == si && (with_decl || *l != def)).map(|(l, _)| *l).collect();
        v.sort_by_key(|l| (l.file, l.start));
        v.dedup();
        v
    }

    fn references(&mut self, p: &Json) -> RpcResult {
        let (a, f, off) = self.doc_pos(p)?;
        let Some((_, si)) = a.ref_at(f, off) else { return Ok(Json::Arr(Vec::new())) };
        let with_decl = p.at(&["context", "includeDeclaration"]).and_then(Json::as_bool).unwrap_or(true);
        Ok(Json::Arr(Self::refs_of(&a, si, with_decl).into_iter().filter_map(|l| self.location(&a, l)).collect()))
    }

    fn symbols(&mut self, p: &Json) -> RpcResult {
        let uri = p.at(&["textDocument", "uri"]).and_then(Json::as_str).ok_or_else(|| bad("missing textDocument.uri"))?.to_string();
        let (a, f) = self.analysis_for(&uri)?;
        let syms = &a.index.syms;
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut roots = Vec::new();
        for (i, s) in syms.iter().enumerate() {
            if s.full.file != f || matches!(s.kind, Kind::Local | Kind::Param) {
                continue;
            }
            match s.parent {
                Some(pi) => children.entry(pi).or_default().push(i),
                None => roots.push(i),
            }
        }
        fn node(srv: &Server, a: &Analysis, i: usize, ch: &HashMap<usize, Vec<usize>>) -> Json {
            let s = &a.index.syms[i];
            let kind: i64 = match s.kind {
                Kind::Fn => 12,
                Kind::Method | Kind::Handler => 6,
                Kind::Record => 23,
                Kind::Enum => 10,
                Kind::Variant => 22,
                Kind::Field => 8,
                Kind::Alias => 26,
                Kind::Trait => 11,
                Kind::Actor => 5,
                Kind::Impl => 19,
                Kind::Test => 24,
                Kind::Local | Kind::Param => 13,
            };
            let sel = if s.def.file == s.full.file && s.full.start <= s.def.start && s.def.end <= s.full.end { s.def } else { s.full };
            let kids: Vec<Json> = ch.get(&i).map(|v| v.iter().map(|&c| node(srv, a, c, ch)).collect()).unwrap_or_default();
            let detail = s.detail.lines().next().unwrap_or("").to_string();
            Json::obj([
                ("name", s.name.clone().into()),
                ("detail", detail.into()),
                ("kind", kind.into()),
                ("range", srv.loc_range(a, s.full)),
                ("selectionRange", srv.loc_range(a, sel)),
                ("children", kids.into()),
            ])
        }
        Ok(Json::Arr(roots.iter().map(|&i| node(self, &a, i, &children)).collect()))
    }

    fn item(name: &str, kind: i64, detail: &str) -> Json {
        Json::obj([("label", name.into()), ("kind", kind.into()), ("detail", detail.lines().next().unwrap_or("").into())])
    }

    fn sym_item(a: &Analysis, i: usize) -> Json {
        let s = &a.index.syms[i];
        let kind = match s.kind {
            Kind::Fn => 3,
            Kind::Method | Kind::Handler => 2,
            Kind::Field => 5,
            Kind::Local | Kind::Param => 6,
            Kind::Record | Kind::Actor => 22,
            Kind::Enum => 13,
            Kind::Variant => 20,
            Kind::Trait => 8,
            Kind::Alias => 25,
            Kind::Impl | Kind::Test => 1,
        };
        let detail = match (&s.kind, &s.ty) {
            (Kind::Local, Some(t)) => t.to_string(),
            _ => s.detail.clone(),
        };
        Self::item(&s.name, kind, &detail)
    }

    /// The call around the cursor: the callee's signature from its symbol, with the parameter
    /// being written (commas at depth zero since the open parenthesis) active.
    fn signature_help(&mut self, p: &Json) -> RpcResult {
        let uri = p.at(&["textDocument", "uri"]).and_then(Json::as_str).ok_or_else(|| bad("missing textDocument.uri"))?.to_string();
        let (a, f) = self.analysis_for(&uri)?;
        let text = self.docs.get(&uri).cloned().unwrap_or_else(|| a.text(f).to_string());
        let ix = LineIndex::new(&text);
        let off = self.offset(&ix, &text, p.get("position")).ok_or_else(|| bad("missing or invalid position"))?;
        let b = text.as_bytes();
        let (mut depth, mut commas, mut i, mut open) = (0i32, 0i64, off.min(b.len()), None);
        while i > 0 {
            i -= 1;
            match b[i] {
                b')' | b']' | b'}' => depth += 1,
                b'(' | b'[' | b'{' if depth > 0 => depth -= 1,
                b'(' => {
                    open = Some(i);
                    break;
                }
                b'[' | b'{' | b'\n' if depth == 0 => break,
                b',' if depth == 0 => commas += 1,
                _ => {}
            }
        }
        let Some(open) = open else { return Ok(Json::Null) };
        let mut st = open;
        while st > 0 && (b[st - 1].is_ascii_alphanumeric() || b[st - 1] == b'_') {
            st -= 1;
        }
        let name = &text[st..open];
        let fn_like = |k: Kind| matches!(k, Kind::Fn | Kind::Method | Kind::Handler | Kind::Record | Kind::Variant);
        // The one that this module sees goes before others of the name.
        let vis = a.module_of(f).and_then(|m| a.index.visible.get(m));
        let alias = a.module_of(f).and_then(|m| a.index.aliases.get(m)).and_then(|x| x.iter().find(|(_, new)| *new == name));
        let name = alias.map_or(name, |(n, _)| plain(n));
        let mut seen: Vec<_> = vis.into_iter().flatten().filter(|(n, _)| plain(n) == name).map(|(n, &i)| (!n.contains("::"), &a.index.syms[i])).collect();
        seen.sort_by_key(|x| x.0);
        let seen = seen.into_iter().map(|x| x.1);
        let Some(s) = seen.chain(&a.index.syms).find(|s| plain(&s.name) == name && fn_like(s.kind)) else { return Ok(Json::Null) };
        let label = s.detail.lines().next().unwrap_or("").to_string();
        let mut params = Vec::new();
        if let (Some(lp), Some(rp)) = (label.find('('), label.rfind(')')) {
            let (mut d, mut from) = (0i32, lp + 1);
            for (j, c) in label[lp + 1..rp].char_indices() {
                match c {
                    '(' | '[' | '{' => d += 1,
                    ')' | ']' | '}' => d -= 1,
                    ',' if d == 0 => {
                        params.push(label[from..lp + 1 + j].trim().to_string());
                        from = lp + 2 + j;
                    }
                    _ => {}
                }
            }
            let last = label[from..rp].trim();
            if !last.is_empty() {
                params.push(last.to_string());
            }
        }
        let n = params.len() as i64;
        let ps: Vec<Json> = params.into_iter().map(|l| Json::obj([("label", l.into())])).collect();
        let sig = Json::obj([("label", label.into()), ("parameters", ps.into())]);
        Ok(Json::obj([
            ("signatures", vec![sig].into()),
            ("activeSignature", 0i64.into()),
            ("activeParameter", commas.min((n - 1).max(0)).into()),
        ]))
    }

    /// Top-level symbols and members of every open document whose name contains the query
    /// (ignoring case).
    fn workspace_symbols(&mut self, p: &Json) -> RpcResult {
        let q = p.get("query").and_then(Json::as_str).unwrap_or("").to_lowercase();
        let mut uris: Vec<String> = self.docs.keys().cloned().collect();
        uris.sort();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for uri in uris {
            let Ok((a, f)) = self.analysis_for(&uri) else { continue };
            for s in &a.index.syms {
                if s.def.file != f || matches!(s.kind, Kind::Local | Kind::Param | Kind::Impl) || !s.name.to_lowercase().contains(&q) {
                    continue;
                }
                if !seen.insert((uri.clone(), s.def.start, s.name.clone())) {
                    continue;
                }
                let kind: i64 = match s.kind {
                    Kind::Fn => 12,
                    Kind::Method | Kind::Handler => 6,
                    Kind::Record => 23,
                    Kind::Enum => 10,
                    Kind::Variant => 22,
                    Kind::Field => 8,
                    Kind::Alias => 26,
                    Kind::Trait => 11,
                    Kind::Actor => 5,
                    Kind::Test => 24,
                    _ => 13,
                };
                let loc = Json::obj([("uri", uri.clone().into()), ("range", self.loc_range(&a, s.def))]);
                let mut j = Json::obj([("name", s.name.clone().into()), ("kind", kind.into()), ("location", loc)]);
                if let Some(c) = &s.container {
                    j.set("containerName", c.clone().into());
                }
                out.push(j);
            }
        }
        Ok(out.into())
    }

    /// Semantic tokens for every name the index resolved in the document (definitions carry
    /// the `declaration` modifier), encoded relative to the previous token.
    fn semantic_tokens(&mut self, p: &Json) -> RpcResult {
        let uri = p.at(&["textDocument", "uri"]).and_then(Json::as_str).ok_or_else(|| bad("missing textDocument.uri"))?.to_string();
        let (a, f) = self.analysis_for(&uri)?;
        let text = a.text(f);
        let ix = LineIndex::new(text);
        let ty = |k: Kind| -> Option<i64> {
            Some(match k {
                Kind::Fn => 0,
                Kind::Method | Kind::Handler => 1,
                Kind::Record => 2,
                Kind::Enum => 3,
                Kind::Variant => 4,
                Kind::Field => 5,
                Kind::Alias => 6,
                Kind::Trait => 7,
                Kind::Actor => 8,
                Kind::Local => 9,
                Kind::Param => 10,
                Kind::Impl | Kind::Test => return None,
            })
        };
        let mut toks: Vec<(u32, u32, i64, i64)> = Vec::new();
        for s in &a.index.syms {
            if s.def.file == f && s.def.width() > 0 {
                if let Some(t) = ty(s.kind) {
                    toks.push((s.def.start, s.def.end, t, 1));
                }
            }
        }
        for (l, i) in &a.index.refs {
            if l.file == f && l.width() > 0 {
                if let Some(t) = ty(a.index.syms[*i].kind) {
                    toks.push((l.start, l.end, t, 0));
                }
            }
        }
        // A definition is also listed as a reference to itself: keep the declaration.
        toks.sort_by_key(|t| (t.0, -t.3));
        toks.dedup_by_key(|t| t.0);
        let (mut pl, mut pc, mut data) = (0u32, 0u32, Vec::new());
        let mut last_end = 0u32;
        for (st, en, t, m) in toks {
            if st < last_end || text.get(st as usize..en as usize).is_none_or(|w| w.contains('\n')) {
                continue;
            }
            last_end = en;
            let (l, c) = ix.position(text, st as usize, self.utf8);
            let (_, ce) = ix.position(text, en as usize, self.utf8);
            let dc = if l == pl { c - pc } else { c };
            data.extend([Json::from((l - pl) as i64), Json::from(dc as i64), Json::from((ce - c) as i64), Json::from(t), Json::from(m)]);
            pl = l;
            pc = c;
        }
        Ok(Json::obj([("data", data.into())]))
    }

    fn completion(&mut self, p: &Json) -> RpcResult {
        let uri = p.at(&["textDocument", "uri"]).and_then(Json::as_str).ok_or_else(|| bad("missing textDocument.uri"))?.to_string();
        let text = match self.docs.get(&uri) {
            Some(t) => t.clone(),
            None => {
                let (a, f) = self.analysis_for(&uri)?;
                a.text(f).to_string()
            }
        };
        let ix = LineIndex::new(&text);
        let off = self.offset(&ix, &text, p.get("position")).ok_or_else(|| bad("missing or invalid position"))?;
        let b = text.as_bytes();
        let mut st = off;
        while st > 0 && (b[st - 1].is_ascii_alphanumeric() || b[st - 1] == b'_') {
            st -= 1;
        }
        let mut items = Vec::new();
        if st > 0 && b[st - 1] == b'.' {
            // Analyze the buffer without `.partial`, then look at the receiver's type.
            let dot = st - 1;
            let patched = format!("{}{}", &text[..dot], &text[off..]);
            let a = self.analyze(&uri, Some(&patched));
            let name = doc_name(&uri);
            if let Some(f) = a.file_id(&name) {
                let mut owners: Vec<String> = Vec::new();
                if let Some((l, si)) = a.ref_at(f, dot).filter(|(l, _)| l.end as usize == dot) {
                    let s = &a.index.syms[si];
                    if s.kind.is_type() && l.end as usize == dot {
                        owners.push(s.name.clone());
                    }
                }
                if let Some((_, id)) = a.expr_ending_at(f, dot) {
                    if let Some(tn) = a.out.ann.types.get(&id).and_then(type_name) {
                        owners.push(tn.to_string());
                    }
                }
                let mut seen = HashSet::new();
                for o in owners {
                    for m in a.members_of(&o) {
                        if seen.insert(a.index.syms[m].name.clone()) {
                            items.push(Self::sym_item(&a, m));
                        }
                    }
                }
            }
            return Ok(Json::obj([("isIncomplete", false.into()), ("items", items.into())]));
        }
        let (a, f) = self.analysis_for(&uri)?;
        let aoff = if a.text(f) == text { off } else { off.min(a.text(f).len()) };
        let mut seen = HashSet::new();
        let mut locals: Vec<usize> = (0..a.index.syms.len())
            .filter(|&i| {
                let s = &a.index.syms[i];
                matches!(s.kind, Kind::Local | Kind::Param) && s.def.file == f && s.scope.is_some_and(|(x, y)| x as usize <= aoff && aoff <= y as usize)
            })
            .collect();
        locals.sort_by_key(|&i| std::cmp::Reverse(a.index.syms[i].def.start));
        for i in locals {
            if seen.insert(a.index.syms[i].name.clone()) {
                items.push(Self::sym_item(&a, i));
            }
        }
        if let Some(vis) = a.module_of(f).and_then(|m| a.index.visible.get(m)) {
            let mut names: Vec<(&String, &usize)> = vis.iter().collect();
            // A declaration of this module hides one of the prelude.
            names.sort_by_key(|&(n, _)| (!n.contains("::"), n));
            let aliases = a.module_of(f).and_then(|m| a.index.aliases.get(m));
            for (n, &i) in names {
                let shown = aliases.and_then(|x| x.get(n)).map_or(plain(n), String::as_str);
                if seen.insert(shown.to_string()) {
                    let mut item = Self::sym_item(&a, i);
                    if let Json::Obj(ms) = &mut item {
                        ms.iter_mut().filter(|(k, _)| k == "label").for_each(|(_, v)| *v = shown.into());
                    }
                    items.push(item);
                }
            }
        }
        for (k, _) in mizan_syntax::lexer::KEYWORDS {
            if seen.insert(k.to_string()) {
                items.push(Self::item(k, 14, "keyword"));
            }
        }
        Ok(Json::obj([("isIncomplete", false.into()), ("items", items.into())]))
    }

    fn formatting(&mut self, p: &Json) -> RpcResult {
        let uri = p.at(&["textDocument", "uri"]).and_then(Json::as_str).ok_or_else(|| bad("missing textDocument.uri"))?;
        let text = match self.docs.get(uri) {
            Some(t) => t.clone(),
            None => uri_to_path(uri).and_then(|p| std::fs::read_to_string(p).ok()).ok_or((REQUEST_FAILED, "document is not open".to_string()))?,
        };
        match mizan_syntax::fmt::format(&text) {
            Ok(s) if s != text => Ok(Json::Arr(vec![Json::obj([("range", self.range_json(&text, 0, text.len())), ("newText", s.into())])])),
            _ => Ok(Json::Arr(Vec::new())),
        }
    }

    /// Quick fixes for the diagnostics in a range: import a missing std or project item (M0101),
    /// add the arms a match is missing (M0401), name the arguments the named-argument rule wants
    /// named (M0201).
    fn code_action(&mut self, p: &Json) -> RpcResult {
        let uri = p.at(&["textDocument", "uri"]).and_then(Json::as_str).ok_or_else(|| bad("missing textDocument.uri"))?.to_string();
        let (key, _, name) = self.unit_key(&uri);
        if !self.units.contains_key(&key) {
            self.refresh(&uri, false);
        }
        let a = self.units[&key].cur.clone();
        let f = a.file_id(&name).ok_or_else(|| (REQUEST_FAILED, format!("`{name}` is not part of its analysis")))?;
        let text = a.text(f).to_string();
        let ix = LineIndex::new(&text);
        let lo = self.offset(&ix, &text, p.at(&["range", "start"])).unwrap_or(0);
        let hi = self.offset(&ix, &text, p.at(&["range", "end"])).unwrap_or(lo);
        let mut actions: Vec<Json> = Vec::new();
        let mut push = |srv: &Self, title: String, at: usize, to: usize, new_text: String| {
            let edit = Json::obj([("range", srv.range_json(&text, at, to)), ("newText", new_text.into())]);
            let mut changes = Json::obj([]);
            changes.set(&uri, Json::Arr(vec![edit]));
            actions.push(Json::obj([("title", title.into()), ("kind", "quickfix".into()), ("edit", Json::obj([("changes", changes)]))]));
        };
        let ticked = |m: &str| -> Vec<String> { m.split('`').skip(1).step_by(2).map(String::from).collect() };
        for d in &a.diags {
            let (s, e) = (d.span.start as usize, d.span.end as usize);
            if d.span.file != f || e < lo || s > hi {
                continue;
            }
            match d.code {
                "M0101" | "M0102" if d.message.starts_with("unknown") => {
                    let Some(n) = ticked(&d.message).into_iter().next() else { continue };
                    let at = import_offset(&text);
                    for m in import_candidates(&a, f, &n) {
                        push(self, format!("Import `{n}` from `{m}`"), at, at, format!("import {m}.{{{n}}}\n"));
                    }
                }
                "M0201" => {
                    if let Some(arg) = d.message.split("write `").nth(1).and_then(|r| r.split(':').next()) {
                        push(self, format!("Name the argument `{arg}`"), s, s, format!("{arg}: "));
                    }
                }
                "M0202" if d.message.starts_with("missing argument") => {
                    // All the arguments this call is missing, each named, before its `)`.
                    let Some(close) = text[s..e].rfind(')').map(|k| s + k) else { continue };
                    let names: Vec<String> = a
                        .diags
                        .iter()
                        .filter(|x| x.span == d.span && x.code == d.code && x.message.starts_with("missing argument"))
                        .filter_map(|x| ticked(&x.message).into_iter().next())
                        .collect();
                    if names.first() != ticked(&d.message).first() {
                        continue;
                    }
                    let empty = text[s..close].trim_end().ends_with('(');
                    let args: Vec<String> = names.iter().map(|n| format!("{n}: panic(\"todo: {n}\")")).collect();
                    let sep = if empty { "" } else { ", " };
                    let title = if names.len() == 1 { format!("Add the missing argument `{}`", names[0]) } else { format!("Add the missing arguments {}", names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")) };
                    push(self, title, close, close, format!("{sep}{}", args.join(", ")));
                }
                "M0401" => {
                    let Some(close) = text[s..e].rfind('}').map(|k| s + k) else { continue };
                    let line_start = text[..close].rfind('\n').map_or(0, |k| k + 1);
                    let indent: String = text[line_start..close].chars().take_while(|c| *c == ' ').collect();
                    let mut pats = ticked(&d.message);
                    if pats.is_empty() || pats == ["_"] {
                        pats = vec!["_".to_string()];
                    }
                    let arms: String = pats.iter().map(|p| format!("{indent}  {p} => panic(\"unhandled: {}\"),\n", p.replace('"', ""))).collect();
                    let title = if pats.len() == 1 { format!("Add the missing arm {}", pats[0]) } else { format!("Add the {} missing arms", pats.len()) };
                    push(self, title, line_start, line_start, arms);
                }
                _ => {}
            }
        }
        Ok(Json::Arr(actions))
    }

    /// The symbol at the position if it may be renamed.
    fn renameable(&mut self, p: &Json) -> Result<(Rc<Analysis>, Loc, usize), (i64, String)> {
        let (a, f, off) = self.doc_pos(p)?;
        let Some((l, si)) = a.ref_at(f, off) else { return Err((REQUEST_FAILED, "no renameable symbol here".into())) };
        let s = &a.index.syms[si];
        let user = name_uri(&a.sm.file(s.def.file).name).is_some();
        // `WebUrl` of `import std.url.{Url as WebUrl}` belongs to this module.
        if a.text(f).get(l.start as usize..l.end as usize).is_some_and(|t| t != plain(&s.name) && a.is_alias(f, t)) {
            return Ok((a, l, si));
        }
        let kind_ok = matches!(s.kind, Kind::Local | Kind::Param | Kind::Fn | Kind::Record | Kind::Enum | Kind::Alias | Kind::Trait | Kind::Actor);
        if !user || !kind_ok || is_keyword(&s.name) || s.def.width() == 0 {
            return Err((REQUEST_FAILED, format!("`{}` cannot be renamed (only locals, parameters and your own functions and types can)", s.name)));
        }
        Ok((a, l, si))
    }

    fn prepare_rename(&mut self, p: &Json) -> RpcResult {
        let (a, l, _) = self.renameable(p)?;
        Ok(Json::obj([("range", self.loc_range(&a, l)), ("placeholder", a.text(l.file).get(l.start as usize..l.end as usize).unwrap_or("").into())]))
    }

    fn rename(&mut self, p: &Json) -> RpcResult {
        let new = p.get("newName").and_then(Json::as_str).ok_or_else(|| bad("missing newName"))?.to_string();
        let (a, at, si) = self.renameable(p)?;
        if !is_ident(&new) || is_keyword(&new) {
            return Err((REQUEST_FAILED, format!("`{new}` is not a valid name")));
        }
        let old = a.text(at.file).get(at.start as usize..at.end as usize).unwrap_or("");
        let alias = old != plain(&a.index.syms[si].name);
        let mut changes: Vec<(String, Json)> = Vec::new();
        for l in Self::refs_of(&a, si, true) {
            if a.text(l.file).get(l.start as usize..l.end as usize) != Some(old) || alias && l.file != at.file {
                continue;
            }
            let Some(uri) = self.uri_of(&a.sm.file(l.file).name) else { continue };
            let edit = Json::obj([("range", self.loc_range(&a, l)), ("newText", new.clone().into())]);
            match changes.iter_mut().find(|(u, _)| *u == uri) {
                Some((_, Json::Arr(es))) => es.push(edit),
                _ => changes.push((uri, Json::Arr(vec![edit]))),
            }
        }
        Ok(Json::obj([("changes", Json::Obj(changes))]))
    }
}

/// Where a new `import` line goes: after the last import, else after the `module` line.
fn import_offset(text: &str) -> usize {
    let mut at = 0;
    let mut off = 0;
    for line in text.split_inclusive('\n') {
        off += line.len();
        let t = line.trim_start();
        if t.starts_with("import ") || t.starts_with("module ") {
            at = off;
        } else if !t.is_empty() && !t.starts_with("//") {
            break;
        }
    }
    at
}

/// Modules that export an item named `n`: std modules written in Mizan, then project modules.
fn import_candidates(a: &Analysis, f: u16, n: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (m, src) in mizan_check::STD_SOURCES {
        let exports = src.lines().any(|l| {
            let mut w = l.split_whitespace();
            w.next() == Some("pub")
                && matches!(w.next(), Some("fn" | "record" | "enum" | "type" | "trait" | "const" | "actor"))
                && w.next().is_some_and(|x| x.split(|c: char| !(c.is_alphanumeric() || c == '_')).next() == Some(n))
        });
        if exports {
            out.push(m.to_string());
        }
    }
    let own = a.module_of(f).and_then(|i| a.mods[i].name.clone());
    for m in &a.mods {
        let Some(path) = &m.name else { continue };
        if Some(path) == own.as_ref() || path.first().is_some_and(|x| x == "std" || x == "prelude") {
            continue;
        }
        let has = m.items.iter().any(|it| {
            it.is_pub
                && match &it.kind {
                    ItemKind::Fn(d) => plain(&d.name) == n,
                    ItemKind::Record(r) => plain(&r.name) == n,
                    ItemKind::Enum(e) => plain(&e.name) == n,
                    ItemKind::Alias(x) => plain(&x.name) == n,
                    ItemKind::Trait(t) => plain(&t.name) == n,
                    ItemKind::Actor(x) => plain(&x.name) == n,
                    _ => false,
                }
        });
        let p = path.join(".");
        if has && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
mod uri_tests {
    use super::{windows_path, windows_uri_path};

    #[test]
    fn windows_paths_and_uris() {
        assert_eq!(windows_path("/c:/a b/m.mz"), r"c:\a b\m.mz");
        assert_eq!(windows_path("C:/a"), r"C:\a");
        assert_eq!(windows_path("server/share/m.mz"), r"\\server\share\m.mz");
        assert_eq!(windows_uri_path(r"C:\a\m.mz"), "/C:/a/m.mz");
        assert_eq!(windows_uri_path(r"\\?\C:\a\m.mz"), "/C:/a/m.mz");
        assert_eq!(windows_uri_path(r"\\server\share\m.mz"), "server/share/m.mz");
        assert_eq!(windows_uri_path(r"\\?\UNC\server\share\m.mz"), "server/share/m.mz");
    }
}
