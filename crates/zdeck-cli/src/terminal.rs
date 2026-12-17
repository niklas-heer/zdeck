//! Terminal capabilities, desktop environment, local font detection, and
//! sensible icon fallback without overriding explicit user preferences.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zdeck_providers::CancelToken;
use zdeck_providers::pool::BoundedCommand;
use zdeck_tui::icons::IconMode;
use zdeck_tui::theme::default_omarchy_colors_path;

use crate::config::{FileConfig, ThemeEnv, no_color_requested, truecolor_from, utf8_locale};

/// Detected terminal multiplexer wrapping the session, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multiplexer {
    /// `tmux` (`$TMUX` set).
    Tmux,
    /// GNU Screen (`$STY` set).
    Screen,
    /// Zellij (`$ZELLIJ` or `$ZELLIJ_SESSION_NAME` set).
    Zellij,
}

impl Multiplexer {
    /// Lowercase name for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tmux => "tmux",
            Self::Screen => "screen",
            Self::Zellij => "zellij",
        }
    }
}

/// Snapshot of terminal and desktop environment variables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // Independent environment variable presence flags.
pub struct TerminalEnv {
    /// `$TERM`.
    pub term: Option<String>,
    /// `$COLORTERM`.
    pub colorterm: Option<OsString>,
    /// `$NO_COLOR` is set and non-empty.
    pub no_color: bool,
    /// `$TERM_PROGRAM`.
    pub term_program: Option<String>,
    /// `$KITTY_WINDOW_ID` is set and non-empty.
    pub kitty: bool,
    /// `$GHOSTTY_RESOURCES_DIR` is set and non-empty.
    pub ghostty: bool,
    /// `$WEZTERM_EXECUTABLE` or `$WEZTERM_PANE` is set and non-empty.
    pub wezterm: bool,
    /// `$ALACRITTY_SOCKET` or `$ALACRITTY_LOG` is set and non-empty.
    pub alacritty: bool,
    /// `$ITERM_SESSION_ID` is set and non-empty.
    pub iterm: bool,
    /// `$KONSOLE_VERSION` is set and non-empty.
    pub konsole: bool,
    /// `$VTE_VERSION` is set and non-empty.
    pub vte: bool,
    /// `$WT_SESSION` is set and non-empty.
    pub windows_terminal: bool,
    /// `$TMUX` is set and non-empty.
    pub tmux: bool,
    /// `$STY` is set and non-empty.
    pub screen: bool,
    /// `$ZELLIJ` or `$ZELLIJ_SESSION_NAME` is set and non-empty.
    pub zellij: bool,
    /// Any of `$SSH_CONNECTION`, `$SSH_CLIENT`, or `$SSH_TTY` is set.
    pub is_ssh: bool,
    /// `$LC_ALL`.
    pub lc_all: Option<OsString>,
    /// `$LC_CTYPE`.
    pub lc_ctype: Option<OsString>,
    /// `$LANG`.
    pub lang: Option<OsString>,
    /// `$OMARCHY_PATH` is set and non-empty.
    pub omarchy_env: bool,
    /// Omarchy `colors.toml` exists on disk.
    pub omarchy_colors: bool,
    /// `$XDG_CURRENT_DESKTOP`.
    pub desktop: Option<String>,
    /// `$WAYLAND_DISPLAY` is set and non-empty.
    pub wayland: bool,
    /// `$DISPLAY` is set and non-empty.
    pub x11: bool,
    /// `$HOME`.
    pub home: Option<PathBuf>,
}

impl TerminalEnv {
    /// Captures terminal and desktop environment variables from the current process.
    #[must_use]
    pub fn from_env() -> Self {
        let has = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        let text = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(|v| v.to_string_lossy().into_owned())
        };
        let os = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        Self {
            term: text("TERM"),
            colorterm: os("COLORTERM"),
            no_color: no_color_requested(),
            term_program: text("TERM_PROGRAM"),
            kitty: has("KITTY_WINDOW_ID"),
            ghostty: has("GHOSTTY_RESOURCES_DIR"),
            wezterm: has("WEZTERM_EXECUTABLE") || has("WEZTERM_PANE"),
            alacritty: has("ALACRITTY_SOCKET") || has("ALACRITTY_LOG"),
            iterm: has("ITERM_SESSION_ID"),
            konsole: has("KONSOLE_VERSION"),
            vte: has("VTE_VERSION"),
            windows_terminal: has("WT_SESSION"),
            tmux: has("TMUX"),
            screen: has("STY"),
            zellij: has("ZELLIJ") || has("ZELLIJ_SESSION_NAME"),
            is_ssh: has("SSH_CONNECTION") || has("SSH_CLIENT") || has("SSH_TTY"),
            lc_all: os("LC_ALL"),
            lc_ctype: os("LC_CTYPE"),
            lang: os("LANG"),
            omarchy_env: has("OMARCHY_PATH"),
            omarchy_colors: default_omarchy_colors_path().is_some(),
            desktop: text("XDG_CURRENT_DESKTOP"),
            wayland: has("WAYLAND_DISPLAY"),
            x11: has("DISPLAY"),
            home: os("HOME").map(PathBuf::from),
        }
    }
}

/// Analyzed terminal capabilities derived from [`TerminalEnv`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // Independent detected terminal capability flags.
pub struct TerminalCapabilities {
    /// Recognized terminal emulator name, when identifiable.
    pub emulator: Option<&'static str>,
    /// Active terminal multiplexer, if any.
    pub multiplexer: Option<Multiplexer>,
    /// Whether the session is running over SSH.
    pub is_ssh: bool,
    /// Whether the locale uses UTF-8.
    pub utf8: bool,
    /// Whether `$NO_COLOR` disables color output.
    pub no_color: bool,
    /// Whether `$COLORTERM` advertises 24-bit truecolor.
    pub truecolor: bool,
    /// Whether `$TERM` identifies a basic/console terminal that cannot reliably
    /// render Unicode symbols or Nerd Font glyphs (`dumb`, `linux`, `vt100`, etc.).
    pub ascii_only_term: bool,
    /// Whether the terminal emulator bundles built-in Nerd Font symbol fallback
    /// (Ghostty, Kitty, `WezTerm`).
    pub builtin_nerd_symbols: bool,
}

impl TerminalCapabilities {
    /// Computes capabilities purely from `env`.
    #[must_use]
    pub fn from_env(env: &TerminalEnv) -> Self {
        let term = env.term.as_deref().unwrap_or_default();
        let emulator = detect_emulator(env, term);
        let multiplexer = if env.tmux {
            Some(Multiplexer::Tmux)
        } else if env.zellij {
            Some(Multiplexer::Zellij)
        } else if env.screen {
            Some(Multiplexer::Screen)
        } else {
            None
        };
        let utf8 = utf8_locale(
            env.lc_all.as_deref(),
            env.lc_ctype.as_deref(),
            env.lang.as_deref(),
        );
        let truecolor = truecolor_from(env.colorterm.as_deref());
        let ascii_only_term = is_ascii_only_term(term);
        let builtin_nerd_symbols =
            !ascii_only_term && matches!(emulator, Some("ghostty" | "kitty" | "wezterm"));
        Self {
            emulator,
            multiplexer,
            is_ssh: env.is_ssh,
            utf8,
            no_color: env.no_color,
            truecolor,
            ascii_only_term,
            builtin_nerd_symbols,
        }
    }

    /// Returns `true` when the detected emulator is known to support 24-bit
    /// color even if `$COLORTERM` is currently unset.
    #[must_use]
    pub fn likely_truecolor_capable(&self) -> bool {
        self.truecolor
            || matches!(
                self.emulator,
                Some(
                    "ghostty"
                        | "kitty"
                        | "wezterm"
                        | "alacritty"
                        | "foot"
                        | "iterm2"
                        | "konsole"
                        | "vte"
                        | "windows-terminal"
                        | "vscode"
                )
            )
    }
}

/// Why a given [`IconMode`] was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconReason {
    /// Non-UTF-8 locale forced ASCII glyphs.
    NonUtf8Locale,
    /// Basic or console `$TERM` (`dumb`, `linux`, `vt100`, etc.) forced ASCII glyphs.
    BasicTerminal,
    /// User explicitly set `icons = true` in configuration.
    ConfiguredNerdFont,
    /// User explicitly set `icons = false` in configuration.
    ConfiguredUnicode,
    /// Default zero-config portable Unicode glyphs (`icons` unset).
    DefaultUnicode,
}

/// Resolved icon mode together with the reason it was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconResolution {
    /// Effective glyph family.
    pub mode: IconMode,
    /// Why this glyph family was chosen.
    pub reason: IconReason,
}

/// Resolves the effective icon mode with sensible ASCII fallback for non-UTF-8
/// locales and basic/console terminals, without ever overriding an explicit
/// `icons = true` or `icons = false` preference on a capable UTF-8 terminal.
#[must_use]
pub const fn resolve_icons(
    icons_pref: Option<bool>,
    caps: &TerminalCapabilities,
) -> IconResolution {
    if !caps.utf8 {
        return IconResolution {
            mode: IconMode::Ascii,
            reason: IconReason::NonUtf8Locale,
        };
    }
    if caps.ascii_only_term {
        return IconResolution {
            mode: IconMode::Ascii,
            reason: IconReason::BasicTerminal,
        };
    }
    match icons_pref {
        Some(true) => IconResolution {
            mode: IconMode::NerdFont,
            reason: IconReason::ConfiguredNerdFont,
        },
        Some(false) => IconResolution {
            mode: IconMode::Unicode,
            reason: IconReason::ConfiguredUnicode,
        },
        None => IconResolution {
            mode: IconMode::Unicode,
            reason: IconReason::DefaultUnicode,
        },
    }
}

/// Builds a [`ThemeEnv`] from the current process environment and optional
/// `icons` config setting, applying sensible icon fallback without overriding
/// user preferences.
#[must_use]
pub fn theme_env(icons_pref: Option<bool>) -> ThemeEnv {
    let mut base = ThemeEnv::detect(icons_pref.unwrap_or(false));
    let env = TerminalEnv::from_env();
    let caps = TerminalCapabilities::from_env(&env);
    if caps.ascii_only_term {
        base.icons = IconMode::Ascii;
    }
    base
}

/// Builds the session [`ThemeEnv`] for `config`: [`theme_env`] plus the
/// `[accessibility]` preferences (monochrome and ASCII glyphs).
#[must_use]
pub fn session_theme_env(config: &FileConfig) -> ThemeEnv {
    config.accessibility.apply_env(theme_env(config.icons))
}

/// Pure version of [`theme_env`] for tests and `zdeck doctor`.
#[must_use]
pub const fn theme_env_for(icons_pref: Option<bool>, caps: &TerminalCapabilities) -> ThemeEnv {
    let icons = resolve_icons(icons_pref, caps).mode;
    ThemeEnv {
        no_color: caps.no_color,
        truecolor: caps.truecolor,
        icons,
    }
}

/// Result of probing local Nerd Font availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontProbe {
    /// Skipped because the session is over SSH (fonts render on the client).
    SkippedSsh,
    /// At least one Nerd Font family was detected locally.
    NerdFonts(Vec<String>),
    /// Local font index was queried and no Nerd Font family was found.
    NoneFound,
    /// No local font probe tool or font directory could be queried.
    Unavailable,
}

impl FontProbe {
    /// Probes local Nerd Font availability without failing or blocking on input.
    #[must_use]
    pub fn detect(env: &TerminalEnv) -> Self {
        if env.is_ssh {
            return Self::SkippedSsh;
        }
        if let Some(families) = probe_fc_list() {
            return if families.is_empty() {
                Self::NoneFound
            } else {
                Self::NerdFonts(families)
            };
        }
        if let Some(families) = probe_font_dirs(env.home.as_deref()) {
            return if families.is_empty() {
                Self::NoneFound
            } else {
                Self::NerdFonts(families)
            };
        }
        Self::Unavailable
    }
}

/// Parses `fc-list : family` output into sorted unique Nerd Font family names.
#[must_use]
pub fn parse_nerd_font_families(output: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    for line in output.lines() {
        for raw_family in line.split(',') {
            let family = raw_family.trim();
            if is_nerd_font_name(family) {
                found.insert(family.to_owned());
            }
        }
    }
    found.into_iter().collect()
}

/// Suffixes that mark a Nerd Font: regular, monospaced, and proportional glyphs.
const NERD_SUFFIXES: [&str; 3] = ["nf", "nfm", "nfp"];

/// Returns `true` when a font family or file name looks like a Nerd Font.
///
/// Recognizes the long form (`Hack Nerd Font`, `HackNerdFontMono-Regular.ttf`),
/// a separate suffix (`CaskaydiaCove NFM`), and a joined suffix
/// (`CascadiaCodeNF.ttf`).
#[must_use]
pub fn is_nerd_font_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("nerd font") || lower.contains("nerdfont") || lower.contains("symbols nerd") {
        return true;
    }
    name.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .enumerate()
        .any(|(index, word)| {
            let is_suffix = NERD_SUFFIXES
                .iter()
                .any(|suffix| word.eq_ignore_ascii_case(suffix));
            (index > 0 && is_suffix) || has_joined_nerd_suffix(word)
        })
}

/// Whether `word` ends in a Nerd Font suffix, as `CascadiaCodeNF` does.
///
/// `Conf` and `CONF` end in the same letters, so the suffix has to stand out: in
/// capitals after a mixed-case name, or after a usual ending of a code font.
fn has_joined_nerd_suffix(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    NERD_SUFFIXES.iter().any(|suffix| {
        let Some(base) = lower.strip_suffix(suffix) else {
            return false;
        };
        let (Some(base_word), Some(tail)) = (word.get(..base.len()), word.get(base.len()..)) else {
            return false;
        };
        let capitals = tail.chars().all(|ch| ch.is_ascii_uppercase())
            && base_word
                .chars()
                .any(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit());
        capitals
            || ["code", "mono", "cove"]
                .iter()
                .any(|end| base.ends_with(end))
    })
}

/// Desktop environment summary for `zdeck doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEnv {
    /// Omarchy desktop detected via `$OMARCHY_PATH` or `colors.toml`.
    pub is_omarchy: bool,
    /// Desktop / compositor name (`Hyprland`, `GNOME`, `macOS`, etc.).
    pub desktop_name: Option<String>,
    /// Display server (`Wayland`, `X11`, `macOS`, or `None` for headless/SSH).
    pub display: Option<&'static str>,
    /// Running inside an SSH session.
    pub is_ssh: bool,
}

impl DesktopEnv {
    /// Derives desktop information from `env`.
    #[must_use]
    pub fn from_env(env: &TerminalEnv) -> Self {
        let is_omarchy = env.omarchy_env || env.omarchy_colors;
        let desktop_name = env
            .desktop
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(sanitize_label)
            .or_else(|| cfg!(target_os = "macos").then(|| "macOS".to_owned()));
        let display = if env.is_ssh {
            None
        } else if env.wayland {
            Some("Wayland")
        } else if env.x11 {
            Some("X11")
        } else if cfg!(target_os = "macos") {
            Some("macOS")
        } else {
            None
        };
        Self {
            is_omarchy,
            desktop_name,
            display,
            is_ssh: env.is_ssh,
        }
    }

    /// Formats a concise one-line summary for `zdeck doctor`.
    #[must_use]
    pub fn summary(&self) -> String {
        if self.is_ssh {
            return if self.is_omarchy {
                "SSH session (Omarchy host)".to_owned()
            } else {
                "SSH session".to_owned()
            };
        }
        let mut head = match (self.is_omarchy, self.desktop_name.as_deref()) {
            (true, Some(name)) => format!("Omarchy on {name}"),
            (true, None) => "Omarchy".to_owned(),
            (false, Some(name)) => name.to_owned(),
            (false, None) => "headless / TTY".to_owned(),
        };
        if let Some(display) = self.display
            && self.desktop_name.as_deref() != Some(display)
        {
            head.push_str(" (");
            head.push_str(display);
            head.push(')');
        }
        head
    }
}

fn detect_emulator(env: &TerminalEnv, term: &str) -> Option<&'static str> {
    if env.ghostty || term.contains("ghostty") {
        return Some("ghostty");
    }
    if env.kitty || term.contains("kitty") {
        return Some("kitty");
    }
    if env.wezterm || term.contains("wezterm") {
        return Some("wezterm");
    }
    if env.alacritty || term.contains("alacritty") {
        return Some("alacritty");
    }
    if term == "foot" || term.starts_with("foot-") {
        return Some("foot");
    }
    if env.iterm {
        return Some("iterm2");
    }
    if env.konsole {
        return Some("konsole");
    }
    if env.windows_terminal {
        return Some("windows-terminal");
    }
    if let Some(prog) = env.term_program.as_deref() {
        let lower = prog.to_ascii_lowercase();
        if lower.contains("ghostty") {
            return Some("ghostty");
        }
        if lower.contains("wezterm") {
            return Some("wezterm");
        }
        if lower.contains("iterm") {
            return Some("iterm2");
        }
        if lower.contains("vscode") {
            return Some("vscode");
        }
        if lower.contains("apple_terminal") {
            return Some("apple-terminal");
        }
        if lower.contains("warp") {
            return Some("warp");
        }
    }
    if env.vte {
        return Some("vte");
    }
    None
}

/// Returns `true` when `term` is a basic/console terminal type that should use
/// ASCII fallback glyphs.
fn is_ascii_only_term(term: &str) -> bool {
    matches!(
        term.to_ascii_lowercase().as_str(),
        "dumb" | "linux" | "vt100" | "vt220" | "cons25" | "ansi"
    )
}

fn sanitize_label(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control() && !zdeck_core::output::is_invisible(*ch))
        .take(64)
        .collect()
}

/// Longest wait for `fc-list`, which may first have to build its cache.
const FC_LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// Most `fc-list` output read.
const FC_LIST_OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

fn probe_fc_list() -> Option<Vec<String>> {
    let output = BoundedCommand::new(
        "fc-list".as_ref(),
        &[":", "family"],
        FC_LIST_TIMEOUT,
        FC_LIST_OUTPUT_LIMIT,
    )
    .stdout(&CancelToken::new())
    .ok()?;
    let text = String::from_utf8_lossy(&output);
    Some(parse_nerd_font_families(&text))
}

fn probe_font_dirs(home: Option<&Path>) -> Option<Vec<String>> {
    let mut dirs = Vec::new();
    if cfg!(target_os = "macos") {
        if let Some(home) = home {
            dirs.push(home.join("Library/Fonts"));
        }
        dirs.push(PathBuf::from("/Library/Fonts"));
    } else {
        if let Some(home) = home {
            dirs.push(home.join(".local/share/fonts"));
        }
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        dirs.push(PathBuf::from("/usr/share/fonts"));
    }
    let mut existing = false;
    let mut found = BTreeSet::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        existing = true;
        for entry in entries.flatten().take(512) {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if is_nerd_font_name(&text) {
                let stem = Path::new(text.as_ref())
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&text);
                found.insert(stem.to_owned());
            }
        }
    }
    existing.then(|| found.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf8_xterm() -> TerminalEnv {
        TerminalEnv {
            term: Some("xterm-256color".to_owned()),
            colorterm: Some(OsString::from("truecolor")),
            lang: Some(OsString::from("en_US.UTF-8")),
            ..TerminalEnv::default()
        }
    }

    #[test]
    fn icon_fallback_respects_preferences_on_capable_terminals() {
        let caps = TerminalCapabilities::from_env(&utf8_xterm());
        assert_eq!(
            resolve_icons(None, &caps),
            IconResolution {
                mode: IconMode::Unicode,
                reason: IconReason::DefaultUnicode,
            }
        );
        assert_eq!(
            resolve_icons(Some(false), &caps),
            IconResolution {
                mode: IconMode::Unicode,
                reason: IconReason::ConfiguredUnicode,
            }
        );
        assert_eq!(
            resolve_icons(Some(true), &caps),
            IconResolution {
                mode: IconMode::NerdFont,
                reason: IconReason::ConfiguredNerdFont,
            }
        );
    }

    #[test]
    fn basic_terminals_and_non_utf8_locales_fall_back_to_ascii() {
        for term in ["dumb", "linux", "vt100", "vt220"] {
            let env = TerminalEnv {
                term: Some(term.to_owned()),
                ..utf8_xterm()
            };
            let caps = TerminalCapabilities::from_env(&env);
            assert!(caps.ascii_only_term, "term={term}");
            assert_eq!(
                resolve_icons(Some(true), &caps),
                IconResolution {
                    mode: IconMode::Ascii,
                    reason: IconReason::BasicTerminal,
                },
                "term={term}"
            );
            assert_eq!(theme_env_for(None, &caps).icons, IconMode::Ascii);
        }

        let non_utf8 = TerminalEnv {
            lang: Some(OsString::from("C")),
            ..utf8_xterm()
        };
        let caps = TerminalCapabilities::from_env(&non_utf8);
        assert_eq!(
            resolve_icons(Some(true), &caps),
            IconResolution {
                mode: IconMode::Ascii,
                reason: IconReason::NonUtf8Locale,
            }
        );
    }

    #[test]
    fn detects_emulators_multiplexers_and_builtin_nerd_symbols() {
        let ghostty = TerminalEnv {
            term: Some("xterm-ghostty".to_owned()),
            ghostty: true,
            tmux: true,
            ..utf8_xterm()
        };
        let caps = TerminalCapabilities::from_env(&ghostty);
        assert_eq!(caps.emulator, Some("ghostty"));
        assert_eq!(caps.multiplexer, Some(Multiplexer::Tmux));
        assert!(caps.builtin_nerd_symbols);
        assert!(caps.likely_truecolor_capable());

        let alacritty = TerminalEnv {
            term: Some("alacritty".to_owned()),
            alacritty: true,
            colorterm: None,
            ..utf8_xterm()
        };
        let caps = TerminalCapabilities::from_env(&alacritty);
        assert_eq!(caps.emulator, Some("alacritty"));
        assert!(!caps.builtin_nerd_symbols);
        assert!(caps.likely_truecolor_capable());
        assert!(!caps.truecolor);
    }

    #[test]
    fn parses_nerd_font_families_from_fc_list_output() {
        let sample = "\
DejaVu Sans Mono
JetBrainsMono Nerd Font,JetBrainsMono NF
JetBrainsMono Nerd Font Mono
Symbols Nerd Font Mono
Liberation Mono
CaskaydiaCove NFM
";
        let families = parse_nerd_font_families(sample);
        assert_eq!(
            families,
            vec![
                "CaskaydiaCove NFM",
                "JetBrainsMono NF",
                "JetBrainsMono Nerd Font",
                "JetBrainsMono Nerd Font Mono",
                "Symbols Nerd Font Mono",
            ]
        );
    }

    #[test]
    fn nerd_font_file_names_are_recognized_without_matching_plain_words() {
        for name in [
            "CascadiaCodeNF.ttf",
            "cascadiacodenf.ttf",
            "CascadiaMonoNFP.otf",
            "JetBrainsMonoNFM-Regular.ttf",
            "JetBrainsMonoNerdFont-Bold.ttf",
            "HACKNERDFONTMONO-REGULAR.TTF",
            "MesloLGS NF Regular.ttf",
            "MesloLGSNF-Regular.ttf",
            "Hack-nf.ttf",
            "0xProtoNF.ttf",
            "Symbols Nerd Font Mono",
        ] {
            assert!(is_nerd_font_name(name), "{name}");
        }
        for name in [
            "OpenSans-Info.ttf",
            "Info.ttf",
            "Conf.ttf",
            "CONF.TTF",
            "Config.ttf",
            "Conflict NFL.ttf",
            "NF.ttf",
            "Inform-Regular.ttf",
            "CascadiaCode.ttf",
            "DejaVu Sans Mono",
            "",
        ] {
            assert!(!is_nerd_font_name(name), "{name}");
        }
    }

    #[test]
    fn desktop_summary_handles_omarchy_wayland_and_ssh() {
        let omarchy = DesktopEnv::from_env(&TerminalEnv {
            omarchy_env: true,
            desktop: Some("Hyprland".to_owned()),
            wayland: true,
            ..TerminalEnv::default()
        });
        assert_eq!(omarchy.summary(), "Omarchy on Hyprland (Wayland)");

        let ssh = DesktopEnv::from_env(&TerminalEnv {
            omarchy_env: true,
            is_ssh: true,
            ..TerminalEnv::default()
        });
        assert_eq!(ssh.summary(), "SSH session (Omarchy host)");
    }
}
