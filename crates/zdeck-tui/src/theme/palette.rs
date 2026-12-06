//! Built-in palettes and the role-to-style mapping for each palette and for `NO_COLOR`.

use ratatui::style::{Color, Modifier, Style};
use zdeck_core::Role;

/// Semantic color slots that every colored theme fills in.
///
/// `text` is `None` for the terminal's own foreground, so the ANSI theme follows
/// the user's palette without naming a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    text: Option<Color>,
    muted: Color,
    red: Color,
    green: Color,
    yellow: Color,
    blue: Color,
    magenta: Color,
    cyan: Color,
    selected: Style,
}

/// The 16 standard ANSI colors, so the terminal's configured palette applies.
pub(super) const ANSI: Palette = Palette {
    text: None,
    muted: Color::DarkGray,
    red: Color::Red,
    green: Color::Green,
    yellow: Color::Yellow,
    blue: Color::Blue,
    magenta: Color::Magenta,
    cyan: Color::Cyan,
    selected: Style::new().add_modifier(Modifier::REVERSED),
};

/// Catppuccin Mocha truecolor palette.
pub(super) const CATPPUCCIN_MOCHA: Palette = Palette {
    text: Some(Color::Rgb(0xcd, 0xd6, 0xf4)),
    muted: Color::Rgb(0x6c, 0x70, 0x86),
    red: Color::Rgb(0xf3, 0x8b, 0xa8),
    green: Color::Rgb(0xa6, 0xe3, 0xa1),
    yellow: Color::Rgb(0xf9, 0xe2, 0xaf),
    blue: Color::Rgb(0x89, 0xb4, 0xfa),
    magenta: Color::Rgb(0xcb, 0xa6, 0xf7),
    cyan: Color::Rgb(0x89, 0xdc, 0xeb),
    selected: Style::new()
        .fg(Color::Rgb(0xcd, 0xd6, 0xf4))
        .bg(Color::Rgb(0x45, 0x47, 0x5a)),
};

/// Tokyo Night truecolor palette.
pub(super) const TOKYO_NIGHT: Palette = Palette {
    text: Some(Color::Rgb(0xc0, 0xca, 0xf5)),
    muted: Color::Rgb(0x56, 0x5f, 0x89),
    red: Color::Rgb(0xf7, 0x76, 0x8e),
    green: Color::Rgb(0x9e, 0xce, 0x6a),
    yellow: Color::Rgb(0xe0, 0xaf, 0x68),
    blue: Color::Rgb(0x7a, 0xa2, 0xf7),
    magenta: Color::Rgb(0xbb, 0x9a, 0xf7),
    cyan: Color::Rgb(0x7d, 0xcf, 0xff),
    selected: Style::new()
        .fg(Color::Rgb(0xc0, 0xca, 0xf5))
        .bg(Color::Rgb(0x28, 0x34, 0x57)),
};

/// Gruvbox Dark truecolor palette.
pub(super) const GRUVBOX_DARK: Palette = Palette {
    text: Some(Color::Rgb(0xeb, 0xdb, 0xb2)),
    muted: Color::Rgb(0x92, 0x83, 0x74),
    red: Color::Rgb(0xfb, 0x49, 0x34),
    green: Color::Rgb(0xb8, 0xbb, 0x26),
    yellow: Color::Rgb(0xfa, 0xbd, 0x2f),
    blue: Color::Rgb(0x83, 0xa5, 0x98),
    magenta: Color::Rgb(0xd3, 0x86, 0x9b),
    cyan: Color::Rgb(0x8e, 0xc0, 0x7c),
    selected: Style::new()
        .fg(Color::Rgb(0xeb, 0xdb, 0xb2))
        .bg(Color::Rgb(0x50, 0x49, 0x45)),
};

fn text_style(palette: &Palette) -> Style {
    palette
        .text
        .map_or_else(Style::new, |color| Style::new().fg(color))
}

/// Maps `role` to its style in a colored palette.
pub(super) fn palette_style(palette: &Palette, role: Role) -> Style {
    let Palette {
        muted,
        red,
        green,
        yellow,
        blue,
        magenta,
        cyan,
        ..
    } = *palette;
    let fg = Style::new;
    match role {
        Role::Default | Role::InfoBody | Role::MenuItem => text_style(palette),
        Role::PromptSymbol => fg().fg(green).add_modifier(Modifier::BOLD),
        Role::PromptSymbolError | Role::StatusExitError => {
            fg().fg(red).add_modifier(Modifier::BOLD)
        }
        Role::StatusCwd
        | Role::SyntaxSubcommand
        | Role::SyntaxPath
        | Role::MenuTagUser
        | Role::SelectionAccent => fg().fg(cyan),
        Role::StatusGitClean
        | Role::StatusExitOk
        | Role::SyntaxCommand
        | Role::InfoExample
        | Role::MenuTagSystem => fg().fg(green),
        Role::StatusGitDirty | Role::SyntaxString | Role::MenuTagBuiltin | Role::OverlayMark => {
            fg().fg(yellow)
        }
        Role::StatusGitAheadBehind
        | Role::StatusBadge
        | Role::SyntaxVariable
        | Role::MenuTagAlias => fg().fg(magenta),
        Role::StatusDuration | Role::MenuBorder | Role::MenuDescription | Role::MenuTagMuted => {
            fg().fg(muted)
        }
        Role::StatusJobs | Role::SyntaxFlag | Role::MenuTagFunction => fg().fg(blue),
        Role::SyntaxCommandInvalid => fg().fg(red).add_modifier(Modifier::UNDERLINED),
        Role::SyntaxOperator => fg().fg(red),
        Role::SyntaxComment => fg().fg(muted).add_modifier(Modifier::ITALIC),
        Role::GhostText | Role::Dimmed => fg().fg(muted).add_modifier(Modifier::DIM),
        Role::MenuHeader => fg().fg(cyan).add_modifier(Modifier::BOLD),
        Role::MenuItemSelected => palette.selected,
        Role::MenuMatchHighlight => fg().fg(yellow).add_modifier(Modifier::BOLD),
        Role::InfoTitle => fg().fg(blue).add_modifier(Modifier::BOLD),
        Role::OverlayPrompt => fg().fg(magenta).add_modifier(Modifier::BOLD),
    }
}

/// Maps `role` to modifiers only, so no role ever carries a foreground or background color.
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
        | Role::OverlayMark => style.add_modifier(Modifier::BOLD),
        Role::PromptSymbolError | Role::StatusExitError => {
            style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        }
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
        Role::SyntaxCommandInvalid | Role::MenuMatchHighlight => {
            style.add_modifier(Modifier::UNDERLINED)
        }
        Role::SyntaxComment => style.add_modifier(Modifier::ITALIC | Modifier::DIM),
        Role::InfoExample => style.add_modifier(Modifier::ITALIC),
        Role::MenuItemSelected => style.add_modifier(Modifier::REVERSED),
    }
}
