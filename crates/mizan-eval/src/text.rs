//! The text of a `String` value. Positions count code points. A long text keeps an index of them,
//! built when first needed, so `len` and `slice` in a loop do not scan the whole text each time,
//! as in the native runtime (runtime.c, "character positions").
use std::cell::OnceCell;
use std::rc::Rc;

/// Text of this many bytes or more keeps an index; a shorter one is scanned. Higher than in the
/// native runtime, because a long text here is two allocations instead of one.
const LONG: usize = 1024;
const STEP: usize = 256;

#[derive(Clone)]
pub enum Text {
    Short(Rc<str>),
    Long(Rc<Long>),
}

pub struct Long {
    s: String,
    index: OnceCell<Index>,
}

struct Index {
    chars: usize,
    /// For every `STEP` bytes, the code points that start before them.
    at: Vec<usize>,
}

/// The code points that start in `b`.
fn count(b: &[u8]) -> usize {
    b.iter().filter(|&&c| c & 0xC0 != 0x80).count()
}

impl Index {
    fn new(s: &str) -> Index {
        let mut ix = Index { chars: 0, at: Vec::with_capacity(s.len() / STEP) };
        ix.extend(s.as_bytes(), 0);
        ix
    }

    /// Take in the bytes from `old` on, which have been added to the text `b`.
    fn extend(&mut self, b: &[u8], old: usize) {
        let mut i = old;
        for j in old / STEP + 1..=b.len() / STEP {
            self.chars += count(&b[i..j * STEP]);
            i = j * STEP;
            self.at.push(self.chars);
        }
        self.chars += count(&b[i..]);
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        str::fmt(self, f)
    }
}

impl std::ops::Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        match self {
            Text::Short(s) => s,
            Text::Long(l) => &l.s,
        }
    }
}

impl<T: AsRef<str> + Into<String>> From<T> for Text {
    fn from(s: T) -> Text {
        if s.as_ref().len() < LONG {
            Text::Short(Rc::from(s.as_ref()))
        } else {
            Text::Long(Rc::new(Long { s: s.into(), index: OnceCell::new() }))
        }
    }
}

impl Text {
    fn index(&self) -> Option<&Index> {
        match self {
            Text::Short(_) => None,
            Text::Long(l) => Some(l.index.get_or_init(|| Index::new(&l.s))),
        }
    }

    /// The number of code points.
    pub fn char_count(&self) -> usize {
        match self.index() {
            Some(ix) => ix.chars,
            None => count(self.as_bytes()),
        }
    }

    /// The byte offset of code point `k`, at most `char_count()`.
    pub fn offset(&self, k: usize) -> usize {
        let (mut i, mut have) = (0, 0);
        if let Some(ix) = self.index() {
            if ix.chars == self.len() {
                return k.min(self.len()); // ASCII
            }
            let step = ix.at.partition_point(|&before| before <= k);
            if step > 0 {
                (i, have) = (step * STEP, ix.at[step - 1]);
            }
        }
        for (j, &c) in self.as_bytes().iter().enumerate().skip(i) {
            if c & 0xC0 != 0x80 {
                if have == k {
                    return j;
                }
                have += 1;
            }
        }
        self.len()
    }

    /// The code points before byte `off`, from the index when there is one already.
    pub fn position(&self, off: usize) -> usize {
        if let Text::Long(l) = self {
            if let Some(ix) = l.index.get() {
                if ix.chars == self.len() {
                    return off;
                }
                let step = off / STEP;
                let before = if step > 0 { ix.at[step - 1] } else { 0 };
                return before + count(&self.as_bytes()[step * STEP..off]);
            }
        }
        count(&self.as_bytes()[..off])
    }

    /// Whether both are one object, not only equal text.
    pub fn same(&self, other: &Text) -> bool {
        match (self, other) {
            (Text::Short(a), Text::Short(b)) => Rc::ptr_eq(a, b),
            (Text::Long(a), Text::Long(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Add `more` at the end: in place when nothing else refers to a long text, which then
    /// grows to at least twice its size, so a loop that appends copies each byte a constant
    /// number of times.
    pub fn append(&mut self, more: &str) {
        if let Text::Long(l) = self {
            if let Some(l) = Rc::get_mut(l) {
                let old = l.s.len();
                l.s.push_str(more);
                if let Some(ix) = l.index.get_mut() {
                    ix.extend(l.s.as_bytes(), old);
                }
                return;
            }
        }
        let mut s = String::with_capacity(self.len() + more.len());
        s.push_str(self);
        s.push_str(more);
        *self = Text::from(s);
    }
}
