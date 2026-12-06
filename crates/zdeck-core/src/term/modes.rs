//! Outer terminal mode tracking and targeted leaked-mode resets.
//!
//! Foreground children write mode changes straight through to the outer
//! terminal. The tracker watches the CSI sequences that matter for an inline
//! UI and can emit resets for exactly the modes a child left active.

use crate::proto::TerminalModes;

/// Mouse tracking modes tracked individually, in the order they are reset.
const MOUSE_MODES: [(u16, u8); 4] = [(1006, 1 << 3), (1003, 1 << 2), (1002, 1 << 1), (1000, 1)];

/// Alternate screen mode used when the entering variant is unknown.
const DEFAULT_ALT_MODE: u16 = 1049;

/// Full mode state, including the detail [`TerminalModes`] has no room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModeTracker {
    /// Public summary of the tracked modes.
    pub modes: TerminalModes,
    /// Bit set of active mouse modes from [`MOUSE_MODES`].
    mouse_bits: u8,
    /// Private mode number (`47`, `1047`, `1049`) that entered the alt screen.
    alt_mode: u16,
    /// Kitty keyboard pushes on the main screen's stack.
    kitty_main: u32,
    /// Kitty keyboard pushes on the alternate screen's stack.
    kitty_alt: u32,
}

impl ModeTracker {
    /// Reconstructs a conservative tracker from a bare [`TerminalModes`].
    ///
    /// Without finer detail it assumes every mouse mode, alt screen via
    /// `1049`, and one Kitty keyboard push on the current screen.
    #[must_use]
    pub fn from_modes(modes: TerminalModes) -> Self {
        let kitty = u32::from(modes.kitty_keyboard);
        Self {
            modes,
            mouse_bits: if modes.mouse_tracking {
                MOUSE_MODES.iter().fold(0, |acc, (_, bit)| acc | bit)
            } else {
                0
            },
            alt_mode: DEFAULT_ALT_MODE,
            kitty_main: if modes.alt_screen { 0 } else { kitty },
            kitty_alt: if modes.alt_screen { kitty } else { 0 },
        }
    }

    /// Applies one complete, non-intermediate CSI sequence.
    ///
    /// `private` is the leading `<`, `=`, `>`, or `?` marker, if any, and
    /// `params` the raw parameter bytes after it. Returns the new alt-screen
    /// state when this sequence changed it.
    pub fn apply_csi(
        &mut self,
        private: Option<u8>,
        params: &[u8],
        final_byte: u8,
    ) -> Option<bool> {
        let was_alt = self.modes.alt_screen;
        match (private, final_byte) {
            (Some(b'?'), b'h' | b'l') => {
                let enable = final_byte == b'h';
                for mode in params.split(|&byte| byte == b';').filter_map(parse_param) {
                    self.set_private_mode(mode, enable);
                }
            }
            (None, b'r') => {
                self.modes.scroll_region_set = params
                    .split(|&byte| byte == b';')
                    .any(|param| parse_param(param).is_some_and(|value| value != 0));
            }
            (Some(b'>'), b'u') => {
                let depth = self.kitty_depth_mut();
                *depth = depth.saturating_add(1);
            }
            (Some(b'<'), b'u') => {
                let count = params
                    .split(|&byte| byte == b';')
                    .next()
                    .and_then(parse_param)
                    .filter(|&count| count != 0)
                    .map_or(1, u32::from);
                let depth = self.kitty_depth_mut();
                *depth = depth.saturating_sub(count);
            }
            _ => {}
        }
        self.sync_kitty();
        (self.modes.alt_screen != was_alt).then_some(self.modes.alt_screen)
    }

    /// Returns reset sequences for every mode left active and clears them.
    ///
    /// Resets are targeted: nothing is emitted for modes already in their
    /// default state, so a clean child produces an empty vector and the
    /// normal screen is left untouched.
    pub fn reset_leaked_modes(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let modes = self.modes;
        if modes.alt_screen {
            push_kitty_pop(&mut out, self.kitty_alt);
            push_private(&mut out, self.alt_mode, false);
        }
        if modes.scroll_region_set {
            // `CSI r` homes the cursor, so keep the inline anchor in place.
            out.extend_from_slice(b"\x1b7\x1b[r\x1b8");
        }
        for (mode, bit) in MOUSE_MODES {
            if self.mouse_bits & bit != 0 {
                push_private(&mut out, mode, false);
            }
        }
        if modes.bracketed_paste {
            push_private(&mut out, 2004, false);
        }
        if modes.app_cursor_keys {
            push_private(&mut out, 1, false);
        }
        if modes.focus_events {
            push_private(&mut out, 1004, false);
        }
        push_kitty_pop(&mut out, self.kitty_main);
        if modes.cursor_hidden {
            push_private(&mut out, 25, true);
        }
        *self = Self::default();
        out
    }

    fn set_private_mode(&mut self, mode: u16, enable: bool) {
        match mode {
            1 => self.modes.app_cursor_keys = enable,
            25 => self.modes.cursor_hidden = !enable,
            47 | 1047 | 1049 => {
                if enable != self.modes.alt_screen {
                    // Each alt-screen visit starts with a fresh keyboard stack.
                    self.kitty_alt = 0;
                    if enable {
                        self.alt_mode = mode;
                    }
                }
                self.modes.alt_screen = enable;
            }
            1004 => self.modes.focus_events = enable,
            2004 => self.modes.bracketed_paste = enable,
            _ => {
                if let Some(&(_, bit)) = MOUSE_MODES.iter().find(|(known, _)| *known == mode) {
                    if enable {
                        self.mouse_bits |= bit;
                    } else {
                        self.mouse_bits &= !bit;
                    }
                    self.modes.mouse_tracking = self.mouse_bits != 0;
                }
            }
        }
    }

    const fn kitty_depth_mut(&mut self) -> &mut u32 {
        if self.modes.alt_screen {
            &mut self.kitty_alt
        } else {
            &mut self.kitty_main
        }
    }

    const fn sync_kitty(&mut self) {
        self.modes.kitty_keyboard = if self.modes.alt_screen {
            self.kitty_alt > 0
        } else {
            self.kitty_main > 0
        };
    }
}

impl TerminalModes {
    /// Returns targeted reset sequences for every mode still active and
    /// clears them to their defaults.
    ///
    /// Only modes left active are reset: the alternate screen is exited if
    /// still active (otherwise the normal screen is untouched), `CSI r` is
    /// wrapped in `ESC 7` / `ESC 8` so the cursor stays put, and a hidden
    /// cursor is made visible again. A bare `TerminalModes` lacks detail, so
    /// this resets every mouse mode, exits via `1049`, and pops one Kitty
    /// keyboard entry; prefer [`super::PtyScanner::reset_leaked_modes`],
    /// which knows exactly what the child changed.
    ///
    /// ```
    /// use zdeck_core::TerminalModes;
    ///
    /// let mut modes = TerminalModes { cursor_hidden: true, ..TerminalModes::default() };
    /// assert_eq!(modes.reset_leaked_modes(), b"\x1b[?25h");
    /// assert_eq!(modes, TerminalModes::default());
    /// assert_eq!(modes.reset_leaked_modes(), Vec::<u8>::new());
    /// ```
    pub fn reset_leaked_modes(&mut self) -> Vec<u8> {
        let out = ModeTracker::from_modes(*self).reset_leaked_modes();
        *self = Self::default();
        out
    }
}

/// Parses one decimal CSI parameter, ignoring sub-parameters after `:`.
fn parse_param(param: &[u8]) -> Option<u16> {
    let digits = param.split(|&byte| byte == b':').next()?;
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0_u16, |acc, &byte| {
        let digit = byte.is_ascii_digit().then(|| byte.checked_sub(b'0'))??;
        acc.checked_mul(10)?.checked_add(u16::from(digit))
    })
}

fn push_private(out: &mut Vec<u8>, mode: u16, enable: bool) {
    let action = if enable { 'h' } else { 'l' };
    out.extend_from_slice(format!("\x1b[?{mode}{action}").as_bytes());
}

fn push_kitty_pop(out: &mut Vec<u8>, depth: u32) {
    if depth > 0 {
        out.extend_from_slice(format!("\x1b[<{depth}u").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::{ModeTracker, parse_param};
    use crate::proto::TerminalModes;

    fn csi(tracker: &mut ModeTracker, seq: &str) -> Option<bool> {
        let bytes = seq.as_bytes();
        let (final_byte, body) = bytes.split_last().unwrap();
        let (private, params) = match body.first() {
            Some(&marker @ (b'<' | b'=' | b'>' | b'?')) => (Some(marker), &body[1..]),
            _ => (None, body),
        };
        tracker.apply_csi(private, params, *final_byte)
    }

    #[test]
    fn parses_params_with_subparams() {
        assert_eq!(parse_param(b"1049"), Some(1049));
        assert_eq!(parse_param(b"4:3"), Some(4));
        assert_eq!(parse_param(b""), None);
        assert_eq!(parse_param(b"99999"), None);
        assert_eq!(parse_param(b"1x"), None);
    }

    #[test]
    fn tracks_each_mode() {
        let mut tracker = ModeTracker::default();
        assert_eq!(csi(&mut tracker, "?1;25;1004;2004;1000;1006l"), None);
        assert!(tracker.modes.cursor_hidden);
        csi(&mut tracker, "?1;1004;2004;1000;1006h");
        csi(&mut tracker, "?25h");
        csi(&mut tracker, "5;20r");
        let modes = tracker.modes;
        assert!(modes.app_cursor_keys && modes.focus_events && modes.bracketed_paste);
        assert!(modes.mouse_tracking && modes.scroll_region_set && !modes.cursor_hidden);

        csi(&mut tracker, "?1000l");
        assert!(tracker.modes.mouse_tracking, "1006 is still active");
        csi(&mut tracker, "?1006l");
        assert!(!tracker.modes.mouse_tracking);
        csi(&mut tracker, "r");
        assert!(!tracker.modes.scroll_region_set);
        csi(&mut tracker, ";r");
        assert!(!tracker.modes.scroll_region_set);
    }

    #[test]
    fn alt_screen_reports_transitions_only() {
        let mut tracker = ModeTracker::default();
        assert_eq!(csi(&mut tracker, "?1049h"), Some(true));
        assert_eq!(csi(&mut tracker, "?47h"), None);
        assert_eq!(csi(&mut tracker, "?1047l"), Some(false));
        assert_eq!(csi(&mut tracker, "?1049l"), None);
    }

    #[test]
    fn kitty_stacks_are_per_screen() {
        let mut tracker = ModeTracker::default();
        csi(&mut tracker, ">1u");
        csi(&mut tracker, ">3u");
        assert!(tracker.modes.kitty_keyboard);
        csi(&mut tracker, "?1049h");
        assert!(
            !tracker.modes.kitty_keyboard,
            "alt screen has its own stack"
        );
        csi(&mut tracker, ">1u");
        assert!(tracker.modes.kitty_keyboard);
        assert_eq!(
            tracker.reset_leaked_modes(),
            b"\x1b[<1u\x1b[?1049l\x1b[<2u".to_vec()
        );
    }

    #[test]
    fn kitty_pop_counts() {
        let mut tracker = ModeTracker::default();
        csi(&mut tracker, ">1u");
        csi(&mut tracker, ">1u");
        csi(&mut tracker, "<u");
        assert!(tracker.modes.kitty_keyboard);
        csi(&mut tracker, "<5u");
        assert!(!tracker.modes.kitty_keyboard);
    }

    #[test]
    fn reset_is_targeted() {
        let mut tracker = ModeTracker::default();
        assert_eq!(tracker.reset_leaked_modes(), Vec::<u8>::new());

        csi(&mut tracker, "?1047h");
        csi(&mut tracker, "?1002;2004;25l");
        csi(&mut tracker, "?1002;2004h");
        csi(&mut tracker, "3;10r");
        assert_eq!(
            tracker.reset_leaked_modes(),
            b"\x1b[?1047l\x1b7\x1b[r\x1b8\x1b[?1002l\x1b[?2004l\x1b[?25h".to_vec()
        );
        assert_eq!(tracker, ModeTracker::default());
    }

    #[test]
    fn bare_modes_reset_conservatively() {
        let mut modes = TerminalModes {
            alt_screen: true,
            mouse_tracking: true,
            kitty_keyboard: true,
            ..TerminalModes::default()
        };
        assert_eq!(
            modes.reset_leaked_modes(),
            b"\x1b[<1u\x1b[?1049l\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l".to_vec()
        );
        assert_eq!(modes, TerminalModes::default());
    }
}
