//! Bounded capture of the last foreground command's output and lazy token
//! extraction for the `Alt-O` / `Ctrl-O` output picker.
//!
//! While a command runs, [`OutputCapture`] only copies raw PTY bytes into a
//! bounded ring buffer: no parsing, no allocation beyond the buffer itself.
//! Parsing happens on demand. The picker extracts tokens, while history
//! and diagnostics request filtered lines through [`OutputCapture::safe_lines`].
//!
//! Extraction renders the bytes the way a terminal would show them on a single
//! line at a time: escape sequences are dropped (OSC 8 hyperlink targets
//! included, keeping only the visible text), `\r` and erase-line overwrite the
//! line, and invisible bidirectional or zero-width characters are removed. Output
//! that moves the cursor up or to absolute positions came from an inline
//! full-screen app (`fzf --height`, progress dashboards) and yields no tokens,
//! because its bytes no longer describe what the user saw.
//!
//! Tokens that look like credentials (cloud keys, GitHub and API tokens, JWTs,
//! PEM blocks) are never offered.

mod action;
mod render;
mod token;

use std::borrow::Cow;
use std::collections::VecDeque;

use crate::proto::OutputToken;

pub use action::{SUPPORTED_EDITORS, action_command, canonical_editor_name};
pub use render::is_invisible;
pub use token::{scan_output, sensitive_script};

/// Default number of raw output bytes retained for the last command (128 KiB).
pub const DEFAULT_CAPTURE_BYTES: usize = 131_072;
/// Maximum number of tokens offered by one extraction.
pub const MAX_TOKENS: usize = 512;

/// Hint shown when no command has finished since `zdeck` started.
pub const NO_COMMAND_HINT: &str = "no command output captured yet";
/// Hint shown when the output came from an alternate-screen or inline TUI app.
pub const APP_OUTPUT_HINT: &str = "output came from a full-screen/inline app";
/// Hint shown when the output held nothing pickable.
pub const NO_TOKENS_HINT: &str = "no paths, URLs, or IDs in the last output";
/// Hint shown when output capture is disabled in the configuration.
pub const CAPTURE_DISABLED_HINT: &str = "output capture is disabled";
/// Hint shown when the editor cursor sits inside an open quote.
pub const IN_QUOTES_HINT: &str = "close the open quote before inserting output";

/// Lifecycle of the capture for the most recent command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No command has started yet.
    Idle,
    /// A command is running and its output is being captured.
    Active,
    /// The last command finished; the snapshot is sealed.
    Sealed,
}

/// Why an extraction did or did not produce tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStatus {
    /// No command has run yet.
    NoCommand,
    /// The command switched to the alternate screen; its output was discarded.
    AltScreen,
    /// The output moved the cursor like an inline TUI; tokens were withheld.
    InlineApp,
    /// The output was rendered and scanned for tokens.
    Captured,
}

/// Result of lazily scanning the captured output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputExtraction {
    /// Deduplicated tokens in source order, at most [`MAX_TOKENS`].
    pub tokens: Vec<OutputToken>,
    /// Why the token list looks the way it does.
    pub status: CaptureStatus,
    /// Whether the ring buffer dropped the start of the output.
    pub capture_truncated: bool,
    /// Whether extraction stopped at [`MAX_TOKENS`].
    pub token_limit_reached: bool,
}

impl OutputExtraction {
    /// Returns the hint explaining an empty token list, or `None` when tokens exist.
    #[must_use]
    pub const fn empty_hint(&self) -> Option<&'static str> {
        if !self.tokens.is_empty() {
            return None;
        }
        Some(match self.status {
            CaptureStatus::NoCommand => NO_COMMAND_HINT,
            CaptureStatus::AltScreen | CaptureStatus::InlineApp => APP_OUTPUT_HINT,
            CaptureStatus::Captured => NO_TOKENS_HINT,
        })
    }
}

/// Bounded raw-byte ring buffer holding the last foreground command's output.
///
/// ```
/// use zdeck_core::output::OutputCapture;
/// use zdeck_core::proto::OutputTokenKind;
///
/// let mut capture = OutputCapture::new(1024);
/// capture.begin_command();
/// capture.push_bytes(b"\x1b[32mwrote\x1b[0m ./target/out.txt\r\n");
/// capture.finish_command();
/// let extraction = capture.extract_tokens();
/// assert_eq!(extraction.tokens[0].kind, OutputTokenKind::Path);
/// assert_eq!(extraction.tokens[0].value, "./target/out.txt");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputCapture {
    capacity: usize,
    bytes: VecDeque<u8>,
    phase: Phase,
    suppressed: bool,
    truncated: bool,
    saw_pem: bool,
}

impl Default for OutputCapture {
    fn default() -> Self {
        Self::new(DEFAULT_CAPTURE_BYTES)
    }
}

impl OutputCapture {
    /// Creates an empty capture retaining at most `capacity` bytes.
    ///
    /// The buffer grows on demand, so an unused capture costs no memory.
    #[must_use]
    pub const fn new(capacity: usize) -> Self {
        Self {
            capacity,
            bytes: VecDeque::new(),
            phase: Phase::Idle,
            suppressed: false,
            truncated: false,
            saw_pem: false,
        }
    }

    /// Returns the maximum number of bytes retained.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of bytes currently retained.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Returns whether no bytes are retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Returns whether a command is currently being captured.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.phase == Phase::Active
    }

    /// Returns whether the last command's output was discarded (alternate screen).
    #[must_use]
    pub const fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    /// Returns whether the ring buffer dropped the start of the output.
    #[must_use]
    pub const fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Discards the previous snapshot and starts capturing a new command.
    pub fn begin_command(&mut self) {
        self.bytes.clear();
        self.phase = Phase::Active;
        self.suppressed = false;
        self.truncated = false;
        self.saw_pem = false;
    }

    /// Appends raw output bytes while a command is active and not suppressed.
    ///
    /// When the output exceeds the capacity, only the tail is kept and the
    /// capture is marked truncated.
    pub fn push_bytes(&mut self, chunk: &[u8]) {
        if self.phase != Phase::Active || self.suppressed || chunk.is_empty() {
            return;
        }
        if !self.saw_pem && contains_pem_marker(&self.bytes, chunk) {
            self.saw_pem = true;
        }
        if self.capacity == 0 {
            self.truncated = true;
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(chunk.len())
            .saturating_sub(self.capacity);
        if overflow > 0 {
            self.truncated = true;
        }
        if chunk.len() >= self.capacity {
            self.bytes.clear();
            let tail = chunk
                .get(chunk.len().saturating_sub(self.capacity)..)
                .unwrap_or_default();
            self.bytes.extend(tail);
        } else {
            self.bytes.drain(..overflow.min(self.bytes.len()));
            self.bytes.extend(chunk);
        }
    }

    /// Discards the captured bytes and ignores the rest of the current command.
    ///
    /// Call it the moment the command enters the alternate screen: what a
    /// full-screen app drew is not the output the user saw afterwards.
    pub fn suppress(&mut self) {
        if self.phase != Phase::Active {
            return;
        }
        self.bytes.clear();
        self.suppressed = true;
    }

    /// Seals the snapshot of the command that just finished.
    pub fn finish_command(&mut self) {
        if self.phase == Phase::Active {
            self.phase = Phase::Sealed;
        }
    }

    /// Most captures never wrap around the ring. Borrow those directly.
    fn snapshot(&self) -> Cow<'_, [u8]> {
        match self.bytes.as_slices() {
            (first, []) => Cow::Borrowed(first),
            parts => Cow::Owned(<[_; 2]>::from(parts).concat()),
        }
    }

    /// Render visible, non-sensitive lines for explicit searches and exports.
    /// Drop the entire capture on PEM or cursor addressing. The first line
    /// after eviction may have lost the key naming a secret.
    #[must_use]
    pub fn safe_lines(&self) -> Vec<String> {
        if self.suppressed || self.saw_pem || self.phase != Phase::Sealed {
            return Vec::new();
        }
        let mut renderer = render::LineRenderer::new();
        let bytes = self.snapshot();
        let mut rows = VecDeque::new();
        let mut skip = self.truncated;
        let mut sink = |line: &str| {
            if std::mem::take(&mut skip) || line.trim().is_empty() {
                return;
            }
            if rows.len() >= 2048 {
                rows.pop_front();
            }
            let hidden = sensitive_script(line) || token::sensitive_assignment(line);
            rows.push_back(if hidden {
                "[sensitive line hidden]".to_owned()
            } else {
                line.chars()
                    .filter(|ch| {
                        !ch.is_control()
                            && !is_invisible(*ch)
                            && !matches!(ch, '\u{2028}' | '\u{2029}')
                    })
                    .take(1024)
                    .collect()
            });
        };
        for ch in String::from_utf8_lossy(&bytes).chars() {
            renderer.feed(ch, &mut sink);
        }
        renderer.finish(&mut sink);
        if renderer.inline_app() {
            Vec::new()
        } else {
            rows.into()
        }
    }

    /// Renders and scans the captured output for pickable tokens.
    ///
    /// Token extraction runs when the user opens
    /// the picker, in time linear in the captured size.
    #[must_use]
    pub fn extract_tokens(&self) -> OutputExtraction {
        let status = match self.phase {
            Phase::Idle => Some(CaptureStatus::NoCommand),
            Phase::Active | Phase::Sealed if self.suppressed => Some(CaptureStatus::AltScreen),
            Phase::Active | Phase::Sealed => None,
        };
        if let Some(status) = status {
            return OutputExtraction {
                tokens: Vec::new(),
                status,
                capture_truncated: self.truncated,
                token_limit_reached: false,
            };
        }
        let bytes = self.snapshot();
        let mut extraction = if self.truncated && self.saw_pem {
            token::scan_output_truncated_pem(&bytes)
        } else {
            scan_output(&bytes)
        };
        extraction.capture_truncated = self.truncated;
        extraction
    }
}

/// Returns `true` if `chunk` (or the seam between `existing`'s tail and `chunk`)
/// contains a PEM header (`-----BEGIN `).
fn contains_pem_marker(existing: &VecDeque<u8>, chunk: &[u8]) -> bool {
    const MARKER: &[u8] = b"-----BEGIN ";
    const OVERLAP: usize = MARKER.len() - 1;
    if memchr::memmem::find(chunk, MARKER).is_some() {
        return true;
    }
    // A crossing match must contain the previous chunk's last byte.
    if !existing.back().is_some_and(|byte| MARKER.contains(byte)) {
        return false;
    }
    let tail = existing.iter().rev().take(OVERLAP).rev();
    let head = chunk.iter().take(OVERLAP);
    // Zero padding cannot match any byte of the marker.
    let mut seam = [0; 2 * OVERLAP];
    for (slot, &byte) in seam.iter_mut().zip(tail.chain(head)) {
        *slot = byte;
    }
    seam.windows(MARKER.len()).any(|w| w == MARKER)
}

/// Quotes one literal word for insertion into a Zsh command line.
///
/// Unlike [`crate::overlay::quote_for_insert`], nothing is rewritten: a leading
/// `~` is quoted rather than expanded, and a leading `-` gets no `./` prefix,
/// so URLs, IDs, and flags arrive exactly as printed. Words made only of
/// characters Zsh reads literally stay bare; anything else is single-quoted,
/// with embedded single quotes written as `'\''`.
///
/// Returns `None` for empty input and for input holding NUL, control
/// characters, or invisible bidirectional and zero-width characters.
///
/// ```
/// use zdeck_core::output::quote_literal_word;
///
/// assert_eq!(quote_literal_word("https://x.dev/a").as_deref(), Some("https://x.dev/a"));
/// assert_eq!(quote_literal_word("-rf").as_deref(), Some("-rf"));
/// assert_eq!(quote_literal_word("~/a").as_deref(), Some("'~/a'"));
/// assert_eq!(quote_literal_word("it's").as_deref(), Some("'it'\\''s'"));
/// assert_eq!(quote_literal_word("a\nb"), None);
/// ```
#[must_use]
pub fn quote_literal_word(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw
            .chars()
            .any(|ch| ch.is_control() || render::is_invisible(ch))
    {
        return None;
    }
    if raw.chars().all(is_literal) {
        return Some(raw.to_owned());
    }
    let mut quoted = String::with_capacity(raw.len().saturating_add(2));
    quoted.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    Some(quoted)
}

/// ASCII characters Zsh never expands or splits in a bare word.
///
/// `~` and `=` are excluded because Zsh expands them at the start of a word,
/// and glob, history, and expansion characters are excluded as well.
const fn is_literal(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@' | '%')
}
