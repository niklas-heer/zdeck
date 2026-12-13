//! File-level tests for the format-preserving, symlink-safe config writer.
//!
//! `zdeck-cli` is a binary crate, so the modules under test are compiled into
//! this test crate directly from their source files.

#[allow(dead_code)]
#[path = "../src/config.rs"]
mod config;

#[allow(dead_code)]
#[path = "../src/config_write.rs"]
mod config_write;

use std::collections::BTreeMap;
use std::fs;

use config::{FileConfig, UpKeySetting};
use config_write::{ConfigPatch, StatusBarPatch, WriteError, resolve_target, save_config_updates};

const COMMENTED: &str = "\
# zdeck config, managed by chezmoi
theme = \"dracula\"   # night mode

# not known to this version
future_option = \"keep me\"

[abbr]
# git
gs = \"git status -sb\"
";

#[test]
fn creates_a_missing_file_and_its_parent_directories() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("zdeck").join("nested").join("config.toml");
    let outcome = save_config_updates(&path, &ConfigPatch::theme("nord")).expect("save");
    assert!(outcome.changed);
    let text = fs::read_to_string(&path).expect("read back");
    assert_eq!(text.trim(), "theme = \"nord\"");
    let (config, warning) = FileConfig::load_from(&path);
    assert!(warning.is_none());
    assert_eq!(config.theme_spec(), "nord");
}

#[test]
fn preserves_comments_unknown_keys_and_layout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(&path, COMMENTED).expect("seed");
    let updates = ConfigPatch {
        theme: Some("tokyo-night".into()),
        up_key_mode: Some(UpKeySetting::Cycle),
        abbrs: Some(BTreeMap::from([
            ("gs".to_owned(), "git status -sb".to_owned()),
            ("gp".to_owned(), "git push".to_owned()),
        ])),
        ..ConfigPatch::default()
    };
    save_config_updates(&path, &updates).expect("save");
    let text = fs::read_to_string(&path).expect("read back");
    for needle in [
        "# zdeck config, managed by chezmoi\n",
        "theme = \"tokyo-night\"   # night mode",
        "# not known to this version\nfuture_option = \"keep me\"",
        "# git\ngs = \"git status -sb\"",
        "gp = \"git push\"",
        "up_key_mode = \"cycle\"",
    ] {
        assert!(text.contains(needle), "missing {needle:?}:\n{text}");
    }
    let (config, warning) = FileConfig::load_from(&path);
    assert!(warning.is_none(), "{warning:?}");
    assert_eq!(config.up_key_mode, Some(UpKeySetting::Cycle));
}

#[cfg(unix)]
#[test]
fn writes_through_a_symlink_and_keeps_the_link() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dotfiles = dir.path().join("dotfiles");
    fs::create_dir_all(&dotfiles).expect("dotfiles");
    let target = dotfiles.join("zdeck.toml");
    fs::write(&target, COMMENTED).expect("seed");
    let link = dir.path().join("config.toml");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");

    let outcome = save_config_updates(&link, &ConfigPatch::theme("nord")).expect("save");
    assert_eq!(
        outcome.written,
        fs::canonicalize(&target).expect("canonical target")
    );
    assert!(
        fs::symlink_metadata(&link)
            .expect("link metadata")
            .file_type()
            .is_symlink(),
        "the symlink must survive"
    );
    let text = fs::read_to_string(&target).expect("read target");
    assert!(text.contains("theme = \"nord\"   # night mode"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_dangling_relative_symlink_creates_its_target() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("store")).expect("store");
    let link = dir.path().join("config.toml");
    std::os::unix::fs::symlink("store/zdeck.toml", &link).expect("symlink");
    assert_eq!(resolve_target(&link), dir.path().join("store/zdeck.toml"));
    save_config_updates(&link, &ConfigPatch::theme("nord")).expect("save");
    assert!(
        fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    let text = fs::read_to_string(dir.path().join("store/zdeck.toml")).expect("target");
    assert!(text.contains("nord"), "{text}");
}

#[cfg(unix)]
#[test]
fn keeps_file_permissions_and_leaves_no_temp_files() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(&path, "theme = \"nord\"\n").expect("seed");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
    save_config_updates(&path, &ConfigPatch::theme("dracula")).expect("save");
    let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let entries: Vec<String> = fs::read_dir(dir.path())
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec!["config.toml".to_owned()],
        "atomic rename leaves no temp file"
    );
}

#[test]
fn refuses_to_rewrite_a_broken_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(&path, "theme = [\n").expect("seed");
    let err = save_config_updates(&path, &ConfigPatch::theme("nord")).expect_err("broken");
    assert!(matches!(err, WriteError::Parse { .. }), "{err}");
    assert_eq!(fs::read_to_string(&path).expect("read"), "theme = [\n");
}

#[test]
fn a_no_op_patch_does_not_touch_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(&path, COMMENTED).expect("seed");
    let before = fs::metadata(&path)
        .expect("meta")
        .modified()
        .expect("mtime");
    let outcome = save_config_updates(&path, &ConfigPatch::theme("dracula")).expect("save");
    assert!(!outcome.changed);
    let after = fs::metadata(&path)
        .expect("meta")
        .modified()
        .expect("mtime");
    assert_eq!(before, after);
}

#[cfg(unix)]
#[test]
fn a_read_only_directory_reports_an_error_and_keeps_the_file() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("tempdir");
    let locked = dir.path().join("locked");
    fs::create_dir_all(&locked).expect("dir");
    let path = locked.join("config.toml");
    fs::write(&path, "theme = \"nord\"\n").expect("seed");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).expect("chmod");
    let result = save_config_updates(&path, &ConfigPatch::theme("dracula"));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).expect("restore");
    // Root ignores directory permissions; only check the error path otherwise.
    if result.is_err() {
        assert!(matches!(result, Err(WriteError::Io { .. })));
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "theme = \"nord\"\n"
        );
    }
}

fn shell_patch(value: &str) -> ConfigPatch {
    ConfigPatch {
        shell: Some(value.to_owned()),
        ..ConfigPatch::default()
    }
}

#[test]
fn shell_round_trips_and_keeps_comments_and_unknown_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(&path, COMMENTED).expect("seed");
    for value in ["bash", "auto", "zsh", "/opt/homebrew/bin/bash"] {
        let outcome = save_config_updates(&path, &shell_patch(value)).expect("save");
        assert!(outcome.changed, "{value}");
        let (config, warning) = FileConfig::load_from(&path);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(config.shell.as_deref(), Some(value));
        assert_eq!(config.theme_spec(), "dracula");
    }
    let text = fs::read_to_string(&path).expect("read back");
    for needle in [
        "# zdeck config, managed by chezmoi\n",
        "theme = \"dracula\"   # night mode",
        "future_option = \"keep me\"",
        "# git\ngs = \"git status -sb\"",
    ] {
        assert!(text.contains(needle), "missing {needle:?}:\n{text}");
    }
    assert_eq!(text.matches("shell =").count(), 1, "{text}");
    let shell = text.find("shell =").expect("shell key");
    let table = text.find("[abbr]").expect("abbr table");
    assert!(shell < table, "root keys stay above tables:\n{text}");
}

#[cfg(unix)]
#[test]
fn shell_is_written_through_a_symlink() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("dotfiles.toml");
    fs::write(&target, "shell = \"zsh\" # keep\n").expect("seed");
    let link = dir.path().join("config.toml");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    save_config_updates(&link, &shell_patch("bash")).expect("save");
    assert!(
        fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(&target).expect("target"),
        "shell = \"bash\" # keep\n"
    );
}

#[test]
fn statusbar_layout_saves_without_touching_permissions_or_other_settings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let seed =
        format!("{COMMENTED}\n[statusbar]\n# opt in to kube context\nallow_kubernetes = true\n");
    fs::write(&path, &seed).expect("seed");
    let updates = ConfigPatch {
        statusbar: Some(StatusBarPatch {
            position: Some("bottom".into()),
            left: Some(vec!["directory".into(), "git".into()]),
            right: Some(vec!["exit".into(), "kubernetes".into()]),
            separator: Some(" | ".into()),
            icons: Some(false),
            ..StatusBarPatch::default()
        }),
        ..ConfigPatch::default()
    };
    let outcome = save_config_updates(&path, &updates).expect("save");
    assert!(outcome.changed);
    let text = fs::read_to_string(&path).expect("read back");
    assert!(text.starts_with(COMMENTED), "{text}");
    assert!(
        text.contains("# opt in to kube context\nallow_kubernetes = true"),
        "{text}"
    );
    assert!(
        !text.contains("allow_resources") && !text.contains("allow_starship"),
        "{text}"
    );
    let (config, warning) = FileConfig::load_from(&path);
    assert!(warning.is_none(), "{warning:?}");
    let bar = &config.statusbar;
    assert_eq!(bar.position, "bottom");
    assert_eq!(bar.left, ["directory", "git"]);
    assert_eq!(bar.center, Vec::<String>::new());
    assert_eq!(bar.right, ["exit", "kubernetes"]);
    assert_eq!(bar.separator, " | ");
    assert!(!bar.icons);
    assert!(bar.allow_kubernetes && !bar.allow_resources && !bar.allow_starship);
    assert_eq!(config.theme_spec(), "dracula");
    assert_eq!(
        config.abbr.get("gs").map(String::as_str),
        Some("git status -sb")
    );

    let again = save_config_updates(&path, &updates).expect("save again");
    assert!(!again.changed, "re-saving the same layout is a no-op");
}
