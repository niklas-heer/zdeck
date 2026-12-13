//! Semantic palettes and the role-to-style mapping for colored and `NO_COLOR` themes.
//!
//! A palette never paints a solid background on ordinary roles: terminals such as
//! Omarchy's rely on translucency, so only the selected menu row gets a soft
//! `selection` tint.

use ratatui::style::{Color, Modifier, Style};
use zdeck_core::Role;

use super::derive::{
    SECONDARY_CONTRAST, TEXT_CONTRAST, blend_rgb, contrast_ratio, ensure_contrast, is_light_color,
};

/// Raw colors of a theme as its author wrote them, before contrast derivation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseColors {
    /// Terminal background. Used only as the contrast reference, never painted.
    pub background: Color,
    /// Main text color.
    pub foreground: Color,
    /// Secondary text such as descriptions and comments.
    pub muted: Color,
    /// Errors and invalid commands.
    pub red: Color,
    /// Commands and success.
    pub green: Color,
    /// Strings and marks.
    pub yellow: Color,
    /// Dirty Git state and builtins.
    pub orange: Color,
    /// Flags, jobs, and info titles.
    pub blue: Color,
    /// Variables, badges, and aliases.
    pub magenta: Color,
    /// Paths, subcommands, and the working directory.
    pub cyan: Color,
    /// The single accent for the prompt symbol, selection mark, and match highlights.
    pub accent: Color,
    /// Selected-row tint; derived from `accent` and `background` when `None`.
    pub selection: Option<Color>,
}

/// Semantic color slots that every colored theme fills in.
///
/// Optional slots are `None` for the 16-color ANSI theme, which defers to the
/// terminal's own foreground, background, and reverse video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Main text color, or `None` for the terminal's own foreground.
    pub foreground: Option<Color>,
    /// Background the palette was designed for. Contrast reference only; never painted.
    pub background: Option<Color>,
    /// Secondary text, lifted to at least 3:1 contrast.
    pub muted: Color,
    /// Error hue.
    pub red: Color,
    /// Success hue.
    pub green: Color,
    /// String hue.
    pub yellow: Color,
    /// Warning hue.
    pub orange: Color,
    /// Flag hue.
    pub blue: Color,
    /// Variable hue.
    pub magenta: Color,
    /// Path hue.
    pub cyan: Color,
    /// The one cohesive accent color.
    pub accent: Color,
    /// Subtle border blended from foreground and background.
    pub border: Color,
    /// Faint row or drawer highlight tint.
    pub surface: Option<Color>,
    /// Soft full-width selection bar tint.
    pub selection: Option<Color>,
    /// Text drawn on top of `selection`.
    pub selection_text: Option<Color>,
}

impl Palette {
    /// Returns `true` when the palette was designed for a light background.
    #[must_use]
    pub fn is_light(&self) -> bool {
        self.background.is_some_and(is_light_color)
    }

    /// Builds a palette from raw colors, enforcing contrast floors against `background`.
    ///
    /// Body text reaches 4.5:1. Muted text, hues, and borders reach 3:1. Colors that
    /// already pass are kept exactly.
    #[must_use]
    pub fn derive(base: &BaseColors) -> Self {
        let bg = base.background;
        let floor = |color: Color| ensure_contrast(color, bg, SECONDARY_CONTRAST);
        let foreground = ensure_contrast(base.foreground, bg, TEXT_CONTRAST);
        let accent = floor(base.accent);
        let selection = perceptible_tint(
            base.selection.unwrap_or_else(|| blend_rgb(accent, bg, 22)),
            accent,
            bg,
        );
        Self {
            foreground: Some(foreground),
            background: Some(bg),
            muted: floor(base.muted),
            red: floor(base.red),
            green: floor(base.green),
            yellow: floor(base.yellow),
            orange: floor(base.orange),
            blue: floor(base.blue),
            magenta: floor(base.magenta),
            cyan: floor(base.cyan),
            accent,
            border: floor(blend_rgb(foreground, bg, 30)),
            surface: Some(blend_rgb(foreground, bg, 8)),
            selection: Some(selection),
            selection_text: Some(ensure_contrast(foreground, selection, TEXT_CONTRAST)),
        }
    }

    /// Maps every color slot through `map`, used to downgrade truecolor palettes.
    #[must_use]
    pub fn map_colors(&self, map: impl Fn(Color) -> Color) -> Self {
        Self {
            foreground: self.foreground.map(&map),
            background: self.background.map(&map),
            muted: map(self.muted),
            red: map(self.red),
            green: map(self.green),
            yellow: map(self.yellow),
            orange: map(self.orange),
            blue: map(self.blue),
            magenta: map(self.magenta),
            cyan: map(self.cyan),
            accent: map(self.accent),
            border: map(self.border),
            surface: self.surface.map(&map),
            selection: self.selection.map(&map),
            selection_text: self.selection_text.map(&map),
        }
    }
}

/// Smallest contrast a selection tint keeps against the background, so the bar
/// stays visible on very dark and very light themes alike.
const MIN_TINT_CONTRAST: f64 = 1.18;
/// Largest share of the accent, in percent, mixed in while lifting a faint tint.
const MAX_TINT_ACCENT_PCT: u8 = 48;
/// Step, in percent, used while lifting a faint tint.
const TINT_STEP_PCT: u8 = 4;

/// Returns `tint` unchanged when it already stands apart from `bg`; otherwise
/// mixes in just enough `accent` to reach [`MIN_TINT_CONTRAST`].
///
/// Omarchy themes often ship a `selection` color tuned for terminal text
/// selection that sits almost on the background. Lifting it toward the accent
/// keeps its hue family while making the row bar visible. Non-RGB colors pass through.
fn perceptible_tint(tint: Color, accent: Color, bg: Color) -> Color {
    let visible = |color: Color| contrast_ratio(color, bg).is_none_or(|r| r >= MIN_TINT_CONTRAST);
    if visible(tint) {
        return tint;
    }
    let mut weight: u8 = 0;
    while weight < MAX_TINT_ACCENT_PCT {
        weight = weight
            .saturating_add(TINT_STEP_PCT)
            .min(MAX_TINT_ACCENT_PCT);
        let candidate = blend_rgb(accent, tint, weight);
        if visible(candidate) {
            return candidate;
        }
    }
    blend_rgb(accent, tint, MAX_TINT_ACCENT_PCT)
}

/// The 16 standard ANSI colors, so the terminal's configured palette applies.
pub(super) const ANSI: Palette = Palette {
    foreground: None,
    background: None,
    muted: Color::DarkGray,
    red: Color::Red,
    green: Color::Green,
    yellow: Color::Yellow,
    orange: Color::Yellow,
    blue: Color::Blue,
    magenta: Color::Magenta,
    cyan: Color::Cyan,
    accent: Color::Cyan,
    border: Color::DarkGray,
    surface: None,
    selection: None,
    selection_text: None,
};

/// Maps `role` to its style in a colored palette. No role except the selected
/// menu row ever sets a background.
pub(super) fn palette_style(palette: &Palette, role: Role) -> Style {
    let Palette {
        muted,
        red,
        green,
        yellow,
        orange,
        blue,
        magenta,
        cyan,
        accent,
        border,
        ..
    } = *palette;
    let fg = |color: Color| Style::new().fg(color);
    let bold = |color: Color| fg(color).add_modifier(Modifier::BOLD);
    // Without a known background the contrast floor cannot run, so lean on DIM;
    // with one, DIM would undo the floor, so the lifted color stands alone.
    let faint = |color: Color| {
        if palette.background.is_some() {
            fg(color)
        } else {
            fg(color).add_modifier(Modifier::DIM)
        }
    };
    match role {
        Role::Default | Role::InfoBody | Role::MenuItem => {
            palette.foreground.map_or_else(Style::new, fg)
        }
        Role::PromptSymbol | Role::MenuMatchHighlight | Role::OverlayPrompt => bold(accent),
        Role::SelectionAccent => fg(accent),
        Role::PromptSymbolError | Role::StatusExitError | Role::RiskDanger => bold(red),
        Role::RiskCaution => bold(orange),
        Role::StatusCwd | Role::SyntaxSubcommand | Role::SyntaxPath | Role::MenuTagUser => fg(cyan),
        Role::StatusGitClean
        | Role::StatusExitOk
        | Role::SyntaxCommand
        | Role::InfoExample
        | Role::MenuTagSystem => fg(green),
        Role::StatusGitDirty | Role::MenuTagBuiltin => fg(orange),
        Role::SyntaxString | Role::OverlayMark => fg(yellow),
        Role::StatusGitAheadBehind
        | Role::StatusBadge
        | Role::SyntaxVariable
        | Role::MenuTagAlias => fg(magenta),
        Role::StatusDuration | Role::MenuDescription | Role::MenuTagMuted => fg(muted),
        Role::MenuBorder => fg(border),
        Role::MenuHeader => bold(muted),
        Role::StatusJobs | Role::SyntaxFlag | Role::MenuTagFunction => fg(blue),
        Role::SyntaxCommandInvalid => fg(red).add_modifier(Modifier::UNDERLINED),
        Role::SyntaxOperator => fg(red),
        Role::SyntaxComment => faint(muted).add_modifier(Modifier::ITALIC),
        Role::GhostText | Role::Dimmed => faint(muted),
        Role::MenuItemSelected => selected_style(palette),
        Role::InfoTitle => bold(blue),
    }
}

/// Share of the accent, in percent, mixed into the border color for focused surfaces.
const FOCUS_ACCENT_PCT: u8 = 55;

/// Border of the focused surface: the accent softened toward the border color
/// and lifted to the secondary contrast floor, or the accent hue itself when
/// the palette defers to the terminal's colors.
pub(super) fn focus_border_style(palette: &Palette, steps: u8) -> Style {
    let color = palette.background.map_or(palette.accent, |bg| {
        ensure_contrast(
            blend_rgb(
                palette.accent,
                palette.border,
                FOCUS_ACCENT_PCT.saturating_add(steps.min(2).saturating_mul(15)),
            ),
            bg,
            SECONDARY_CONTRAST,
        )
    });
    Style::new().fg(color)
}

/// Soft full-width selection bar when the palette has a tint, else reverse video.
fn selected_style(palette: &Palette) -> Style {
    palette.selection.map_or_else(
        || Style::new().add_modifier(Modifier::REVERSED),
        |bg| {
            let style = Style::new().bg(bg).add_modifier(Modifier::BOLD);
            palette
                .selection_text
                .or(palette.foreground)
                .map_or(style, |text| style.fg(text))
        },
    )
}

/// Maps `role` to modifiers only, so no role ever carries a foreground or background color.
///
/// Selection, match highlights, and errors stay distinguishable through reverse
/// video, underline, and bold.
pub(super) fn no_color_style(role: Role) -> Style {
    let style = Style::new();
    match role {
        Role::Default
        | Role::StatusCwd
        | Role::StatusGitClean
        | Role::StatusGitAheadBehind
        | Role::StatusExitOk
        | Role::StatusJobs
        | Role::StatusBadge
        | Role::SyntaxFlag
        | Role::SyntaxString
        | Role::SyntaxVariable
        | Role::SyntaxOperator
        | Role::SyntaxSubcommand
        | Role::SyntaxPath
        | Role::MenuItem
        | Role::MenuBorder
        | Role::InfoBody => style,
        Role::PromptSymbol
        | Role::StatusGitDirty
        | Role::SyntaxCommand
        | Role::MenuHeader
        | Role::InfoTitle
        | Role::OverlayPrompt
        | Role::SelectionAccent
        | Role::OverlayMark
        | Role::RiskCaution => style.add_modifier(Modifier::BOLD),
        Role::PromptSymbolError
        | Role::StatusExitError
        | Role::MenuMatchHighlight
        | Role::RiskDanger => style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        Role::StatusDuration
        | Role::GhostText
        | Role::MenuDescription
        | Role::MenuTagSystem
        | Role::MenuTagUser
        | Role::MenuTagAlias
        | Role::MenuTagBuiltin
        | Role::MenuTagFunction
        | Role::MenuTagMuted
        | Role::Dimmed => style.add_modifier(Modifier::DIM),
        Role::SyntaxCommandInvalid => style.add_modifier(Modifier::UNDERLINED),
        Role::SyntaxComment => style.add_modifier(Modifier::ITALIC | Modifier::DIM),
        Role::InfoExample => style.add_modifier(Modifier::ITALIC),
        Role::MenuItemSelected => style.add_modifier(Modifier::REVERSED | Modifier::BOLD),
    }
}
