//! The stack-switching rewrite of a linked wasm32-wasi module that uses tasks (docs/wasm.md).
//!
//! C cannot express WebAssembly continuations, so `src/wasm/switch.c` defines placeholder
//! functions, exported as `mz_ss_new`, `mz_ss_resume`, `mz_ss_suspend` and `mz_ss_drop`, and the
//! runtime exports the continuation entry `mz_ss_entry`. This pass adds a continuation type for
//! the entry's function type, a table of continuations and a tag, and replaces the placeholder
//! bodies with instructions of the stack-switching proposal:
//!
//! - `mz_ss_new(k)`: grow the table if needed, `table.set k (cont.new (ref.func entry))`;
//! - `mz_ss_resume(k)`: `resume` the continuation in slot `k` with a handler for the tag; 0 when
//!   it returned, 1 when it suspended (the new continuation goes back into slot `k`);
//! - `mz_ss_suspend()`: `suspend` the tag;
//! - `mz_ss_drop(k)`: `table.set k (ref.null)`.
//!
//! Only appended items (a type, a table, a tag) and replaced code bodies change, so no existing
//! index moves. The module then needs a runtime with stack switching
//! (`wasmtime run -W stack-switching=y`).

fn uleb(mut n: u64, out: &mut Vec<u8>) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn sleb(mut n: i64, out: &mut Vec<u8>) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if (n == 0 && b & 0x40 == 0) || (n == -1 && b & 0x40 != 0) {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn u(n: u64) -> Vec<u8> {
    let mut v = Vec::new();
    uleb(n, &mut v);
    v
}

fn s33(n: u32) -> Vec<u8> {
    let mut v = Vec::new();
    sleb(i64::from(n), &mut v);
    v
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, String> {
        let x = *self.b.get(self.i).ok_or("truncated wasm module")?;
        self.i += 1;
        Ok(x)
    }
    fn uleb(&mut self) -> Result<u64, String> {
        let (mut r, mut s) = (0u64, 0u32);
        loop {
            let x = self.byte()?;
            if s < 64 {
                r |= u64::from(x & 0x7f) << s;
            }
            s += 7;
            if x & 0x80 == 0 {
                return Ok(r);
            }
        }
    }
    fn u32(&mut self) -> Result<u32, String> {
        u32::try_from(self.uleb()?).map_err(|_| "bad wasm index".to_string())
    }
    fn skip(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.i.checked_add(n).filter(|e| *e <= self.b.len()).ok_or("truncated wasm module")?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    fn name(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(self.skip(n)?).into_owned())
    }
    fn limits(&mut self) -> Result<(), String> {
        let f = self.byte()?;
        self.uleb()?;
        if f & 1 != 0 {
            self.uleb()?;
        }
        Ok(())
    }
}

/// Section order of the binary format (custom sections excepted).
fn rank(id: u8) -> u8 {
    match id {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 5,
        13 => 6, // tag
        6 => 7,
        7 => 8,
        8 => 9,
        9 => 10,
        12 => 11, // data count
        10 => 12,
        11 => 13,
        _ => 0,
    }
}

/// Insert a new section where the binary format orders it (custom sections stay where they are).
fn insert(secs: &mut Vec<(u8, Vec<u8>)>, id: u8, payload: Vec<u8>) {
    let at = secs.iter().position(|s| s.0 != 0 && rank(s.0) > rank(id)).unwrap_or(secs.len());
    secs.insert(at, (id, payload));
}

/// Apply the rewrite to the linked module `wasm`.
pub fn add_stack_switching(wasm: &[u8]) -> Result<Vec<u8>, String> {
    if wasm.len() < 8 || &wasm[..8] != b"\0asm\x01\0\0\0" {
        return Err("not a wasm module".into());
    }
    let mut secs: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut r = Reader { b: wasm, i: 8 };
    while r.i < wasm.len() {
        let id = r.byte()?;
        let n = r.u32()? as usize;
        secs.push((id, r.skip(n)?.to_vec()));
    }
    let find = |secs: &[(u8, Vec<u8>)], id: u8| secs.iter().position(|s| s.0 == id);
    // Imported functions and tables come first in their index spaces.
    let (mut nimp_f, mut nimp_t) = (0u32, 0u32);
    if let Some(i) = find(&secs, 2) {
        let mut r = Reader { b: &secs[i].1, i: 0 };
        for _ in 0..r.u32()? {
            r.name()?;
            r.name()?;
            match r.byte()? {
                0 => {
                    r.uleb()?;
                    nimp_f += 1;
                }
                1 => {
                    // reftype (one byte here: funcref or externref), then limits
                    r.byte()?;
                    r.limits()?;
                    nimp_t += 1;
                }
                2 => r.limits()?,
                3 => {
                    r.byte()?;
                    r.byte()?;
                }
                4 => {
                    r.byte()?;
                    r.uleb()?;
                }
                k => return Err(format!("unexpected import kind {k}")),
            }
        }
    }
    let func_types: Vec<u32> = match find(&secs, 3) {
        Some(i) => {
            let mut r = Reader { b: &secs[i].1, i: 0 };
            (0..r.u32()?).map(|_| r.u32()).collect::<Result<_, _>>()?
        }
        None => Vec::new(),
    };
    let mut exports = std::collections::HashMap::new();
    if let Some(i) = find(&secs, 7) {
        let mut r = Reader { b: &secs[i].1, i: 0 };
        for _ in 0..r.u32()? {
            let name = r.name()?;
            let kind = r.byte()?;
            let idx = r.u32()?;
            if kind == 0 {
                exports.insert(name, idx);
            }
        }
    }
    let func = |n: &str| exports.get(n).copied().ok_or_else(|| format!("the wasm module has no `{n}` (stack switching)"));
    let entry = func("mz_ss_entry")?;
    let defined = |f: u32| f.checked_sub(nimp_f).map(|x| x as usize).filter(|x| *x < func_types.len()).ok_or_else(|| "a stack-switching stub is not defined in the module".to_string());
    let ft = func_types[defined(entry)?];
    // The continuation type, appended to the type section.
    let ti = find(&secs, 1).ok_or("the wasm module has no type section")?;
    let ntypes = {
        let mut r = Reader { b: &secs[ti].1, i: 0 };
        let n = r.u32()?;
        let rest = secs[ti].1[r.i..].to_vec();
        let mut t = u(u64::from(n) + 1);
        t.extend_from_slice(&rest);
        t.push(0x5D);
        t.extend(s33(ft));
        secs[ti].1 = t;
        n
    };
    let ct = ntypes;
    // The table of continuations.
    let table_entry = {
        let mut e = vec![0x63];
        e.extend(s33(ct));
        e.extend([0x00, 0x00]);
        e
    };
    let tab = match find(&secs, 4) {
        Some(i) => {
            let mut r = Reader { b: &secs[i].1, i: 0 };
            let n = r.u32()?;
            let mut t = u(u64::from(n) + 1);
            t.extend_from_slice(&secs[i].1[r.i..]);
            t.extend(&table_entry);
            secs[i].1 = t;
            nimp_t + n
        }
        None => {
            let mut t = u(1);
            t.extend(&table_entry);
            insert(&mut secs, 4, t);
            nimp_t
        }
    };
    // The tag (no tag section exists in a module built from C).
    if find(&secs, 13).is_some() {
        return Err("the wasm module already has tags".into());
    }
    let mut tag = u(1);
    tag.push(0x00);
    tag.extend(u(u64::from(ft)));
    insert(&mut secs, 13, tag);
    // The stub bodies.
    let (t, c) = (u(u64::from(tab)), u(u64::from(ct)));
    let refnull = |o: &mut Vec<u8>| {
        o.push(0xD0);
        o.extend(s33(ct));
    };
    let mut new = vec![0x20, 0x00, 0xFC, 0x10];
    new.extend(&t);
    new.extend([0x4F, 0x04, 0x40]); // slot >= table.size: grow to slot + 1
    refnull(&mut new);
    new.extend([0x20, 0x00, 0x41, 0x01, 0x6A, 0xFC, 0x10]);
    new.extend(&t);
    new.extend([0x6B, 0xFC, 0x0F]);
    new.extend(&t);
    new.extend([0x1A, 0x0B, 0x20, 0x00, 0xD2]);
    new.extend(u(u64::from(entry)));
    new.push(0xE0);
    new.extend(&c);
    new.push(0x26);
    new.extend(&t);
    new.extend([0x41, 0x00, 0x0B]);
    let mut res = vec![0x02, 0x64];
    res.extend(s33(ct));
    res.extend([0x20, 0x00, 0x25]);
    res.extend(&t);
    res.push(0xE3);
    res.extend(&c);
    res.extend([0x01, 0x00, 0x00, 0x00]); // one handler: (on tag 0 -> label 0)
    res.extend([0x41, 0x00, 0x0F, 0x0B, 0x21, 0x01, 0x20, 0x00, 0x20, 0x01, 0x26]);
    res.extend(&t);
    res.extend([0x41, 0x01, 0x0B]);
    let sus = vec![0xE2, 0x00, 0x0B];
    let mut drop = vec![0x20, 0x00];
    refnull(&mut drop);
    drop.push(0x26);
    drop.extend(&t);
    drop.push(0x0B);
    let body = |locals: &[u8], code: &[u8]| {
        let mut b = locals.to_vec();
        b.extend_from_slice(code);
        let mut o = u(b.len() as u64);
        o.extend(b);
        o
    };
    let mut res_locals = vec![0x01, 0x01, 0x63];
    res_locals.extend(s33(ct));
    let mut repl = std::collections::HashMap::new();
    repl.insert(defined(func("mz_ss_new")?)?, body(&[0x00], &new));
    repl.insert(defined(func("mz_ss_resume")?)?, body(&res_locals, &res));
    repl.insert(defined(func("mz_ss_suspend")?)?, body(&[0x00], &sus));
    repl.insert(defined(func("mz_ss_drop")?)?, body(&[0x00], &drop));
    let ci = find(&secs, 10).ok_or("the wasm module has no code section")?;
    let code = {
        let src = &secs[ci].1;
        let mut r = Reader { b: src, i: 0 };
        let n = r.u32()?;
        let mut o = u(u64::from(n));
        for k in 0..n as usize {
            let start = r.i;
            let len = r.u32()? as usize;
            r.skip(len)?;
            match repl.get(&k) {
                Some(b) => o.extend(b),
                None => o.extend_from_slice(&src[start..r.i]),
            }
        }
        o
    };
    secs[ci].1 = code;
    let mut out = wasm[..8].to_vec();
    for (id, p) in secs {
        out.push(id);
        uleb(p.len() as u64, &mut out);
        out.extend(p);
    }
    Ok(out)
}
