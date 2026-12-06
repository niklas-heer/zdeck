//! Low-level byte scanners for quoted strings and expansions.
//!
//! Every syntactically significant Zsh character is ASCII, and ASCII bytes never
//! occur inside multi-byte UTF-8 sequences. Scanners therefore walk raw bytes and
//! only ever report positions that sit next to an ASCII byte or at the end of the
//! input, which keeps every returned offset on a UTF-8 character boundary.

/// Lexical construct still open when the input ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenKind {
    /// `'...'`
    Single,
    /// `"..."`
    Double,
    /// `$'...'`
    Ansi,
    /// Command substitution: `$(...)`, `` `...` ``, `<(...)`, `>(...)`, `=(...)`.
    Subst,
    /// Parameter expansion `${...}`.
    Param,
    /// Arithmetic, glob qualifier, or array group: `$((...))`, `((...))`, `*(...)`, `a=(...)`.
    Group,
}

/// An unterminated construct with the byte offset where its body starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Open {
    pub(super) kind: OpenKind,
    pub(super) body_start: usize,
}

/// Byte scanner that records unterminated constructs innermost-first.
pub(super) struct Scan<'a> {
    bytes: &'a [u8],
    /// Constructs left open at end of input, innermost first.
    pub(super) opens: Vec<Open>,
}

/// Returns `i + n` clamped to `len`.
pub(super) fn adv(i: usize, n: usize, len: usize) -> usize {
    i.saturating_add(n).min(len)
}

/// Returns `true` for bytes that may start a parameter name.
pub(super) const fn is_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

/// Returns `true` for bytes that may continue a parameter name.
pub(super) const fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl<'a> Scan<'a> {
    pub(super) const fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            opens: Vec::new(),
        }
    }

    pub(super) fn at(&self, i: usize) -> Option<u8> {
        self.bytes.get(i).copied()
    }

    pub(super) const fn len(&self) -> usize {
        self.bytes.len()
    }

    fn next(&self, i: usize, n: usize) -> usize {
        adv(i, n, self.len())
    }

    /// Records an unterminated construct and returns the end of input.
    pub(super) fn open(&mut self, kind: OpenKind, body_start: usize) -> usize {
        self.opens.push(Open { kind, body_start });
        self.len()
    }

    /// Scans a single-quoted body starting after the opening quote.
    pub(super) fn single(&mut self, start: usize) -> usize {
        let mut j = start;
        loop {
            match self.at(j) {
                None => return self.open(OpenKind::Single, start),
                Some(b'\'') => return self.next(j, 1),
                Some(_) => j = self.next(j, 1),
            }
        }
    }

    /// Scans an ANSI-C `$'...'` body starting after the opening quote.
    pub(super) fn ansi(&mut self, start: usize) -> usize {
        let mut j = start;
        loop {
            match self.at(j) {
                None => return self.open(OpenKind::Ansi, start),
                Some(b'\'') => return self.next(j, 1),
                Some(b'\\') => j = self.next(j, 2),
                Some(_) => j = self.next(j, 1),
            }
        }
    }

    /// Scans a double-quoted body starting after the opening quote.
    pub(super) fn double(&mut self, start: usize) -> usize {
        let mut j = start;
        loop {
            match self.at(j) {
                None => return self.open(OpenKind::Double, start),
                Some(b'"') => return self.next(j, 1),
                Some(b'\\') => j = self.next(j, 2),
                Some(b'$') => j = self.dollar(j, true).unwrap_or_else(|| self.next(j, 1)),
                Some(b'`') => j = self.backtick(self.next(j, 1)),
                Some(_) => j = self.next(j, 1),
            }
        }
    }

    /// Scans a backtick command substitution body starting after the opening backtick.
    pub(super) fn backtick(&mut self, start: usize) -> usize {
        let mut j = start;
        loop {
            match self.at(j) {
                None => return self.open(OpenKind::Subst, start),
                Some(b'`') => return self.next(j, 1),
                Some(b'\\') => j = self.next(j, 2),
                Some(_) => j = self.next(j, 1),
            }
        }
    }

    /// Scans an expansion starting at the `$` at offset `j`.
    ///
    /// Returns the end offset, or `None` when the `$` is a literal character.
    pub(super) fn dollar(&mut self, j: usize, in_double: bool) -> Option<usize> {
        let after = self.next(j, 2);
        match self.at(self.next(j, 1))? {
            b'(' => Some(self.group(after, b'(', b')', OpenKind::Subst)),
            b'{' => Some(self.group(after, b'{', b'}', OpenKind::Param)),
            b'[' => Some(self.group(after, b'[', b']', OpenKind::Group)),
            b'\'' if !in_double => Some(self.ansi(after)),
            c if is_name_start(c) => {
                let mut k = after;
                while self.at(k).is_some_and(is_name_char) {
                    k = self.next(k, 1);
                }
                Some(k)
            }
            c if c.is_ascii_digit() || b"?#$!@*-".contains(&c) => Some(after),
            _ => None,
        }
    }

    /// Scans a balanced group body starting after the opening delimiter.
    pub(super) fn group(&mut self, start: usize, open: u8, close: u8, kind: OpenKind) -> usize {
        let mut depth = 1_usize;
        let mut j = start;
        loop {
            let Some(b) = self.at(j) else {
                return self.open(kind, start);
            };
            j = match b {
                b'\\' => self.next(j, 2),
                b'\'' => self.single(self.next(j, 1)),
                b'"' => self.double(self.next(j, 1)),
                b'`' => self.backtick(self.next(j, 1)),
                b'$' => self.dollar(j, false).unwrap_or_else(|| self.next(j, 1)),
                c if c == open => {
                    depth = depth.saturating_add(1);
                    self.next(j, 1)
                }
                c if c == close => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return self.next(j, 1);
                    }
                    self.next(j, 1)
                }
                _ => self.next(j, 1),
            };
        }
    }
}
