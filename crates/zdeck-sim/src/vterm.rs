//! Virtual terminal oracle wrapping `vt100` and `vte` sequence checks.

use zdeck_core::Size;

/// Virtual terminal screen and scrollback oracle.
pub struct VirtualTerminal {
    parser: vt100::Parser,
}

impl VirtualTerminal {
    /// Creates a new virtual terminal with `size` and scrollback capacity.
    #[must_use]
    pub fn new(size: Size, scrollback_len: usize) -> Self {
        Self {
            parser: vt100::Parser::new(size.rows, size.cols, scrollback_len),
        }
    }

    /// Feeds terminal output bytes into the virtual terminal.
    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    /// Resizes the virtual terminal.
    pub fn resize(&mut self, size: Size) {
        self.parser.set_size(size.rows, size.cols);
    }

    /// Returns a reference to the underlying `vt100::Screen`.
    #[must_use]
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }
}
