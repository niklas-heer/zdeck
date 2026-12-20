//! Locates the compiled `zdeck` binary, building it once per test process.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::E2eError;

/// Returns the workspace root, two levels above this crate's manifest.
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Returns the target directory, honoring `CARGO_TARGET_DIR`.
fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| workspace_root().join("target"), PathBuf::from)
}

/// Runs `cargo build --bin zdeck` and returns the binary path.
///
/// Honors `ZDECK_TEST_BIN` when a caller (such as CI with `cargo-nextest`) has
/// already built the binary, avoiding redundant `cargo build` lock contention
/// across per-test processes.
fn build() -> Result<PathBuf, String> {
    if let Some(prebuilt) = std::env::var_os("ZDECK_TEST_BIN").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(prebuilt);
        if path.is_file() {
            return std::fs::canonicalize(&path).or(Ok(path));
        }
        return Err(format!("ZDECK_TEST_BIN missing: {}", path.display()));
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["build", "--quiet", "-p", "zdeck-cli", "--bin", "zdeck"])
        .current_dir(workspace_root())
        .output()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let path = target_dir().join("debug").join("zdeck");
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("{} missing after build", path.display()))
    }
}

/// Returns the path of a freshly built `zdeck` debug binary.
///
/// The first call runs `cargo build --bin zdeck`, which is a cheap no-op when the
/// binary is already up to date, so tests always exercise the current sources.
///
/// # Errors
/// Returns [`E2eError::Build`] when the build fails or the binary is missing.
pub fn zdeck_binary() -> Result<PathBuf, E2eError> {
    static BINARY: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    BINARY.get_or_init(build).clone().map_err(E2eError::Build)
}
