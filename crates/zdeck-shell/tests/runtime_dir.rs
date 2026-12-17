//! Checks where [`RuntimeDir`] goes when `$XDG_RUNTIME_DIR` is unusable.
// clippy.toml's test allowances only reach `#[test]` functions, so extend them
// to the shared helper.
#![allow(clippy::unwrap_used)]

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use zdeck_shell::runtime::RuntimeDir;

/// Set in the child process, which reports the directory it got.
const REPORT_VAR: &str = "ZDECK_TEST_REPORT";

/// Creates a [`RuntimeDir`] and writes its root and mode to `$ZDECK_TEST_REPORT`.
/// Without that variable, this test does nothing.
#[test]
fn child_reports_its_runtime_dir() {
    let Some(report) = std::env::var_os(REPORT_VAR) else {
        return;
    };
    let dir = RuntimeDir::create("00112233445566778899aabbccddeeff").unwrap();
    let mode = fs::metadata(dir.root()).unwrap().permissions().mode() & 0o777;
    assert!(dir.zdot_dir().join(".zshrc").exists());
    fs::write(report, format!("{mode:o} {}", dir.root().display())).unwrap();
    dir.cleanup().unwrap();
}

/// Runs the child test with its own environment, since changing this
/// process's variables would race with other tests.
fn create_in_child(xdg_runtime_dir: &Path, tmpdir: &Path, report: &Path) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_reports_its_runtime_dir"])
        .env("XDG_RUNTIME_DIR", xdg_runtime_dir)
        .env("TMPDIR", tmpdir)
        .env(REPORT_VAR, report)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    fs::read_to_string(report).unwrap()
}

#[test]
fn unwritable_xdg_runtime_dir_falls_back_to_the_temporary_directory() {
    let base = tempfile::tempdir().unwrap();
    let xdg = base.path().join("xdg");
    let tmp = base.path().join("tmp");
    fs::create_dir(&xdg).unwrap();
    fs::create_dir(&tmp).unwrap();
    let report = base.path().join("report");

    let used = create_in_child(&xdg, &tmp, &report);
    let prefix = format!("700 {}/zdeck-", xdg.display());
    assert!(used.starts_with(&prefix), "{used}");

    fs::set_permissions(&xdg, Permissions::from_mode(0o555)).unwrap();
    // Root ignores directory permissions, so there is nothing to fall back from.
    if fs::write(xdg.join("probe"), b"").is_ok() {
        return;
    }
    let used = create_in_child(&xdg, &tmp, &report);
    let prefix = format!("700 {}/zd-", tmp.display());
    assert!(used.starts_with(&prefix), "{used}");
    assert_eq!(fs::read_dir(&xdg).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
}
