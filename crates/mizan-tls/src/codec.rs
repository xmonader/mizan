//! Reading and writing TLS wire structures.

pub struct Buf<'a> {
    d: &'a [u8],
    pos: usize,
}

/// A malformed message (reported with a `decode_error` alert).
#[derive(Debug)]
pub struct Short;

pub type Res<T> = Result<T, Short>;

impl<'a> Buf<'a> {
    pub fn new(d: &'a [u8]) -> Buf<'a> {
        Buf { d, pos: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.d.len()
    }

    pub fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(Short)?;
        if end > self.d.len() {
            return Err(Short);
        }
        let s = &self.d[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    pub fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Res<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub fn u24(&mut self) -> Res<usize> {
        let b = self.take(3)?;
        Ok((usize::from(b[0]) << 16) | (usize::from(b[1]) << 8) | usize::from(b[2]))
    }

    pub fn vec8(&mut self) -> Res<&'a [u8]> {
        let n = usize::from(self.u8()?);
        self.take(n)
    }

    pub fn vec16(&mut self) -> Res<&'a [u8]> {
        let n = usize::from(self.u16()?);
        self.take(n)
    }

    pub fn vec24(&mut self) -> Res<&'a [u8]> {
        let n = self.u24()?;
        self.take(n)
    }

    pub fn done(&self) -> Res<()> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(Short)
        }
    }
}

pub fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub fn vec8(out: &mut Vec<u8>, data: &[u8]) {
    out.push(data.len() as u8);
    out.extend_from_slice(data);
}

pub fn vec16(out: &mut Vec<u8>, data: &[u8]) {
    put16(out, data.len() as u16);
    out.extend_from_slice(data);
}

pub fn vec24(out: &mut Vec<u8>, data: &[u8]) {
    let n = data.len();
    out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8]);
    out.extend_from_slice(data);
}

/// A handshake message: type, 24-bit length, body.
pub fn handshake(typ: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![typ];
    vec24(&mut m, body);
    m
}

pub fn ext(out: &mut Vec<u8>, typ: u16, data: &[u8]) {
    put16(out, typ);
    vec16(out, data);
}

/// Extensions as (type, data), refusing duplicates.
pub fn extensions(d: &[u8]) -> Res<Vec<(u16, &[u8])>> {
    let mut b = Buf::new(d);
    let mut out: Vec<(u16, &[u8])> = Vec::new();
    while !b.is_empty() {
        let t = b.u16()?;
        let v = b.vec16()?;
        if out.iter().any(|(x, _)| *x == t) {
            return Err(Short);
        }
        out.push((t, v));
    }
    Ok(out)
}
