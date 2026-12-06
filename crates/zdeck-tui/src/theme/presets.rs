//! Built-in theme presets: one registry drives preset lookup, the picker
//! entries, and the `zdeck themes` listing.

use std::fmt::Write as _;
use std::sync::LazyLock;

use ratatui::style::{Color, Modifier, Style};
use zdeck_core::Role;

use super::Theme;
use super::palette::BaseColors;

/// Name, picker subtitle, and light/dark flag of a built-in preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetInfo {
    /// Name accepted by [`Theme::preset`] and the `theme` setting.
    pub name: &'static str,
    /// One-line description shown in pickers and `zdeck themes`.
    pub subtitle: &'static str,
    /// Whether the preset is designed for a light terminal background.
    pub is_light: bool,
}

/// One registry entry: its info plus the raw colors (`None` for terminal ANSI).
struct Preset {
    info: PresetInfo,
    colors: Option<BaseColors>,
}

/// Alias accepted for the `default` preset.
const ANSI_ALIAS: &str = "ansi";
/// Name of the `auto` theme setting.
pub(super) const AUTO: &str = "auto";
/// Name of the Omarchy theme setting.
pub(super) const OMARCHY: &str = "omarchy";
/// Picker subtitle for `auto`.
const AUTO_SUBTITLE: &str = "Follow the Omarchy theme when present, else terminal colors";
/// Picker subtitle for `omarchy`.
const OMARCHY_SUBTITLE: &str = "The active Omarchy desktop theme, updated live";

/// Builds a truecolor value from a `0xrrggbb` literal.
const fn hex(value: u32) -> Color {
    let [_, r, g, b] = value.to_be_bytes();
    Color::Rgb(r, g, b)
}

/// Shorthand for a registry entry with truecolor base colors.
const fn rgb_preset(
    info: (&'static str, &'static str, bool),
    background: u32,
    foreground: u32,
    muted: u32,
    hues: [u32; 7],
    accent: u32,
    selection: u32,
) -> Preset {
    let [red, green, yellow, orange, blue, magenta, cyan] = hues;
    Preset {
        info: PresetInfo {
            name: info.0,
            subtitle: info.1,
            is_light: info.2,
        },
        colors: Some(BaseColors {
            background: hex(background),
            foreground: hex(foreground),
            muted: hex(muted),
            red: hex(red),
            green: hex(green),
            yellow: hex(yellow),
            orange: hex(orange),
            blue: hex(blue),
            magenta: hex(magenta),
            cyan: hex(cyan),
            accent: hex(accent),
            selection: Some(hex(selection)),
        }),
    }
}

/// Every built-in preset. Hue order: red, green, yellow, orange, blue, magenta, cyan.
#[expect(
    clippy::unreadable_literal,
    reason = "colors read as #rrggbb hex triples, the form theme authors publish"
)]
static PRESETS: [Preset; 17] = [
    Preset {
        info: PresetInfo {
            name: "default",
            subtitle: "Your terminal's own ANSI colors (alias: ansi)",
            is_light: false,
        },
        colors: None,
    },
    rgb_preset(
        (
            "catppuccin-mocha",
            "Soft pastels on a dark mocha base",
            false,
        ),
        0x1e1e2e,
        0xcdd6f4,
        0x7f849c,
        [
            0xf38ba8, 0xa6e3a1, 0xf9e2af, 0xfab387, 0x89b4fa, 0xf5c2e7, 0x89dceb,
        ],
        0xcba6f7,
        0x45475a,
    ),
    rgb_preset(
        (
            "catppuccin-latte",
            "Catppuccin pastels on a bright latte base",
            true,
        ),
        0xeff1f5,
        0x4c4f69,
        0x8c8fa1,
        [
            0xd20f39, 0x40a02b, 0xdf8e1d, 0xfe640b, 0x1e66f5, 0xea76cb, 0x04a5e5,
        ],
        0x8839ef,
        0xccd0da,
    ),
    rgb_preset(
        ("tokyo-night", "Cool blues and purples after dark", false),
        0x1a1b26,
        0xc0caf5,
        0x565f89,
        [
            0xf7768e, 0x9ece6a, 0xe0af68, 0xff9e64, 0x7aa2f7, 0xbb9af7, 0x7dcfff,
        ],
        0x7aa2f7,
        0x283457,
    ),
    rgb_preset(
        (
            "tokyo-night-day",
            "Tokyo Night's crisp daylight variant",
            true,
        ),
        0xe1e2e7,
        0x3760bf,
        0x848cb5,
        [
            0xf52a65, 0x587539, 0x8c6c3e, 0xb15c00, 0x2e7de9, 0x9854f1, 0x007197,
        ],
        0x2e7de9,
        0xb7c1e3,
    ),
    rgb_preset(
        (
            "gruvbox-dark",
            "Warm, retro earth tones on a dark background",
            false,
        ),
        0x282828,
        0xebdbb2,
        0x928374,
        [
            0xfb4934, 0xb8bb26, 0xfabd2f, 0xfe8019, 0x83a598, 0xd3869b, 0x8ec07c,
        ],
        0xfabd2f,
        0x504945,
    ),
    rgb_preset(
        (
            "gruvbox-light",
            "Gruvbox earth tones on warm parchment",
            true,
        ),
        0xfbf1c7,
        0x3c3836,
        0x928374,
        [
            0x9d0006, 0x79740e, 0xb57614, 0xaf3a03, 0x076678, 0x8f3f71, 0x427b58,
        ],
        0xaf3a03,
        0xebdbb2,
    ),
    rgb_preset(
        ("nord", "Arctic, north-bluish calm", false),
        0x2e3440,
        0xd8dee9,
        0x7b88a1,
        [
            0xbf616a, 0xa3be8c, 0xebcb8b, 0xd08770, 0x81a1c1, 0xb48ead, 0x88c0d0,
        ],
        0x88c0d0,
        0x434c5e,
    ),
    rgb_preset(
        ("dracula", "Vivid neon on a deep purple-gray night", false),
        0x282a36,
        0xf8f8f2,
        0x6272a4,
        [
            0xff5555, 0x50fa7b, 0xf1fa8c, 0xffb86c, 0xbd93f9, 0xff79c6, 0x8be9fd,
        ],
        0xbd93f9,
        0x44475a,
    ),
    rgb_preset(
        ("rose-pine", "Muted rose and gold for the soho vibes", false),
        0x191724,
        0xe0def4,
        0x6e6a86,
        [
            0xeb6f92, 0x31748f, 0xf6c177, 0xebbcba, 0x9ccfd8, 0xc4a7e7, 0x9ccfd8,
        ],
        0xc4a7e7,
        0x403d52,
    ),
    rgb_preset(
        ("rose-pine-dawn", "Rosé Pine on a soft morning paper", true),
        0xfaf4ed,
        0x575279,
        0x9893a5,
        [
            0xb4637a, 0x286983, 0xea9d34, 0xd7827e, 0x56949f, 0x907aa9, 0x56949f,
        ],
        0x907aa9,
        0xdfdad9,
    ),
    rgb_preset(
        (
            "kanagawa",
            "Ink-wash blues inspired by Hokusai's great wave",
            false,
        ),
        0x1f1f28,
        0xdcd7ba,
        0x727169,
        [
            0xe46876, 0x98bb6c, 0xe6c384, 0xffa066, 0x7e9cd8, 0x957fb8, 0x7fb4ca,
        ],
        0x7e9cd8,
        0x2d4f67,
    ),
    rgb_preset(
        (
            "everforest",
            "Comfortable forest greens, easy on the eyes",
            false,
        ),
        0x2d353b,
        0xd3c6aa,
        0x859289,
        [
            0xe67e80, 0xa7c080, 0xdbbc7f, 0xe69875, 0x7fbbb3, 0xd699b6, 0x83c092,
        ],
        0xa7c080,
        0x475258,
    ),
    rgb_preset(
        (
            "solarized-dark",
            "Precision-tuned Solarized on deep teal",
            false,
        ),
        0x002b36,
        0x93a1a1,
        0x657b83,
        [
            0xdc322f, 0x859900, 0xb58900, 0xcb4b16, 0x268bd2, 0xd33682, 0x2aa198,
        ],
        0x268bd2,
        0x073642,
    ),
    rgb_preset(
        (
            "solarized-light",
            "Precision-tuned Solarized on warm cream",
            true,
        ),
        0xfdf6e3,
        0x586e75,
        0x839496,
        [
            0xdc322f, 0x859900, 0xb58900, 0xcb4b16, 0x268bd2, 0xd33682, 0x2aa198,
        ],
        0x268bd2,
        0xeee8d5,
    ),
    rgb_preset(
        ("one-dark", "Atom's balanced One Dark syntax colors", false),
        0x282c34,
        0xabb2bf,
        0x7f848e,
        [
            0xe06c75, 0x98c379, 0xe5c07b, 0xd19a66, 0x61afef, 0xc678dd, 0x56b6c2,
        ],
        0x61afef,
        0x3e4451,
    ),
    rgb_preset(
        (
            "github-dark",
            "GitHub's dark mode, familiar and crisp",
            false,
        ),
        0x0d1117,
        0xe6edf3,
        0x8b949e,
        [
            0xff7b72, 0x7ee787, 0xe3b341, 0xffa657, 0x79c0ff, 0xd2a8ff, 0xa5d6ff,
        ],
        0x58a6ff,
        0x1f3a5f,
    ),
];

static PRESET_INFOS: LazyLock<Vec<PresetInfo>> =
    LazyLock::new(|| PRESETS.iter().map(|preset| preset.info).collect());

static PRESET_NAMES: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| PRESETS.iter().map(|preset| preset.info.name).collect());

/// Every built-in preset, `default` first.
#[must_use]
pub fn preset_infos() -> &'static [PresetInfo] {
    &PRESET_INFOS
}

/// Every built-in preset name, `default` first. The `ansi` alias is not listed.
pub(super) fn preset_names() -> &'static [&'static str] {
    &PRESET_NAMES
}

/// Looks up a preset by name or alias.
pub(super) fn find_preset(name: &str) -> Option<Theme> {
    let name = if name == ANSI_ALIAS { "default" } else { name };
    let preset = PRESETS.iter().find(|preset| preset.info.name == name)?;
    Some(
        preset
            .colors
            .as_ref()
            .map_or_else(Theme::default_ansi, |base| {
                Theme::from_palette(super::palette::Palette::derive(base))
            }),
    )
}

/// Returns `(name, subtitle)` pairs for the theme picker: `auto`, `omarchy` when
/// available, then every preset.
pub(super) fn theme_entries(omarchy_available: bool) -> Vec<(String, String)> {
    let mut entries = vec![(AUTO.to_owned(), AUTO_SUBTITLE.to_owned())];
    if omarchy_available {
        entries.push((OMARCHY.to_owned(), OMARCHY_SUBTITLE.to_owned()));
    }
    entries.extend(
        PRESETS
            .iter()
            .map(|preset| (preset.info.name.to_owned(), preset.info.subtitle.to_owned())),
    );
    entries
}

/// Column width of theme names in the `zdeck themes` table.
const NAME_WIDTH: usize = 18;
/// Sample command highlighted in each `zdeck themes` row.
const SAMPLE: [(&str, Role); 8] = [
    ("❯", Role::PromptSymbol),
    (" ", Role::Default),
    ("git", Role::SyntaxCommand),
    (" ", Role::Default),
    ("commit", Role::SyntaxSubcommand),
    (" ", Role::Default),
    ("-m", Role::SyntaxFlag),
    (" \"v0.2\"", Role::SyntaxString),
];

/// Formats the `zdeck themes` listing.
///
/// Without a color terminal (piped output or `NO_COLOR`) it prints one theme name
/// per line. On a color terminal it renders a table with truecolor swatches, a
/// highlighted sample command, a dark/light tag, and a marker on `active`.
#[must_use]
pub fn format_theme_list(color_tty: bool, omarchy_available: bool, active: Option<&str>) -> String {
    let entries = theme_entries(omarchy_available);
    let mut out = String::new();
    if !color_tty {
        for (name, _) in &entries {
            out.push_str(name);
            out.push('\n');
        }
        return out;
    }
    for (name, subtitle) in &entries {
        let theme = entry_theme(name, omarchy_available);
        let is_active = active == Some(name.as_str());
        let marker = if is_active { "●" } else { " " };
        let name_style = if is_active {
            theme.style(Role::PromptSymbol)
        } else {
            Style::new().add_modifier(Modifier::BOLD)
        };
        // Writing into a `String` cannot fail.
        let _ = write!(
            out,
            "{} {}  ",
            styled(theme.style(Role::SelectionAccent), marker),
            styled(name_style, &format!("{name:<NAME_WIDTH$}"))
        );
        write_swatches(&mut out, &theme);
        out.push_str("  ");
        for (text, role) in SAMPLE {
            out.push_str(&styled(theme.style(role), text));
        }
        let tag = if theme.is_light() { "light" } else { "dark " };
        let _ = writeln!(
            out,
            "  {}  {}",
            styled(theme.style(Role::MenuTagMuted), tag),
            styled(theme.style(Role::MenuDescription), subtitle)
        );
    }
    out
}

/// Resolves the theme shown for a listing entry, without ever failing.
fn entry_theme(name: &str, omarchy_available: bool) -> Theme {
    if name == AUTO || name == OMARCHY {
        if omarchy_available && let Ok(theme) = super::omarchy::load_omarchy_theme() {
            return theme;
        }
        return Theme::default_ansi();
    }
    find_preset(name).unwrap_or_else(Theme::default_ansi)
}

/// Writes `██` blocks for the accent and main hues of `theme`.
fn write_swatches(out: &mut String, theme: &Theme) {
    let palette = theme.palette();
    let colors = palette.map_or(
        [
            Color::Cyan,
            Color::Green,
            Color::Yellow,
            Color::Red,
            Color::Blue,
            Color::Magenta,
        ],
        |p| [p.accent, p.green, p.yellow, p.red, p.blue, p.magenta],
    );
    for (index, color) in colors.into_iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push_str(&styled(Style::new().fg(color), "██"));
    }
}

/// Wraps `text` in SGR codes for `style`'s foreground and modifiers.
///
/// Backgrounds are never emitted, so translucent terminals keep their look.
fn styled(style: Style, text: &str) -> String {
    let mut params: Vec<String> = Vec::new();
    for (modifier, code) in [
        (Modifier::BOLD, "1"),
        (Modifier::DIM, "2"),
        (Modifier::ITALIC, "3"),
        (Modifier::UNDERLINED, "4"),
    ] {
        if style.add_modifier.contains(modifier) {
            params.push(code.to_owned());
        }
    }
    if let Some(code) = style.fg.and_then(fg_code) {
        params.push(code);
    }
    if params.is_empty() {
        return text.to_owned();
    }
    format!("\x1b[{}m{text}\x1b[0m", params.join(";"))
}

/// SGR foreground parameter for `color`, or `None` for the terminal default.
fn fg_code(color: Color) -> Option<String> {
    let code = match color {
        Color::Reset => return None,
        Color::Black => "30",
        Color::Red => "31",
        Color::Green => "32",
        Color::Yellow => "33",
        Color::Blue => "34",
        Color::Magenta => "35",
        Color::Cyan => "36",
        Color::Gray => "37",
        Color::DarkGray => "90",
        Color::LightRed => "91",
        Color::LightGreen => "92",
        Color::LightYellow => "93",
        Color::LightBlue => "94",
        Color::LightMagenta => "95",
        Color::LightCyan => "96",
        Color::White => "97",
        Color::Rgb(r, g, b) => return Some(format!("38;2;{r};{g};{b}")),
        Color::Indexed(index) => return Some(format!("38;5;{index}")),
    };
    Some(code.to_owned())
}
