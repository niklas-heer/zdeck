//! Glyphs for row kinds and markers, with Nerd Font and plain fallbacks.

/// Semantic glyph drawn beside overlay, recall, and menu rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Glyph {
    /// Directory row.
    Directory,
    /// Regular file row.
    File,
    /// Left accent mark beside the selected row.
    SelectionAccent,
    /// Multi-select mark on a marked row.
    Marked,
}

/// Glyph family chosen for the current terminal font.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IconSet {
    /// Portable Unicode glyphs that render in any font.
    #[default]
    Unicode,
    /// Plain ASCII glyphs for minimal terminals.
    Ascii,
}

impl IconSet {
    /// Returns the text drawn for `glyph` in this set.
    #[must_use]
    pub const fn glyph(self, glyph: Glyph) -> &'static str {
        match (self, glyph) {
            (Self::Unicode | Self::Ascii, Glyph::Directory) => "/",
            (Self::Unicode | Self::Ascii, Glyph::File) => " ",
            (Self::Unicode, Glyph::SelectionAccent) => "▎",
            (Self::Ascii, Glyph::SelectionAccent) => ">",
            (Self::Unicode, Glyph::Marked) => "●",
            (Self::Ascii, Glyph::Marked) => "*",
        }
    }
}
