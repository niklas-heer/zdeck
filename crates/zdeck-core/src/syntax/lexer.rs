//! Tolerant single-pass Zsh lexer.
//!
//! The lexer never fails: malformed input produces best-effort tokens and records
//! unterminated constructs so the completeness analyzer and cursor context
//! extractor can reuse the same pass.

use super::scan::{Open, OpenKind, Scan, adv, is_name_char, is_name_start};
use super::unquote::unquote;
use crate::proto::{ByteSpan, Token, TokenKind};

/// Compound construct opened by a keyword or grouping operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Block {
    /// `( ... )`
    Subshell,
    /// `{ ... }`
    Brace,
    /// `if ... fi`
    If,
    /// `while`/`until` ... `done`, or a `for`/`select` body after `do`.
    Loop,
    /// `for`/`select` header before its body opens with `do` or `{`.
    ForHead,
    /// `case ... esac`
    Case,
    /// Conditional expression `[[ ... ]]`.
    Cond,
}

/// What the next word means because of the preceding operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Expect {
    /// Nothing special.
    None,
    /// Target of a redirection or here-string.
    Target,
    /// Heredoc delimiter word; `strip` is `true` for `<<-`.
    HeredocDelim { strip: bool },
}

/// Grammar position inside compound command headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Header {
    None,
    ForVar,
    ForIn,
    ForList,
    /// After the arithmetic header of `for (( ...; ...; ... ))`.
    ForArith,
    CaseWord,
    CaseIn,
    CasePattern,
    FuncName,
}

/// Reserved word whose arguments get special treatment before the command word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prefix {
    None,
    /// `time` accepts `-p` style options before the timed pipeline.
    Time,
    /// `coproc` accepts an optional `NAME` before a compound command.
    Coproc,
}

/// Coarse classification of a lexed region used by the cursor context extractor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnitKind {
    /// Shell word (command, argument, keyword, assignment, ...).
    Word,
    /// `# ...` comment.
    Comment,
    /// Heredoc body plus closing delimiter line.
    Heredoc,
}

/// A word, comment, or heredoc region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unit {
    pub(super) span: ByteSpan,
    pub(super) kind: UnitKind,
}

/// Heredoc waiting for its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Heredoc {
    delim: String,
    strip: bool,
    quoted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegKind {
    Plain,
    Single,
    Double,
    Ansi,
    Expansion,
}

#[derive(Debug, Clone, Copy)]
struct Seg {
    start: usize,
    end: usize,
    kind: SegKind,
}

/// How to emit a classified word: plain segments before `split` use `head`,
/// plain segments after it use `tail`.
#[derive(Debug, Clone, Copy)]
struct Emit {
    head: TokenKind,
    split: Option<usize>,
    tail: TokenKind,
}

impl Emit {
    const fn whole(kind: TokenKind) -> Self {
        Self {
            head: kind,
            split: None,
            tail: kind,
        }
    }
}

/// Lexer state after consuming the entire input.
#[allow(clippy::struct_excessive_bools)]
pub(super) struct Lexer<'a> {
    src: &'a str,
    scan: Scan<'a>,
    pos: usize,
    /// Tokens in source order; never overlapping.
    pub(super) tokens: Vec<Token>,
    /// Words, comments, and heredoc regions in source order.
    pub(super) units: Vec<Unit>,
    /// Open compound constructs, innermost last.
    pub(super) stack: Vec<Block>,
    /// Heredocs still waiting for their closing delimiter.
    pub(super) heredocs: Vec<Heredoc>,
    /// `true` when the next word is in command position.
    pub(super) cmd_pos: bool,
    /// Meaning of the next word imposed by the preceding operator.
    pub(super) expect: Expect,
    /// Compound command header state.
    pub(super) header: Header,
    /// Command and argument words of the current simple command.
    pub(super) cmd_words: Vec<ByteSpan>,
    /// `true` after `--` in the current simple command.
    pub(super) end_of_opts: bool,
    /// `true` when the input ends with an unescaped backslash (or backslash-newline).
    pub(super) trailing_backslash: bool,
    /// `true` when the last significant token is `|`, `|&`, `&&`, or `||`.
    pub(super) trailing_op: bool,
    subcmd_slot: bool,
    /// Reserved word that may take options or a name before the command word.
    prefix: Prefix,
}

const fn is_pathish(raw: &str) -> bool {
    let b = raw.as_bytes();
    matches!(
        b,
        [b'/' | b'~', ..] | [b'.'] | [b'.', b'.'] | [b'.', b'/', ..] | [b'.', b'.', b'/', ..]
    )
}

fn path_or_arg(raw: &str) -> TokenKind {
    if is_pathish(raw) || raw.contains('/') {
        TokenKind::Path
    } else {
        TokenKind::Argument
    }
}

/// Returns the byte offset of `=` when `raw` starts with a Zsh assignment (`NAME=`,
/// `NAME+=`, or `NAME[subscript]=`).
pub(super) fn assignment_eq(raw: &str) -> Option<usize> {
    let bytes = raw.as_bytes();
    if !bytes.first().copied().is_some_and(is_name_start) {
        return None;
    }
    let mut i = 1_usize;
    while bytes.get(i).copied().is_some_and(is_name_char) {
        i = i.saturating_add(1);
    }
    if bytes.get(i) == Some(&b'[') {
        while bytes.get(i).is_some_and(|&b| b != b']') {
            i = i.saturating_add(1);
        }
        bytes.get(i)?;
        i = i.saturating_add(1);
    }
    if bytes.get(i) == Some(&b'+') {
        i = i.saturating_add(1);
    }
    (bytes.get(i) == Some(&b'=')).then_some(i)
}

fn is_subcommand_word(raw: &str) -> bool {
    let mut chars = raw.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl<'a> Lexer<'a> {
    /// Lexes `src` completely.
    pub(super) fn run(src: &'a str) -> Self {
        let mut lexer = Self {
            src,
            scan: Scan::new(src),
            pos: 0,
            tokens: Vec::new(),
            units: Vec::new(),
            stack: Vec::new(),
            heredocs: Vec::new(),
            cmd_pos: true,
            expect: Expect::None,
            header: Header::None,
            cmd_words: Vec::new(),
            end_of_opts: false,
            trailing_backslash: false,
            trailing_op: false,
            subcmd_slot: false,
            prefix: Prefix::None,
        };
        lexer.lex_all();
        lexer
    }

    /// Unterminated quotes and expansions, innermost first.
    pub(super) fn opens(&self) -> &[Open] {
        &self.scan.opens
    }

    fn at(&self, i: usize) -> Option<u8> {
        self.scan.at(i)
    }

    const fn len(&self) -> usize {
        self.src.len()
    }

    fn next(&self, i: usize, n: usize) -> usize {
        adv(i, n, self.len())
    }

    fn lex_all(&mut self) {
        while let Some(b) = self.at(self.pos) {
            let before = self.pos;
            match b {
                b' ' | b'\t' | b'\r' => self.pos = self.next(self.pos, 1),
                b'\n' => self.newline(),
                b'\\' if self.at(self.next(self.pos, 1)) == Some(b'\n') => {
                    self.pos = self.next(self.pos, 2);
                    if self.pos >= self.len() {
                        self.trailing_backslash = true;
                    }
                }
                b'#' => self.comment(),
                b'|' | b'&' | b';' => self.control(b),
                b'(' => self.lparen(),
                b')' => self.rparen(),
                b'<' | b'>' if self.at(self.next(self.pos, 1)) != Some(b'(') => {
                    if self.in_cond() {
                        self.cond_operator();
                    } else {
                        self.redirect(self.pos, self.pos);
                    }
                }
                b'0'..=b'9' if !self.in_cond() && self.fd_redirect().is_some() => {
                    if let Some(op) = self.fd_redirect() {
                        self.redirect(self.pos, op);
                    }
                }
                _ => self.word(),
            }
            if self.pos <= before {
                // Defensive progress guarantee: skip one character as unknown.
                let step = self
                    .src
                    .get(before..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(1, char::len_utf8);
                self.pos = self.next(before, step);
                self.push_token(before, self.pos, TokenKind::Unknown);
            }
        }
    }

    fn push_token(&mut self, start: usize, end: usize, kind: TokenKind) {
        if start < end
            && let Some(span) = ByteSpan::new(start, end)
        {
            self.tokens.push(Token { span, kind });
        }
    }

    /// Pushes a significant token, which clears any pending trailing operator.
    fn emit(&mut self, start: usize, end: usize, kind: TokenKind) {
        self.trailing_op = false;
        self.push_token(start, end, kind);
    }

    fn push_unit(&mut self, start: usize, end: usize, kind: UnitKind) {
        if let Some(span) = ByteSpan::new(start, end) {
            self.units.push(Unit { span, kind });
        }
    }

    /// Returns `true` inside `[[ ... ]]`, where `<`, `>`, `(`, `)` are operands.
    fn in_cond(&self) -> bool {
        self.stack.last() == Some(&Block::Cond)
    }

    /// Lexes a `<` or `>` string comparison inside `[[ ... ]]`.
    fn cond_operator(&mut self) {
        let start = self.pos;
        self.pos = self.next(start, 1);
        self.emit(start, self.pos, TokenKind::Operator);
        self.after_keyword(false);
    }

    fn reset_command(&mut self) {
        let in_case = matches!(self.header, Header::CaseIn | Header::CasePattern);
        if !in_case {
            self.header = Header::None;
        }
        self.cmd_pos = !in_case && !self.in_cond();
        self.expect = Expect::None;
        self.cmd_words.clear();
        self.end_of_opts = false;
        self.subcmd_slot = false;
        self.prefix = Prefix::None;
    }

    fn newline(&mut self) {
        let start = self.pos;
        self.pos = self.next(start, 1);
        self.push_token(start, self.pos, TokenKind::Operator);
        self.reset_command();
        if !self.heredocs.is_empty() {
            self.heredoc_bodies();
        }
    }

    fn comment(&mut self) {
        let start = self.pos;
        let mut end = start;
        while self.at(end).is_some_and(|b| b != b'\n') {
            end = self.next(end, 1);
        }
        self.pos = end;
        self.push_token(start, end, TokenKind::Comment);
        self.push_unit(start, end, UnitKind::Comment);
    }

    fn control(&mut self, b: u8) {
        let start = self.pos;
        let second = self.at(self.next(start, 1));
        let (len, kind, trailing) = match (b, second) {
            (b'|', Some(b'|')) | (b'&', Some(b'&')) => (2, TokenKind::Operator, true),
            (b'|', Some(b'&')) => (2, TokenKind::Pipe, true),
            (b'|', _) => (1, TokenKind::Pipe, true),
            (b'&', Some(b'>')) => {
                self.redirect(start, start);
                return;
            }
            (b';', Some(b';')) if self.at(self.next(start, 2)) == Some(b'&') => {
                (3, TokenKind::Operator, false)
            }
            (b'&', Some(b'|' | b'!')) | (b';', Some(b';' | b'&' | b'|')) => {
                (2, TokenKind::Operator, false)
            }
            _ => (1, TokenKind::Operator, false),
        };
        self.pos = self.next(start, len);
        self.emit(start, self.pos, kind);
        self.trailing_op = trailing;
        let case_sep = b == b';' && matches!(second, Some(b';' | b'&' | b'|'));
        if case_sep && self.stack.last() == Some(&Block::Case) {
            self.header = Header::CasePattern;
            self.cmd_pos = false;
            self.cmd_words.clear();
        } else if b == b'|' && self.header == Header::CasePattern {
            // Pattern alternation inside `case` branches.
        } else {
            self.reset_command();
        }
    }

    fn lparen(&mut self) {
        let start = self.pos;
        let arith_header = self.header == Header::ForVar;
        if (self.cmd_pos || arith_header) && self.at(self.next(start, 1)) == Some(b'(') {
            let end = self
                .scan
                .group(self.next(start, 1), b'(', b')', OpenKind::Group);
            self.pos = end;
            self.emit(start, end, TokenKind::Variable);
            self.cmd_pos = false;
            self.prefix = Prefix::None;
            if arith_header {
                self.header = Header::ForArith;
            }
            return;
        }
        self.pos = self.next(start, 1);
        self.emit(start, self.pos, TokenKind::Operator);
        if self.in_cond() {
            self.after_keyword(false);
        } else if self.header != Header::CasePattern {
            self.stack.push(Block::Subshell);
            self.reset_command();
        }
    }

    fn rparen(&mut self) {
        let start = self.pos;
        self.pos = self.next(start, 1);
        self.emit(start, self.pos, TokenKind::Operator);
        if self.in_cond() {
            self.after_keyword(false);
            return;
        }
        if self.header == Header::CasePattern {
            self.header = Header::None;
        } else if self.stack.last() == Some(&Block::Subshell) {
            self.stack.pop();
        }
        self.reset_command();
    }

    /// Returns the operator offset when digits at `pos` form a file-descriptor redirect.
    fn fd_redirect(&self) -> Option<usize> {
        let mut j = self.pos;
        while self.at(j).is_some_and(|b| b.is_ascii_digit()) {
            j = self.next(j, 1);
        }
        let op = self.at(j)?;
        let is_redirect = matches!(op, b'<' | b'>') && self.at(self.next(j, 1)) != Some(b'(');
        is_redirect.then_some(j)
    }

    /// Lexes a redirection operator whose optional fd digits start at `start`
    /// and whose operator characters start at `op`.
    fn redirect(&mut self, start: usize, op: usize) {
        let at = |k: usize| self.at(self.next(op, k));
        let mut expect = Expect::Target;
        let mut end = match (at(0), at(1), at(2)) {
            (Some(b'<'), Some(b'<'), Some(b'<'))
            | (Some(b'&'), Some(b'>'), Some(b'>'))
            | (Some(b'>'), Some(b'>'), Some(b'|' | b'!')) => self.next(op, 3),
            (Some(b'<'), Some(b'<'), Some(b'-')) => {
                expect = Expect::HeredocDelim { strip: true };
                self.next(op, 3)
            }
            (Some(b'<'), Some(b'<'), _) => {
                expect = Expect::HeredocDelim { strip: false };
                self.next(op, 2)
            }
            (Some(b'<' | b'>' | b'&'), Some(b'>'), _)
            | (Some(b'<' | b'>'), Some(b'&'), _)
            | (Some(b'>'), Some(b'|' | b'!'), _) => self.next(op, 2),
            _ => self.next(op, 1),
        };
        let dup = matches!((at(0), at(1)), (Some(b'<' | b'>'), Some(b'&')));
        if dup {
            let fd_start = end;
            while self.at(end).is_some_and(|b| b.is_ascii_digit()) {
                end = self.next(end, 1);
            }
            if end == fd_start && matches!(self.at(end), Some(b'-' | b'p')) {
                end = self.next(end, 1);
            }
            if end > fd_start {
                expect = Expect::None;
            }
        }
        self.pos = end;
        self.emit(start, end, TokenKind::Redirect);
        self.expect = expect;
    }

    fn heredoc_bodies(&mut self) {
        let docs = std::mem::take(&mut self.heredocs);
        let mut remaining = docs.into_iter();
        while let Some(doc) = remaining.next() {
            let body_start = self.pos;
            let mut line_start = self.pos;
            let body_kind = if doc.quoted {
                TokenKind::StringSingle
            } else {
                TokenKind::StringDouble
            };
            loop {
                let mut line_end = line_start;
                while self.at(line_end).is_some_and(|b| b != b'\n') {
                    line_end = self.next(line_end, 1);
                }
                let line = self.src.get(line_start..line_end).unwrap_or_default();
                let candidate = if doc.strip {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if candidate == doc.delim {
                    self.push_token(body_start, line_start, body_kind);
                    self.push_token(line_start, line_end, TokenKind::Redirect);
                    self.push_unit(body_start, line_end, UnitKind::Heredoc);
                    self.pos = line_end;
                    break;
                }
                if self.at(line_end).is_none() {
                    // The body runs to the end of input without its delimiter line.
                    // An empty delimiter (`<<''`) already matched the empty last line above.
                    self.push_token(body_start, self.len(), body_kind);
                    self.push_unit(body_start, self.len(), UnitKind::Heredoc);
                    self.pos = self.len();
                    self.heredocs.push(doc);
                    self.heredocs.extend(remaining);
                    return;
                }
                line_start = self.next(line_end, 1);
            }
            if remaining.len() > 0 && self.at(self.pos) == Some(b'\n') {
                self.pos = self.next(self.pos, 1);
            }
        }
    }

    fn word(&mut self) {
        let start = self.pos;
        let segs = self.scan_word(start);
        let end = segs.last().map_or(start, |s| s.end);
        self.pos = end;
        let (Some(span), Some(raw)) = (ByteSpan::new(start, end), self.src.get(start..end)) else {
            return;
        };
        if span.is_empty() {
            return;
        }
        let first_plain = segs
            .first()
            .filter(|s| s.kind == SegKind::Plain)
            .and_then(|s| self.src.get(s.start..s.end));
        let single_plain = segs.len() == 1 && first_plain.is_some();
        let bare = single_plain && !raw.contains('\\');
        let emit = self.classify(
            span,
            raw,
            bare,
            single_plain,
            first_plain.unwrap_or_default(),
        );
        for seg in &segs {
            match seg.kind {
                SegKind::Plain => match emit.split {
                    Some(s) if seg.start < s && s < seg.end => {
                        self.emit(seg.start, s, emit.head);
                        self.emit(s, seg.end, emit.tail);
                    }
                    Some(s) if s <= seg.start => self.emit(seg.start, seg.end, emit.tail),
                    _ => self.emit(seg.start, seg.end, emit.head),
                },
                SegKind::Single => self.emit(seg.start, seg.end, TokenKind::StringSingle),
                SegKind::Double => self.emit(seg.start, seg.end, TokenKind::StringDouble),
                SegKind::Ansi => self.emit(seg.start, seg.end, TokenKind::StringAnsi),
                SegKind::Expansion => self.emit(seg.start, seg.end, TokenKind::Variable),
            }
        }
        self.push_unit(start, end, UnitKind::Word);
    }

    fn scan_word(&mut self, start: usize) -> Vec<Seg> {
        let mut segs = Vec::new();
        let mut plain_start = start;
        let mut j = start;
        let push = |segs: &mut Vec<Seg>, start: usize, end: usize, kind: SegKind| {
            if start < end {
                segs.push(Seg { start, end, kind });
            }
        };
        while let Some(b) = self.at(j) {
            let one = self.next(j, 1);
            let two = self.next(j, 2);
            let (kind, end) = match b {
                b'<' | b'>' | b'=' if self.at(one) == Some(b'(') && (b != b'=' || j == start) => (
                    SegKind::Expansion,
                    self.scan.group(two, b'(', b')', OpenKind::Subst),
                ),
                b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|' | b')' | b'<' | b'>' => break,
                b'(' => {
                    let after_eq = j > start && self.at(j.saturating_sub(1)) == Some(b'=');
                    if self.cmd_pos && !after_eq {
                        break;
                    }
                    (
                        SegKind::Plain,
                        self.scan.group(one, b'(', b')', OpenKind::Group),
                    )
                }
                b'\\' => {
                    if self.at(one).is_none() || (self.at(one) == Some(b'\n') && two >= self.len())
                    {
                        self.trailing_backslash = true;
                    }
                    j = two;
                    continue;
                }
                b'\'' => (SegKind::Single, self.scan.single(one)),
                b'"' => {
                    push(&mut segs, plain_start, j, SegKind::Plain);
                    j = self.double_segs(j, &mut segs);
                    plain_start = j;
                    continue;
                }
                b'$' if self.at(one) == Some(b'\'') => (SegKind::Ansi, self.scan.ansi(two)),
                b'$' => {
                    let Some(end) = self.scan.dollar(j, false) else {
                        j = one;
                        continue;
                    };
                    (SegKind::Expansion, end)
                }
                b'`' => (SegKind::Expansion, self.scan.backtick(one)),
                _ => {
                    j = one;
                    continue;
                }
            };
            if kind == SegKind::Plain {
                j = end;
                continue;
            }
            push(&mut segs, plain_start, j, SegKind::Plain);
            push(&mut segs, j, end, kind);
            j = end;
            plain_start = end;
        }
        push(&mut segs, plain_start, j, SegKind::Plain);
        segs
    }

    /// Splits a double-quoted string at `j` into string and expansion segments.
    fn double_segs(&mut self, j: usize, segs: &mut Vec<Seg>) -> usize {
        let mut push = |start: usize, end: usize, kind: SegKind| {
            if start < end {
                segs.push(Seg { start, end, kind });
            }
        };
        let mut seg_start = j;
        let mut k = self.next(j, 1);
        loop {
            match self.at(k) {
                None => {
                    let end = self.scan.open(OpenKind::Double, self.next(j, 1));
                    push(seg_start, end, SegKind::Double);
                    return end;
                }
                Some(b'"') => {
                    let end = self.next(k, 1);
                    push(seg_start, end, SegKind::Double);
                    return end;
                }
                Some(b'\\') => k = self.next(k, 2),
                Some(b'$') => {
                    if let Some(end) = self.scan.dollar(k, true) {
                        push(seg_start, k, SegKind::Double);
                        push(k, end, SegKind::Expansion);
                        seg_start = end;
                        k = end;
                    } else {
                        k = self.next(k, 1);
                    }
                }
                Some(b'`') => {
                    let end = self.scan.backtick(self.next(k, 1));
                    push(seg_start, k, SegKind::Double);
                    push(k, end, SegKind::Expansion);
                    seg_start = end;
                    k = end;
                }
                Some(_) => k = self.next(k, 1),
            }
        }
    }

    /// Classifies a word and updates the command-position state machine.
    fn classify(
        &mut self,
        span: ByteSpan,
        raw: &str,
        bare: bool,
        single_plain: bool,
        first_plain: &str,
    ) -> Emit {
        match std::mem::replace(&mut self.expect, Expect::None) {
            Expect::HeredocDelim { strip } => {
                let delim = unquote(raw);
                let quoted = raw.contains(['\'', '"', '\\']);
                // `<<''` and `<<""` are valid: the body ends at the first empty line.
                if quoted || !delim.is_empty() {
                    self.heredocs.push(Heredoc {
                        delim,
                        strip,
                        quoted,
                    });
                }
                return Emit::whole(TokenKind::Argument);
            }
            Expect::Target => return Emit::whole(path_or_arg(raw)),
            Expect::None => {}
        }
        if bare && raw == "}" && self.stack.last() == Some(&Block::Brace) {
            self.stack.pop();
            self.after_keyword(false);
            return Emit::whole(TokenKind::Operator);
        }
        // A lone `]` is a Bash syntax error, not a continuation: close the
        // conditional so Enter submits and the shell reports the mistake.
        if bare && matches!(raw, "]]" | "]") && self.in_cond() {
            self.stack.pop();
            self.after_keyword(false);
            return Emit::whole(TokenKind::Operator);
        }
        if let Some(emit) = self.classify_header(raw, bare) {
            return emit;
        }
        if self.cmd_pos {
            if bare && self.keyword(raw) {
                return Emit::whole(TokenKind::Operator);
            }
            if let Some(emit) = self.classify_prefix_arg(raw, bare) {
                return emit;
            }
            if let Some(eq) = assignment_eq(first_plain) {
                let value = raw.get(eq.saturating_add(1)..).unwrap_or_default();
                return Emit {
                    head: TokenKind::Assignment,
                    split: Some(span.start.saturating_add(eq).saturating_add(1)),
                    tail: path_or_arg(value),
                };
            }
            self.cmd_pos = false;
            self.subcmd_slot = true;
            self.cmd_words.push(span);
            let head = if single_plain {
                TokenKind::Command
            } else {
                path_or_arg(raw)
            };
            return Emit::whole(head);
        }
        self.cmd_words.push(span);
        if !self.end_of_opts && first_plain.starts_with('-') && raw.len() >= 2 {
            if raw == "--" {
                self.end_of_opts = true;
            }
            let split = first_plain
                .starts_with("--")
                .then(|| first_plain.find('='))
                .flatten()
                .map(|eq| span.start.saturating_add(eq).saturating_add(1));
            let value = split
                .and_then(|s| self.src.get(s..span.end))
                .unwrap_or_default();
            return Emit {
                head: TokenKind::Flag,
                split,
                tail: path_or_arg(value),
            };
        }
        let subcommand = self.subcmd_slot && bare && is_subcommand_word(raw);
        self.subcmd_slot = false;
        if subcommand {
            Emit::whole(TokenKind::Subcommand)
        } else {
            Emit::whole(path_or_arg(raw))
        }
    }

    fn classify_header(&mut self, raw: &str, bare: bool) -> Option<Emit> {
        let keyword = Emit::whole(TokenKind::Operator);
        let argument = Emit::whole(TokenKind::Argument);
        match self.header {
            Header::None => None,
            Header::ForVar => {
                self.header = Header::ForIn;
                Some(argument)
            }
            Header::ForIn | Header::ForList | Header::ForArith if bare && raw == "do" => {
                self.header = Header::None;
                self.open_body(Block::Loop);
                self.after_keyword(true);
                Some(keyword)
            }
            Header::ForArith if bare && raw == "{" => {
                self.header = Header::None;
                self.open_body(Block::Brace);
                self.after_keyword(true);
                Some(keyword)
            }
            Header::ForArith => {
                self.header = Header::None;
                None
            }
            Header::ForIn if bare && raw == "in" => {
                self.header = Header::ForList;
                Some(keyword)
            }
            Header::ForIn | Header::ForList => Some(Emit::whole(path_or_arg(raw))),
            Header::CaseWord => {
                self.header = Header::CaseIn;
                Some(argument)
            }
            Header::CaseIn if bare && raw == "in" => {
                self.header = Header::CasePattern;
                self.cmd_pos = false;
                Some(keyword)
            }
            Header::CasePattern if bare && raw == "esac" => {
                self.header = Header::None;
                if self.stack.last() == Some(&Block::Case) {
                    self.stack.pop();
                }
                self.after_keyword(false);
                Some(keyword)
            }
            Header::CaseIn | Header::CasePattern => Some(argument),
            Header::FuncName => {
                self.header = Header::None;
                self.after_keyword(true);
                Some(argument)
            }
        }
    }

    fn after_keyword(&mut self, cmd_pos: bool) {
        self.cmd_pos = cmd_pos;
        self.cmd_words.clear();
        self.end_of_opts = false;
        self.subcmd_slot = false;
        self.prefix = Prefix::None;
    }

    /// Opens a compound body, replacing a pending `for`/`select` header.
    ///
    /// `for x in a; do ...; done` and `for x in a; { ...; }` are both valid, so
    /// the header only learns which closer it needs once the body starts.
    fn open_body(&mut self, block: Block) {
        if self.stack.last() == Some(&Block::ForHead) {
            self.stack.pop();
            self.stack.push(block);
        } else if block == Block::Brace {
            self.stack.push(block);
        }
    }

    fn close(&mut self, block: Block) {
        if self.stack.last() == Some(&block) {
            self.stack.pop();
        }
    }

    /// Classifies option and name words that `time` and `coproc` accept before the command.
    fn classify_prefix_arg(&mut self, raw: &str, bare: bool) -> Option<Emit> {
        match self.prefix {
            Prefix::Time if bare && raw.starts_with('-') => Some(Emit::whole(TokenKind::Flag)),
            Prefix::Coproc if bare && self.coproc_name_follows(raw) => {
                self.prefix = Prefix::None;
                Some(Emit::whole(TokenKind::Argument))
            }
            _ => {
                self.prefix = Prefix::None;
                None
            }
        }
    }

    /// Returns `true` when `raw` names a coprocess, that is, a compound command follows it.
    fn coproc_name_follows(&self, raw: &str) -> bool {
        if !raw.bytes().next().is_some_and(is_name_start) || !raw.bytes().all(is_name_char) {
            return false;
        }
        let rest = self.src.get(self.pos..).unwrap_or_default();
        let rest = rest.trim_start_matches([' ', '\t']);
        if rest.starts_with('(') {
            return true;
        }
        let next = rest
            .split([' ', '\t', '\n', ';', '&', '|', '(', ')', '<', '>'])
            .next()
            .unwrap_or_default();
        matches!(
            next,
            "{" | "while" | "until" | "if" | "for" | "select" | "case" | "[["
        )
    }

    /// Applies a reserved word in command position. Returns `false` if `raw` is not one.
    fn keyword(&mut self, raw: &str) -> bool {
        match raw {
            "if" => self.stack.push(Block::If),
            "while" | "until" => self.stack.push(Block::Loop),
            "for" | "select" => {
                self.stack.push(Block::ForHead);
                self.header = Header::ForVar;
            }
            "case" => {
                self.stack.push(Block::Case);
                self.header = Header::CaseWord;
            }
            "{" => self.open_body(Block::Brace),
            "do" => self.open_body(Block::Loop),
            "[[" => self.stack.push(Block::Cond),
            "fi" => self.close(Block::If),
            "done" => {
                if self.stack.last() == Some(&Block::ForHead) {
                    self.stack.pop();
                } else {
                    self.close(Block::Loop);
                }
            }
            "esac" => self.close(Block::Case),
            "function" => self.header = Header::FuncName,
            "then" | "else" | "elif" | "!" | "time" | "nocorrect" | "coproc" | "}" => {}
            _ => return false,
        }
        let cmd_pos = matches!(
            raw,
            "if" | "while"
                | "until"
                | "{"
                | "then"
                | "else"
                | "elif"
                | "do"
                | "!"
                | "time"
                | "nocorrect"
                | "coproc"
        );
        self.after_keyword(cmd_pos);
        self.prefix = match raw {
            "time" => Prefix::Time,
            "coproc" => Prefix::Coproc,
            _ => Prefix::None,
        };
        true
    }
}
