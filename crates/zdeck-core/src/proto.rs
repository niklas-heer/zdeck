//! Frozen cross-crate protocol, event, effect, view, and configuration contracts.
//!
//! Every workspace crate depends on these types. Keep them pure, deterministic,
//! and free of OS handles or wall-clock types.

use std::collections::BTreeMap;

/// Monotonic generation tag used to reject stale async provider replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Generation(pub u64);

impl Generation {
    /// Returns the next monotonic generation value.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// Prompt lifecycle sequence number emitted by the Zsh integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Seq(pub u64);

impl Seq {
    /// Returns the next sequence number.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// Duration or monotonic timestamp expressed in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Micros(pub u64);

impl Micros {
    /// Constructs a duration from milliseconds.
    #[must_use]
    pub const fn from_millis(ms: u64) -> Self {
        Self(ms.saturating_mul(1_000))
    }

    /// Constructs a duration from seconds.
    #[must_use]
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs.saturating_mul(1_000_000))
    }

    /// Returns elapsed microseconds from `earlier` to `self`, saturating at zero.
    #[must_use]
    pub const fn saturating_since(self, earlier: Self) -> Self {
        Self(self.0.saturating_sub(earlier.0))
    }

    /// Converts microseconds to whole milliseconds.
    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0 / 1_000
    }
}

/// Logical timer identifier managed by the host runtime or simulator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u32);

impl TimerId {
    /// Disambiguates a standalone Escape byte from an escape sequence prefix.
    pub const ESC_DISAMBIGUATE: Self = Self(1);
    /// Falls back to degraded passthrough if the Zsh handshake never finishes.
    pub const BOOT_TIMEOUT: Self = Self(2);
    /// Bounds waiting for a terminal cursor-position reply (`CSI 6n`).
    pub const CURSOR_QUERY_TIMEOUT: Self = Self(3);
    /// Debounces speculative completion queries while typing.
    pub const COMPLETION_DEBOUNCE: Self = Self(4);
    /// Watchdog for a live Zsh completion RPC request.
    pub const ZSH_COMPLETE_WATCHDOG: Self = Self(5);
    /// Let the picker border settle after keyboard navigation.
    pub const PICKER_SETTLE: Self = Self(6);
}

/// Terminal viewport dimensions in columns and rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Size {
    /// Terminal width in character cells.
    pub cols: u16,
    /// Terminal height in character cells.
    pub rows: u16,
}

impl Size {
    /// Constructs a terminal size, clamping zero dimensions to 1.
    #[must_use]
    pub const fn new(cols: u16, rows: u16) -> Self {
        let safe_cols = if cols == 0 { 1 } else { cols };
        let safe_rows = if rows == 0 { 1 } else { rows };
        Self {
            cols: safe_cols,
            rows: safe_rows,
        }
    }
}

impl Default for Size {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

/// Zero-based cursor coordinates within the outer terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CursorPos {
    /// Zero-based row from the top of the terminal.
    pub row: u16,
    /// Zero-based column from the left edge of the terminal.
    pub col: u16,
}

/// Checked half-open UTF-8 byte range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ByteSpan {
    /// Inclusive start byte offset.
    pub start: usize,
    /// Exclusive end byte offset.
    pub end: usize,
}

impl ByteSpan {
    /// Creates a checked span where `start <= end`.
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Option<Self> {
        if start <= end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// Returns the length in bytes.
    #[must_use]
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` if the span covers zero bytes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// Safely slices `source` if both endpoints lie on valid UTF-8 boundaries.
    #[must_use]
    pub fn slice(self, source: &str) -> Option<&str> {
        source.get(self.start..self.end)
    }
}

/// Top-level session lifecycle mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// Waiting for initial Zsh startup and first `end` marker.
    #[default]
    Booting,
    /// Synchronizing ZLE buffer/typeahead and metadata before opening the editor.
    Syncing,
    /// Interactive inline editor owned by `zdeck`.
    Prompt,
    /// Command sent to ZLE; waiting for `start` or `cont` marker.
    Submitting,
    /// Raw passthrough while Zsh executes a foreground command or TUI.
    Running,
    /// Transparent passthrough fallback when Zsh integration is unavailable.
    Degraded,
    /// Persistent Zsh process exited and session is terminating.
    Exited,
}

/// Authenticated in-band OSC 7734 lifecycle markers from Zsh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Marker {
    /// First `precmd` hook fired; previous command finished (or initial boot ready).
    End {
        /// Prompt sequence number.
        seq: Seq,
        /// Last command exit code (`$?`).
        exit_code: i32,
        /// Shell `EPOCHREALTIME` converted to microseconds.
        at_micros: Micros,
    },
    /// Zsh `PROMPT` finished rendering; ZLE is idle and ready for RPC triggers.
    Ready {
        /// Prompt sequence number.
        seq: Seq,
    },
    /// RPC widget accepted a command and is about to invoke `zle .accept-line`.
    Accept,
    /// ZLE finished echoing the accepted command line; subsequent PTY bytes are
    /// shell diagnostics (parse errors, correction prompts) or command output.
    Echoed,
    /// Last `preexec` hook fired; foreground command execution began.
    Start {
        /// Prompt sequence number.
        seq: Seq,
        /// Shell `EPOCHREALTIME` converted to microseconds.
        at_micros: Micros,
    },
    /// Zsh entered secondary prompt (`PS2`) for an incomplete multi-line command.
    Continuation,
}

/// OS signals forwarded from the host reactor into the state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalKind {
    /// Terminal window resized.
    SigWinch,
    /// Process resumed after suspension.
    SigCont,
    /// Graceful termination request.
    SigTerm,
    /// Terminal hangup.
    SigHup,
    /// Interrupt signal.
    SigInt,
}

/// Keyboard modifier flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Modifiers {
    /// Control modifier.
    pub ctrl: bool,
    /// Alt/Meta modifier.
    pub alt: bool,
    /// Shift modifier.
    pub shift: bool,
}

impl Modifiers {
    /// No modifiers pressed.
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
    };
    /// Control modifier only.
    pub const CTRL: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
    };
    /// Alt/Meta modifier only.
    pub const ALT: Self = Self {
        ctrl: false,
        alt: true,
        shift: false,
    };
    /// Shift modifier only.
    pub const SHIFT: Self = Self {
        ctrl: false,
        alt: false,
        shift: true,
    };
}

/// Normalized keyboard key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    /// Unicode character.
    Char(char),
    /// Return / Enter.
    Enter,
    /// Forward Tab.
    Tab,
    /// Shift+Tab (`CSI Z`).
    BackTab,
    /// Backspace.
    Backspace,
    /// Forward Delete.
    Delete,
    /// Escape.
    Escape,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Function key `F1..=F12`.
    F(u8),
}

/// A normalized key press with modifier flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    /// Primary key code.
    pub code: KeyCode,
    /// Active modifiers.
    pub modifiers: Modifiers,
}

impl Key {
    /// Creates a plain key without modifiers.
    #[must_use]
    pub const fn plain(code: KeyCode) -> Self {
        Self {
            code,
            modifiers: Modifiers::NONE,
        }
    }

    /// Creates a character key without modifiers.
    #[must_use]
    pub const fn char(ch: char) -> Self {
        Self::plain(KeyCode::Char(ch))
    }

    /// Creates a Ctrl+<char> key combination.
    #[must_use]
    pub const fn ctrl(ch: char) -> Self {
        Self {
            code: KeyCode::Char(ch),
            modifiers: Modifiers::CTRL,
        }
    }

    /// Creates an Alt+<char> key combination.
    #[must_use]
    pub const fn alt(ch: char) -> Self {
        Self {
            code: KeyCode::Char(ch),
            modifiers: Modifiers::ALT,
        }
    }
}

/// Decoded terminal input events emitted by the streaming input decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// Normalized key press.
    Key(Key),
    /// Bracketed paste payload (never executes automatically).
    Paste(String),
    /// Zero-based cursor position reply from `CSI 6n`.
    CursorPosition(CursorPos),
    /// Outer terminal window gained focus.
    FocusGained,
    /// Outer terminal window lost focus.
    FocusLost,
    /// Unrecognized raw escape sequence bytes.
    Raw(Vec<u8>),
}

/// Semantic editor, menu, overlay, and session action resolved by the keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Insert a printable character at the cursor.
    InsertChar(char),
    /// Insert a literal newline without submitting.
    InsertNewline,
    /// Insert pasted text literally without submitting.
    Paste(String),
    /// Delete one grapheme before the cursor.
    DeleteBackward,
    /// Delete one grapheme at the cursor.
    DeleteForward,
    /// Delete backward to whitespace (shell word, Ctrl+W).
    DeleteWordBackward,
    /// Delete backward one path/word segment (Alt+Backspace).
    DeletePathSegmentBackward,
    /// Kill from cursor to end of line (Ctrl+K).
    KillToEnd,
    /// Kill from start of line to cursor (Ctrl+U).
    KillToStart,
    /// Yank top kill-ring entry (Ctrl+Y).
    Yank,
    /// Cycle kill-ring entry after yank (Alt+Y).
    YankPop,
    /// Undo last edit group.
    Undo,
    /// Redo last undone edit group.
    Redo,
    /// Move cursor left one grapheme.
    MoveLeft,
    /// Move cursor right one grapheme.
    MoveRight,
    /// Move cursor left one word.
    MoveWordLeft,
    /// Move cursor right one word.
    MoveWordRight,
    /// Move cursor to start of current line.
    MoveLineStart,
    /// Move cursor to end of current line.
    MoveLineEnd,
    /// Move cursor up one line in multiline buffer or navigate history.
    MoveUp,
    /// Move cursor down one line in multiline buffer or navigate history.
    MoveDown,
    /// Accept the full inline ghost suggestion.
    AcceptGhost,
    /// Accept the next word of the inline ghost suggestion.
    AcceptGhostWord,
    /// Open completion menu, insert LCP, or advance selection.
    TabComplete,
    /// Move completion selection backward (Shift+Tab).
    TabCompletePrev,
    /// Select next completion item.
    MenuNext,
    /// Select previous completion item.
    MenuPrev,
    /// Page down in completion menu or overlay.
    MenuPageDown,
    /// Page up in completion menu or overlay.
    MenuPageUp,
    /// Accept the currently highlighted completion item without submitting.
    MenuAccept,
    /// Submit the visible buffer to Zsh (or insert newline if incomplete).
    Submit,
    /// Dismiss the topmost overlay or completion menu without editing the buffer.
    Dismiss,
    /// Cancel the current prompt line (Ctrl+C in Prompt mode).
    CancelLine,
    /// End-of-file on an empty prompt (Ctrl+D -> exit).
    Eof,
    /// Run `fg` when prompt is empty (Ctrl+Z in Prompt mode).
    SuspendOrFg,
    /// Clear screen and redraw prompt (Ctrl+L).
    ClearScreen,
    /// Open the Atuin history overlay (Ctrl+R).
    OpenHistoryOverlay,
    /// Open the Zoxide directory jump overlay (Alt+C).
    OpenDirectoryOverlay,
    /// Open the fuzzy file and directory picker overlay (Ctrl+T).
    OpenFilesOverlay,
    /// Open the live-preview theme picker overlay (F2).
    OpenThemeOverlay,
    /// Open the last-command output token picker overlay (Alt+O / Ctrl+O).
    OpenOutputOverlay,
    /// Search project tasks (Alt+T or F3).
    OpenTasksOverlay,
    /// Browse available prompt actions.
    OpenActionsOverlay,
    /// Browse failures with a fresh history filter.
    OpenFailedHistory,
    /// Ask for editable commands based on this session and directory.
    OpenSuggestions,
    /// Open an on-demand workbench at the prompt.
    Workspace(WorkspacePage),
    /// Restore the last failed command for review.
    Retry,
    /// Toggle quiet editing.
    ToggleFocus,
    /// Pin or unpin an output snapshot.
    PinOutput,
    /// Save a selected snapshot to private disk storage.
    SaveOutput,
    /// Prepare a command for a single output token (Ctrl+E in the picker).
    PrepareOutputCommand,
    /// Prepare a browser command for an HTTP(S) URL.
    BrowseOutput,
    /// Prepare a directory change.
    VisitOutput,
    /// Request a terminal clipboard write for a selected token.
    CopyOutput,
    /// Edit a contextual example.
    OpenExamples,
    /// Open the repository plugin trust review overlay (Alt+P).
    OpenTrustOverlay,
    /// Insert the last argument of the previous command at the cursor (Alt+.).
    InsertLastArg,
    /// Put `sudo` in front of the line, or take it away (Alt+S). On an empty
    /// line, recall the previous command with `sudo` in front.
    ToggleSudo,
    /// Copy the line, or the previous command on an empty line, to the
    /// terminal clipboard with OSC 52 (Alt+W).
    CopyLine,
    /// Replace the alias under or before the cursor with its expansion (Alt+A).
    ExpandAlias,
    /// Change to the previous, next or parent directory (Alt+Left, Alt+Right
    /// and Alt+Up on an empty line).
    StepDirectory(DirStep),
    /// Toggle the multi-select mark on the selected overlay row (Tab in the
    /// `Files` overlay). Overlays without marking ignore it.
    OverlayToggleMark,
    /// Toggle the contextual info panel.
    ToggleInfoPanel,
    /// Navigate to previous history entry.
    HistoryPrev,
    /// Navigate to next history entry.
    HistoryNext,
    /// Explicit no-op.
    Noop,
}

/// Which way `Alt-Left`, `Alt-Right` or `Alt-Up` moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirStep {
    /// The directory before this one.
    Back,
    /// The directory left by the last step back.
    Forward,
    /// The parent directory.
    Parent,
}

/// Pages accessible via the action picker. Output rows are display-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacePage {
    /// Local intent matching, with no network calls.
    Ask,
    /// Repository tasks, tools and recent commands.
    Project,
    /// Branches and changed files.
    Git,
    /// Locally bundled Morrow extensions.
    Extensions,
    /// Managed background work for this directory.
    Jobs,
    /// Named workflows and sessions.
    Workflows,
    /// Search captured lines.
    Runs,
    /// Line changes between runs of the same command.
    Compare,
    /// Explicitly saved output.
    Saved,
    /// Inspect diagnostics for the latest failure in this directory.
    Problems,
    /// Review the command that failed here.
    Retry,
}

/// Request sent from `zdeck` to the headless Zsh RPC widget over the request FIFO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellRequest {
    /// Drain and return any typeahead captured in ZLE `$BUFFER`.
    Sync,
    /// Assign `text` to `$BUFFER` and execute `zle .accept-line`.
    Submit {
        /// Literal UTF-8 command text to submit.
        text: String,
    },
    /// Capture live Zsh `compadd` completions for `buffer` at byte offset `cursor`.
    Complete {
        /// Request generation tag.
        generation: Generation,
        /// Full command line buffer.
        buffer: String,
        /// Byte offset of cursor within `buffer`.
        cursor: usize,
    },
    /// Fetch live aliases, functions, builtins, and named directories.
    Names,
    /// Fetch recent Zsh history lines (`fc -ln`) to seed local history & ghost fallback.
    History {
        /// Maximum number of recent commands to return.
        limit: usize,
    },
    /// Abort a secondary `PS2` continuation prompt cleanly.
    Abort,
    /// Inspect shell variable existence (`Set` / `Empty` / `Unset`) without
    /// evaluating expressions or returning values.
    Vars {
        /// Request generation tag.
        generation: Generation,
        /// Valid ASCII shell identifier names (`[A-Za-z_][A-Za-z0-9_]*`).
        names: Vec<String>,
    },
}

/// Shell state snapshot sent over the response FIFO before each `end` marker.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShellMeta {
    /// Prompt sequence number.
    pub seq: Seq,
    /// Current working directory path.
    pub cwd: String,
    /// Exit status of the previous command.
    pub exit_code: i32,
    /// Pipeline exit statuses from `$pipestatus`.
    pub pipestatus: Vec<i32>,
    /// Number of background/suspended jobs.
    pub jobs: u32,
    /// Active virtual environment name, if any.
    pub venv: Option<String>,
    /// Monotonic stamp indicating whether aliases/functions changed.
    pub names_stamp: u64,
}

/// Live shell symbol tables used for syntax highlighting and completions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShellNames {
    /// Defined Zsh aliases.
    pub aliases: Vec<String>,
    /// Defined Zsh functions.
    pub functions: Vec<String>,
    /// Enabled Zsh builtins.
    pub builtins: Vec<String>,
    /// Named directories (`~name`).
    pub named_dirs: Vec<String>,
    /// Alias expansion bodies keyed by alias name (for example `"gs" -> "git status"`).
    pub alias_values: BTreeMap<String, String>,
    /// External commands known to Zsh (`${(ko)commands}`), empty until reported.
    ///
    /// In [`Deck::names`](crate::Deck::names) this is the sorted union of the
    /// shell's list, the last host `$PATH` scan, and commands confirmed since.
    pub commands: Vec<String>,
    /// Live `$PATH` reported by the shell, used to keep host command lookups in sync.
    pub path: Option<String>,
    /// Live `$VISUAL` reported by the shell, bounded by the frame codec.
    ///
    /// `None` when it is unset, empty, oversized, or not reported.
    pub visual: Option<String>,
    /// Live `$EDITOR` reported by the shell, with the same rules as `visual`.
    pub editor: Option<String>,
    /// Live `$MANPATH` reported by the shell, with the same rules as `visual`.
    pub manpath: Option<String>,
}

/// Response frame received from Zsh over the response FIFO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellFrame {
    /// Prompt state metadata sent before `end`.
    State(ShellMeta),
    /// Typeahead bytes recovered from ZLE `$BUFFER`.
    Sync {
        /// Raw bytes typed during command execution.
        typeahead: Vec<u8>,
    },
    /// Live Zsh completion candidates.
    Candidates {
        /// Generation echoed from the request.
        generation: Generation,
        /// Captured candidates.
        items: Vec<Candidate>,
    },
    /// Live shell aliases, functions, builtins, and named dirs.
    Names(ShellNames),
    /// Recent Zsh history commands, oldest first.
    History(Vec<String>),
    /// Live shell variable existence states for X-Ray preview (never values).
    Vars {
        /// Generation echoed from the request.
        generation: Generation,
        /// Variable existence states in requested order.
        states: Vec<VarPreview>,
    },
}

/// Lexical classification of a shell token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// Command word at start of a simple command.
    Command,
    /// Subcommand word following a command.
    Subcommand,
    /// Short or long flag (`-v`, `--all`).
    Flag,
    /// General positional argument.
    Argument,
    /// Single-quoted literal string.
    StringSingle,
    /// Double-quoted expandable string.
    StringDouble,
    /// ANSI-C `$'...'` string.
    StringAnsi,
    /// Parameter expansion (`$VAR`, `${VAR}`).
    Variable,
    /// Control operator (`&&`, `||`, `;`, `&`).
    Operator,
    /// Pipeline operator (`|`, `|&`).
    Pipe,
    /// I/O redirection (`>`, `>>`, `<`, `2>&1`).
    Redirect,
    /// Shell comment (`# ...`).
    Comment,
    /// Environment variable assignment (`KEY=VALUE`).
    Assignment,
    /// File or directory path token.
    Path,
    /// Unclassified token.
    Unknown,
}

/// A lexed shell token with its checked byte span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token {
    /// Checked byte span within the input buffer.
    pub span: ByteSpan,
    /// Token category.
    pub kind: TokenKind,
}

/// A non-overlapping syntax highlight span mapping bytes to a semantic role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HighlightSpan {
    /// Checked byte span within the input buffer.
    pub span: ByteSpan,
    /// Semantic display role.
    pub role: Role,
}

/// Quoting context active at the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum QuoteState {
    /// Unquoted shell text.
    #[default]
    None,
    /// Inside single quotes `'...'`.
    Single,
    /// Inside double quotes `"..."`.
    Double,
    /// Inside ANSI-C quotes `$'...'`.
    AnsiC,
}

/// Grammatical position at the cursor for context-aware completion.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CursorPositionKind {
    /// Cursor is on the command word of the active simple command.
    #[default]
    CommandPosition,
    /// Cursor is on a subcommand or positional argument.
    SubcommandOrArg,
    /// Cursor is typing a flag (`-` or `--`).
    FlagName,
    /// Cursor is supplying a value for the preceding flag.
    FlagValue {
        /// Preceding flag token.
        flag: String,
    },
    /// Cursor follows a redirection operator.
    RedirectTarget,
    /// Cursor is in a directory-taking command (`cd`, `pushd`, `z`, `rmdir`).
    DirectoryArg,
    /// Cursor is inside a variable name (`$FOO`).
    VariableName,
    /// Buffer is empty or whitespace before any token.
    Empty,
}

/// Derived completion and info context at the current cursor position.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CursorContext {
    /// Active simple command name, if any.
    pub command: Option<String>,
    /// Words of the active simple command up to and including the current word.
    pub words: Vec<String>,
    /// Zero-based index of the current word within `words`.
    pub word_index: usize,
    /// Unquoted/raw prefix of the word being completed.
    pub current_word: String,
    /// Checked byte span in the buffer to replace upon completion acceptance.
    pub replace_span: ByteSpan,
    /// Grammatical role of the cursor position.
    pub position_kind: CursorPositionKind,
    /// Active quote state at the cursor.
    pub in_quotes: QuoteState,
}

/// Reason a shell command line is syntactically incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IncompleteReason {
    /// Unterminated `'...'`.
    UnclosedSingleQuote,
    /// Unterminated `"..."`.
    UnclosedDoubleQuote,
    /// Unterminated `$(...)` or `(...)`.
    UnclosedSubshell,
    /// Unterminated `{ ... }` or `${...}`.
    UnclosedBrace,
    /// Line ends with an unescaped trailing backslash.
    TrailingBackslash,
    /// Line ends with `|`, `&&`, or `||`.
    TrailingOperator,
    /// Unclosed compound keyword (`if`/`for`/`while`/`case`/`function`).
    UnclosedKeyword,
    /// Pending heredoc delimiter (`<<EOF`).
    PendingHeredoc,
}

/// Result of checking whether a shell buffer is ready to submit or continues on the next line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Completeness {
    /// Buffer appears syntactically complete.
    Complete,
    /// Buffer requires continuation lines.
    Incomplete(IncompleteReason),
}

/// Origin of a completion, history, or context result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceId {
    /// In-process filesystem path completion.
    Filesystem,
    /// In-process `PATH` executable lookup.
    PathCommands,
    /// External Carapace spec engine.
    Carapace,
    /// Live Zsh `compadd` capture over headless ZLE.
    Zsh,
    /// Atuin shell history database.
    Atuin,
    /// Zoxide directory frecency database.
    Zoxide,
    /// Async Git repository status probe.
    Git,
    /// Shell builtins, aliases, functions, or static metadata.
    Builtin,
    /// Bounded file and directory walk for the `Ctrl-T` overlay.
    Files,
    /// Cobra `__complete` probe, run only for trusted, inspected binaries.
    Cobra,
    /// Sandboxed Morrow completer plugins.
    Plugin,
    /// Asynchronous X-Ray command preview (bounded glob expansion).
    XRay,
    /// Local command knowledge index (`whatis`/man, local `tldr`, binary provenance).
    CommandKnowledge,
    /// System package catalogs (`pacman`, Homebrew, APT, and similar).
    Packages,
    /// Subcommands, flags, and summaries learned from an installed command's own
    /// `--help` output. The host runs the probe once per binary version, only for
    /// trusted `PATH` binaries, sandboxed, and caches the parsed result.
    Discovery,
}

/// Semantic kind of a completion candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CandidateKind {
    /// System executable command from `PATH`.
    Command,
    /// User-installed executable command (for example from `~/.local/bin` or `~/.cargo/bin`).
    UserCommand,
    /// Shell builtin command (for example `cd`, `export`, `echo`).
    Builtin,
    /// Command subcommand.
    Subcommand,
    /// CLI option or flag.
    Flag,
    /// Regular file path.
    File,
    /// Directory path.
    Directory,
    /// Git branch, tag, or ref.
    Branch,
    /// History command entry.
    History,
    /// Shell alias.
    Alias,
    /// Shell function.
    Function,
    /// Environment or shell variable.
    Variable,
    /// General argument value.
    Value,
    /// Package offered by a system package manager.
    Package,
}

impl CandidateKind {
    /// Returns the human-readable tag label for comfortable widths.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Command => "system",
            Self::UserCommand => "user command",
            Self::Builtin => "builtin",
            Self::Subcommand => "subcmd",
            Self::Flag => "flag",
            Self::File => "file",
            Self::Directory => "dir",
            Self::Branch => "branch",
            Self::History => "history",
            Self::Alias => "alias",
            Self::Function => "function",
            Self::Variable => "var",
            Self::Value => "value",
            Self::Package => "package",
        }
    }

    /// Returns a compact tag label for narrower completion menus.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Command => "sys",
            Self::UserCommand => "user",
            Self::Builtin => "builtin",
            Self::Subcommand => "subcmd",
            Self::Flag => "flag",
            Self::File => "file",
            Self::Directory => "dir",
            Self::Branch => "branch",
            Self::History => "hist",
            Self::Alias => "alias",
            Self::Function => "fn",
            Self::Variable => "var",
            Self::Value => "val",
            Self::Package => "pkg",
        }
    }
}

/// Trailing character appended when accepting a completion candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Suffix {
    /// Append nothing.
    #[default]
    None,
    /// Append a trailing space.
    Space,
    /// Append a trailing `/` for directories.
    Slash,
    /// Append `=` for key-value flags.
    Equals,
}

/// A single completion candidate produced by any provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Candidate {
    /// Exact text inserted into the buffer (before suffix).
    pub value: String,
    /// Human-friendly label displayed in the menu.
    pub display: String,
    /// Optional short description shown beside the candidate.
    pub description: Option<String>,
    /// Optional group heading (for example, `"branches"`, `"flags"`).
    pub tag: Option<String>,
    /// Candidate kind used for styling and ranking.
    pub kind: CandidateKind,
    /// Provider that produced this candidate.
    pub source: SourceId,
    /// Optional frecency or provider weight (higher ranks earlier).
    pub weight: Option<u32>,
    /// Suffix inserted after `value`.
    pub suffix: Suffix,
}

/// A single shell history record returned by Atuin or local history.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HistoryEntry {
    /// Recorded command string.
    pub command: String,
    /// Working directory where the command ran.
    pub cwd: Option<String>,
    /// Recorded exit status.
    pub exit_code: Option<i32>,
    /// Recorded duration in milliseconds.
    pub duration_ms: Option<u64>,
    /// Age of the record in seconds, computed by the provider (`None` when unknown).
    pub age_secs: Option<u64>,
}

/// A single path produced by the `Ctrl-T` file walk, relative to the walk root.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileEntry {
    /// Path relative to the walk root, using `/` separators.
    pub path: String,
    /// Whether the path names a directory.
    pub is_dir: bool,
}

/// A directory candidate with deterministic integer frecency score (`score * 1000`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DirectoryEntry {
    /// Absolute or home-relative directory path.
    pub path: String,
    /// Frecency score scaled by 1,000 for deterministic integer ordering.
    pub score_millis: u64,
}

/// Asynchronous Git working tree status for the status bar.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct GitStatusInfo {
    /// Current branch name or short commit SHA when detached.
    pub branch: String,
    /// Whether `HEAD` is detached.
    pub detached: bool,
    /// Count of staged changes.
    pub staged: u32,
    /// Count of unstaged modifications.
    pub unstaged: u32,
    /// Count of untracked files.
    pub untracked: u32,
    /// Commits ahead of upstream.
    pub ahead: u32,
    /// Commits behind upstream.
    pub behind: u32,
}

impl GitStatusInfo {
    /// Returns `true` if there are no staged, unstaged, or untracked changes.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.staged == 0 && self.unstaged == 0 && self.untracked == 0
    }
}

/// Contextual command documentation displayed in the right-hand info panel.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CommandInfoData {
    /// Command or subcommand synopsis line.
    pub synopsis: String,
    /// Concise summary of the active command or subcommand.
    pub summary: String,
    /// Description of the flag currently under the cursor, if any.
    pub active_flag: Option<String>,
    /// Description of the expected positional argument, if any.
    pub expected_arg: Option<String>,
    /// Short usage examples.
    pub examples: Vec<String>,
}

/// Exit-status filter applied to a `Ctrl-R` history search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HistoryExit {
    /// Any exit status, including unrecorded ones.
    #[default]
    Any,
    /// Only commands that exited with status 0.
    Success,
    /// Only commands that exited with a non-zero status.
    Failure,
}

/// System package manager whose catalog answers a [`PackageQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PackageManager {
    /// Homebrew (`brew`).
    Brew,
    /// Arch Linux `pacman`.
    Pacman,
    /// `yay` AUR helper.
    Yay,
    /// `paru` AUR helper.
    Paru,
    /// Omarchy package helpers (`omarchy pkg`, `omarchy-pkg-*`).
    OmarchyPkg,
    /// Debian and Ubuntu APT front ends (`apt`, `apt-get`, `apt-cache`, `nala`).
    Apt,
    /// Fedora `dnf` and `dnf5`.
    Dnf,
    /// Alpine `apk`.
    Apk,
    /// openSUSE `zypper`.
    Zypper,
    /// Flatpak applications and runtimes.
    Flatpak,
    /// Packages in the user's `nix profile`.
    NixProfile,
}

/// Part of a package catalog that fits the command being typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PackageScope {
    /// Everything the configured repositories offer.
    Available,
    /// Everything installed on this machine.
    Installed,
    /// Available Homebrew formulae.
    Formulae,
    /// Available Homebrew casks.
    Casks,
    /// Installed Homebrew formulae.
    InstalledFormulae,
    /// Installed Homebrew casks.
    InstalledCasks,
    /// Homebrew taps added on this machine.
    Taps,
    /// Arch repositories and the AUR together.
    RepoAndAur,
    /// The AUR without the Arch repositories.
    AurOnly,
}

/// Package search derived from the command line by
/// [`detect_package_query`](crate::complete::packages::detect_package_query).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackageQuery {
    /// Package manager being invoked.
    pub manager: PackageManager,
    /// Part of its catalog to search.
    pub scope: PackageScope,
    /// Partial package name under the cursor, including a typed repository
    /// prefix such as `extra/`. Empty when nothing is typed yet.
    pub query: String,
    /// Packages named earlier on the same command line.
    pub already_selected: Vec<String>,
}

/// Provider query payload issued by the core state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryKind {
    /// Request completion candidates for the current cursor context.
    Complete {
        /// Derived lexical and cursor context.
        context: CursorContext,
        /// Current working directory.
        cwd: String,
        /// `true` for an explicit `Tab` press, `false` for a speculative
        /// debounce query. Costly or risky providers (for example, Cobra)
        /// answer only explicit requests.
        explicit: bool,
    },
    /// Request inline ghost-text prefix matches from history.
    HistoryPrefix {
        /// Current command line prefix.
        prefix: String,
        /// Current working directory for cwd-first ranking.
        cwd: String,
        /// Maximum number of entries to return.
        limit: usize,
    },
    /// Request interactive history search results for the `Ctrl-R` overlay.
    HistorySearch {
        /// User search text, with `@` filter words such as `@failed` removed.
        query: String,
        /// Current working directory.
        cwd: String,
        /// Return only commands recorded in exactly `cwd` (`@here`).
        cwd_only: bool,
        /// Exit-status filter (`@ok`, `@failed`).
        exit: HistoryExit,
        /// Maximum number of entries to return.
        limit: usize,
    },
    /// Request frecency-ranked directories for `cd` completion or `Alt-C` overlay.
    Directories {
        /// Optional filter query.
        query: String,
        /// Maximum number of entries to return.
        limit: usize,
    },
    /// Probe Git status for `cwd`.
    GitStatus {
        /// Directory to inspect.
        cwd: String,
    },
    /// Fetch contextual command/flag help and examples.
    CommandInfo {
        /// Primary command name.
        command: String,
        /// Active subcommand chain.
        subcommands: Vec<String>,
        /// Active flag under cursor, if any.
        flag: Option<String>,
    },
    /// Look up the literal script behind a typed task on a provider worker.
    TaskPreview { cwd: String, command: String },
    /// Discover tasks once for the current project without invoking task runners.
    ProjectTasks {
        /// Shell working directory at the time the picker opened.
        cwd: String,
    },
    /// Walk files and directories below `root` for the `Ctrl-T` overlay.
    FileWalk {
        /// Directory the walk starts from.
        root: String,
        /// Maximum number of entries to return across all batches.
        limit: usize,
    },
    /// Bounded approximate glob expansion preview for the X-Ray info panel.
    Preview {
        /// Current working directory to resolve relative patterns against.
        cwd: String,
        /// Glob patterns extracted from the current command buffer.
        globs: Vec<String>,
    },
    /// Search a system package catalog for the package word under the cursor.
    Packages(PackageQuery),
    /// Check whether `name` is an executable on the shell's live `$PATH` right now.
    ///
    /// Answered by [`SourceId::PathCommands`] with [`QueryData::CommandResolved`].
    /// The deck asks when a command word looks unknown, so a tool installed after
    /// the last `$PATH` scan stops showing as invalid without waiting for a prompt.
    ResolveCommand {
        /// Plain command word (no `/`), exactly as typed.
        name: String,
    },
}

/// Generation-tagged asynchronous provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryRequest {
    /// Generation under which the query was issued.
    pub generation: Generation,
    /// Target provider source.
    pub source: SourceId,
    /// Query payload.
    pub kind: QueryKind,
}

/// Typed payload returned on successful provider execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryData {
    /// Completion candidates.
    Candidates(Vec<Candidate>),
    /// Inline ghost text suggestion (full line starting with buffer prefix).
    Ghost(Option<String>),
    /// History entries for the history overlay.
    History(Vec<HistoryEntry>),
    /// Directory entries for the directory jump overlay.
    Directories(Vec<DirectoryEntry>),
    /// Git status snapshot (`None` when outside a repository).
    GitStatus(Option<GitStatusInfo>),
    /// Contextual info panel content.
    CommandInfo(Option<CommandInfoData>),
    /// Exact match for the current command and directory, if available.
    TaskPreview {
        cwd: String,
        task: Option<ProjectTask>,
    },
    /// Commands from enabled task providers.
    ProjectTasks {
        /// Commands and descriptions in discovery order.
        entries: Vec<ProjectTask>,
        /// Whether discovery reached its result limit.
        truncated: bool,
    },
    /// One streamed batch of the `Ctrl-T` file walk.
    Files {
        /// Entries in this batch, appended to earlier batches.
        entries: Vec<FileEntry>,
        /// Whether this is the final batch of the walk.
        done: bool,
        /// Whether the walk stopped early at its entry limit.
        truncated: bool,
    },
    /// Approximate glob expansion previews for the X-Ray info panel.
    Preview(Vec<GlobPreview>),
    /// Complete answer to a [`QueryKind::Packages`] search.
    PackageCandidates {
        /// Matching packages, replacing every earlier package candidate.
        items: Vec<Candidate>,
        /// Whether more packages matched than `items` holds.
        truncated: bool,
    },
    /// Answer to [`QueryKind::ResolveCommand`].
    CommandResolved {
        /// The command word that was looked up.
        name: String,
        /// Absolute path of the executable the live `$PATH` resolves it to, if any.
        path: Option<String>,
    },
}

/// One task that can be placed in the editor for review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTask {
    /// Display label for a workspace member. The local project uses `None`.
    pub workspace: Option<String>,
    /// Full command with a literal, shell-quoted task name.
    pub command: String,
    /// Literal script for static inspection only. Never inserted or executed.
    pub preview: Option<TaskPreview>,
    /// Display-only text from the manifest.
    pub description: Option<String>,
}

/// Bounded, display-safe snapshot from the same manifest as the task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskPreview {
    /// Confined project filename, relative to the shell directory.
    pub source: String,
    /// Highest static warning on hidden steps. Never contains script text.
    pub hidden_risk: Option<RiskSeverity>,
    /// Literal commands before any runner-specific expansion.
    pub script: String,
}

impl TaskPreview {
    /// Keep a worker's final boundary notice visible even if the body is clipped.
    #[must_use]
    pub fn boundary(&self) -> Option<&str> {
        let last = self.script.lines().next_back()?;
        if last == "[preview limit reached]" {
            return Some("preview limit reached");
        }
        last.strip_prefix("[preview incomplete: ")?
            .strip_suffix(']')
    }
}

/// Kind of token extracted from the last foreground command's output (`Alt-O`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutputTokenKind {
    /// File or directory path.
    Path,
    /// File path with line (and optional column), e.g. `src/main.rs:42`.
    Location,
    /// HTTP/HTTPS/SSH/file URL.
    Url,
    /// Git commit SHA, container ID, or hex identifier.
    HexId,
    /// IPv4 or IPv6 address.
    Ip,
    /// Canonical UUID.
    Uuid,
}

impl OutputTokenKind {
    /// Short badge label displayed beside an output token row.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Location => "loc",
            Self::Url => "url",
            Self::HexId => "hex",
            Self::Ip => "ip",
            Self::Uuid => "uuid",
        }
    }
}

/// A single pickable token extracted from the previous command's output.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OutputToken {
    /// Semantic token category.
    pub kind: OutputTokenKind,
    /// Literal token value (sanitized of ANSI/control/bidi characters).
    pub value: String,
}

/// Approximate bounded glob expansion summary for the X-Ray info panel.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GlobPreview {
    /// Pattern as typed in the command line.
    pub pattern: String,
    /// First few matched paths (relative to `cwd`).
    pub sample: Vec<String>,
    /// Total matched entries counted before any cap.
    pub total: usize,
    /// Whether traversal stopped at a safety cap.
    pub truncated: bool,
}

/// Existence state of a shell variable referenced in the command line (never its value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VarStatus {
    /// Variable is set and non-empty.
    Set,
    /// Variable is set to the empty string.
    Empty,
    /// Variable is unset.
    Unset,
}

impl VarStatus {
    /// Human-readable status label rendered in the X-Ray panel.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Empty => "empty",
            Self::Unset => "unset",
        }
    }
}

/// Live existence preview for one shell variable (`$VAR` / `${VAR}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VarPreview {
    /// Variable name without leading `$`.
    pub name: String,
    /// Observed existence state.
    pub status: VarStatus,
}

/// Severity of an advisory X-Ray command guardrail diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RiskSeverity {
    /// Worth a second look (for example `git reset --hard`, `rm -rf` relative path).
    Caution,
    /// High blast radius (for example `rm -rf /`, `git push --force` on `main`, `dd of=/dev/`).
    Danger,
}

impl RiskSeverity {
    /// Explicit visible text prefix (also preserves meaning under `NO_COLOR`).
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Caution => "CAUTION",
            Self::Danger => "DANGER",
        }
    }
}

/// A single advisory guardrail warning produced by the pure X-Ray analyzer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RiskDiagnostic {
    /// Warning severity level.
    pub severity: RiskSeverity,
    /// Short warning heading.
    pub title: String,
    /// One-line explanation including relevant context (such as active Git branch).
    pub reason: String,
}

/// User decision for a repository-local `.zdeck/plugins/*.mr` plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrustDecision {
    /// Deny loading this plugin version (persisted).
    Deny,
    /// Allow this exact compiled plugin for the current `zdeck` session only.
    AllowSession,
    /// Persist trust for this exact `(git_common_dir, rel_path, source_sha256)`.
    AllowAlways,
}

/// Static audit summary of a repository plugin awaiting user trust review.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PendingTrustPlugin {
    /// Stable opaque identifier (`<git_common_dir>::<rel_path>::<source_sha256>`).
    pub id: String,
    /// Display repository root path.
    pub repo_root: String,
    /// Relative path inside the repo (for example `.zdeck/plugins/deploy.mr`).
    pub rel_path: String,
    /// Full lowercase hex SHA-256 of the raw `.mr` source bytes.
    pub source_sha256: String,
    /// Declared `COMMANDS` routing list.
    pub commands: Vec<String>,
    /// Statically reachable host capabilities (from `export_reaches`).
    pub capabilities: Vec<String>,
    /// Declared `READS` project filenames.
    pub reads: Vec<String>,
    /// Static capability diff against the previously approved version of this
    /// plugin path (from `morrow::reach_diff`), if an earlier approval exists.
    pub permission_diff: Option<String>,
}

/// Full plugin subsystem status snapshot pushed asynchronously from the host.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginStatus {
    /// Whether the plugin provider can currently answer completion queries
    /// (built-ins, user plugins, or approved repo plugins are active).
    pub active: bool,
    /// Number of loaded user/repo plugins.
    pub loaded_count: usize,
    /// Working directory where the background probe found a task manifest.
    pub task_manifest_cwd: Option<String>,
    /// Repository plugins awaiting explicit user review (`Alt-P`).
    pub pending_trust: Vec<PendingTrustPlugin>,
    /// Recent sanitized reload or diagnostic notices.
    pub notices: Vec<String>,
}

/// Structured provider failure classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// External binary is not installed or disabled.
    Unavailable,
    /// Subprocess exceeded its configured deadline.
    Timeout,
    /// Query was superseded and cancelled.
    Cancelled,
    /// Subprocess output exceeded the byte safety cap.
    OutputLimit,
    /// Provider emitted malformed output.
    InvalidOutput(String),
    /// Underlying OS I/O failure.
    Io(String),
}

/// Generation-tagged reply delivered back to the core state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryReply {
    /// Generation echoed from the request.
    pub generation: Generation,
    /// Provider source that produced the reply.
    pub source: SourceId,
    /// Result payload or structured error.
    pub outcome: Result<QueryData, QueryError>,
}

/// Tracked outer terminal modes modified by foreground child applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct TerminalModes {
    /// Alternate screen buffer (`47`, `1047`, `1049`).
    pub alt_screen: bool,
    /// Mouse tracking (`1000`, `1002`, `1003`, `1006`).
    pub mouse_tracking: bool,
    /// Bracketed paste mode (`2004`).
    pub bracketed_paste: bool,
    /// Application cursor keys (`DECCKM`, mode `1`).
    pub app_cursor_keys: bool,
    /// Focus reporting (`1004`).
    pub focus_events: bool,
    /// Kitty keyboard enhancement protocol.
    pub kitty_keyboard: bool,
    /// Custom DECSTBM scrolling region (`CSI r`).
    pub scroll_region_set: bool,
    /// Cursor visibility (`DECTCEM`, mode `25` reset).
    pub cursor_hidden: bool,
}

/// Ordered items emitted by the streaming PTY byte scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyItem {
    /// Raw terminal bytes with valid private markers stripped.
    Bytes(Vec<u8>),
    /// Validated private OSC 7734 lifecycle marker.
    Marker(Marker),
    /// Alternate screen transition observed in child output.
    AltScreenChanged(bool),
}

/// External event fed into `Deck::handle`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Raw bytes read from outer stdin.
    Stdin(Vec<u8>),
    /// Raw bytes read from the persistent Zsh PTY master.
    Pty(Vec<u8>),
    /// Decoded control frame read from Zsh's response FIFO.
    Shell(ShellFrame),
    /// Outer terminal resized.
    Resize(Size),
    /// Asynchronous provider reply.
    Query(QueryReply),
    /// Logical timer fired.
    Timer(TimerId),
    /// OS signal delivered via self-pipe.
    Signal(SignalKind),
    /// Persistent Zsh PTY closed / child exited.
    PtyClosed {
        /// Exit code if known.
        exit_code: Option<i32>,
    },
    /// Updated plugin status snapshot (hot reload or repo discovery).
    Plugins(PluginStatus),
    /// Newly resolved output editor command, after the live `$PATH`, `$VISUAL`,
    /// or `$EDITOR` changed. Empty when no supported editor was found.
    OutputEditor(String),
    /// External command names from a fresh `$PATH` scan, in any order.
    ///
    /// Replaces the previous scan. [`ShellNames::commands`] becomes the union
    /// of this scan and the shell's own list, so a stale shell hash table never
    /// hides a scanned command. An empty list means the scan found nothing
    /// usable and leaves the known commands untouched.
    ExternalCommands(Vec<String>),
}

/// Presenter operation targeting the inline Ratatui viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentOp {
    /// Open a fresh inline viewport of `height` rows, optionally placing its
    /// top anchor at `anchor` (or keeping the presenter's current anchor when `None`).
    Open {
        /// Initial viewport height in rows.
        height: u16,
        /// Explicit outer-terminal cursor anchor from `Deck`, if known.
        anchor: Option<CursorPos>,
    },
    /// Redraw the active inline viewport from the latest `ViewModel`.
    Draw,
    /// Grow the active inline viewport to `height` rows without corrupting scrollback.
    Grow {
        /// New viewport height in rows.
        height: u16,
    },
    /// Insert background/job lines cleanly above the inline viewport.
    InsertAbove(Vec<StyledLine>),
    /// Collapse the viewport and commit the final prompt lines to scrollback.
    Commit(Vec<StyledLine>),
    /// Erase and close the active inline viewport.
    Close,
}

/// Side effect emitted by `Deck::handle` for the host runtime or simulator to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Write raw bytes directly to the outer terminal.
    WriteTerminal(Vec<u8>),
    /// Write raw bytes to the Zsh PTY master.
    WritePty(Vec<u8>),
    /// Send a framed RPC request to Zsh over the request FIFO and trigger key.
    SendShell(ShellRequest),
    /// Resize the Zsh PTY slave via `TIOCSWINSZ`.
    ResizePty(Size),
    /// Perform an inline presenter operation.
    Present(PresentOp),
    /// Dispatch an asynchronous provider query.
    StartQuery(QueryRequest),
    /// Cancel all in-flight provider queries older than `before`.
    CancelQueries {
        /// Queries with `generation < before` should be cancelled.
        before: Generation,
    },
    /// Arm or reset a logical timer.
    SetTimer {
        /// Timer identifier.
        id: TimerId,
        /// Delay in microseconds.
        after: Micros,
    },
    /// Cancel an armed logical timer.
    CancelTimer(TimerId),
    /// Cancel every in-flight query for one provider, whatever its generation.
    CancelSource(SourceId),
    /// Preview the named theme live without persisting it.
    PreviewTheme(String),
    /// Apply the named theme and persist it to the user config.
    CommitTheme(String),
    /// Restore the theme that was active before previewing began.
    RevertTheme,
    /// Ask the host plugin manager to rescan user plugins and discover repo
    /// plugins for `cwd` at a prompt boundary.
    SyncPlugins {
        /// Current working directory.
        cwd: String,
    },
    /// Apply a user trust decision for a pending repository plugin.
    ResolvePluginTrust {
        /// Pending plugin identifier (`PendingTrustPlugin::id`).
        id: String,
        /// User's chosen trust decision.
        decision: TrustDecision,
    },
    /// Exit the `zdeck` process with `code`.
    Exit {
        /// Process exit code.
        code: i32,
    },
}

/// Semantic UI styling roles mapped to concrete terminal styles by `zdeck-tui`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Role {
    /// Default terminal foreground.
    #[default]
    Default,
    /// Prompt glyph (`❯`) after a successful command.
    PromptSymbol,
    /// Prompt glyph (`❯`) after a failed command.
    PromptSymbolError,
    /// Working directory path in status bar.
    StatusCwd,
    /// Clean Git branch indicator.
    StatusGitClean,
    /// Dirty Git status indicator.
    StatusGitDirty,
    /// Ahead/behind upstream indicator.
    StatusGitAheadBehind,
    /// Zero exit status indicator.
    StatusExitOk,
    /// Non-zero exit status and signal name.
    StatusExitError,
    /// Command duration badge.
    StatusDuration,
    /// Background/suspended job badge.
    StatusJobs,
    /// Environment badges (venv, SSH).
    StatusBadge,
    /// Valid command token.
    SyntaxCommand,
    /// Unrecognized command token.
    SyntaxCommandInvalid,
    /// Subcommand token.
    SyntaxSubcommand,
    /// Flag or option token.
    SyntaxFlag,
    /// Quoted string literal.
    SyntaxString,
    /// Shell variable expansion.
    SyntaxVariable,
    /// Pipe, redirect, or control operator.
    SyntaxOperator,
    /// File or directory path.
    SyntaxPath,
    /// Shell comment.
    SyntaxComment,
    /// Dimmed inline ghost autosuggestion.
    GhostText,
    /// Drawer/panel borders.
    MenuBorder,
    /// Group header inside completion menu.
    MenuHeader,
    /// Unselected completion item.
    MenuItem,
    /// Highlighted completion item.
    MenuItemSelected,
    /// Candidate description column.
    MenuDescription,
    /// Fuzzy-matched characters inside a candidate.
    MenuMatchHighlight,
    /// Completion tag badge for system commands.
    MenuTagSystem,
    /// Completion tag badge for user commands, subcommands, and directories.
    MenuTagUser,
    /// Completion tag badge for aliases, branches, and variables.
    MenuTagAlias,
    /// Completion tag badge for shell builtins and history entries.
    MenuTagBuiltin,
    /// Completion tag badge for shell functions and flags.
    MenuTagFunction,
    /// Completion tag badge for files and general values.
    MenuTagMuted,
    /// Info panel title / synopsis.
    InfoTitle,
    /// Info panel body description.
    InfoBody,
    /// Info panel example snippet.
    InfoExample,
    /// Search input prompt inside an overlay.
    OverlayPrompt,
    /// Dimmed/cancelled text.
    Dimmed,
    /// Left accent mark (`▎`) drawn beside selected rows.
    SelectionAccent,
    /// Multi-select indicator on marked rows in the `Files` overlay.
    OverlayMark,
    /// Advisory caution badge/text in X-Ray guardrails and status bar.
    RiskCaution,
    /// High-severity danger badge/text in X-Ray guardrails and status bar.
    RiskDanger,
}

/// A contiguous text segment paired with a semantic `Role`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StyledSpan {
    /// Display text.
    pub text: String,
    /// Semantic style role.
    pub role: Role,
}

impl StyledSpan {
    /// Creates a styled span.
    #[must_use]
    pub fn new(text: impl Into<String>, role: Role) -> Self {
        Self {
            text: text.into(),
            role,
        }
    }
}

/// A single rendered line made of styled spans.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct StyledLine {
    /// Ordered spans comprising this line.
    pub spans: Vec<StyledSpan>,
}

impl StyledLine {
    /// Creates a line from a vector of styled spans.
    #[must_use]
    pub const fn new(spans: Vec<StyledSpan>) -> Self {
        Self { spans }
    }

    /// Creates a plain single-span line with `Role::Default`.
    #[must_use]
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            spans: vec![StyledSpan::new(text, Role::Default)],
        }
    }
}

/// Placement inside the prompt viewport. Full-screen applications own the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusPosition {
    /// Above the editor, as in the original layout.
    #[default]
    Top,
    /// Below the editor and any drawer.
    Bottom,
    /// Standard top line plus the configured bottom line.
    Both,
    /// No persistent status line.
    Hidden,
}

impl StatusPosition {
    /// Configuration spelling.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Both => "both",
            Self::Hidden => "hidden",
        }
    }
    /// Next placement in the F2 picker.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Both,
            Self::Both => Self::Hidden,
            Self::Hidden => Self::Top,
        }
    }
    /// Additional rows in the viewport, with one row always left for editing.
    #[must_use]
    pub const fn rows(self) -> u16 {
        match self {
            Self::Hidden => 0,
            Self::Both => 2,
            Self::Top | Self::Bottom => 1,
        }
    }
}

/// A sanitized, single-line widget result from a background worker.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusSegment {
    /// Layout key.
    pub name: String,
    /// Plain text, with no terminal escape sequences.
    pub text: String,
    /// Semantic theme style.
    pub style: String,
    /// Higher priorities survive longer in narrow windows.
    pub priority: u8,
    /// Optional decorative glyph.
    pub icon: String,
}

/// Layout and cached data for one prompt. Empty lanes select the classic line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusBar {
    /// Placement in the inline viewport.
    pub position: StatusPosition,
    /// Left-aligned widget names.
    pub left: Vec<String>,
    /// Centered widget names.
    pub center: Vec<String>,
    /// Right-aligned widget names.
    pub right: Vec<String>,
    /// Text between widgets.
    pub separator: String,
    /// Show decorative glyphs.
    pub icons: bool,
    /// Actual hosted shell, independent of the login shell.
    pub shell: String,
    /// Cached dynamic values. Missing widgets take no space.
    pub segments: Vec<StatusSegment>,
}

impl StatusBar {
    /// Supply useful defaults for a placement-only configuration. The classic
    /// top line stays untouched, including in an existing configuration.
    pub fn fill_empty_lanes(&mut self) {
        if !(self.left.is_empty() && self.center.is_empty() && self.right.is_empty()) {
            return;
        }
        match self.position {
            StatusPosition::Top | StatusPosition::Hidden => return,
            StatusPosition::Bottom => {
                self.left = vec!["shell".into(), "directory".into(), "git".into()];
                self.right = vec![
                    "venv".into(),
                    "ssh".into(),
                    "duration".into(),
                    "jobs".into(),
                    "clock".into(),
                ];
            }
            StatusPosition::Both => {
                self.left = vec!["shell".into(), "languages".into()];
                self.right = vec!["clock".into()];
            }
        }
        self.center = vec!["project".into()];
    }
}

/// Render-ready status line data.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusView {
    /// User layout and background widget values.
    pub bar: StatusBar,
    /// Display working directory (shortened with `~` when applicable).
    pub cwd: String,
    /// Optional Git working tree status.
    pub git: Option<GitStatusInfo>,
    /// Last command exit code.
    pub last_exit: i32,
    /// Optional signal name when exit code represents a signal (for example, `"INT"`).
    pub last_signal: Option<String>,
    /// Formatted duration label when threshold is met (for example, `"12.4s"`).
    pub duration_label: Option<String>,
    /// Number of active background/suspended jobs.
    pub jobs: u32,
    /// Active virtual environment badge.
    pub venv: Option<String>,
    /// Whether the session is running over SSH.
    pub is_ssh: bool,
    /// Highest advisory X-Ray guardrail severity for the current buffer, if any.
    pub risk: Option<RiskSeverity>,
    /// Short non-modal plugin status badge (e.g. pending repo plugins or reload notice).
    pub plugin_badge: Option<String>,
    /// Low-priority discovery hint, hidden when space is tight.
    pub shortcut_hint: Option<String>,
}

/// Render-ready editor state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditorView {
    /// Syntax-highlighted visual lines of the editor buffer.
    pub lines: Vec<StyledLine>,
    /// Cursor row within `lines` (0-based).
    pub cursor_row: u16,
    /// Cursor display column within the cursor row (0-based, excluding prompt prefix).
    pub cursor_col: u16,
    /// Optional inline ghost suffix appended at end of line.
    pub ghost_suffix: Option<String>,
    /// Whether the prompt glyph should render in error color.
    pub prompt_error: bool,
    /// Continuation prompt label for secondary lines (for example, `"· "`).
    pub continuation_prefix: String,
}

/// A single row displayed inside the completion menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuRowView {
    /// Candidate display text.
    pub display: String,
    /// Optional description text.
    pub description: Option<String>,
    /// Optional group header rendered above this row when starting a new group.
    pub group: Option<String>,
    /// Candidate kind.
    pub kind: CandidateKind,
    /// Character indices inside `display` matched by the query.
    pub match_indices: Vec<usize>,
    /// Whether this row is currently selected.
    pub selected: bool,
}

/// Render-ready completion menu view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuView {
    /// Visible rows within the current scroll window.
    pub rows: Vec<MenuRowView>,
    /// Selected index across the full candidate list, if any.
    pub selected: Option<usize>,
    /// Total candidate count.
    pub total_count: usize,
    /// Scroll offset into the full candidate list.
    pub scroll_offset: usize,
}

/// Render-ready contextual info panel view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InfoView {
    /// Panel heading (for example, `"git checkout"`).
    pub title: String,
    /// Primary summary line.
    pub summary: String,
    /// Active flag detail line, if any.
    pub active_flag: Option<String>,
    /// Expected argument hint, if any.
    pub expected_arg: Option<String>,
    /// Usage examples.
    pub examples: Vec<String>,
    /// Advisory X-Ray guardrail warnings (take priority over examples).
    pub risk: Vec<RiskDiagnostic>,
    /// Approximate bounded glob expansion previews.
    pub globs: Vec<GlobPreview>,
    /// Live shell variable existence previews (`set` / `empty` / `unset`).
    pub vars: Vec<VarPreview>,
}

/// Kind of interactive search overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverlayKind {
    /// `Ctrl-R` Atuin history search.
    History,
    /// `Alt-C` Zoxide directory jump.
    Directory,
    /// `Ctrl-T` fuzzy file and directory picker.
    Files,
    /// `F2` live-preview theme picker.
    Themes,
    /// Searchable prompt shortcuts.
    Actions,
    /// `Alt-O` / `Ctrl-O` last-command output token picker.
    Output,
    /// `Alt-T` / `F3` project task picker.
    Tasks,
    /// On-demand suggestions for the current prompt.
    Suggestions,
    /// `Alt-P` repository plugin trust review overlay.
    Trust,
}

/// Structured metadata shown beside an overlay or recall row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowMeta {
    /// Recorded exit status of a history entry.
    pub exit_code: Option<i32>,
    /// Recorded duration of a history entry in milliseconds.
    pub duration_ms: Option<u64>,
    /// Working directory where a history entry ran.
    pub cwd: Option<String>,
    /// Age of the entry in seconds.
    pub age_secs: Option<u64>,
    /// Free-form label (for example, a theme subtitle or directory score).
    pub label: Option<String>,
}

/// A single item inside an overlay list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayRowView {
    /// Primary text.
    pub primary: String,
    /// Optional right-aligned or secondary metadata (exit code, score, cwd).
    pub secondary: Option<String>,
    /// Whether this row is selected.
    pub selected: bool,
    /// Character indices inside `primary` matched by the filter query.
    /// Task rows also search the description after a single separating space.
    pub match_indices: Vec<usize>,
    /// Structured metadata for rich row rendering.
    pub meta: RowMeta,
    /// Whether this row is marked for multi-select.
    pub marked: bool,
    /// Whether this row names a directory.
    pub is_dir: bool,
}

/// Render-ready interactive overlay view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayView {
    /// Remaining accent steps for a moved selection. Zero at rest.
    pub accent_steps: u8,
    /// Override the standard title for a workspace tool.
    pub title: Option<String>,
    /// Sanitized, styled detail for the selected item.
    pub preview: Vec<Vec<StyledSpan>>,
    /// Overlay kind.
    pub kind: OverlayKind,
    /// Current filter text typed in the overlay.
    pub query: String,
    /// Visible matching rows.
    pub rows: Vec<OverlayRowView>,
    /// Selected index.
    pub selected: usize,
    /// Total number of matching rows.
    pub total_count: usize,
    /// Optional status/empty hint shown when `rows` is empty (for example,
    /// `"atuin not installed"`).
    pub empty_hint: Option<String>,
    /// Whether the provider is still streaming results.
    pub loading: bool,
    /// Whether the provider stopped early at its result limit.
    pub truncated: bool,
    /// Number of rows marked for multi-select.
    pub marked_count: usize,
    /// Optional key hint shown in the overlay footer.
    pub footer_hint: Option<String>,
}

/// Render-ready Up-key history recall list shown below the editor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecallView {
    /// Buffer text recall started from, used as the prefix filter.
    pub seed: String,
    /// Visible recall rows.
    pub rows: Vec<OverlayRowView>,
    /// Selected index across all matches.
    pub selected: usize,
    /// Total number of matches.
    pub total_count: usize,
    /// Whether richer provider results are still loading.
    pub loading: bool,
}

/// Drawer content rendered below the editor when active.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DrawerView {
    /// No drawer open.
    #[default]
    None,
    /// Completion menu, optionally paired with the contextual info panel.
    Completion {
        /// Completion menu model.
        menu: MenuView,
        /// Optional right-hand contextual info panel.
        info: Option<InfoView>,
    },
    /// Info panel shown on its own when requested.
    InfoOnly(InfoView),
    /// Interactive history or directory search overlay.
    Overlay(OverlayView),
    /// Up-key history recall list.
    Recall(RecallView),
}

/// Complete render-ready snapshot exposed by `Deck::view`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ViewModel {
    /// Active session mode.
    pub mode: Mode,
    /// Outer terminal dimensions.
    pub size: Size,
    /// Status line view.
    pub status: StatusView,
    /// Editor view.
    pub editor: EditorView,
    /// Drawer view below the editor.
    pub drawer: DrawerView,
    /// Desired inline viewport height in rows (always `<= size.rows.saturating_sub(1).max(1)`).
    pub desired_height: u16,
}

/// Behavior of the `Up` key on a single-line prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UpKeyMode {
    /// Cycle through prefix-matching history entries in place.
    #[default]
    Cycle,
    /// Open the recall list filtered by the current buffer.
    Search,
}

/// Deterministic configuration parameters for `Deck`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct DeckConfig {
    /// Status bar layout and host data.
    pub status_bar: StatusBar,
    /// Handshake timeout before falling back to `Mode::Degraded`.
    pub boot_timeout: Micros,
    /// Lone Escape disambiguation timeout.
    pub esc_timeout: Micros,
    /// Timeout waiting for `CSI 6n` cursor position reply.
    pub cursor_query_timeout: Micros,
    /// Debounce delay before issuing speculative completions.
    pub completion_debounce: Micros,
    /// Maximum visible completion menu rows.
    pub max_menu_rows: u16,
    /// Maximum visible editor lines before vertical scrolling.
    pub max_editor_lines: u16,
    /// Whether to display the contextual info panel alongside completions.
    pub show_info_panel: bool,
    /// Minimum command duration in milliseconds before showing the duration badge.
    pub duration_threshold_ms: u64,
    /// Per-session 128-bit hex nonce authenticating OSC 7734 markers.
    pub session_nonce: String,
    /// Whether the session is running inside an SSH connection.
    pub is_ssh: bool,
    /// User home directory used to shorten `cwd` with `~`.
    pub home: Option<String>,
    /// Resolved spelling of a symlinked home, used only for the status label.
    pub physical_home: Option<String>,
    /// Behavior of the `Up` key on a single-line prompt.
    pub up_key_mode: UpKeyMode,
    /// Space-triggered abbreviations keyed by the typed word.
    pub abbrs: BTreeMap<String, String>,
    /// Themes offered by the `F2` picker as `(name, subtitle)` pairs.
    pub available_themes: Vec<(String, String)>,
    /// Name of the theme active when the session started.
    pub active_theme: String,
    /// Whether to strip one leading `\r\n` from PTY output right after
    /// `Marker::Echoed`. Zsh's ZLE prints that newline itself (`true`); Bash
    /// emits `echoed` before running the line, so the first byte is real
    /// command output and must be kept (`false`).
    pub strip_after_echo: bool,
    /// Whether `Sync`, `Names`, and the history seed wait for the first
    /// `Marker::Ready` of a prompt cycle. Zsh reads requests as soon as
    /// `precmd` returns (`false`); Bash only runs `bind -x` handlers once
    /// Readline is reading the line (`true`).
    pub defer_sync_to_ready: bool,
    /// Whether aborting a `PS2` continuation writes raw `Ctrl-C` to the PTY
    /// (`true`, Bash) instead of sending `ShellRequest::Abort` (`false`, Zsh).
    pub abort_via_ctrl_c: bool,
    /// Whether sandboxed Morrow completer plugins are loaded and should be
    /// queried on completions.
    pub plugins_enabled: bool,
    /// Whether the host can supply project tasks.
    pub task_picker_enabled: bool,
    /// Additional literal prefixes that trigger a task preview.
    pub task_prefixes: Vec<String>,
    /// Preferred editor name for output actions, checked against a fixed allowlist.
    pub output_editor: String,
    /// Whether bounded in-memory capture of the last foreground command's output
    /// (`Alt-O` / `Ctrl-O`) is enabled.
    pub output_capture: bool,
    /// Maximum raw bytes retained for the last command's output ring buffer.
    pub output_capture_bytes: usize,
    /// Whether pure advisory X-Ray safety guardrails are enabled.
    pub guardrails: bool,
    /// Whether live X-Ray glob/variable previews are enabled.
    pub xray_preview: bool,
    /// Whether local command knowledge (`whatis`/man, local `tldr`, path provenance) is enabled.
    pub command_knowledge: bool,
    /// Whether subcommands, flags, and summaries learned from an installed
    /// command's own `--help` ([`SourceId::Discovery`]) are requested.
    pub command_discovery: bool,
    /// Validated user aliases for picker shortcuts (`[keys]`). They only add
    /// keys the built-in keymap leaves unbound.
    pub key_aliases: crate::keymap::KeyAliases,
    /// Low-distraction mode: no ghost text and no picker settle transitions.
    /// Icons and colors are reduced by the host when it builds the theme.
    pub low_distraction: bool,
}

impl DeckConfig {
    /// Sets the shell-trait fields to the values Bash integration needs.
    ///
    /// The [`Default`] values describe Zsh, so a Zsh session needs no call.
    pub const fn set_bash_traits(&mut self) {
        self.strip_after_echo = false;
        self.defer_sync_to_ready = true;
        self.abort_via_ctrl_c = true;
    }
}

impl Default for DeckConfig {
    fn default() -> Self {
        Self {
            status_bar: StatusBar {
                separator: " · ".into(),
                icons: true,
                ..StatusBar::default()
            },
            boot_timeout: Micros::from_secs(5),
            esc_timeout: Micros::from_millis(25),
            cursor_query_timeout: Micros::from_millis(800),
            completion_debounce: Micros::from_millis(40),
            max_menu_rows: 8,
            max_editor_lines: 8,
            show_info_panel: true,
            duration_threshold_ms: 2_000,
            session_nonce: String::from("00000000000000000000000000000000"),
            is_ssh: false,
            home: None,
            physical_home: None,
            up_key_mode: UpKeyMode::Cycle,
            abbrs: BTreeMap::new(),
            available_themes: Vec::new(),
            active_theme: String::from("default"),
            strip_after_echo: true,
            defer_sync_to_ready: false,
            abort_via_ctrl_c: false,
            plugins_enabled: false,
            task_picker_enabled: true,
            task_prefixes: Vec::new(),
            output_editor: String::from("vim"),
            output_capture: true,
            output_capture_bytes: 131_072,
            guardrails: true,
            xray_preview: true,
            command_knowledge: true,
            command_discovery: true,
            key_aliases: crate::keymap::KeyAliases::default(),
            low_distraction: false,
        }
    }
}
