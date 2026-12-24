//! Doc tests: the examples in doc comments and in Markdown files, as checkable source.
//!
//! In a `.mz` file, a fenced code block in a `///` or `//!` comment is an example. It is a list of
//! statements, run as a `test` block inside the documented module (so private items are in
//! scope, as in Python's doctest). A line `expr // => want` asserts `expr == want`. A line that
//! starts with `# ` runs but is hidden in the rendered docs. Attributes after the language,
//! comma separated (```` ```mizan,panics ````), change what is expected:
//!
//! | Attribute | Meaning |
//! | --- | --- |
//! | `ignore` | not checked, not run |
//! | `no_run` | type-checked, not run |
//! | `panics` | must panic |
//!
//! A fence whose language is not `mizan` (or empty) is not an example.
//!
//! In a Markdown file every ```` ```mizan ```` fence is a whole program. It is type-checked; when
//! it has `main` it runs, and when the next fence is ```` ```output ```` the output must match
//! exactly. `test` runs its `test` blocks instead; `error=M0301` (several separated by `+`)
//! expects exactly those diagnostic codes; `panics` expects `main` to panic; `prove` runs the
//! verifier and expects every obligation proved, or with `error=M0901` exactly those failures
//! (skipped without an SMT solver); `no_run` only type-checks it; `ignore` skips it.

/// One example.
#[derive(Debug, Clone)]
pub struct Example {
    /// The item it documents (`module` for module docs, or the fence's file for Markdown).
    pub item: String,
    /// 1-based line of the opening fence.
    pub line: u32,
    /// 1-based line of the closing fence.
    pub end: u32,
    pub attrs: Vec<String>,
    /// (1-based line, code with the comment marker replaced by spaces).
    pub code: Vec<(u32, String)>,
    /// Markdown only: the text of an ```` ```output ```` fence right after this one.
    pub output: Option<String>,
}

impl Example {
    pub fn has(&self, a: &str) -> bool {
        self.attrs.iter().any(|x| x == a)
    }
    /// The diagnostic codes an `error=...` attribute expects, sorted.
    pub fn errors(&self) -> Option<Vec<String>> {
        let a = self.attrs.iter().find_map(|x| x.strip_prefix("error="))?;
        let mut v: Vec<String> = a.split('+').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        v.sort();
        Some(v)
    }
    /// The test name the runner reports.
    pub fn test_name(&self, file: &str) -> String {
        format!("doc {} ({file}:{})", self.item, self.line)
    }
}

fn split_info(info: &str) -> Option<Vec<String>> {
    let mut parts = info.split(',').map(|s| s.trim().to_string());
    let lang = parts.next().unwrap_or_default();
    if lang.is_empty() || lang == "mizan" || lang == "mz" {
        Some(parts.filter(|s| !s.is_empty()).collect())
    } else {
        None
    }
}

/// The name of the item declared on `line`, if it is a declaration.
fn decl_name(line: &str) -> Option<String> {
    let mut ws = line.split(|c: char| c.is_whitespace() || c == '(' || c == '[' || c == '{' || c == ':' || c == '=').filter(|w| !w.is_empty());
    while let Some(w) = ws.next() {
        if matches!(w, "fn" | "record" | "enum" | "type" | "trait" | "actor" | "on" | "const" | "law") {
            return ws.next().map(str::to_string);
        }
        if !(w == "pub" || w == "resource" || w == "ghost" || w == "lemma" || w.starts_with('@')) {
            return None;
        }
    }
    None
}

/// The examples in the doc comments of Mizan source `text`.
pub fn examples(text: &str) -> Vec<Example> {
    let ls: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < ls.len() {
        let t = ls[i].trim_start();
        let marker = if t.starts_with("///") && !t.starts_with("////") {
            "///"
        } else if t.starts_with("//!") {
            "//!"
        } else {
            i += 1;
            continue;
        };
        let body = |l: &str| -> Option<(usize, String)> {
            let lead = l.len() - l.trim_start().len();
            let r = l.trim_start().strip_prefix(marker)?;
            let (r, extra) = match r.strip_prefix(' ') {
                Some(x) => (x, 1),
                None => (r, 0),
            };
            Some((lead + marker.len() + extra, r.to_string()))
        };
        let Some((_, first)) = body(ls[i]) else {
            i += 1;
            continue;
        };
        let Some(info) = first.trim_start().strip_prefix("```") else {
            i += 1;
            continue;
        };
        let attrs = split_info(info.trim());
        let start = i;
        let mut code = Vec::new();
        i += 1;
        let mut closed = false;
        while i < ls.len() {
            let Some((col, r)) = body(ls[i]) else { break };
            if r.trim_start().starts_with("```") {
                closed = true;
                break;
            }
            code.push((i as u32 + 1, format!("{}{}", " ".repeat(col), r)));
            i += 1;
        }
        let end = i;
        i += 1;
        let Some(attrs) = attrs else { continue };
        if !closed {
            continue;
        }
        // The documented item: the first declaration after the comment run.
        let mut k = end + 1;
        while k < ls.len() && (ls[k].trim_start().starts_with("//") || ls[k].trim_start().starts_with('@')) {
            k += 1;
        }
        let item = if marker == "//!" { "module".to_string() } else { ls.get(k).and_then(|l| decl_name(l)).unwrap_or_else(|| "item".into()) };
        out.push(Example { item, line: start as u32 + 1, end: end as u32 + 1, attrs, code, output: None });
    }
    out
}

/// The examples of a Markdown file: every ```` ```mizan ```` fence, with the ```` ```output ````
/// fence that directly follows it.
pub fn markdown_examples(text: &str, file: &str) -> Vec<Example> {
    let ls: Vec<&str> = text.lines().collect();
    let mut out: Vec<Example> = Vec::new();
    let mut i = 0;
    while i < ls.len() {
        let t = ls[i].trim_start();
        let Some(info) = t.strip_prefix("```") else {
            i += 1;
            continue;
        };
        let ind = ls[i].len() - t.len();
        let info = info.trim();
        let start = i;
        let mut code = Vec::new();
        i += 1;
        while i < ls.len() && !ls[i].trim_start().starts_with("```") {
            let l = ls[i];
            let lead = (l.len() - l.trim_start().len()).min(ind);
            code.push((i as u32 + 1, format!("{}{}", " ".repeat(lead), &l[lead..])));
            i += 1;
        }
        let end = i;
        i += 1;
        if info == "output" {
            // Output of the example right before, if nothing but blank lines is between them.
            if let Some(prev) = out.last_mut() {
                if prev.output.is_none() && ls[prev.end as usize..start].iter().all(|l| l.trim().is_empty()) {
                    let text: Vec<&str> = code.iter().map(|(_, c)| c.as_str()).collect();
                    let mut s = text.join("\n");
                    s.push('\n');
                    prev.output = Some(s);
                }
            }
            continue;
        }
        if info.is_empty() || info == "text" {
            continue;
        }
        let Some(attrs) = split_info(info) else { continue };
        let _ = file;
        out.push(Example { item: "example".into(), line: start as u32 + 1, end: end as u32 + 1, attrs, code, output: None });
    }
    out
}

/// Does `w` need parentheses on the right of `==`? Only when it has an operator that binds
/// looser than `==` (or as loose) outside brackets and strings.
fn needs_parens(w: &str) -> bool {
    let (mut depth, mut in_str, mut prev) = (0i32, false, ' ');
    let b: Vec<char> = w.chars().collect();
    for (i, &c) in b.iter().enumerate() {
        match c {
            '"' if prev != '\\' => in_str = !in_str,
            '(' | '[' | '{' if !in_str => depth += 1,
            ')' | ']' | '}' if !in_str => depth -= 1,
            _ if !in_str && depth == 0 => {
                let rest: String = b[i..].iter().collect();
                let word_start = i == 0 || !(b[i - 1].is_alphanumeric() || b[i - 1] == '_');
                if ["==", "!=", "<", ">", "|>", ".."].iter().any(|o| rest.starts_with(o)) || (word_start && ["and ", "or ", "not "].iter().any(|o| rest.starts_with(o))) {
                    return true;
                }
            }
            _ => {}
        }
        prev = c;
    }
    false
}

/// One line of an example as test source: `expr // => want` becomes
/// `let got = expr; assert got == want`,
/// and a hidden line's `#` becomes a space.
fn line_source(code: &str) -> String {
    let lead = code.len() - code.trim_start().len();
    let mut body = code[lead..].to_string();
    if body.starts_with("# ") || body == "#" {
        body = format!(" {}", &body[1..]);
    }
    if let Some(k) = find_arrow(&body) {
        let (e, w) = (body[..k].trim_end(), body[k + 5..].trim());
        if !e.is_empty() && !w.is_empty() {
            // `;` separates statements, so the line keeps its number; a failure then shows
            // `where got = ...`.
            body = format!("let got = {e}; assert got == {}", if needs_parens(w) { format!("({w})") } else { w.to_string() });
        }
    }
    format!("{}{}", " ".repeat(lead), body)
}

/// Position of `// =>` outside a string literal.
fn find_arrow(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut in_str = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'/' if !in_str && s[i..].starts_with("// =>") => return Some(i),
            b'/' if !in_str && s[i..].starts_with("//") => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

/// A source text with as many lines as `total_lines` in which each example is a `test` block on
/// its own lines: the opening fence becomes `test "<name>" {`, the code keeps its line and
/// column, and the closing fence becomes `}`. Other lines are blank. `head` (an import line) is
/// put on line 1 when given.
pub fn test_source(total_lines: usize, exs: &[(&Example, String)], head: Option<&str>) -> String {
    let mut ls: Vec<String> = vec![String::new(); total_lines.max(1) + 1];
    if let Some(h) = head {
        ls[0] = h.to_string();
    }
    for (ex, name) in exs {
        let open = ex.line as usize - 1;
        ls[open] = format!("test \"{}\" {{", name.replace(['\\', '"', '$'], ""));
        for (l, c) in &ex.code {
            ls[*l as usize - 1] = line_source(c);
        }
        ls[ex.end as usize - 1] = "}".into();
    }
    ls.join("\n")
}

/// A Markdown example as a whole program, on the lines it has in the file.
pub fn program_source(total_lines: usize, ex: &Example) -> String {
    let mut ls: Vec<String> = vec![String::new(); total_lines.max(1) + 1];
    for (l, c) in &ex.code {
        ls[*l as usize - 1] = c.clone();
    }
    ls.join("\n")
}
