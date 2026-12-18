//! Finds the binary a command word runs and decides whether it may be probed.
//!
//! The lookup mirrors the shell: the first `PATH` entry holding an executable
//! named exactly like the word wins. That one binary must then pass every
//! check; a later, safer match is never probed instead, because its help would
//! describe a different program than the one the user is about to run.
//!
//! The file checks are exactly those of every other tool `zdeck` runs
//! ([`crate::tool_path`]): the `PATH` directory, the canonical binary, and its
//! directory belong to root or the user and are not world-writable, and none
//! lies in the workspace. Group-writable directories are accepted like there,
//! because Fedora's `umask 002` and Homebrew's admin-group prefixes make them
//! common. On top of that, set-user-ID and set-group-ID binaries are skipped,
//! privileged and wrapper commands are denied by name, and `zdeck` never
//! probes itself.

use std::fs::{self, Metadata};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::cobra::trust::is_literal_word;
use crate::tool_path::is_trusted_candidate;

/// Commands never probed: privilege changes, session and power control, and
/// `zdeck` itself (its helper would recurse).
pub const DENIED_COMMANDS: &[&str] = &[
    "sudo", "sudoedit", "doas", "su", "pkexec", "run0", "login", "passwd", "chsh", "chfn",
    "newgrp", "sg", "reboot", "shutdown", "poweroff", "halt", "init", "telinit", "kexec", "zdeck",
];

/// Commands that run another command. Their arguments describe that other
/// command, so their own help would mislead; discovery skips them.
pub const WRAPPER_COMMANDS: &[&str] = &[
    "env",
    "nohup",
    "nice",
    "ionice",
    "time",
    "timeout",
    "xargs",
    "exec",
    "command",
    "builtin",
    "eval",
    "watch",
    "strace",
    "ltrace",
    "stdbuf",
    "chroot",
    "unshare",
    "nsenter",
    "setsid",
    "flock",
    "systemd-run",
    "firejail",
    "bwrap",
    "chrt",
    "taskset",
    "caffeinate",
    "script",
];

/// Longest command word considered.
const MAX_NAME_BYTES: usize = 255;

/// Set-user-ID and set-group-ID bits.
const SET_ID: u32 = 0o6000;
/// Permission bits for "executable by anyone".
const ANY_EXECUTE: u32 = 0o111;

/// Why a command word is not probed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Empty, `.`, `..`, too long, or containing `/`, NUL, or shell syntax.
    BadName,
    /// The command is on [`DENIED_COMMANDS`] or [`WRAPPER_COMMANDS`].
    Denied,
    /// No `PATH` entry holds an executable with this name.
    NotFound,
    /// The shell would run it from a relative `PATH` entry.
    RelativePathEntry,
    /// The binary or a directory on the way failed an ownership, mode, or
    /// workspace check.
    Untrusted,
    /// The binary is set-user-ID or set-group-ID.
    SetId,
    /// The binary is the running `zdeck`.
    SelfProbe,
    /// The canonical path is not UTF-8 or metadata could not be read.
    Unreadable,
}

/// One version of one binary: what the help cache is keyed on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BinaryIdentity {
    /// Canonical path, symlinks resolved.
    pub path: String,
    /// Device holding the file.
    pub dev: u64,
    /// Inode number.
    pub ino: u64,
    /// Size in bytes.
    pub size: u64,
    /// Modification time, whole seconds.
    pub mtime_secs: i64,
    /// Modification time, nanosecond part.
    pub mtime_nanos: i64,
}

impl BinaryIdentity {
    fn of(path: &Path, metadata: &Metadata) -> Result<Self, Refusal> {
        let path = path.to_str().ok_or(Refusal::Unreadable)?.to_owned();
        Ok(Self {
            path,
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.len(),
            mtime_secs: metadata.mtime(),
            mtime_nanos: metadata.mtime_nsec(),
        })
    }

    /// Whether the file at [`Self::path`] is still exactly this version.
    #[must_use]
    pub fn unchanged(&self) -> bool {
        fs::metadata(&self.path)
            .ok()
            .and_then(|metadata| Self::of(Path::new(&self.path), &metadata).ok())
            .is_some_and(|fresh| fresh == *self)
    }
}

/// A command that passed every check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The path as found on `PATH`, symlinks kept: what the shell runs.
    pub invoked: PathBuf,
    /// The canonical binary's version.
    pub identity: BinaryIdentity,
}

/// Whether discovery skips `name` without looking it up.
#[must_use]
pub fn is_denied_name(name: &str) -> bool {
    DENIED_COMMANDS.contains(&name) || WRAPPER_COMMANDS.contains(&name)
}

/// Resolves `name` through `dirs` like the shell and checks that it may be probed.
///
/// `cwd` is the shell's working directory, used for the workspace check and
/// to see whether a relative `PATH` entry would win.
///
/// # Errors
///
/// Returns the first [`Refusal`] that applies.
pub fn resolve(name: &str, dirs: &[PathBuf], cwd: Option<&Path>) -> Result<Resolved, Refusal> {
    if !is_plain_name(name) {
        return Err(Refusal::BadName);
    }
    if is_denied_name(name) {
        return Err(Refusal::Denied);
    }
    let (dir, candidate) = first_match(name, dirs, cwd)?;
    if !is_trusted_candidate(&dir, &candidate, cwd) {
        return Err(Refusal::Untrusted);
    }
    let binary = fs::canonicalize(&candidate).map_err(|_| Refusal::Unreadable)?;
    let metadata = fs::metadata(&binary).map_err(|_| Refusal::Unreadable)?;
    let mode = metadata.permissions().mode();
    if mode & SET_ID != 0 {
        return Err(Refusal::SetId);
    }
    let target_name = binary.file_name().and_then(|file| file.to_str());
    if target_name.is_some_and(is_denied_name) {
        return Err(Refusal::Denied);
    }
    if is_running_executable(&binary) {
        return Err(Refusal::SelfProbe);
    }
    Ok(Resolved {
        invoked: candidate,
        identity: BinaryIdentity::of(&binary, &metadata)?,
    })
}

/// Whether `name` is a bare command word that reaches the program as typed.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\0'])
        && !name.starts_with('-')
        && is_literal_word(name)
        && !name.chars().any(char::is_whitespace)
}

/// The first `PATH` entry, in order, holding an executable named `name`.
fn first_match(
    name: &str,
    dirs: &[PathBuf],
    cwd: Option<&Path>,
) -> Result<(PathBuf, PathBuf), Refusal> {
    for dir in dirs.iter().filter(|dir| !dir.as_os_str().is_empty()) {
        if dir.is_absolute() {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Ok((dir.clone(), candidate));
            }
        } else if cwd.is_some_and(|cwd| is_executable_file(&cwd.join(dir).join(name))) {
            return Err(Refusal::RelativePathEntry);
        }
    }
    Err(Refusal::NotFound)
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & ANY_EXECUTE != 0)
}

fn is_running_executable(binary: &Path) -> bool {
    std::env::current_exe()
        .and_then(fs::canonicalize)
        .is_ok_and(|exe| exe == binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names() {
        for good in ["agent", "cursor-agent", "git", "x.y", "a+b"] {
            assert!(is_plain_name(good), "{good}");
        }
        for bad in [
            "", ".", "..", "a/b", "/bin/ls", "-x", "a b", "$x", "a*", "a\0b",
        ] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn denylist_covers_privileged_and_wrappers() {
        for name in [
            "sudo", "doas", "pkexec", "zdeck", "env", "timeout", "reboot",
        ] {
            assert!(is_denied_name(name), "{name}");
        }
        assert!(!is_denied_name("systemctl"));
        assert!(!is_denied_name("agent"));
    }
}
