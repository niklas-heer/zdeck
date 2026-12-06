//! Tests for semantic themes: every role, `NO_COLOR`, presets, and the TOML loader.

use ratatui::style::{Color, Modifier, Style};
use zdeck_core::Role;
use zdeck_tui::theme::{Theme, ThemeError};

/// Every role with its TOML key. `role_index` has no wildcard arm, so adding a
/// `Role` variant fails to compile until this file lists it.
const ROLE_NAMES: [(Role, &str); 41] = [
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
fn role_list_covers_all_41_variants_once() {
    let mut indices: Vec<usize> = all_roles().map(role_index).collect();
    indices.sort_unstable();
    assert_eq!(indices, (0..41).collect::<Vec<_>>());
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
