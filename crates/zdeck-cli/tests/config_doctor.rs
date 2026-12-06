//! Tests for the TOML config loader and `zdeck doctor` diagnostics.
//!
//! `zdeck-cli` is a binary crate, so the two modules under test are compiled
//! into this test crate directly from their source files.

// The test crate uses only part of each module; the rest is exercised by the binary.
#[allow(dead_code)]
#[path = "../src/config.rs"]
mod config;

#[allow(dead_code)]
#[path = "../src/doctor.rs"]
mod doctor;

use std::path::{Path, PathBuf};

use config::{ConfigError, FileConfig, path_from_env};
use doctor::{Check, DoctorReport, Status};
use std::ffi::OsString;
use zdeck_core::{DeckConfig, Micros};
use zdeck_tui::Theme;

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

#[test]
fn theme_resolution_falls_back_for_unknown_file() {
    let config = FileConfig {
        theme: Some("/definitely/not/a/theme.toml".to_owned()),
        ..FileConfig::default()
    };
    assert!(config.try_resolve_theme().is_err());
    let expected = Theme::resolve(
        Some("/definitely/not/a/theme.toml"),
        config::no_color_requested(),
    );
    assert_eq!(config.resolve_theme(), expected);
}

#[test]
fn collect_detects_local_zsh() {
    let report = DoctorReport::collect();
    let zsh = report
        .checks
        .iter()
        .find(|check| check.name == "zsh")
        .expect("zsh check present");
    assert!(zsh.required);
    assert_eq!(zsh.status, Status::Ok, "zsh detail: {}", zsh.detail);
    assert!(zsh.detail.starts_with(|c: char| c.is_ascii_digit()));
}

#[test]
fn collect_renders_without_panicking() {
    let report = DoctorReport::collect();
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
