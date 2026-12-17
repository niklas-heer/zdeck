//! Tests for semantic themes: every role, `NO_COLOR`, presets, and the TOML loader.

use ratatui::style::{Color, Modifier, Style};
use zdeck_core::Role;
use zdeck_tui::theme::{Theme, ThemeError};

/// Every role with its TOML key. `role_index` has no wildcard arm, so adding a
/// `Role` variant fails to compile until this file lists it.
const ROLE_NAMES: [(Role, &str); 43] = [
    (Role::Default, "default"),
    (Role::PromptSymbol, "prompt_symbol"),
    (Role::PromptSymbolError, "prompt_symbol_error"),
    (Role::StatusCwd, "status_cwd"),
    (Role::StatusGitClean, "status_git_clean"),
    (Role::StatusGitDirty, "status_git_dirty"),
    (Role::StatusGitAheadBehind, "status_git_ahead_behind"),
    (Role::StatusExitOk, "status_exit_ok"),
    (Role::StatusExitError, "status_exit_error"),
    (Role::StatusDuration, "status_duration"),
    (Role::StatusJobs, "status_jobs"),
    (Role::StatusBadge, "status_badge"),
    (Role::SyntaxCommand, "syntax_command"),
    (Role::SyntaxCommandInvalid, "syntax_command_invalid"),
    (Role::SyntaxSubcommand, "syntax_subcommand"),
    (Role::SyntaxFlag, "syntax_flag"),
    (Role::SyntaxString, "syntax_string"),
    (Role::SyntaxVariable, "syntax_variable"),
    (Role::SyntaxOperator, "syntax_operator"),
    (Role::SyntaxPath, "syntax_path"),
    (Role::SyntaxComment, "syntax_comment"),
    (Role::GhostText, "ghost_text"),
    (Role::MenuBorder, "menu_border"),
    (Role::MenuHeader, "menu_header"),
    (Role::MenuItem, "menu_item"),
    (Role::MenuItemSelected, "menu_item_selected"),
    (Role::MenuDescription, "menu_description"),
    (Role::MenuMatchHighlight, "menu_match_highlight"),
    (Role::MenuTagSystem, "menu_tag_system"),
    (Role::MenuTagUser, "menu_tag_user"),
    (Role::MenuTagAlias, "menu_tag_alias"),
    (Role::MenuTagBuiltin, "menu_tag_builtin"),
    (Role::MenuTagFunction, "menu_tag_function"),
    (Role::MenuTagMuted, "menu_tag_muted"),
    (Role::InfoTitle, "info_title"),
    (Role::InfoBody, "info_body"),
    (Role::InfoExample, "info_example"),
    (Role::OverlayPrompt, "overlay_prompt"),
    (Role::Dimmed, "dimmed"),
    (Role::SelectionAccent, "selection_accent"),
    (Role::OverlayMark, "overlay_mark"),
    (Role::RiskCaution, "risk_caution"),
    (Role::RiskDanger, "risk_danger"),
];

const fn role_index(role: Role) -> usize {
    match role {
        Role::Default => 0,
        Role::PromptSymbol => 1,
        Role::PromptSymbolError => 2,
        Role::StatusCwd => 3,
        Role::StatusGitClean => 4,
        Role::StatusGitDirty => 5,
        Role::StatusGitAheadBehind => 6,
        Role::StatusExitOk => 7,
        Role::StatusExitError => 8,
        Role::StatusDuration => 9,
        Role::StatusJobs => 10,
        Role::StatusBadge => 11,
        Role::SyntaxCommand => 12,
        Role::SyntaxCommandInvalid => 13,
        Role::SyntaxSubcommand => 14,
        Role::SyntaxFlag => 15,
        Role::SyntaxString => 16,
        Role::SyntaxVariable => 17,
        Role::SyntaxOperator => 18,
        Role::SyntaxPath => 19,
        Role::SyntaxComment => 20,
        Role::GhostText => 21,
        Role::MenuBorder => 22,
        Role::MenuHeader => 23,
        Role::MenuItem => 24,
        Role::MenuItemSelected => 25,
        Role::MenuDescription => 26,
        Role::MenuMatchHighlight => 27,
        Role::MenuTagSystem => 28,
        Role::MenuTagUser => 29,
        Role::MenuTagAlias => 30,
        Role::MenuTagBuiltin => 31,
        Role::MenuTagFunction => 32,
        Role::MenuTagMuted => 33,
        Role::InfoTitle => 34,
        Role::InfoBody => 35,
        Role::InfoExample => 36,
        Role::OverlayPrompt => 37,
        Role::Dimmed => 38,
        Role::SelectionAccent => 39,
        Role::OverlayMark => 40,
        Role::RiskCaution => 41,
        Role::RiskDanger => 42,
    }
}

fn all_roles() -> impl Iterator<Item = Role> {
    ROLE_NAMES.iter().map(|(role, _)| *role)
}

const fn is_ansi16(color: Color) -> bool {
    matches!(
        color,
        Color::Reset
            | Color::Black
            | Color::Red
            | Color::Green
            | Color::Yellow
            | Color::Blue
            | Color::Magenta
            | Color::Cyan
            | Color::Gray
            | Color::DarkGray
            | Color::LightRed
            | Color::LightGreen
            | Color::LightYellow
            | Color::LightBlue
            | Color::LightMagenta
            | Color::LightCyan
            | Color::White
    )
}

#[test]
fn role_list_covers_all_variants_once() {
    let mut indices: Vec<usize> = all_roles().map(role_index).collect();
    indices.sort_unstable();
    assert_eq!(indices, (0..ROLE_NAMES.len()).collect::<Vec<_>>());
}

#[test]
fn default_ansi_styles_every_role_with_standard_ansi_colors_only() {
    let theme = Theme::default_ansi();
    for role in all_roles() {
        let style = theme.style(role);
        for color in [style.fg, style.bg].into_iter().flatten() {
            assert!(is_ansi16(color), "{role:?} uses non-ANSI color {color:?}");
        }
    }
}

#[test]
fn default_ansi_is_the_default_theme() {
    assert_eq!(Theme::default(), Theme::default_ansi());
}

#[test]
fn default_ansi_default_role_leaves_color_to_terminal() {
    assert_eq!(Theme::default_ansi().style(Role::Default), Style::new());
}

#[test]
fn no_color_never_sets_foreground_or_background_on_any_role() {
    let theme = Theme::no_color();
    assert!(theme.is_no_color());
    for role in all_roles() {
        let style = theme.style(role);
        assert_eq!(style.fg, None, "{role:?} sets fg");
        assert_eq!(style.bg, None, "{role:?} sets bg");
    }
}

#[test]
fn no_color_keeps_selection_and_errors_distinguishable_by_modifier() {
    let theme = Theme::no_color();
    assert!(
        theme
            .style(Role::MenuItemSelected)
            .add_modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        theme
            .style(Role::PromptSymbolError)
            .add_modifier
            .contains(Modifier::BOLD)
    );
}

#[test]
fn every_builtin_preset_styles_every_role() {
    for name in Theme::available_presets() {
        let theme = Theme::preset(name).unwrap_or_else(|| panic!("preset {name} missing"));
        assert!(!theme.is_no_color());
        for role in all_roles() {
            // Styling must not panic; the value itself is checked elsewhere.
            let _ = theme.style(role);
        }
    }
}

#[test]
fn truecolor_presets_use_rgb_for_default_text() {
    for name in ["catppuccin-mocha", "tokyo-night", "gruvbox-dark"] {
        let theme = Theme::preset(name).expect("known preset");
        assert!(
            matches!(theme.style(Role::Default).fg, Some(Color::Rgb(..))),
            "{name} default text is not truecolor"
        );
    }
}

#[test]
fn preset_names_resolve_and_unknown_names_do_not() {
    assert_eq!(Theme::preset("default"), Some(Theme::default_ansi()));
    assert_eq!(Theme::preset("ansi"), Some(Theme::default_ansi()));
    assert!(Theme::preset("catppuccin-mocha").is_some());
    assert!(Theme::preset("tokyo-night").is_some());
    assert!(Theme::preset("gruvbox-dark").is_some());
    assert_eq!(Theme::preset("solarized"), None);
    assert_eq!(Theme::preset("Tokyo-Night"), None);
}

#[test]
fn toml_inline_table_sets_hex_color_and_modifier() {
    let theme = Theme::from_toml(r##"prompt_symbol = { fg = "#a6e3a1", bold = true }"##)
        .expect("valid theme");
    let style = theme.style(Role::PromptSymbol);
    assert_eq!(style.fg, Some(Color::Rgb(0xa6, 0xe3, 0xa1)));
    assert!(style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn toml_shorthand_named_color_sets_foreground_only() {
    let theme = Theme::from_toml(r#"status_cwd = "light_red""#).expect("valid theme");
    let style = theme.style(Role::StatusCwd);
    assert_eq!(style.fg, Some(Color::LightRed));
    assert!(style.add_modifier.is_empty());
}

#[test]
fn toml_color_names_are_case_insensitive_and_accept_spaces() {
    let theme = Theme::from_toml(r#"info_body = "Dark Gray""#).expect("valid theme");
    assert_eq!(theme.style(Role::InfoBody).fg, Some(Color::DarkGray));
}

#[test]
fn toml_indexed_color_is_accepted() {
    let theme = Theme::from_toml(r#"dimmed = "208""#).expect("valid theme");
    assert_eq!(theme.style(Role::Dimmed).fg, Some(Color::Indexed(208)));
}

#[test]
fn toml_bg_and_false_modifier_override_base() {
    let theme =
        Theme::from_toml(r##"prompt_symbol = { bg = "#101010", bold = false, italic = true }"##)
            .expect("valid theme");
    let style = theme.style(Role::PromptSymbol);
    assert_eq!(style.bg, Some(Color::Rgb(0x10, 0x10, 0x10)));
    assert!(!style.add_modifier.contains(Modifier::BOLD));
    assert!(style.add_modifier.contains(Modifier::ITALIC));
}

#[test]
fn toml_partial_override_keeps_base_preset_for_other_roles() {
    let base = Theme::preset("tokyo-night").expect("known preset");
    let themed = Theme::from_toml(
        r##"
preset = "tokyo-night"
status_cwd = "#ffffff"
"##,
    )
    .expect("valid theme");

    assert_eq!(
        themed.style(Role::StatusCwd).fg,
        Some(Color::Rgb(0xff, 0xff, 0xff))
    );
    for role in all_roles().filter(|role| *role != Role::StatusCwd) {
        assert_eq!(themed.style(role), base.style(role), "{role:?} changed");
    }
}

#[test]
fn toml_override_on_bold_base_keeps_bold_when_only_color_changes() {
    let themed = Theme::from_toml(r##"prompt_symbol = { fg = "#ffffff" }"##).expect("valid");
    let style = themed.style(Role::PromptSymbol);
    assert_eq!(style.fg, Some(Color::Rgb(0xff, 0xff, 0xff)));
    assert!(style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn toml_accepts_every_role_name() {
    let mut source = String::new();
    for (_, name) in ROLE_NAMES {
        source.push_str(name);
        source.push_str(" = \"red\"\n");
    }
    let theme = Theme::from_toml(&source).expect("every role name is valid");
    for (role, _) in ROLE_NAMES {
        assert_eq!(theme.style(role).fg, Some(Color::Red), "{role:?}");
    }
}

#[test]
fn toml_empty_source_is_default_ansi() {
    assert_eq!(Theme::from_toml("").expect("valid"), Theme::default_ansi());
}

#[test]
fn toml_invalid_hex_is_an_error() {
    let err = Theme::from_toml(r##"prompt_symbol = "#zzzzzz""##).expect_err("invalid hex");
    assert!(matches!(err, ThemeError::InvalidColor { ref key, .. } if key == "prompt_symbol"));
}

#[test]
fn toml_unknown_color_name_is_an_error() {
    let err = Theme::from_toml(r#"status_cwd = "chartreuse""#).expect_err("unknown color");
    assert!(matches!(err, ThemeError::InvalidColor { .. }));
}

#[test]
fn toml_unknown_role_is_an_error() {
    let err = Theme::from_toml(r#"prompt_glyph = "red""#).expect_err("unknown role");
    assert_eq!(
        err,
        ThemeError::UnknownRole {
            key: "prompt_glyph".to_owned()
        }
    );
}

#[test]
fn toml_unknown_preset_is_an_error() {
    let err = Theme::from_toml(r#"preset = "solarized""#).expect_err("unknown preset");
    assert_eq!(
        err,
        ThemeError::UnknownPreset {
            name: "solarized".to_owned()
        }
    );
}

#[test]
fn toml_non_string_preset_is_an_error() {
    let err = Theme::from_toml("preset = 3").expect_err("bad preset type");
    assert!(matches!(err, ThemeError::InvalidStyle { .. }));
}

#[test]
fn toml_unknown_style_field_is_an_error() {
    let err = Theme::from_toml(r#"prompt_symbol = { colour = "red" }"#).expect_err("bad field");
    assert!(matches!(err, ThemeError::InvalidStyle { .. }));
}

#[test]
fn toml_modifier_must_be_boolean() {
    let err = Theme::from_toml(r#"prompt_symbol = { bold = "yes" }"#).expect_err("bad bool");
    assert!(matches!(err, ThemeError::InvalidStyle { .. }));
}

#[test]
fn toml_color_field_must_be_string() {
    let err = Theme::from_toml(r"prompt_symbol = { fg = 5 }").expect_err("bad fg type");
    assert!(matches!(err, ThemeError::InvalidStyle { .. }));
}

#[test]
fn toml_non_style_value_is_an_error() {
    let err = Theme::from_toml("prompt_symbol = 5").expect_err("bad value");
    assert!(matches!(err, ThemeError::InvalidStyle { .. }));
}

#[test]
fn toml_syntax_error_is_reported() {
    let err = Theme::from_toml("prompt_symbol = ").expect_err("bad syntax");
    assert!(matches!(err, ThemeError::Syntax { .. }));
}

#[test]
fn resolve_honors_no_color_before_any_other_setting() {
    assert_eq!(Theme::resolve(Some("tokyo-night"), true), Theme::no_color());
    assert_eq!(Theme::resolve(None, true), Theme::no_color());
}

#[test]
fn resolve_without_setting_uses_default_ansi() {
    assert_eq!(Theme::resolve(None, false), Theme::default_ansi());
}

#[test]
fn resolve_picks_named_preset() {
    assert_eq!(
        Theme::resolve(Some("gruvbox-dark"), false),
        Theme::preset("gruvbox-dark").expect("known preset")
    );
}

#[test]
fn resolve_falls_back_to_default_ansi_for_missing_file() {
    assert_eq!(
        Theme::resolve(Some("/nonexistent/zdeck/theme.toml"), false),
        Theme::default_ansi()
    );
    assert!(matches!(
        Theme::try_resolve(Some("/nonexistent/zdeck/theme.toml"), false),
        Err(ThemeError::Io { .. })
    ));
}

#[test]
fn try_resolve_loads_theme_file_path() {
    let path = std::env::temp_dir().join(format!("zdeck-theme-test-{}.toml", std::process::id()));
    std::fs::write(&path, "status_cwd = \"#123456\"\n").expect("write temp theme");
    let loaded = Theme::try_resolve(path.to_str(), false);
    let _ = std::fs::remove_file(&path);

    let theme = loaded.expect("valid theme file");
    assert_eq!(
        theme.style(Role::StatusCwd).fg,
        Some(Color::Rgb(0x12, 0x34, 0x56))
    );
}

#[test]
fn theme_error_messages_name_the_offending_key() {
    let err = Theme::from_toml(r##"prompt_symbol = "#zzzzzz""##).expect_err("invalid hex");
    let message = err.to_string();
    assert!(message.contains("prompt_symbol"), "{message}");
    assert!(message.contains("#zzzzzz"), "{message}");
}

// ---------------------------------------------------------------------------
// v0.2 theme engine: presets, contrast floors, Omarchy, icons, preview, reload.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod engine {
    use ratatui::style::{Color, Modifier};
    use unicode_width::UnicodeWidthStr;
    use zdeck_core::{CursorPos, DrawerView, Mode, PresentOp, Role, Size};
    use zdeck_tui::Presenter;
    use zdeck_tui::icons::{Glyph, IconMode};
    use zdeck_tui::preview::sample_view;
    use zdeck_tui::theme::derive::{
        blend_rgb, contrast_ratio, downgrade_to_ansi256, ensure_contrast, is_light_color,
    };
    use zdeck_tui::theme::omarchy::omarchy_state_dirs;
    use zdeck_tui::theme::{
        Theme, ThemeError, format_theme_list, parse_omarchy_toml, preset_infos,
    };

    use super::{all_roles, is_ansi16};

    const EXPECTED_PRESETS: [&str; 17] = [
        "default",
        "catppuccin-mocha",
        "catppuccin-latte",
        "tokyo-night",
        "tokyo-night-day",
        "gruvbox-dark",
        "gruvbox-light",
        "nord",
        "dracula",
        "rose-pine",
        "rose-pine-dawn",
        "kanagawa",
        "everforest",
        "solarized-dark",
        "solarized-light",
        "one-dark",
        "github-dark",
    ];

    /// Roles drawn as body text, which must reach 4.5:1.
    const TEXT_ROLES: [Role; 3] = [Role::Default, Role::MenuItem, Role::InfoBody];

    /// Roles drawn as secondary text, hues, or borders, which must reach 3:1.
    const SECONDARY_ROLES: [Role; 14] = [
        Role::PromptSymbol,
        Role::StatusCwd,
        Role::StatusGitDirty,
        Role::StatusDuration,
        Role::SyntaxCommand,
        Role::SyntaxFlag,
        Role::SyntaxString,
        Role::SyntaxVariable,
        Role::SyntaxComment,
        Role::GhostText,
        Role::MenuBorder,
        Role::MenuDescription,
        Role::MenuMatchHighlight,
        Role::PromptSymbolError,
    ];

    /// A full dark Omarchy palette, including non-color extras.
    const OMARCHY_DARK: &str = r##"
mode = "dark"

accent = "#8be9fd"
selection = "#44475a"
muted = "#6272a4"

background = "#0a0e19"
dark_background = "#080a12"
darker_background = "#05070f"
lighter_background = "#282a36"

foreground = "#f8f8f2"
dark_foreground = "#6272a4"
light_foreground = "#e2e4f0"
bright_foreground = "#ffffff"

hyprland_active_border = "rgba(8be9fdee) rgba(ff79c6ee) 45deg"

red = "#ff5555"
yellow = "#f1fa8c"
orange = "#ffb86c"
green = "#50fa7b"
cyan = "#8be9fd"
blue = "#bd93f9"
magenta = "#ff79c6"
brown = "#8b4f6f"

bright_red = "#ff6e6e"
bright_yellow = "#ffc86c"
bright_green = "#69ff94"
bright_cyan = "#b2f8f8"
bright_blue = "#9aedfe"
bright_magenta = "#ff92df"
"##;

    /// A Catppuccin Latte-like light palette whose `muted` is barely visible.
    const OMARCHY_LATTE: &str = r##"
mode = "light"
accent = "#1e66f5"
selection = "#bcc0cc"
muted = "#bcc0cc"
background = "#eff1f5"
foreground = "#4c4f69"
red = "#d20f39"
yellow = "#df8e1d"
orange = "#fe640b"
green = "#40a02b"
cyan = "#04a5e5"
blue = "#1e66f5"
magenta = "#ea76cb"
brown = "#dc8a78"
"##;

    /// Only the required keys: no orange, brown, accent, muted, or selection.
    const OMARCHY_MINIMAL: &str = r##"
background = "#1a1b26"
foreground = "#c0caf5"
red = "#f7768e"
yellow = "#e0af68"
green = "#9ece6a"
cyan = "#7dcfff"
blue = "#7aa2f7"
magenta = "#bb9af7"
"##;

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::Rgb(r, g, b)
    }

    fn background(theme: &Theme) -> Color {
        theme
            .palette()
            .and_then(|palette| palette.background)
            .expect("truecolor theme has a background reference")
    }

    fn fg(theme: &Theme, role: Role) -> Color {
        theme
            .style(role)
            .fg
            .unwrap_or_else(|| panic!("{role:?} has no foreground"))
    }

    fn ratio(theme: &Theme, role: Role) -> f64 {
        contrast_ratio(fg(theme, role), background(theme)).expect("rgb colors")
    }

    /// Asserts the contrast floors and the no-background rule for a truecolor theme.
    fn assert_readable(label: &str, theme: &Theme) {
        for role in TEXT_ROLES {
            let r = ratio(theme, role);
            assert!(r >= 4.5, "{label}: {role:?} contrast {r:.2} < 4.5");
        }
        for role in SECONDARY_ROLES {
            let r = ratio(theme, role);
            assert!(r >= 3.0, "{label}: {role:?} contrast {r:.2} < 3.0");
        }
        let selected = theme.style(Role::MenuItemSelected);
        let bar = selected.bg.expect("selected row uses a soft selection bar");
        let text = selected.fg.expect("selected row has crisp text");
        let r = contrast_ratio(text, bar).expect("rgb colors");
        assert!(r >= 4.5, "{label}: selected text contrast {r:.2} < 4.5");
        assert!(
            !selected.add_modifier.contains(Modifier::REVERSED),
            "{label}: selection should be a tint, not reverse video"
        );
        for role in all_roles().filter(|role| *role != Role::MenuItemSelected) {
            assert_eq!(
                theme.style(role).bg,
                None,
                "{label}: {role:?} paints a background"
            );
        }
    }

    #[test]
    fn registry_lists_exactly_the_seventeen_presets_in_order() {
        assert_eq!(Theme::available_presets(), EXPECTED_PRESETS);
        let infos = preset_infos();
        assert_eq!(infos.len(), 17);
        for (info, name) in infos.iter().zip(EXPECTED_PRESETS) {
            assert_eq!(info.name, name);
            assert!(!info.subtitle.is_empty(), "{name} has no subtitle");
        }
        assert_eq!(Theme::preset_infos(), infos);
    }

    #[test]
    fn every_rgb_preset_meets_contrast_floors_and_matches_its_light_flag() {
        for info in preset_infos().iter().skip(1) {
            let theme = Theme::preset(info.name).expect("registered preset resolves");
            assert_eq!(theme.is_light(), info.is_light, "{} light flag", info.name);
            assert_readable(info.name, &theme);
        }
    }

    #[test]
    fn registry_has_both_light_and_dark_presets() {
        let light = preset_infos().iter().filter(|info| info.is_light).count();
        assert_eq!(light, 5);
        assert_eq!(preset_infos().len().saturating_sub(light), 12);
    }

    #[test]
    fn one_accent_drives_prompt_selection_mark_and_match_highlight() {
        for name in Theme::available_presets() {
            let theme = Theme::preset(name).expect("preset");
            let accent = theme.style(Role::PromptSymbol).fg;
            assert_eq!(theme.style(Role::SelectionAccent).fg, accent, "{name}");
            assert_eq!(theme.style(Role::MenuMatchHighlight).fg, accent, "{name}");
        }
    }

    #[test]
    fn default_ansi_selection_falls_back_to_reverse_video() {
        let style = Theme::default_ansi().style(Role::MenuItemSelected);
        assert!(style.add_modifier.contains(Modifier::REVERSED));
        assert_eq!(style.bg, None);
    }

    #[test]
    fn no_color_keeps_selection_matches_and_errors_legible() {
        let theme = Theme::no_color();
        let selected = theme.style(Role::MenuItemSelected).add_modifier;
        assert!(selected.contains(Modifier::REVERSED | Modifier::BOLD));
        let matched = theme.style(Role::MenuMatchHighlight).add_modifier;
        assert!(matched.contains(Modifier::UNDERLINED | Modifier::BOLD));
        for role in [Role::PromptSymbolError, Role::StatusExitError] {
            let modifiers = theme.style(role).add_modifier;
            assert!(modifiers.contains(Modifier::BOLD | Modifier::UNDERLINED));
        }
    }

    #[test]
    fn derive_helpers_compute_wcag_contrast() {
        let black = rgb(0, 0, 0);
        let white = rgb(255, 255, 255);
        let r = contrast_ratio(black, white).expect("rgb");
        assert!((r - 21.0).abs() < 0.01, "{r}");
        assert_eq!(contrast_ratio(Color::Red, white), None);
        assert!(is_light_color(white));
        assert!(!is_light_color(black));
        assert!(!is_light_color(Color::Reset));
        assert_eq!(blend_rgb(white, black, 50), rgb(128, 128, 128));
    }

    #[test]
    fn ensure_contrast_lifts_only_colors_below_the_floor() {
        let latte_bg = rgb(0xef, 0xf1, 0xf5);
        let faint = rgb(0xbc, 0xc0, 0xcc);
        assert!(contrast_ratio(faint, latte_bg).expect("rgb") < 2.0);
        let lifted = ensure_contrast(faint, latte_bg, 3.0);
        assert!(contrast_ratio(lifted, latte_bg).expect("rgb") >= 3.0);

        let dark_bg = rgb(0x1e, 0x1e, 0x2e);
        let dim = rgb(0x45, 0x47, 0x5a);
        let lifted = ensure_contrast(dim, dark_bg, 4.5);
        assert!(contrast_ratio(lifted, dark_bg).expect("rgb") >= 4.5);

        let crisp = rgb(0xcd, 0xd6, 0xf4);
        assert_eq!(ensure_contrast(crisp, dark_bg, 4.5), crisp);
        assert_eq!(ensure_contrast(Color::Blue, dark_bg, 4.5), Color::Blue);
    }

    #[test]
    fn omarchy_dark_palette_parses_and_ignores_non_color_keys() {
        let theme = parse_omarchy_toml(OMARCHY_DARK).expect("valid Omarchy palette");
        assert!(!theme.is_light());
        assert!(!theme.is_no_color());
        assert_eq!(theme.style(Role::Default).fg, Some(rgb(0xf8, 0xf8, 0xf2)));
        assert_eq!(theme.style(Role::Default).bg, None);
        assert_eq!(fg(&theme, Role::PromptSymbol), rgb(0x8b, 0xe9, 0xfd));
        assert_eq!(fg(&theme, Role::StatusGitDirty), rgb(0xff, 0xb8, 0x6c));
        assert_eq!(
            theme.style(Role::MenuItemSelected).bg,
            Some(rgb(0x44, 0x47, 0x5a))
        );
        assert_readable("omarchy-dark", &theme);
    }

    #[test]
    fn omarchy_low_contrast_light_palette_is_lifted_to_the_floor() {
        let raw_muted = contrast_ratio(rgb(0xbc, 0xc0, 0xcc), rgb(0xef, 0xf1, 0xf5)).expect("rgb");
        assert!(
            raw_muted < 1.9,
            "fixture should be unreadable: {raw_muted:.2}"
        );

        let theme = parse_omarchy_toml(OMARCHY_LATTE).expect("valid Omarchy palette");
        assert!(theme.is_light());
        assert_ne!(fg(&theme, Role::MenuDescription), rgb(0xbc, 0xc0, 0xcc));
        assert_readable("omarchy-latte", &theme);
    }

    #[test]
    fn omarchy_minimal_palette_falls_back_for_optional_keys() {
        let theme = parse_omarchy_toml(OMARCHY_MINIMAL).expect("valid minimal palette");
        assert_eq!(theme.style(Role::Default).bg, None);
        // orange falls back to yellow, accent to blue.
        assert_eq!(
            fg(&theme, Role::StatusGitDirty),
            fg(&theme, Role::SyntaxString)
        );
        assert_eq!(fg(&theme, Role::PromptSymbol), fg(&theme, Role::SyntaxFlag));
        assert!(theme.style(Role::MenuItemSelected).bg.is_some());
        assert_readable("omarchy-minimal", &theme);
    }

    #[test]
    fn omarchy_hue_may_come_from_its_bright_variant() {
        let source = OMARCHY_MINIMAL.replace("red = \"#f7768e\"", "bright_red = \"#ff0000\"");
        let theme = parse_omarchy_toml(&source).expect("bright fallback");
        assert_eq!(fg(&theme, Role::SyntaxOperator), rgb(0xff, 0, 0));
    }

    #[test]
    fn omarchy_mode_decides_light_when_background_is_missing() {
        let source = OMARCHY_LATTE.replace("background = \"#eff1f5\"", "");
        let theme = parse_omarchy_toml(&source).expect("mode fallback");
        assert!(theme.is_light());
    }

    #[test]
    fn omarchy_rejects_missing_required_and_invalid_colors() {
        let missing = OMARCHY_MINIMAL.replace("green = \"#9ece6a\"", "");
        assert_eq!(
            parse_omarchy_toml(&missing),
            Err(ThemeError::MissingColor {
                key: "green".to_owned()
            })
        );
        let invalid = OMARCHY_MINIMAL.replace("#7aa2f7", "rgba(1,2,3)");
        assert!(matches!(
            parse_omarchy_toml(&invalid),
            Err(ThemeError::InvalidColor { ref key, .. }) if key == "blue"
        ));
        assert!(matches!(
            parse_omarchy_toml("background = "),
            Err(ThemeError::Syntax { .. })
        ));
    }

    #[test]
    fn omarchy_state_dirs_prefer_xdg_then_home() {
        let dirs = omarchy_state_dirs(Some("/xdg/state".as_ref()), Some("/home/u".as_ref()));
        assert_eq!(
            dirs,
            vec![
                std::path::PathBuf::from("/xdg/state/omarchy"),
                std::path::PathBuf::from("/home/u/.local/state/omarchy"),
            ]
        );
        let dirs = omarchy_state_dirs(Some("relative".as_ref()), Some("/home/u".as_ref()));
        assert_eq!(dirs.len(), 1);
        assert_eq!(
            omarchy_state_dirs(None, None),
            Vec::<std::path::PathBuf>::new()
        );
    }

    #[test]
    fn theme_entries_list_auto_then_omarchy_then_presets() {
        let without = Theme::available_theme_entries(false);
        assert_eq!(without.len(), 18);
        assert_eq!(without.first().map(|(name, _)| name.as_str()), Some("auto"));
        assert!(without.iter().all(|(name, _)| name != "omarchy"));

        let with = Theme::available_theme_entries(true);
        assert_eq!(with.len(), 19);
        assert_eq!(with.get(1).map(|(name, _)| name.as_str()), Some("omarchy"));
        assert!(with.iter().all(|(_, subtitle)| !subtitle.is_empty()));
    }

    #[test]
    fn resolve_auto_never_fails_and_no_color_still_wins() {
        assert!(Theme::try_resolve(Some("auto"), false).is_ok());
        assert_eq!(Theme::resolve(Some("auto"), true), Theme::no_color());
        assert_eq!(Theme::resolve(Some("omarchy"), true), Theme::no_color());
        assert_eq!(Theme::preset("ansi"), Some(Theme::default_ansi()));
    }

    #[test]
    fn downgrade_256_maps_truecolor_to_indexed_colors() {
        let theme = Theme::preset("tokyo-night")
            .expect("preset")
            .downgrade_256();
        assert!(theme.is_ansi256());
        for role in all_roles() {
            let style = theme.style(role);
            for color in [style.fg, style.bg].into_iter().flatten() {
                assert!(
                    matches!(color, Color::Indexed(_)),
                    "{role:?} kept {color:?}"
                );
            }
        }
        let ansi = Theme::default_ansi().downgrade_256();
        for role in all_roles() {
            for color in [ansi.style(role).fg, ansi.style(role).bg]
                .into_iter()
                .flatten()
            {
                assert!(is_ansi16(color), "{role:?} became {color:?}");
            }
        }
        assert_eq!(
            downgrade_to_ansi256(rgb(0x80, 0x80, 0x80)),
            Color::Indexed(244)
        );
    }

    #[test]
    fn downgrade_256_also_maps_toml_overrides() {
        let theme = Theme::from_toml(r##"status_cwd = "#123456""##)
            .expect("valid")
            .downgrade_256();
        assert!(matches!(
            theme.style(Role::StatusCwd).fg,
            Some(Color::Indexed(_))
        ));
    }

    #[test]
    fn plain_theme_list_prints_one_name_per_line() {
        let text = format_theme_list(false, false, Some("nord"));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.first(), Some(&"auto"));
        assert_eq!(lines.len(), 18);
        for name in Theme::available_presets() {
            assert!(lines.contains(name), "missing {name}");
        }
        assert!(!text.contains('\x1b'));
        assert!(!text.contains("omarchy"));
        assert!(format_theme_list(false, true, None).contains("omarchy\n"));
    }

    #[test]
    fn tty_theme_list_renders_swatches_sample_tags_and_active_marker() {
        let text = format_theme_list(true, false, Some("catppuccin-latte"));
        assert!(text.contains("\x1b[38;2;"), "truecolor swatches");
        assert!(text.contains("██"));
        assert!(!text.contains("\x1b[48"), "never paints backgrounds");
        assert!(!text.contains(";48;"), "never paints backgrounds");
        let active: Vec<&str> = text.lines().filter(|line| line.contains('●')).collect();
        assert_eq!(active.len(), 1);
        assert!(active.iter().all(|line| line.contains("catppuccin-latte")));
        for name in Theme::available_presets() {
            let row = text
                .lines()
                .find(|line| line.contains(&format!("{name} ")))
                .unwrap_or_else(|| panic!("missing row for {name}"));
            assert!(row.contains("commit") && row.contains("v0.2"), "{row}");
        }
        assert!(text.contains("light"));
        assert!(text.contains("dark"));
    }

    #[test]
    fn prompt_glyphs_are_two_cells_and_every_other_glyph_one_cell() {
        for mode in [IconMode::Unicode, IconMode::NerdFont, IconMode::Ascii] {
            for glyph in Glyph::ALL {
                let text = mode.glyph(glyph);
                assert_eq!(
                    text.width(),
                    usize::from(glyph.cells()),
                    "{mode:?} {glyph:?} {text:?}"
                );
                for ch in text.chars() {
                    let code = u32::from(ch);
                    assert!(
                        !(0x1F000..0x1FB00).contains(&code) && ch != '\u{FE0F}',
                        "{mode:?} {glyph:?} uses emoji {ch:?}"
                    );
                }
            }
            assert_eq!(mode.glyph(Glyph::Prompt).width(), 2);
        }
        for glyph in Glyph::ALL {
            assert!(IconMode::Ascii.glyph(glyph).is_ascii(), "{glyph:?}");
        }
        assert_eq!(IconMode::Unicode.glyph(Glyph::Prompt), "❯ ");
        assert_eq!(IconMode::Unicode.glyph(Glyph::SelectionBar), "▎");
        assert_eq!(IconMode::Unicode.glyph(Glyph::Package), "◆");
        assert_eq!(IconMode::NerdFont.glyph(Glyph::Package), "\u{f03d7}");
        assert_eq!(IconMode::Ascii.glyph(Glyph::Package), "P");
    }

    #[test]
    fn theme_carries_its_icon_mode() {
        let theme = Theme::default_ansi();
        assert_eq!(theme.icon_mode(), IconMode::Unicode);
        assert_eq!(theme.glyph(Glyph::Prompt), "❯ ");
        let nerd = theme.with_icon_mode(IconMode::NerdFont);
        assert_eq!(nerd.icon_mode(), IconMode::NerdFont);
        assert_eq!(nerd.glyph(Glyph::GitBranch), "\u{e0a0}");
        assert_eq!(
            Theme::no_color()
                .with_icon_mode(IconMode::Ascii)
                .glyph(Glyph::Prompt),
            "> "
        );
    }

    #[test]
    fn sample_view_shows_status_editor_and_completion_drawer() {
        let size = Size::new(80, 24);
        let view = sample_view(size);
        assert_eq!(view.mode, Mode::Prompt);
        assert_eq!(view.size, size);
        assert_eq!(view.status.cwd, "~/projects/zdeck");
        assert_eq!(view.status.duration_label.as_deref(), Some("1.4s"));
        assert!(view.status.git.as_ref().is_some_and(|git| !git.is_clean()));
        assert!(view.editor.ghost_suffix.is_some());
        let DrawerView::Completion { menu, info } = &view.drawer else {
            panic!("sample drawer is a completion menu");
        };
        assert!(info.is_some());
        assert_eq!(menu.rows.iter().filter(|row| row.selected).count(), 1);
        assert!(menu.rows.iter().all(|row| !row.match_indices.is_empty()));
        assert!(view.desired_height > 3);
        assert!(view.desired_height < size.rows);
        assert!(sample_view(Size::new(40, 4)).desired_height <= 3);
    }

    fn open_sample(presenter: &mut Presenter, parser: &mut vt100::Parser) {
        let view = sample_view(Size::new(80, 24));
        let mut out = Vec::new();
        presenter
            .apply(
                &PresentOp::Open {
                    height: view.desired_height,
                    anchor: Some(CursorPos { row: 0, col: 0 }),
                },
                &view,
                &mut out,
            )
            .expect("open");
        parser.process(&out);
    }

    #[test]
    fn sample_view_renders_through_the_presenter() {
        let mut parser = vt100::Parser::new(24, 80, 0);
        let mut presenter = Presenter::new(Theme::default_ansi(), Size::new(80, 24));
        open_sample(&mut presenter, &mut parser);
        let screen = parser.screen().contents();
        for needle in ["~/projects/zdeck", "commit", "--signoff", "--squash"] {
            assert!(screen.contains(needle), "missing {needle}:\n{screen}");
        }
    }

    #[test]
    fn set_theme_repaints_the_open_viewport_with_the_new_palette() {
        let size = Size::new(80, 24);
        let view = sample_view(size);
        let mut parser = vt100::Parser::new(24, 80, 0);
        let mut presenter = Presenter::new(Theme::default_ansi(), size);
        open_sample(&mut presenter, &mut parser);

        let tokyo = Theme::preset("tokyo-night").expect("preset");
        presenter.set_theme(tokyo.clone());
        assert_eq!(presenter.theme(), &tokyo);
        let mut out = Vec::new();
        presenter
            .apply(&PresentOp::Draw, &view, &mut out)
            .expect("draw");
        parser.process(&out);
        assert!(
            String::from_utf8_lossy(&out).contains("38;2;"),
            "redraw uses truecolor"
        );
        // Status row: the cwd now carries the preset's cyan.
        let cell = parser.screen().cell(0, 0).expect("cell");
        assert!(matches!(cell.fgcolor(), vt100::Color::Rgb(..)), "{cell:?}");

        // Re-setting the same theme keeps the diff cache, so a redraw is a no-op diff.
        presenter.set_theme(tokyo);
        let mut again = Vec::new();
        presenter
            .apply(&PresentOp::Draw, &view, &mut again)
            .expect("draw");
        assert!(again.len() < out.len());
    }

    #[test]
    fn set_theme_with_closed_viewport_writes_nothing_on_draw() {
        let size = Size::new(80, 24);
        let view = sample_view(size);
        let mut presenter = Presenter::new(Theme::default_ansi(), size);
        presenter.set_theme(Theme::preset("nord").expect("preset"));
        let mut out = Vec::new();
        presenter
            .apply(&PresentOp::Draw, &view, &mut out)
            .expect("draw");
        assert_eq!(out, Vec::<u8>::new());
    }
}
