//! Semantic glyphs with Unicode, Nerd Font, and ASCII renderings.
//!
//! No glyph is an emoji, so every one has an unambiguous width for the diff
//! renderer. [`Glyph::Prompt`] and [`Glyph::Continuation`] are always exactly two
//! cells wide to match `zdeck_core::view::PROMPT_PREFIX_CELLS`; every other glyph
//! is exactly one cell, and callers add spacing where they need it.

/// Semantic glyph drawn beside prompts, rows, and markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Glyph {
    /// Prompt symbol before the first editor line, including its trailing space.
    Prompt,
    /// Prefix of continuation editor lines, including its trailing space.
    Continuation,
    /// Git branch marker.
    GitBranch,
    /// Directory row.
    Dir,
    /// Regular file row.
    File,
    /// System command row.
    Command,
    /// User-installed command row.
    UserCommand,
    /// Shell builtin row.
    Builtin,
    /// Alias row.
    Alias,
    /// Shell function row.
    Function,
    /// Flag or option row.
    Flag,
    /// System package row.
    Package,
    /// History entry row.
    History,
    /// Theme picker row.
    Theme,
    /// Success mark.
    Check,
    /// Failure mark.
    Cross,
    /// Multi-select mark on a marked row.
    Marked,
    /// Multi-select mark on an unmarked row.
    Unmarked,
    /// Left accent bar beside the selected row.
    SelectionBar,
    /// Search prompt marker.
    Search,
    /// Information marker.
    Info,
}

impl Glyph {
    /// Every glyph, in declaration order.
    pub const ALL: [Self; 21] = [
        Self::Prompt,
        Self::Continuation,
        Self::GitBranch,
        Self::Dir,
        Self::File,
        Self::Command,
        Self::UserCommand,
        Self::Builtin,
        Self::Alias,
        Self::Function,
        Self::Flag,
        Self::Package,
        Self::History,
        Self::Theme,
        Self::Check,
        Self::Cross,
        Self::Marked,
        Self::Unmarked,
        Self::SelectionBar,
        Self::Search,
        Self::Info,
    ];

    /// Display width in cells: two for prompt prefixes, one for everything else.
    #[must_use]
    pub const fn cells(self) -> u16 {
        match self {
            Self::Prompt | Self::Continuation => 2,
            _ => 1,
        }
    }
}

/// Glyph family chosen for the terminal's font and encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IconMode {
    /// Portable Unicode symbols that render in any modern font.
    #[default]
    Unicode,
    /// Nerd Font private-use icons, chosen with `icons = true`.
    NerdFont,
    /// Plain ASCII for terminals without UTF-8.
    Ascii,
}

impl IconMode {
    /// Returns the text drawn for `glyph` in this mode.
    #[must_use]
    pub const fn glyph(self, glyph: Glyph) -> &'static str {
        match self {
            Self::Unicode => unicode(glyph),
            Self::NerdFont => nerd_font(glyph),
            Self::Ascii => ascii(glyph),
        }
    }
}

const fn unicode(glyph: Glyph) -> &'static str {
    match glyph {
        Glyph::Prompt => "❯ ",
        Glyph::Continuation => "· ",
        Glyph::GitBranch => "⎇",
        Glyph::Dir => "▸",
        Glyph::File => "·",
        Glyph::Command => "›",
        Glyph::UserCommand => "»",
        Glyph::Builtin => "◇",
        Glyph::Alias => "≈",
        Glyph::Function => "ƒ",
        Glyph::Flag => "-",
        Glyph::Package => "◆",
        Glyph::History => "↺",
        Glyph::Theme => "◐",
        Glyph::Check => "✓",
        Glyph::Cross => "✗",
        Glyph::Marked => "●",
        Glyph::Unmarked => "○",
        Glyph::SelectionBar => "▎",
        Glyph::Search => "⌕",
        Glyph::Info => "◈",
    }
}

const fn nerd_font(glyph: Glyph) -> &'static str {
    match glyph {
        Glyph::Prompt => "❯ ",
        Glyph::Continuation => "· ",
        Glyph::GitBranch => "\u{e0a0}",
        Glyph::Dir => "\u{f07b}",
        Glyph::File => "\u{f15b}",
        Glyph::Command => "\u{f489}",
        Glyph::UserCommand => "\u{f007}",
        Glyph::Builtin => "\u{f0ad}",
        Glyph::Alias => "\u{f0c1}",
        Glyph::Function => "\u{f0295}",
        Glyph::Flag => "\u{f024}",
        Glyph::Package => "\u{f03d7}",
        Glyph::History => "\u{f1da}",
        Glyph::Theme => "\u{e22b}",
        Glyph::Check => "\u{f00c}",
        Glyph::Cross => "\u{f00d}",
        Glyph::Marked => "\u{f14a}",
        Glyph::Unmarked => "\u{f096}",
        Glyph::SelectionBar => "▎",
        Glyph::Search => "\u{f002}",
        Glyph::Info => "\u{f05a}",
    }
}

const fn ascii(glyph: Glyph) -> &'static str {
    match glyph {
        Glyph::Prompt => "> ",
        Glyph::Continuation => ". ",
        Glyph::GitBranch => "@",
        Glyph::Dir => "/",
        Glyph::File => ".",
        Glyph::Command => "$",
        Glyph::UserCommand => "~",
        Glyph::Builtin => "!",
        Glyph::Alias => "=",
        Glyph::Function => "f",
        Glyph::Flag => "-",
        Glyph::Package => "P",
        Glyph::History => "^",
        Glyph::Theme => "%",
        Glyph::Check => "+",
        Glyph::Cross => "x",
        Glyph::Marked => "*",
        Glyph::Unmarked => "o",
        Glyph::SelectionBar => ">",
        Glyph::Search => "?",
        Glyph::Info => "i",
    }
}
