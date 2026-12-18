//! Tests for the TOML config loader and `zdeck doctor` diagnostics.
//!
//! `zdeck-cli` is a binary crate, so the modules under test are compiled
//! into this test crate directly from their source files.

#![allow(clippy::expect_used)]

// The test crate uses only part of each module; the rest is exercised by the binary.
#[allow(dead_code)]
#[path = "../src/config.rs"]
mod config;

#[allow(dead_code)]
#[path = "../src/doctor.rs"]
mod doctor;

#[allow(dead_code)]
#[path = "../src/daily.rs"]
mod daily;

#[allow(dead_code)]
#[path = "../src/editor.rs"]
mod editor;

#[allow(dead_code)]
#[path = "../src/report.rs"]
mod report;

#[allow(dead_code)]
#[path = "../src/shell.rs"]
mod shell;

#[allow(dead_code)]
#[path = "../src/terminal.rs"]
mod terminal;

use std::path::{Path, PathBuf};

use config::{
    CobraSetting, ConfigError, FileConfig, ThemeEnv, UpKeySetting, build_theme, icon_mode_for,
    path_from_env, truecolor_from, utf8_locale,
};
use doctor::{
    Check, DoctorReport, RecommendationInput, ShellProbe, Status, active_shell_check,
    alternate_shell_check, bash_features_check, bash_summary, bashrc_loads_blesh, blesh_check,
    desktop_check, editor_check, fonts_check, homebrew_hint, icons_check, newer_bash_hint,
    recommendations_check, runtime_dir_check_for, shell_setting_check, source_label,
    starship_check, terminal_check,
};
use editor::{EditorNote, EditorResolution, EditorSkipReason, EditorSource, ResolvedEditor};
use std::ffi::{OsStr, OsString};
use std::process::{Command, Output};
use terminal::{
    DesktopEnv, FontProbe, IconReason, IconResolution, Multiplexer, TerminalCapabilities,
    TerminalEnv, resolve_icons,
};
use zdeck_core::{DeckConfig, Micros, UpKeyMode};
use zdeck_providers::cobra::CobraMode;
use zdeck_shell::{BashCapabilities, BashVersion, ResolvedShell, ShellKind, ShellSource};
use zdeck_tui::Theme;
use zdeck_tui::icons::IconMode;

const FULL_CONFIG: &str = r#"
theme = "tokyo-night"
show_info_panel = false
max_menu_rows = 12
max_editor_lines = 6
duration_threshold_ms = 750
boot_timeout_ms = 2500
completion_debounce_ms = 90
cursor_query_timeout_ms = 1200
"#;

#[test]
fn full_config_parses_every_field() {
    let config = FileConfig::from_toml(FULL_CONFIG).expect("valid config");
    assert_eq!(config.theme.as_deref(), Some("tokyo-night"));
    assert_eq!(config.show_info_panel, Some(false));
    assert_eq!(config.max_menu_rows, Some(12));
    assert_eq!(config.max_editor_lines, Some(6));
    assert_eq!(config.duration_threshold_ms, Some(750));
    assert_eq!(config.boot_timeout_ms, Some(2500));
    assert_eq!(config.completion_debounce_ms, Some(90));
    assert_eq!(config.cursor_query_timeout_ms, Some(1200));
}

#[test]
fn empty_config_leaves_every_field_unset() {
    let config = FileConfig::from_toml("").expect("empty config is valid");
    assert_eq!(config, FileConfig::default());
    assert!(config.theme.is_none());
    assert!(config.max_menu_rows.is_none());
}

#[test]
fn numeric_fields_clamp_to_their_bounds() {
    let low = FileConfig::from_toml(
        "max_menu_rows = 0\nmax_editor_lines = 0\nboot_timeout_ms = 1\ncompletion_debounce_ms = 0",
    )
    .expect("valid config");
    assert_eq!(low.max_menu_rows, Some(1));
    assert_eq!(low.max_editor_lines, Some(1));
    assert_eq!(low.boot_timeout_ms, Some(500));
    assert_eq!(low.completion_debounce_ms, Some(0));

    let high = FileConfig::from_toml(
        "max_menu_rows = 500\nmax_editor_lines = 100\nboot_timeout_ms = 99999\ncompletion_debounce_ms = 5000",
    )
    .expect("valid config");
    assert_eq!(high.max_menu_rows, Some(30));
    assert_eq!(high.max_editor_lines, Some(24));
    assert_eq!(high.boot_timeout_ms, Some(30_000));
    assert_eq!(high.completion_debounce_ms, Some(1_000));
}

#[test]
fn cursor_query_timeout_clamps_to_its_bounds() {
    let parse = |ms: u64| {
        FileConfig::from_toml(&format!("cursor_query_timeout_ms = {ms}"))
            .expect("valid config")
            .cursor_query_timeout_ms
    };
    assert_eq!(parse(0), Some(100));
    assert_eq!(parse(99), Some(100));
    assert_eq!(parse(100), Some(100));
    assert_eq!(parse(800), Some(800));
    assert_eq!(parse(5_000), Some(5_000));
    assert_eq!(parse(60_000), Some(5_000));
}

#[test]
fn cursor_query_timeout_rejects_wrong_type() {
    let err = FileConfig::from_toml("cursor_query_timeout_ms = \"fast\"").expect_err("wrong type");
    assert!(matches!(err, ConfigError::Syntax { .. }));
}

#[test]
fn cursor_query_timeout_left_out_keeps_default() {
    let mut deck = DeckConfig::default();
    FileConfig::from_toml("boot_timeout_ms = 1000")
        .expect("valid config")
        .apply_to(&mut deck);
    assert_eq!(
        deck.cursor_query_timeout,
        DeckConfig::default().cursor_query_timeout
    );
}

#[test]
fn invalid_toml_returns_syntax_error() {
    let err = FileConfig::from_toml("theme = ").expect_err("unterminated value");
    assert!(matches!(err, ConfigError::Syntax { .. }));
    assert!(err.to_string().starts_with("invalid config TOML"));
}

#[test]
fn wrong_field_type_returns_syntax_error() {
    let err = FileConfig::from_toml("show_info_panel = \"yes\"").expect_err("wrong type");
    assert!(matches!(err, ConfigError::Syntax { .. }));
}

#[test]
fn apply_to_overrides_deck_config() {
    let config = FileConfig::from_toml(FULL_CONFIG).expect("valid config");
    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);

    assert!(!deck.show_info_panel);
    assert_eq!(deck.max_menu_rows, 12);
    assert_eq!(deck.max_editor_lines, 6);
    assert_eq!(deck.duration_threshold_ms, 750);
    assert_eq!(deck.boot_timeout, Micros::from_millis(2500));
    assert_eq!(deck.completion_debounce, Micros::from_millis(90));
    assert_eq!(deck.cursor_query_timeout, Micros::from_millis(1200));
}

#[test]
fn apply_to_with_empty_config_keeps_defaults() {
    let mut deck = DeckConfig::default();
    FileConfig::default().apply_to(&mut deck);
    assert_eq!(deck, DeckConfig::default());
}

#[test]
fn apply_to_clamps_values_built_in_code() {
    let config = FileConfig {
        max_menu_rows: Some(0),
        max_editor_lines: Some(99),
        boot_timeout_ms: Some(10),
        completion_debounce_ms: Some(10_000),
        cursor_query_timeout_ms: Some(1),
        ..FileConfig::default()
    };
    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);
    assert_eq!(deck.cursor_query_timeout, Micros::from_millis(100));
    let mut high = DeckConfig::default();
    FileConfig {
        cursor_query_timeout_ms: Some(u64::MAX),
        ..FileConfig::default()
    }
    .apply_to(&mut high);
    assert_eq!(high.cursor_query_timeout, Micros::from_millis(5_000));
    assert_eq!(deck.max_menu_rows, 1);
    assert_eq!(deck.max_editor_lines, 24);
    assert_eq!(deck.boot_timeout, Micros::from_millis(500));
    assert_eq!(deck.completion_debounce, Micros::from_millis(1_000));
}

#[test]
fn default_path_prefers_xdg_then_home() {
    assert_eq!(
        path_from_env(
            Some(OsString::from("/xdg")),
            Some(OsString::from("/home/u"))
        ),
        Some(PathBuf::from("/xdg/zdeck/config.toml"))
    );
    assert_eq!(
        path_from_env(Some(OsString::new()), Some(OsString::from("/home/u"))),
        Some(PathBuf::from("/home/u/.config/zdeck/config.toml"))
    );
    assert_eq!(path_from_env(None, None), None);
}

#[test]
fn missing_file_loads_defaults_without_warning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, warning) = FileConfig::load_from(&dir.path().join("config.toml"));
    assert_eq!(config, FileConfig::default());
    assert!(warning.is_none());
}

#[test]
fn valid_file_loads_and_broken_file_warns() {
    let dir = tempfile::tempdir().expect("tempdir");

    let good = dir.path().join("good.toml");
    std::fs::write(&good, FULL_CONFIG).expect("write good config");
    let (config, warning) = FileConfig::load_from(&good);
    assert_eq!(config.max_menu_rows, Some(12));
    assert!(warning.is_none());

    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "theme = [").expect("write bad config");
    let (config, warning) = FileConfig::load_from(&bad);
    assert_eq!(config, FileConfig::default());
    let warning = warning.expect("parse warning");
    assert!(warning.contains(&bad.display().to_string()));
    assert!(warning.contains("invalid config TOML"));
}

const TRUECOLOR: ThemeEnv = ThemeEnv {
    no_color: false,
    truecolor: true,
    icons: IconMode::Unicode,
};

#[test]
fn theme_resolution_falls_back_for_unknown_file() {
    let config = FileConfig {
        theme: Some("/definitely/not/a/theme.toml".to_owned()),
        ..FileConfig::default()
    };
    if !config::no_color_requested() {
        assert!(config.try_resolve_theme().is_err());
    }
    assert_eq!(config.session_theme(TRUECOLOR), Theme::default_ansi());
}

#[test]
fn v0_2_defaults_apply_when_settings_are_left_out() {
    let config = FileConfig::from_toml("").expect("empty config");
    assert_eq!(config.theme_spec(), "auto");
    assert_eq!(config.up_key_setting(), UpKeySetting::Search);
    assert!(!config.nerd_font_icons());
    assert_eq!(config.cobra_setting(), CobraSetting::Explicit);
    assert_eq!(config.cobra_mode(), CobraMode::Explicit);
    assert!(config.abbr.is_empty());

    let deck = config.to_deck_config(false);
    assert_eq!(deck.up_key_mode, UpKeyMode::Search);
    assert_eq!(deck.active_theme, "auto");
    let names: Vec<&str> = deck
        .available_themes
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(names.first(), Some(&"auto"));
    assert!(!names.contains(&"omarchy"));
    assert!(names.contains(&"tokyo-night"));
    assert!(
        config
            .to_deck_config(true)
            .available_themes
            .iter()
            .any(|(name, _)| name == "omarchy")
    );
}

#[test]
fn v0_2_settings_parse_and_reach_the_deck_config() {
    let config = FileConfig::from_toml(
        r#"
theme = "omarchy"
up_key_mode = "cycle"
icons = true
cobra_complete = "off"
max_menu_rows = 10

[abbr]
gs = "git status -sb"
gp = "git push"
"bad name" = "dropped"
empty = ""
"#,
    )
    .expect("valid config");
    assert_eq!(config.theme_spec(), "omarchy");
    assert_eq!(config.up_key_mode, Some(UpKeySetting::Cycle));
    assert!(config.nerd_font_icons());
    assert_eq!(config.cobra_mode(), CobraMode::Off);
    assert_eq!(config.abbr.len(), 2, "invalid entries are dropped");

    let deck = config.to_deck_config(true);
    assert_eq!(deck.up_key_mode, UpKeyMode::Cycle);
    assert_eq!(deck.max_menu_rows, 10);
    assert_eq!(deck.active_theme, "omarchy");
    assert_eq!(
        deck.abbrs.get("gs").map(String::as_str),
        Some("git status -sb")
    );
}

#[test]
fn cobra_allowlist_selects_allowlist_mode_unless_overridden() {
    let parse = |source: &str| FileConfig::from_toml(source).expect("valid config");
    let listed = parse("cobra_allowlist = [\"kubectl\", \"gh\"]");
    assert_eq!(
        listed.cobra_mode(),
        CobraMode::Allowlist(vec!["kubectl".to_owned(), "gh".to_owned()])
    );
    let explicit = parse("cobra_complete = \"explicit\"\ncobra_allowlist = [\"gh\"]");
    assert_eq!(explicit.cobra_mode(), CobraMode::Explicit);
    let empty = parse("cobra_complete = \"allowlist\"");
    assert_eq!(empty.cobra_mode(), CobraMode::Allowlist(Vec::new()));
    assert!(FileConfig::from_toml("cobra_complete = \"sometimes\"").is_err());
    assert!(FileConfig::from_toml("up_key_mode = \"sideways\"").is_err());
}

#[test]
fn v0_1_configs_keep_loading_unchanged() {
    let config = FileConfig::from_toml(FULL_CONFIG).expect("v0.1 config");
    assert_eq!(config.theme_spec(), "tokyo-night");
    assert!(config.up_key_mode.is_none());
    assert!(config.abbr.is_empty());
    // Unknown keys from newer or older versions are ignored, not errors.
    assert!(FileConfig::from_toml("someday = true\n[plugins]\nx = 1\n").is_ok());
}

#[test]
fn environment_detection_is_pure_and_conservative() {
    assert!(truecolor_from(Some(OsStr::new("truecolor"))));
    assert!(truecolor_from(Some(OsStr::new("24BIT"))));
    assert!(!truecolor_from(Some(OsStr::new("256color"))));
    assert!(!truecolor_from(None));

    let utf8 = Some(OsStr::new("en_US.UTF-8"));
    let latin = Some(OsStr::new("de_DE.ISO-8859-1"));
    assert!(utf8_locale(None, None, utf8));
    assert!(!utf8_locale(latin, None, utf8), "LC_ALL wins");
    assert!(utf8_locale(
        Some(OsStr::new("")),
        Some(OsStr::new("C.utf8")),
        latin
    ));
    assert!(!utf8_locale(None, None, Some(OsStr::new("C"))));
    assert!(utf8_locale(None, None, None), "unset locale assumes UTF-8");

    assert_eq!(icon_mode_for(false, true), IconMode::Unicode);
    assert_eq!(icon_mode_for(true, true), IconMode::NerdFont);
    assert_eq!(icon_mode_for(true, false), IconMode::Ascii);
}

#[test]
fn session_themes_downgrade_without_truecolor() {
    let full = build_theme("tokyo-night", TRUECOLOR).expect("preset");
    assert!(!full.is_ansi256());
    let limited = ThemeEnv {
        truecolor: false,
        ..TRUECOLOR
    };
    let downgraded = build_theme("tokyo-night", limited).expect("preset");
    assert!(downgraded.is_ansi256());
    let mono = ThemeEnv {
        no_color: true,
        truecolor: false,
        icons: IconMode::NerdFont,
    };
    let theme = build_theme("tokyo-night", mono).expect("preset");
    assert!(theme.is_no_color());
    assert!(!theme.is_ansi256(), "NO_COLOR is never downgraded");
    assert_eq!(theme.icon_mode(), IconMode::NerdFont);
    assert_eq!(
        TRUECOLOR.with_nerd_font(true).icons,
        IconMode::NerdFont,
        "icons toggle live"
    );
    let ascii = ThemeEnv {
        icons: IconMode::Ascii,
        ..TRUECOLOR
    };
    assert_eq!(ascii.with_nerd_font(true).icons, IconMode::Ascii);
}

#[test]
fn doctor_reports_the_v0_2_settings() {
    let report = DoctorReport::collect(&ResolvedShell::default_zsh());
    for name in [
        "editor",
        "starship",
        "task-runners",
        "terminal",
        "fonts",
        "desktop",
        "theme",
        "shell",
        "up_key_mode",
        "icons",
        "cobra_complete",
        "command_discovery",
        "abbr",
        "config",
        "recommendations",
    ] {
        assert!(
            report.checks.iter().any(|check| check.name == name),
            "missing {name} check"
        );
    }
}

#[test]
fn command_discovery_is_on_by_default_and_can_be_turned_off() {
    assert!(FileConfig::default().command_discovery_enabled());
    let off = FileConfig::from_toml("command_discovery = false").expect("parse");
    assert_eq!(off.command_discovery, Some(false));
    assert!(!off.command_discovery_enabled());
    assert!(!off.to_deck_config(false).command_discovery);
    assert!(
        FileConfig::default()
            .to_deck_config(false)
            .command_discovery
    );
    assert!(FileConfig::from_toml("command_discovery = \"yes\"").is_err());
}

#[test]
fn doctor_reports_command_discovery_sandbox_and_cache() {
    use zdeck_providers::discovery::SandboxStatus;
    let cache = Path::new("/home/me/.cache/zdeck");
    let on = doctor::command_discovery_check(
        true,
        &SandboxStatus::Landlock { abi: 4 },
        true,
        Some(cache),
    );
    assert_eq!(on.status, Status::Ok);
    assert_eq!(
        on.detail,
        "on; sandbox Landlock ABI 4 + seccomp; cache /home/me/.cache/zdeck/help-v1"
    );
    let mac = doctor::command_discovery_check(true, &SandboxStatus::SandboxExec, true, None);
    assert_eq!(mac.status, Status::Ok);
    assert_eq!(mac.detail, "on; sandbox sandbox-exec; cache memory only");
    // A zdeck that others could replace never runs probes.
    let untrusted = doctor::command_discovery_check(true, &SandboxStatus::SandboxExec, false, None);
    assert_eq!(untrusted.status, Status::Warn);
    assert!(
        untrusted
            .detail
            .starts_with("on; sandbox sandbox-exec, but this zdeck executable")
            && untrusted.detail.contains("--help probes are refused"),
        "{}",
        untrusted.detail
    );
    // Landlock alone is not enough: without seccomp, sockets stay open.
    let unsandboxed = doctor::command_discovery_check(
        true,
        &SandboxStatus::Unavailable("Landlock ABI 4 without seccomp: EINVAL".to_owned()),
        true,
        Some(cache),
    );
    assert_eq!(unsandboxed.status, Status::Warn);
    assert_eq!(
        unsandboxed.detail,
        "on; sandbox unavailable (Landlock ABI 4 without seccomp: EINVAL), \
         so --help probes are refused; set command_discovery = false to hide this"
    );
    assert!(unsandboxed.detail.contains("command_discovery = false"));
    let off = doctor::command_discovery_check(
        false,
        &SandboxStatus::Unavailable("no Landlock".to_owned()),
        true,
        None,
    );
    assert_eq!(off.status, Status::Ok);
    assert!(off.detail.starts_with("off"), "{}", off.detail);
}

#[test]
fn collect_detects_local_zsh() {
    let report = DoctorReport::collect(&ResolvedShell::default_zsh());
    let zsh = report
        .checks
        .iter()
        .find(|check| check.name == "zsh")
        .expect("zsh check present");
    assert!(zsh.required);
    assert_eq!(zsh.status, Status::Ok, "zsh detail: {}", zsh.detail);
    assert!(zsh.detail.starts_with("zsh "), "{}", zsh.detail);
    assert!(zsh.detail.ends_with("[source: default]"), "{}", zsh.detail);
    let bash = report
        .checks
        .iter()
        .find(|check| check.name == "bash")
        .expect("optional bash check present");
    assert!(!bash.required, "bash is optional while zsh is active");
}

#[test]
fn collect_renders_without_panicking() {
    let report = DoctorReport::collect(&ResolvedShell::default_zsh());
    let text = report.render_text();
    assert!(text.starts_with("zdeck doctor"));
    assert!(text.contains("zsh"));
    assert!(text.contains("result: ok"));

    let json = report.render_json();
    assert!(json.starts_with("{\"healthy\":true,\"checks\":["));
    assert!(json.contains("\"name\":\"zsh\""));
}

#[test]
fn missing_zsh_makes_report_unhealthy() {
    let report = DoctorReport {
        checks: vec![Check {
            name: "zsh",
            status: Status::Missing,
            required: true,
            detail: "not found on PATH".to_owned(),
        }],
    };
    assert!(!report.is_healthy());
    assert!(report.render_text().contains("required dependency missing"));
    assert!(report.render_json().starts_with("{\"healthy\":false,"));
}

#[test]
fn missing_optional_tool_keeps_report_healthy() {
    let report = DoctorReport {
        checks: vec![Check {
            name: "atuin",
            status: Status::Missing,
            required: false,
            detail: "not found on PATH (optional)".to_owned(),
        }],
    };
    assert!(report.is_healthy());
}

#[test]
fn json_output_escapes_special_characters() {
    let report = DoctorReport {
        checks: vec![Check {
            name: "config",
            status: Status::Warn,
            required: false,
            detail: "a\"b\\c\nd\u{1}".to_owned(),
        }],
    };
    let json = report.render_json();
    assert!(json.contains(r#""detail":"a\"b\\c\nd\u0001""#), "{json}");
    assert!(json.contains(r#""status":"warn""#));
}

#[test]
fn status_labels_match_spec() {
    assert_eq!(Status::Ok.label(), "ok");
    assert_eq!(Status::Warn.label(), "warn");
    assert_eq!(Status::Missing.label(), "missing");
}

#[test]
fn config_path_is_absolute_when_derived() {
    if let Some(path) = FileConfig::default_path() {
        assert!(Path::new(&path).is_absolute());
    }
}

const fn caps(major: u32, minor: u32, patch: u32) -> BashCapabilities {
    BashCapabilities::for_version(BashVersion::new(major, minor, patch))
}

fn bash_shell(path: &str, source: ShellSource) -> ResolvedShell {
    ResolvedShell {
        kind: ShellKind::Bash,
        path: PathBuf::from(path),
        source,
    }
}

#[test]
fn bash_version_lines_parse_into_tiers() {
    let probe = ShellProbe::from_version_line(
        ShellKind::Bash,
        "GNU bash, version 5.3.20(1)-release (x86_64-pc-linux-gnu)",
    );
    assert_eq!(probe, ShellProbe::Bash(caps(5, 3, 20)));
    assert_eq!(
        bash_summary(&caps(5, 3, 20)),
        "GNU bash 5.3.20 (tier 4: full)"
    );
    assert_eq!(
        bash_summary(&caps(3, 2, 57)),
        "GNU bash 3.2.57 (tier 1: basic)"
    );
    assert_eq!(
        bash_summary(&caps(4, 4, 23)),
        "GNU bash 4.4.23 (tier 2: typeahead recovery)"
    );
    assert_eq!(
        ShellProbe::from_version_line(ShellKind::Zsh, "zsh 5.9 (x86_64-pc-linux-gnu)"),
        ShellProbe::Zsh("5.9".to_owned())
    );
    assert_eq!(
        ShellProbe::from_version_line(ShellKind::Bash, "not a version"),
        ShellProbe::Unrecognized("not a version".to_owned())
    );
}

#[test]
fn source_labels_name_every_origin() {
    assert_eq!(source_label(ShellSource::Flag), "flag");
    assert_eq!(source_label(ShellSource::Config), "config");
    assert_eq!(source_label(ShellSource::EnvShell), "$SHELL");
    assert_eq!(source_label(ShellSource::Path), "PATH");
    assert_eq!(source_label(ShellSource::Default), "default");
}

#[test]
fn bash_3_2_is_healthy_and_lists_what_it_lacks() {
    let shell = bash_shell("/bin/bash", ShellSource::EnvShell);
    let old = caps(3, 2, 57);
    let active = active_shell_check(&shell, &ShellProbe::Bash(old));
    assert_eq!(active.name, "bash");
    assert!(active.required);
    assert_eq!(active.status, Status::Ok);
    assert_eq!(
        active.detail,
        "GNU bash 3.2.57 (tier 1: basic) at /bin/bash [source: $SHELL]"
    );
    let features = bash_features_check(&old, None).expect("tier 1 lacks features");
    assert!(!features.required);
    assert_eq!(features.status, Status::Ok);
    assert_eq!(features.detail, old.missing_notes().join("; "));
    assert!(
        features.detail.contains("needs bash 4.3+"),
        "{}",
        features.detail
    );
    assert!(
        features.detail.contains("needs bash 5.1+"),
        "{}",
        features.detail
    );

    let report = DoctorReport {
        checks: vec![active, features],
    };
    assert!(report.is_healthy());
    let text = report.render_text();
    assert!(text.contains("GNU bash 3.2.57 (tier 1: basic)"), "{text}");
    assert!(text.contains("bash features"), "{text}");
    assert!(text.contains("result: ok"), "{text}");
    let json = report.render_json();
    assert!(json.starts_with("{\"healthy\":true,"), "{json}");
    assert!(
        json.contains(r#""name":"bash","status":"ok","required":true"#),
        "{json}"
    );
    assert!(json.contains("(tier 1: basic)"), "{json}");
    assert!(json.contains(r#""name":"bash features""#), "{json}");
    assert!(!json.contains('\n'), "single-line JSON");
}

#[test]
fn bash_5_3_is_full_tier_with_no_feature_notes() {
    let shell = bash_shell("/usr/bin/bash", ShellSource::Flag);
    let new = caps(5, 3, 20);
    let active = active_shell_check(&shell, &ShellProbe::Bash(new));
    assert_eq!(active.status, Status::Ok);
    assert_eq!(
        active.detail,
        "GNU bash 5.3.20 (tier 4: full) at /usr/bin/bash [source: flag]"
    );
    assert_eq!(bash_features_check(&new, None), None);
    let report = DoctorReport {
        checks: vec![active],
    };
    assert!(report.render_json().contains("(tier 4: full)"));
}

#[test]
fn bash_older_than_3_2_is_unhealthy() {
    let shell = bash_shell("/opt/old/bash", ShellSource::Config);
    let active = active_shell_check(&shell, &ShellProbe::Bash(caps(3, 1, 17)));
    assert_eq!(active.status, Status::Warn);
    assert!(
        active.detail.contains("needs bash 3.2+"),
        "{}",
        active.detail
    );
    let report = DoctorReport {
        checks: vec![active],
    };
    assert!(!report.is_healthy());
    assert!(report.render_text().contains("required dependency missing"));
}

#[test]
fn missing_selected_shell_is_unhealthy() {
    let shell = bash_shell("/nonexistent/bash", ShellSource::Flag);
    let active = active_shell_check(&shell, &ShellProbe::NotFound);
    assert_eq!(active.status, Status::Missing);
    assert!(active.required);
    assert!(
        active.detail.starts_with("/nonexistent/bash not found;"),
        "{}",
        active.detail
    );
    let zsh = active_shell_check(&ResolvedShell::default_zsh(), &ShellProbe::NotFound);
    assert!(
        zsh.detail.starts_with("zsh not found on PATH"),
        "{}",
        zsh.detail
    );
}

#[test]
fn zsh_active_reports_bash_as_optional_with_its_tier() {
    let zsh = active_shell_check(
        &ResolvedShell::default_zsh(),
        &ShellProbe::Zsh("5.9".to_owned()),
    );
    assert_eq!(zsh.status, Status::Ok);
    assert!(zsh.detail.starts_with("zsh 5.9 at "), "{}", zsh.detail);
    assert!(zsh.detail.ends_with("[source: default]"), "{}", zsh.detail);
    let bash = alternate_shell_check(ShellKind::Bash, &ShellProbe::Bash(caps(5, 2, 21)));
    assert!(!bash.required);
    assert_eq!(bash.status, Status::Ok);
    assert_eq!(
        bash.detail,
        "GNU bash 5.2.21 (tier 4: full) (optional; select with --shell bash)"
    );
    let missing = alternate_shell_check(ShellKind::Zsh, &ShellProbe::NotFound);
    assert_eq!(missing.status, Status::Missing);
    assert_eq!(missing.detail, "not found on PATH (optional)");
    let report = DoctorReport {
        checks: vec![zsh, bash, missing],
    };
    assert!(report.is_healthy(), "an absent alternate shell is fine");
}

#[test]
fn shell_setting_reports_config_and_active_shell() {
    let shell = bash_shell("bash", ShellSource::Config);
    let check = shell_setting_check(Some("bash"), &shell);
    assert_eq!(check.name, "shell");
    assert_eq!(check.status, Status::Ok);
    assert_eq!(check.detail, "\"bash\"; using bash [source: config]");
    let unset = shell_setting_check(None, &ResolvedShell::default_zsh());
    assert_eq!(unset.detail, "not set; using zsh [source: default]");
    let invalid = shell_setting_check(Some("/usr/bin/fish"), &ResolvedShell::default_zsh());
    assert_eq!(invalid.status, Status::Warn);
    assert!(invalid.detail.contains("is invalid"), "{}", invalid.detail);
}

#[test]
fn blesh_lines_are_detected_but_comments_are_not() {
    assert!(bashrc_loads_blesh(
        "[[ $- == *i* ]] && source ~/.local/share/blesh/ble.sh --noattach\n"
    ));
    assert!(bashrc_loads_blesh("  . \"$HOME/.blesh/out/ble.sh\""));
    assert!(!bashrc_loads_blesh(
        "# source ~/.local/share/blesh/ble.sh\n"
    ));
    assert!(!bashrc_loads_blesh("alias ll='ls -l'\n"));

    let home = tempfile::tempdir().expect("tempdir");
    assert_eq!(blesh_check(home.path()), None, "no .bashrc");
    std::fs::write(home.path().join(".bashrc"), "export EDITOR=vi\n").expect("bashrc");
    assert_eq!(blesh_check(home.path()), None);
    std::fs::write(
        home.path().join(".bashrc"),
        "source ~/.local/share/blesh/ble.sh\n",
    )
    .expect("bashrc");
    let check = blesh_check(home.path()).expect("ble.sh detected");
    assert_eq!(check.name, "ble.sh");
    assert_eq!(check.status, Status::Warn);
    assert!(!check.required);
    assert!(
        check.detail.contains("replaces Readline"),
        "{}",
        check.detail
    );
}

#[test]
fn newer_bash_hint_points_at_homebrew_bash() {
    let old = BashVersion::new(3, 2, 57);
    let brew = |path: &Path| path == Path::new("/opt/homebrew/bin/bash");
    let hint = newer_bash_hint(Path::new("/bin/bash"), old, brew).expect("hint");
    assert!(hint.contains("--shell /opt/homebrew/bin/bash"), "{hint}");
    assert_eq!(
        newer_bash_hint(Path::new("/bin/bash"), BashVersion::new(5, 2, 0), brew),
        None
    );
    assert_eq!(
        newer_bash_hint(Path::new("/bin/bash"), old, |_| false),
        None
    );
    let linuxbrew = "/home/linuxbrew/.linuxbrew/bin/bash";
    let from_linuxbrew = newer_bash_hint(Path::new("/bin/bash"), old, |path| {
        path == Path::new(linuxbrew)
    })
    .expect("hint");
    assert!(from_linuxbrew.contains(linuxbrew), "{from_linuxbrew}");
    let features = bash_features_check(&caps(3, 2, 57), Some(hint)).expect("notes");
    assert!(
        features
            .detail
            .ends_with("shell = \"/opt/homebrew/bin/bash\"")
    );
}

/// Runs the `zdeck` binary with an isolated `HOME` and config directory.
fn zdeck_doctor(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .arg("doctor")
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("SHELL")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run zdeck doctor")
}

#[test]
fn doctor_binary_fails_for_a_missing_custom_bash() {
    let home = tempfile::tempdir().expect("tempdir");
    let output = zdeck_doctor(home.path(), &["--shell", "/nonexistent/bash"]);
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("/nonexistent/bash not found"), "{text}");
    assert!(text.contains("required dependency missing"), "{text}");

    let output = zdeck_doctor(home.path(), &["--json", "--shell", "/nonexistent/bash"]);
    assert_eq!(output.status.code(), Some(1));
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(json.trim_end().starts_with("{\"healthy\":false,"), "{json}");
    assert_eq!(json.trim_end().lines().count(), 1, "{json}");
}

#[cfg(unix)]
#[test]
fn doctor_binary_reports_bash_tier_and_blesh() {
    let home = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        home.path().join(".bashrc"),
        "source ~/.local/share/blesh/ble.sh\n",
    )
    .expect("bashrc");
    let probe = ShellProbe::run(ShellKind::Bash, Path::new("bash"));
    let ShellProbe::Bash(local) = probe else {
        eprintln!("skipping: no bash on PATH ({probe:?})");
        return;
    };
    let output = zdeck_doctor(home.path(), &["--shell", "bash"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains(&bash_summary(&local)), "{text}");
    assert!(text.contains("[source: flag]"), "{text}");
    assert!(text.contains("ble.sh"), "{text}");
    assert!(text.contains("replaces Readline"), "{text}");

    let output = zdeck_doctor(home.path(), &["--shell", "bash", "--json"]);
    assert_eq!(output.status.code(), Some(0));
    let json = String::from_utf8_lossy(&output.stdout);
    let json = json.trim_end();
    assert!(json.starts_with("{\"healthy\":true,\"checks\":["), "{json}");
    assert!(json.ends_with("]}"), "{json}");
    assert!(
        json.contains(r#""name":"bash","status":"ok","required":true"#),
        "{json}"
    );
    assert!(
        json.contains(r#""name":"ble.sh","status":"warn""#),
        "{json}"
    );
    assert!(
        json.contains(&format!("(tier {}:", local.tier.number())),
        "{json}"
    );
}

#[test]
fn doctor_binary_follows_the_config_shell() {
    let home = tempfile::tempdir().expect("tempdir");
    let config_dir = home.path().join("config").join("zdeck");
    std::fs::create_dir_all(&config_dir).expect("config dir");
    std::fs::write(config_dir.join("config.toml"), "shell = \"bash\"\n").expect("config");
    let output = zdeck_doctor(home.path(), &["--json"]);
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(json.contains(r#""name":"bash","status":"#), "{json}");
    assert!(json.contains("[source: config]"), "{json}");
    assert!(json.contains(r#""name":"shell","status":"ok""#), "{json}");
}

#[test]
fn doctor_checks_the_config_file_it_is_given() {
    let home = tempfile::tempdir().expect("tempdir");
    let default_dir = home.path().join("config").join("zdeck");
    std::fs::create_dir_all(&default_dir).expect("config dir");
    std::fs::write(default_dir.join("config.toml"), "shell = \"zsh\"\n").expect("config");
    let custom = home.path().join("custom.toml");
    std::fs::write(&custom, "shell = \"bash\"\n").expect("config");
    let path = custom.to_str().expect("UTF-8 path");
    for args in [
        &["--json", "--config", path][..],
        &["--json", &format!("--config={path}")],
    ] {
        let output = zdeck_doctor(home.path(), args);
        let json = String::from_utf8_lossy(&output.stdout);
        assert!(json.contains("custom.toml"), "{json}");
        assert!(json.contains(r#""name":"bash","status":"#), "{json}");
        assert!(json.contains("[source: config]"), "{json}");
    }

    std::fs::write(&custom, "shell = [\n").expect("config");
    let output = zdeck_doctor(home.path(), &["--config", path]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.lines()
            .any(|line| line.contains("warn") && line.contains("custom.toml")),
        "{text}"
    );
    let output = zdeck_doctor(home.path(), &["--config"]);
    assert_eq!(output.status.code(), Some(2));
}

/// Writes an executable shell script.
#[cfg(unix)]
fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
}

#[cfg(unix)]
#[test]
fn doctor_stops_waiting_for_a_tool_that_hangs() {
    let home = tempfile::tempdir().expect("tempdir");
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    write_script(&bin.join("carapace"), "exec sleep 60");
    let started = std::time::Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(["doctor", "--shell", "/bin/bash"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run zdeck doctor");
    let elapsed = started.elapsed();
    let text = String::from_utf8_lossy(&output.stdout);
    let row = text
        .lines()
        .find(|line| line.contains("carapace"))
        .expect("carapace row");
    assert!(row.contains("gave no answer within 2 s"), "{row}");
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "{elapsed:?}: {text}"
    );
}

#[cfg(unix)]
#[test]
fn a_tool_outside_path_gets_a_homebrew_hint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    write_script(&bin.join("atuin"), "echo atuin 18.0.0");
    std::fs::write(bin.join("zoxide"), "not executable").expect("file");
    let missing = |name| Check {
        name,
        status: Status::Missing,
        detail: "not found on PATH".to_owned(),
        required: false,
    };
    let dirs = [dir.path().join("nowhere"), bin.clone()];
    let hinted = homebrew_hint(missing("atuin"), &dirs);
    assert_eq!(hinted.status, Status::Warn);
    assert!(!hinted.required);
    assert!(
        hinted
            .detail
            .contains(&bin.join("atuin").display().to_string()),
        "{}",
        hinted.detail
    );
    assert!(hinted.detail.contains("brew shellenv"), "{}", hinted.detail);
    for name in ["zoxide", "starship"] {
        assert_eq!(homebrew_hint(missing(name), &dirs), missing(name));
    }
}

#[cfg(unix)]
#[test]
fn doctor_uses_homebrew_prefix_to_find_tools_outside_path() {
    let home = tempfile::tempdir().expect("tempdir");
    let prefix = home.path().join("brew");
    std::fs::create_dir_all(prefix.join("bin")).expect("bin");
    for name in ["carapace", "atuin", "zoxide", "starship"] {
        write_script(&prefix.join("bin").join(name), "echo 1.0.0");
    }
    // A PATH with one shell and nothing else.
    let shells = home.path().join("shells");
    std::fs::create_dir(&shells).expect("shells");
    std::os::unix::fs::symlink("/bin/sh", shells.join("sh")).expect("symlink");
    let output = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(["doctor", "--shell", "/bin/bash"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("PATH", &shells)
        .env("HOMEBREW_PREFIX", &prefix)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run zdeck doctor");
    let text = String::from_utf8_lossy(&output.stdout);
    for name in ["carapace", "atuin", "zoxide", "starship"] {
        let path = prefix.join("bin").join(name).display().to_string();
        assert!(
            text.lines()
                .any(|line| line.contains(&path) && line.contains("brew shellenv")),
            "{name}: {text}"
        );
    }
}

#[cfg(unix)]
#[test]
fn runtime_dir_must_be_writable_and_is_optional_on_macos() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("tempdir");
    let check = runtime_dir_check_for(Some(dir.path()), false);
    assert_eq!(check.status, Status::Ok);

    let unset = runtime_dir_check_for(None, true);
    assert_eq!(unset.status, Status::Ok);
    assert_eq!(unset.detail, "not set (using temporary directory)");
    assert_eq!(runtime_dir_check_for(None, false).status, Status::Missing);

    let relative = runtime_dir_check_for(Some(Path::new("run")), true);
    assert_eq!(relative.status, Status::Warn);
    let gone = runtime_dir_check_for(Some(&dir.path().join("gone")), true);
    assert_eq!(gone.status, Status::Warn);

    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).expect("dir");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).expect("mode");
    if std::fs::write(locked.join("probe"), "").is_ok() {
        eprintln!("skipping: permissions do not apply to this user");
        return;
    }
    let check = runtime_dir_check_for(Some(&locked), false);
    assert_eq!(check.status, Status::Warn);
    assert!(
        check.detail.contains("temporary directory"),
        "{}",
        check.detail
    );
}

/// Finds `name` in the inherited `PATH`, as the real shell to link to.
fn find_on_inherited_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

#[cfg(unix)]
#[test]
fn plain_doctor_finds_bash_when_it_is_the_only_shell() {
    let Some(real_bash) = find_on_inherited_path("bash") else {
        eprintln!("skipping: no bash on PATH");
        return;
    };
    let home = tempfile::tempdir().expect("tempdir");
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    std::os::unix::fs::symlink(&real_bash, bin.join("bash")).expect("symlink");
    let bash = bin.join("bash");
    // No `$SHELL`, a relative `$SHELL`, and a `$SHELL` naming a missing Zsh
    // all fall through to the only shell on `PATH`.
    for env_shell in [None, Some("bash"), Some("/nonexistent/zsh")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_zdeck"));
        cmd.args(["doctor", "--json"])
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("PATH", &bin)
            .env_remove("SHELL")
            .stdin(std::process::Stdio::null());
        if let Some(value) = env_shell {
            cmd.env("SHELL", value);
        }
        let output = cmd.output().expect("run zdeck doctor");
        let json = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(0), "SHELL={env_shell:?}: {json}");
        assert!(
            json.contains(r#""name":"bash","status":"ok","required":true"#),
            "{json}"
        );
        assert!(
            json.contains(&format!("at {} [source: PATH]", bash.display())),
            "SHELL={env_shell:?}: {json}"
        );
    }
}

#[test]
fn broken_bar_preserves_other_config_and_grants_no_permissions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    for typo in ["postion = 'top'", "position = 'botom'", "left = 3"] {
        let input = format!(
            "shell = 'bash'\n[plugins]\nenabled = false\n[statusbar]\nallow_starship = true\n{typo}"
        );
        std::fs::write(&path, input).expect("config");
        let (config, warning) = FileConfig::load_from(&path);
        assert!(warning.is_some());
        assert_eq!(config.shell.as_deref(), Some("bash"));
        assert_eq!(config.plugins.enabled, Some(false));
        assert_eq!(config.statusbar, config::StatusBarConfig::default());
    }
}

#[test]
fn morrow_config_can_choose_bar_and_widget_names() {
    let config = FileConfig::from_morrow(
        r#"
pub record Bar {
    position: String = "bottom",
    left: List<String> = ["shell", "workspace"],
}
pub record Config { statusbar: Bar = Bar() }
pub fn config() -> Config { Config() }
"#,
        None,
    )
    .expect("Morrow status bar");
    let bar = config.to_deck_config(false).status_bar;
    assert_eq!(bar.position, zdeck_core::StatusPosition::Bottom);
    assert_eq!(bar.left, ["shell", "workspace"]);
}

#[test]
fn doctor_editor_check_covers_omarchy_fallback_warning_and_missing() {
    let omarchy_ok = editor_check(&EditorResolution {
        resolved: Some(ResolvedEditor {
            command: "nvim",
            path: PathBuf::from("/usr/bin/nvim"),
            source: EditorSource::EditorWrapper("omarchy-launch-editor"),
        }),
        notes: Vec::new(),
    });
    assert_eq!(omarchy_ok.name, "editor");
    assert_eq!(omarchy_ok.status, Status::Ok);
    assert!(
        omarchy_ok
            .detail
            .contains("nvim at /usr/bin/nvim [source: $EDITOR via omarchy-launch-editor]"),
        "{}",
        omarchy_ok.detail
    );

    let warned = editor_check(&EditorResolution {
        resolved: Some(ResolvedEditor {
            command: "nvim",
            path: PathBuf::from("/usr/bin/nvim"),
            source: EditorSource::PathFallback,
        }),
        notes: vec![EditorNote {
            var: "EDITOR",
            raw: "vim".to_owned(),
            reason: EditorSkipReason::NotFound,
        }],
    });
    assert_eq!(warned.status, Status::Warn);
    assert!(warned.detail.contains("$EDITOR=\"vim\" not found on PATH"));

    let missing = editor_check(&EditorResolution {
        resolved: None,
        notes: Vec::new(),
    });
    assert_eq!(missing.status, Status::Missing);
    assert!(missing.detail.contains("set $EDITOR"));
}

#[test]
fn doctor_terminal_fonts_icons_and_recommendations_respect_preferences() {
    let env = TerminalEnv {
        term: Some("xterm-ghostty".to_owned()),
        ghostty: true,
        colorterm: None,
        tmux: true,
        lang: Some(OsString::from("en_US.UTF-8")),
        omarchy_env: true,
        omarchy_colors: true,
        desktop: Some("Hyprland".to_owned()),
        wayland: true,
        ..TerminalEnv::default()
    };
    let caps = TerminalCapabilities::from_env(&env);
    let term = terminal_check(&caps);
    assert_eq!(term.status, Status::Ok);
    assert!(term.detail.contains("ghostty"), "{}", term.detail);
    assert!(term.detail.contains("inside tmux"), "{}", term.detail);
    assert!(
        term.detail.contains("built-in Nerd Font symbols"),
        "{}",
        term.detail
    );

    let desktop = DesktopEnv::from_env(&env);
    let desk = desktop_check(&desktop, true);
    assert!(
        desk.detail.contains("Omarchy on Hyprland (Wayland)"),
        "{}",
        desk.detail
    );

    let fonts = FontProbe::NerdFonts(vec!["JetBrainsMono Nerd Font".to_owned()]);
    let fonts_res = fonts_check(&fonts, &caps, None);
    assert_eq!(fonts_res.status, Status::Ok);
    assert!(
        fonts_res.detail.contains("JetBrainsMono Nerd Font"),
        "{}",
        fonts_res.detail
    );

    // Explicit `icons = false` stays Unicode and does not recommend overriding it.
    let explicit_off = FileConfig {
        icons: Some(false),
        theme: Some("tokyo-night".to_owned()),
        ..FileConfig::default()
    };
    let icon_res = resolve_icons(explicit_off.icons, &caps);
    let icon_chk = icons_check(explicit_off.icons, icon_res, env.term.as_deref());
    assert_eq!(icon_chk.status, Status::Ok);
    assert!(icon_chk.detail.contains("icons = false"));

    let recs = recommendations_check(&RecommendationInput {
        editor: &EditorResolution {
            resolved: Some(ResolvedEditor {
                command: "nvim",
                path: PathBuf::from("/usr/bin/nvim"),
                source: EditorSource::PathFallback,
            }),
            notes: Vec::new(),
        },
        config: &explicit_off,
        caps: &caps,
        fonts: &fonts,
        desktop: &desktop,
        omarchy_colors: true,
        carapace_ok: true,
        atuin_ok: true,
        zoxide_ok: true,
    });
    assert!(
        !recs.detail.contains("set icons = true"),
        "must not recommend overriding explicit icons = false: {}",
        recs.detail
    );
    assert!(
        recs.detail.contains("theme = \"auto\""),
        "should suggest Omarchy live theme: {}",
        recs.detail
    );
    assert!(
        recs.detail.contains("tmux Tc/RGB"),
        "should suggest tmux truecolor: {}",
        recs.detail
    );
    assert_eq!(caps.multiplexer, Some(Multiplexer::Tmux));
    assert_eq!(
        IconResolution {
            mode: IconMode::Unicode,
            reason: IconReason::ConfiguredUnicode
        },
        icon_res
    );
}

#[test]
fn doctor_console_icon_fallback_and_starship_checks() {
    // Linux console falls back to ASCII cleanly.
    let console = TerminalCapabilities::from_env(&TerminalEnv {
        term: Some("linux".to_owned()),
        lang: Some(OsString::from("en_US.UTF-8")),
        ..TerminalEnv::default()
    });
    let console_icons = resolve_icons(Some(true), &console);
    assert_eq!(console_icons.mode, IconMode::Ascii);
    assert_eq!(console_icons.reason, IconReason::BasicTerminal);
    let console_chk = icons_check(Some(true), console_icons, Some("linux"));
    assert_eq!(console_chk.status, Status::Warn);
    assert!(console_chk.detail.contains("TERM=linux"));

    // Starship enabled without binary warns.
    let mut cfg = FileConfig::default();
    cfg.statusbar.allow_starship = true;
    cfg.statusbar.left = vec!["starship".to_owned()];
    assert_eq!(starship_check(&cfg, None).status, Status::Warn);
    assert_eq!(
        starship_check(&cfg, Some(Path::new("/usr/bin/starship"))).status,
        Status::Ok
    );
}

#[cfg(unix)]
#[test]
fn doctor_binary_resolves_omarchy_editor_to_installed_nvim_when_vim_absent() {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(real_bash) = find_on_inherited_path("bash") else {
        eprintln!("skipping: no bash on PATH");
        return;
    };
    let home = tempfile::tempdir().expect("tempdir");
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    std::os::unix::fs::symlink(&real_bash, bin.join("bash")).expect("symlink bash");

    let fake_nvim = bin.join("nvim");
    std::fs::write(&fake_nvim, "#!/bin/sh\nexit 0\n").expect("write nvim");
    std::fs::set_permissions(&fake_nvim, std::fs::Permissions::from_mode(0o755))
        .expect("chmod nvim");

    let output = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(["doctor", "--json", "--shell", "bash"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("PATH", &bin)
        .env("EDITOR", "omarchy-launch-editor --inline")
        .env_remove("VISUAL")
        .env_remove("SHELL")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run zdeck doctor");
    let json = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{json}");
    assert!(
        json.contains(r#""name":"editor","status":"ok""#),
        "expected ok editor check: {json}"
    );
    assert!(
        json.contains("nvim at ") && json.contains("omarchy-launch-editor"),
        "{json}"
    );

    // Removing nvim leaves no supported editor: report stays healthy with a missing hint.
    std::fs::remove_file(&fake_nvim).expect("remove nvim");
    let output = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(["doctor", "--json", "--shell", "bash"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("PATH", &bin)
        .env_remove("EDITOR")
        .env_remove("VISUAL")
        .env_remove("SHELL")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run zdeck doctor without editor");
    let json = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{json}");
    assert!(
        json.contains(r#""name":"editor","status":"missing""#),
        "expected missing editor check: {json}"
    );
}

fn daily_env(home: &Path) -> daily::DailyEnv {
    daily::DailyEnv {
        home: home.to_path_buf(),
        zdotdir: None,
        config_dir: home.join(".config/zdeck"),
        zdeck_bin: PathBuf::from("/opt/zdeck/bin/zdeck"),
    }
}

#[test]
fn doctor_reports_daily_state_frameworks_and_conflicts() {
    let home = tempfile::tempdir().expect("tempdir");
    let env = daily_env(home.path());
    let off = doctor::daily_checks(&env, ShellKind::Zsh);
    assert_eq!(off.len(), 1);
    assert!(off[0].detail.starts_with("off;"), "{off:?}");

    std::fs::write(
        home.path().join(".zshrc"),
        "source $ZSH/oh-my-zsh.sh\n[[ -z $TMUX ]] && exec tmux\n",
    )
    .expect("write rc");
    daily::enable(&env, ShellKind::Zsh).expect("enable");
    let checks = doctor::daily_checks(&env, ShellKind::Zsh);
    assert!(checks[0].detail.starts_with("on in"), "{checks:?}");
    // The pinned /opt/zdeck/bin/zdeck does not exist here.
    assert_eq!(checks[0].status, Status::Warn, "{checks:?}");
    assert!(
        checks[0].detail.contains("run `zdeck daily enable`"),
        "{checks:?}"
    );
    let mut installed = env.clone();
    installed.zdeck_bin = PathBuf::from(env!("CARGO_BIN_EXE_zdeck"));
    daily::enable(&installed, ShellKind::Zsh).expect("refresh");
    let fresh = doctor::daily_checks(&installed, ShellKind::Zsh);
    assert_eq!(fresh[0].status, Status::Ok, "{fresh:?}");
    assert!(
        checks
            .iter()
            .any(|c| c.name == "shell framework" && c.detail.contains("oh-my-zsh"))
    );
    let conflict = checks
        .iter()
        .find(|c| c.name == "rc conflict")
        .expect("tmux conflict");
    assert_eq!(conflict.status, Status::Warn);
    assert!(conflict.detail.contains(".zshrc:2"), "{}", conflict.detail);

    std::fs::write(
        home.path().join(".zshrc"),
        format!("{}\n", daily::BEGIN_MARKER),
    )
    .expect("write rc");
    let broken = doctor::daily_checks(&env, ShellKind::Zsh);
    assert_eq!(broken[0].status, Status::Warn);
}

// ---------------------------------------------------------------------------
// [keys] aliases and [accessibility]
// ---------------------------------------------------------------------------

const KEYS_CONFIG: &str = r#"
[keys]
history = "F5"
tasks = ["Ctrl-G", "alt-1"]
files = "ctrl-c"
explode = "F6"
"#;

#[test]
fn keys_table_accepts_one_key_or_a_list_and_reports_refusals() {
    let config = FileConfig::from_toml(KEYS_CONFIG).expect("parses");
    let (aliases, issues) = config.key_aliases();
    let accepted: Vec<String> = aliases
        .bindings()
        .iter()
        .map(|(key, shortcut)| format!("{}={shortcut}", zdeck_core::keymap::key_label(key)))
        .collect();
    assert_eq!(accepted, ["F5=history", "Ctrl-G=tasks", "Alt-1=tasks"]);
    let issues: Vec<String> = issues.iter().map(ToString::to_string).collect();
    assert_eq!(issues.len(), 2, "{issues:?}");
    assert!(issues.iter().any(|text| text.contains("unknown shortcut")));
    assert!(
        issues
            .iter()
            .any(|text| text.contains("Ctrl-C is reserved for interrupt"))
    );

    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);
    assert_eq!(deck.key_aliases, aliases);
    assert!(!deck.low_distraction);
}

#[test]
fn doctor_lists_effective_aliases_and_warns_about_skipped_ones() {
    let config = FileConfig::from_toml(KEYS_CONFIG).expect("parses");
    let check = doctor::keys_check(&config);
    assert_eq!(check.status, Status::Warn);
    assert!(
        check
            .detail
            .starts_with("F5 -> history, Ctrl-G -> tasks, Alt-1 -> tasks"),
        "{}",
        check.detail
    );
    assert!(check.detail.contains("skipped keys.files"));

    let clean = doctor::keys_check(&FileConfig::default());
    assert_eq!(clean.status, Status::Ok);
    assert_eq!(clean.detail, "no aliases; built-in keys only");
}

#[test]
fn a_broken_keys_table_keeps_the_rest_of_the_config() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "shell = \"bash\"\n[keys]\nhistory = 5\n").expect("write");
    let (config, warning) = FileConfig::load_from(&path);
    assert!(warning.is_some());
    assert_eq!(config.shell.as_deref(), Some("bash"));
    assert!(config.keys.is_empty());
}

#[test]
fn low_distraction_preset_drops_motion_ghosts_icons_and_color() {
    let config =
        FileConfig::from_toml("[accessibility]\npreset = \"low-distraction\"\n").expect("parses");
    assert!(config.accessibility.low_distraction());
    assert!(config.accessibility.monochrome());

    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);
    assert!(deck.low_distraction);
    assert!(!deck.status_bar.icons);

    let env = ThemeEnv {
        no_color: false,
        truecolor: true,
        icons: IconMode::NerdFont,
    };
    let accessible = config.accessibility.apply_env(env);
    assert!(accessible.no_color, "monochrome reuses the NO_COLOR theme");
    assert_eq!(accessible.icons, IconMode::Ascii);
    assert_eq!(
        build_theme("tokyo-night", accessible).expect("theme"),
        build_theme(
            "tokyo-night",
            ThemeEnv {
                no_color: true,
                ..accessible
            }
        )
        .expect("theme"),
    );
    assert!(
        config
            .accessibility
            .summary()
            .starts_with("low-distraction")
    );
}

#[test]
fn accessibility_options_are_independent_and_validated() {
    let colorful = FileConfig::from_toml(
        "[accessibility]\npreset = \"low-distraction\"\nmonochrome = false\n",
    )
    .expect("parses");
    let env = ThemeEnv {
        no_color: false,
        truecolor: true,
        icons: IconMode::Unicode,
    };
    assert!(!colorful.accessibility.apply_env(env).no_color);
    assert_eq!(colorful.accessibility.apply_env(env).icons, IconMode::Ascii);

    let mono = FileConfig::from_toml("[accessibility]\nmonochrome = true\n").expect("parses");
    assert!(!mono.accessibility.low_distraction());
    let mono_env = mono.accessibility.apply_env(env);
    assert!(mono_env.no_color);
    assert_eq!(mono_env.icons, IconMode::Unicode);

    // NO_COLOR from the environment always wins over `monochrome = false`.
    let forced = colorful.accessibility.apply_env(ThemeEnv {
        no_color: true,
        ..env
    });
    assert!(forced.no_color);

    assert!(FileConfig::from_toml("[accessibility]\npreset = \"loud\"\n").is_err());
    assert!(FileConfig::from_toml("[accessibility]\nblink = true\n").is_err());
    assert_eq!(FileConfig::default().accessibility.summary(), "default");
}

#[test]
fn malformed_shortcuts_keep_other_optional_sections() {
    let dir = tempfile::tempdir().expect("home");
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[keys]\ntasks = 45\n[statusbar]\nposition='both'\n[accessibility]\nmonochrome=true\n",
    )
    .expect("fixture");
    let (cfg, warning) = FileConfig::load_from(&path);
    assert!(warning.is_some());
    assert!(cfg.keys.is_empty());
    assert_eq!(cfg.statusbar.position, "both");
    assert_eq!(cfg.accessibility.monochrome, Some(true));
}

#[test]
fn documented_v1_config_keeps_its_editor_settings_and_permission_boundaries() {
    let source = include_str!("../../../docs/config-v1.toml");
    let file = FileConfig::from_toml(source).expect("load the v1 config unchanged");
    let deck = file.to_deck_config(false);
    assert_eq!(file.shell.as_deref(), Some("auto"));
    assert_eq!(file.cobra_setting(), CobraSetting::Off);
    assert!(!file.local_history);
    assert_eq!(file.history_exclude, ["private-build"]);
    assert_eq!(file.history_limit, Some(500));
    assert!(deck.output_capture && deck.guardrails && deck.xray_preview);
    assert_eq!(deck.output_capture_bytes, 131_072);
    assert_eq!(deck.max_menu_rows, 10);
    assert_eq!(deck.max_editor_lines, 6);
    assert_eq!(deck.duration_threshold_ms, 1500);
    assert_eq!(
        deck.abbrs.get("gst").map(String::as_str),
        Some("git status --short")
    );
    assert_eq!(file.key_aliases().1, []);
    assert_eq!(deck.key_aliases.bindings().len(), 3);
    assert_eq!(deck.status_bar.position, zdeck_core::StatusPosition::Bottom);
    assert_eq!(deck.status_bar.center, ["shell"]);
    let bar = &file.statusbar;
    assert!(!bar.allow_starship && !bar.allow_resources && !bar.allow_kubernetes);
    let plugins = file.plugin_config();
    assert!(plugins.enabled && plugins.builtins_enabled);
    assert!(plugins.policy.allowed.is_empty());
    assert!(plugins.policy.allowed_env.is_empty());
    assert!(plugins.policy.require_declared_reads);
    assert_eq!(plugins.limits.vm.fuel, 50_000);
    assert_eq!(plugins.limits.vm.memory_bytes, 1_048_576);

    let defaults = FileConfig::default();
    assert!(!defaults.local_history);
    assert!(!defaults.statusbar.allow_starship);
    assert!(!defaults.statusbar.allow_resources);
    assert!(!defaults.statusbar.allow_kubernetes);
}
