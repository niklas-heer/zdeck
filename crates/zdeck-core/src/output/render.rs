//! Single-pass line renderer that turns raw terminal output into the visible
//! text of each line.
//!
//! It tracks one line and a cursor column. Printable characters overwrite the
//! cell under the cursor, `\r` returns to column 0, and erase-line clears
//! cells, so progress bars collapse to their final state. Escape sequences are
//! consumed without buffering their payloads. Cursor-up, reverse index, and
//! absolute positioning mark the output as drawn by an inline TUI.

/// Widest line the renderer keeps; cells past it are dropped.
pub(super) const MAX_LINE_CELLS: usize = 4096;
/// Largest numeric CSI parameter tracked.
const MAX_PARAM: usize = 65_535;
/// Distance between tab stops.
const TAB_WIDTH: usize = 8;

/// Escape-sequence parser state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    /// OSC payload, ignored up to BEL or ST.
    Osc,
    /// DCS, SOS, PM, or APC payload, ignored up to ST.
    Str,
    /// `ESC` seen inside an OSC or string payload; `\` completes ST.
    StringEscape,
}

/// Returns whether `ch` is an invisible bidirectional control or zero-width character.
#[must_use]
pub const fn is_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// Renders a character stream into lines, calling `sink` once per finished line.
#[derive(Debug)]
pub(super) struct LineRenderer {
    line: Vec<char>,
    col: usize,
    state: State,
    first_param: Option<usize>,
    in_first_param: bool,
    /// Whether the CSI carries a private marker or intermediate and is ignored.
    ignored_csi: bool,
    inline_app: bool,
}

impl LineRenderer {
    pub(super) const fn new() -> Self {
        Self {
            line: Vec::new(),
            col: 0,
            state: State::Ground,
            first_param: None,
            in_first_param: true,
            ignored_csi: false,
            inline_app: false,
        }
    }

    /// Returns whether the output moved the cursor like an inline TUI.
    pub(super) const fn inline_app(&self) -> bool {
        self.inline_app
    }

    /// Feeds one character, calling `sink` with each line it completes.
    pub(super) fn feed(&mut self, ch: char, sink: &mut impl FnMut(&str)) {
        match self.state {
            State::Ground => self.ground(ch, sink),
            State::Escape => self.escape(ch, sink),
            State::EscapeIntermediate => match ch {
                '\u{20}'..='\u{2f}' => {}
                '\u{1b}' => self.state = State::Escape,
                '\u{30}'..='\u{7e}' => self.state = State::Ground,
                _ => {
                    self.state = State::Ground;
                    self.ground(ch, sink);
                }
            },
            State::Csi => self.csi(ch, sink),
            State::Osc => match ch {
                '\u{07}' | '\u{9c}' => self.state = State::Ground,
                '\u{1b}' => self.state = State::StringEscape,
                _ => {}
            },
            State::Str => match ch {
                '\u{07}' | '\u{9c}' => self.state = State::Ground,
                '\u{1b}' => self.state = State::StringEscape,
                _ => {}
            },
            State::StringEscape => {
                if ch == '\\' {
                    self.state = State::Ground;
                } else {
                    // A bare ESC ends the string and starts a new sequence.
                    self.state = State::Escape;
                    self.escape(ch, sink);
                }
            }
        }
    }

    /// Emits the unfinished last line, if it holds any text.
    pub(super) fn finish(&mut self, sink: &mut impl FnMut(&str)) {
        self.commit(sink);
    }

    fn ground(&mut self, ch: char, sink: &mut impl FnMut(&str)) {
        match ch {
            '\u{1b}' => self.state = State::Escape,
            '\u{9b}' => self.start_csi(),
            '\u{9d}' => self.state = State::Osc,
            '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => self.state = State::Str,
            '\r' => self.col = 0,
            '\n' | '\u{0b}' | '\u{0c}' | '\u{2028}' | '\u{2029}' => self.commit(sink),
            '\u{08}' => self.col = self.col.saturating_sub(1),
            '\t' => {
                let next = self
                    .col
                    .checked_div(TAB_WIDTH)
                    .unwrap_or(0)
                    .saturating_add(1)
                    .saturating_mul(TAB_WIDTH);
                self.move_to(next);
            }
            _ if ch.is_control() || is_invisible(ch) => {}
            _ => self.put(ch),
        }
    }

    fn escape(&mut self, ch: char, sink: &mut impl FnMut(&str)) {
        match ch {
            '[' => self.start_csi(),
            ']' => self.state = State::Osc,
            'P' | 'X' | '^' | '_' => self.state = State::Str,
            '\u{1b}' => {}
            '\u{20}'..='\u{2f}' => self.state = State::EscapeIntermediate,
            'M' => {
                // Reverse index: the cursor moves up a line.
                self.inline_app = true;
                self.state = State::Ground;
            }
            '\u{30}'..='\u{7e}' => self.state = State::Ground,
            _ => {
                self.state = State::Ground;
                self.ground(ch, sink);
            }
        }
    }

    const fn start_csi(&mut self) {
        self.state = State::Csi;
        self.first_param = None;
        self.in_first_param = true;
        self.ignored_csi = false;
    }

    fn csi(&mut self, ch: char, sink: &mut impl FnMut(&str)) {
        match ch {
            '0'..='9' => {
                if self.in_first_param {
                    let digit = ch
                        .to_digit(10)
                        .map_or(0, |d| usize::try_from(d).unwrap_or(0));
                    let value = self
                        .first_param
                        .unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(digit)
                        .min(MAX_PARAM);
                    self.first_param = Some(value);
                }
            }
            ';' | ':' => self.in_first_param = false,
            '<' | '=' | '>' | '?' | '\u{20}'..='\u{2f}' => self.ignored_csi = true,
            '\u{40}'..='\u{7e}' => {
                self.state = State::Ground;
                if !self.ignored_csi {
                    self.apply_csi(ch, sink);
                }
            }
            '\u{1b}' => self.state = State::Escape,
            _ => {
                self.state = State::Ground;
                self.ground(ch, sink);
            }
        }
    }

    fn apply_csi(&mut self, final_byte: char, sink: &mut impl FnMut(&str)) {
        let count = self.first_param.unwrap_or(1).max(1);
        match final_byte {
            'A' | 'F' | 'H' | 'f' | 'd' => self.inline_app = true,
            'E' => self.commit(sink),
            'K' => match self.first_param.unwrap_or(0) {
                0 => self.line.truncate(self.col),
                1 => self
                    .line
                    .iter_mut()
                    .take(self.col.saturating_add(1))
                    .for_each(|cell| *cell = ' '),
                2 => self.line.clear(),
                _ => {}
            },
            'G' | '`' => self.move_to(self.first_param.unwrap_or(1).saturating_sub(1)),
            'C' | 'a' => self.move_to(self.col.saturating_add(count)),
            'D' => self.col = self.col.saturating_sub(count),
            'X' => self
                .line
                .iter_mut()
                .skip(self.col)
                .take(count)
                .for_each(|cell| *cell = ' '),
            'P' => {
                let end = self.col.saturating_add(count).min(self.line.len());
                if self.col < end {
                    self.line.drain(self.col..end);
                }
            }
            _ => {}
        }
    }

    fn move_to(&mut self, col: usize) {
        self.col = col.min(MAX_LINE_CELLS);
    }

    fn put(&mut self, ch: char) {
        if self.col >= MAX_LINE_CELLS {
            return;
        }
        if let Some(cell) = self.line.get_mut(self.col) {
            *cell = ch;
        } else {
            self.line.resize(self.col, ' ');
            self.line.push(ch);
        }
        self.col = self.col.saturating_add(1);
    }

    fn commit(&mut self, sink: &mut impl FnMut(&str)) {
        if !self.line.is_empty() {
            let text: String = self.line.iter().collect();
            sink(text.trim_end());
        }
        self.line.clear();
        self.col = 0;
    }
}
