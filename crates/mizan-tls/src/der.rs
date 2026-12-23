//! A strict DER reader: single-byte tags, definite minimal lengths.

pub const BOOLEAN: u8 = 0x01;
pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
pub const SEQUENCE: u8 = 0x30;
pub const UTC_TIME: u8 = 0x17;
pub const GENERALIZED_TIME: u8 = 0x18;

#[derive(Debug)]
pub struct DerError;

pub type Res<T> = Result<T, DerError>;

#[derive(Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, pos: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn peek_tag(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// The next element: its tag, its content and its whole encoding.
    pub fn any(&mut self) -> Res<(u8, &'a [u8], &'a [u8])> {
        let start = self.pos;
        let tag = *self.data.get(self.pos).ok_or(DerError)?;
        if tag & 0x1f == 0x1f {
            return Err(DerError);
        }
        let first = *self.data.get(self.pos + 1).ok_or(DerError)?;
        self.pos += 2;
        let len = if first < 0x80 {
            usize::from(first)
        } else {
            let n = usize::from(first & 0x7f);
            if n == 0 || n > 4 {
                return Err(DerError);
            }
            let mut l = 0usize;
            for _ in 0..n {
                l = (l << 8) | usize::from(*self.data.get(self.pos).ok_or(DerError)?);
                self.pos += 1;
            }
            // Minimal: long form only from 128, and no leading zero byte.
            if l < 0x80 || l >> (8 * (n - 1)) == 0 {
                return Err(DerError);
            }
            l
        };
        let end = self.pos.checked_add(len).ok_or(DerError)?;
        if end > self.data.len() {
            return Err(DerError);
        }
        let content = &self.data[self.pos..end];
        self.pos = end;
        Ok((tag, content, &self.data[start..end]))
    }

    /// The content of the next element, which must have tag `tag`.
    pub fn expect(&mut self, tag: u8) -> Res<&'a [u8]> {
        let (t, c, _) = self.any()?;
        if t != tag {
            return Err(DerError);
        }
        Ok(c)
    }

    /// Like `expect`, returning the whole encoding.
    pub fn expect_raw(&mut self, tag: u8) -> Res<&'a [u8]> {
        let (t, _, raw) = self.any()?;
        if t != tag {
            return Err(DerError);
        }
        Ok(raw)
    }

    pub fn sequence(&mut self) -> Res<Reader<'a>> {
        Ok(Reader::new(self.expect(SEQUENCE)?))
    }

    /// The next element if it has tag `tag`.
    pub fn optional(&mut self, tag: u8) -> Res<Option<&'a [u8]>> {
        if self.peek_tag() == Some(tag) {
            Ok(Some(self.expect(tag)?))
        } else {
            Ok(None)
        }
    }

    pub fn finish(&self) -> Res<()> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(DerError)
        }
    }
}

/// A non-negative INTEGER's magnitude without leading zero bytes.
pub fn unsigned(content: &[u8]) -> Res<&[u8]> {
    if content.is_empty() || content[0] & 0x80 != 0 {
        return Err(DerError);
    }
    if content.len() > 1 && content[0] == 0 && content[1] & 0x80 == 0 {
        return Err(DerError);
    }
    let i = content.iter().position(|b| *b != 0).unwrap_or(content.len());
    Ok(&content[i..])
}

pub fn small_uint(content: &[u8]) -> Res<u64> {
    let m = unsigned(content)?;
    if m.len() > 8 {
        return Err(DerError);
    }
    Ok(m.iter().fold(0u64, |a, b| (a << 8) | u64::from(*b)))
}

/// A BIT STRING with no unused bits.
pub fn bit_string_bytes(content: &[u8]) -> Res<&[u8]> {
    match content.split_first() {
        Some((0, rest)) => Ok(rest),
        _ => Err(DerError),
    }
}

/// Write a DER length and content with `tag` (for the encodings we produce).
pub fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let b = (n as u32).to_be_bytes();
        let skip = b.iter().position(|x| *x != 0).unwrap_or(3);
        out.push(0x80 | (4 - skip) as u8);
        out.extend_from_slice(&b[skip..]);
    }
    out.extend_from_slice(content);
    out
}

/// An INTEGER from a big-endian magnitude.
pub fn integer(mag: &[u8]) -> Vec<u8> {
    let m = &mag[mag.iter().position(|b| *b != 0).unwrap_or(mag.len().saturating_sub(1))..];
    let mut c = Vec::with_capacity(m.len() + 1);
    if m.is_empty() || m[0] & 0x80 != 0 {
        c.push(0);
    }
    c.extend_from_slice(m);
    tlv(INTEGER, &c)
}
