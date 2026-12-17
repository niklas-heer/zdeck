//! Private mode-0700 runtime directory manager hosting `zdot/` and control FIFOs.
//!
//! Layout:
//!
//! ```text
//! $XDG_RUNTIME_DIR/zdeck-<pid>-<n>/   (or /tmp/zd-<pid>-<n>/), mode 0700
//! ├── zdot/            Zsh only: shim ZDOTDIR with .zshenv, .zprofile, .zshrc (mode 0600)
//! ├── bashrc           Bash only: `--rcfile` shim (mode 0600)
//! ├── req              request FIFO, host -> shell (mode 0600)
//! └── rsp              response FIFO, shell -> host (mode 0600)
//! ```
//!
//! When `$XDG_RUNTIME_DIR` exists but cannot hold the directory, for example
//! because it is read-only, the system temporary directory takes its place.
//!
//! The directory is removed on [`Drop`] or by [`RuntimeDir::cleanup`].

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::bash;
use crate::kind::ShellKind;
use crate::script::{self, ScriptConfig, USER_ZDOTDIR_ENV};

/// Longest accepted nonce, in hex digits.
const MAX_NONCE_LEN: usize = 64;

/// Attempts at finding an unused directory name before giving up.
const CREATE_ATTEMPTS: u32 = 64;

/// Per-process counter making runtime directory names unique.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Manages the ephemeral per-session runtime directory.
#[derive(Debug)]
pub struct RuntimeDir {
    kind: ShellKind,
    root: PathBuf,
    zdot_dir: PathBuf,
    req_fifo: PathBuf,
    rsp_fifo: PathBuf,
    nonce: String,
    armed: bool,
}

impl RuntimeDir {
    /// Creates the runtime directory under `$XDG_RUNTIME_DIR` (or a temporary
    /// directory when that is unset or unusable), writes the shim scripts, and
    /// creates both FIFOs with `mkfifo -m 0600`.
    ///
    /// # Errors
    /// Returns an `io::Error` if the nonce is not 1–64 hex digits or any
    /// directory, file, or FIFO cannot be created.
    pub fn create(nonce: &str) -> io::Result<Self> {
        Self::create_with_fifos(nonce, mkfifo_command)
    }

    /// Like [`RuntimeDir::create`], but creates each FIFO with `make_fifo`.
    ///
    /// `make_fifo` receives the FIFO path and must create it with mode 0600. It
    /// runs again for another path when `$XDG_RUNTIME_DIR` turns out unusable.
    ///
    /// # Errors
    /// Returns an `io::Error` if the nonce is invalid, creation fails, or
    /// `make_fifo` leaves something other than a FIFO at the path.
    pub fn create_with_fifos<F>(nonce: &str, make_fifo: F) -> io::Result<Self>
    where
        F: FnMut(&Path) -> io::Result<()>,
    {
        Self::create_for_shell(ShellKind::Zsh, nonce, false, make_fifo)
    }

    /// Like [`RuntimeDir::create_with_fifos`], but writes the shim files for
    /// `kind`: the Zsh `zdot/` directory, or the Bash `bashrc`.
    ///
    /// `login` only affects Bash, whose shim sources the login files itself
    /// because `bash -l` ignores `--rcfile`. Zsh gets `-l` on its command line.
    ///
    /// # Errors
    /// Returns an `io::Error` if the nonce is invalid, creation fails, or
    /// `make_fifo` leaves something other than a FIFO at the path.
    pub fn create_for_shell<F>(
        kind: ShellKind,
        nonce: &str,
        login: bool,
        make_fifo: F,
    ) -> io::Result<Self>
    where
        F: FnMut(&Path) -> io::Result<()>,
    {
        let candidates = default_parents();
        Self::create_in_first_usable(&candidates, kind, nonce, login, make_fifo)
    }

    /// Creates the runtime directory under the first of `candidates`, given as
    /// `(parent, prefix)` pairs, where every step succeeds.
    fn create_in_first_usable<F>(
        candidates: &[(PathBuf, &str)],
        kind: ShellKind,
        nonce: &str,
        login: bool,
        mut make_fifo: F,
    ) -> io::Result<Self>
    where
        F: FnMut(&Path) -> io::Result<()>,
    {
        // No candidate can fix a bad nonce.
        validate_nonce(nonce)?;
        let mut failures = Vec::new();
        let mut last_kind = io::ErrorKind::NotFound;
        for (parent, prefix) in candidates {
            match Self::create_in_for_shell(parent, prefix, kind, nonce, login, &mut make_fifo) {
                Ok(dir) => return Ok(dir),
                Err(err) => {
                    last_kind = err.kind();
                    failures.push(format!("{}: {err}", parent.display()));
                }
            }
        }
        Err(io::Error::new(
            last_kind,
            format!("no usable runtime directory ({})", failures.join("; ")),
        ))
    }

    /// Creates the runtime directory as `<parent>/<prefix><pid>-<n>`.
    ///
    /// # Errors
    /// Returns an `io::Error` if the nonce is invalid, creation fails, or
    /// `make_fifo` leaves something other than a FIFO at the path.
    pub fn create_in<F>(parent: &Path, prefix: &str, nonce: &str, make_fifo: F) -> io::Result<Self>
    where
        F: FnMut(&Path) -> io::Result<()>,
    {
        Self::create_in_for_shell(parent, prefix, ShellKind::Zsh, nonce, false, make_fifo)
    }

    /// Creates the runtime directory for `kind` as `<parent>/<prefix><pid>-<n>`.
    ///
    /// # Errors
    /// Returns an `io::Error` if the nonce is invalid, creation fails, or
    /// `make_fifo` leaves something other than a FIFO at the path.
    pub fn create_in_for_shell<F>(
        parent: &Path,
        prefix: &str,
        kind: ShellKind,
        nonce: &str,
        login: bool,
        mut make_fifo: F,
    ) -> io::Result<Self>
    where
        F: FnMut(&Path) -> io::Result<()>,
    {
        validate_nonce(nonce)?;
        let root = create_unique_dir(parent, prefix)?;
        // From here on, Drop removes the directory if a later step fails.
        let dir = Self {
            kind,
            zdot_dir: root.join("zdot"),
            req_fifo: root.join("req"),
            rsp_fifo: root.join("rsp"),
            root,
            nonce: nonce.to_owned(),
            armed: true,
        };
        if kind == ShellKind::Zsh {
            DirBuilder::new().mode(0o700).create(&dir.zdot_dir)?;
        }
        for fifo in [&dir.req_fifo, &dir.rsp_fifo] {
            make_fifo(fifo)?;
            if !fs::symlink_metadata(fifo)?.file_type().is_fifo() {
                return Err(io::Error::other(format!(
                    "{} is not a FIFO",
                    fifo.display()
                )));
            }
            fs::set_permissions(fifo, Permissions::from_mode(0o600))?;
        }
        let config = dir.script_config()?;
        match kind {
            ShellKind::Zsh => {
                write_private(&dir.zdot_dir.join(".zshenv"), &script::render_zshenv())?;
                write_private(&dir.zdot_dir.join(".zprofile"), &script::render_zprofile())?;
                write_private(&dir.zdot_dir.join(".zshrc"), &script::render_zshrc(&config))?;
            }
            ShellKind::Bash => {
                write_private(&dir.bash_rcfile(), &bash::render_bashrc(&config, login))?;
            }
        }
        Ok(dir)
    }

    /// Shell family whose shim files this directory holds.
    #[must_use]
    pub const fn kind(&self) -> ShellKind {
        self.kind
    }

    /// Bash `--rcfile` shim path, `<root>/bashrc`. It exists only for
    /// [`ShellKind::Bash`].
    #[must_use]
    pub fn bash_rcfile(&self) -> PathBuf {
        self.root.join("bashrc")
    }

    /// Root runtime directory path.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Shim `ZDOTDIR` path passed to Zsh. It exists only for [`ShellKind::Zsh`].
    #[must_use]
    pub fn zdot_dir(&self) -> &Path {
        &self.zdot_dir
    }

    /// Request FIFO path.
    #[must_use]
    pub fn req_fifo(&self) -> &Path {
        &self.req_fifo
    }

    /// Response FIFO path.
    #[must_use]
    pub fn rsp_fifo(&self) -> &Path {
        &self.rsp_fifo
    }

    /// Session nonce templated into the shim `.zshrc`.
    #[must_use]
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Script configuration for this directory.
    ///
    /// # Errors
    /// Returns an `io::Error` if a FIFO path is not valid UTF-8.
    pub fn script_config(&self) -> io::Result<ScriptConfig> {
        Ok(ScriptConfig {
            nonce: self.nonce.clone(),
            req_fifo: utf8_path(&self.req_fifo)?,
            rsp_fifo: utf8_path(&self.rsp_fifo)?,
        })
    }

    /// Environment variables to set on the Zsh child.
    ///
    /// Pass the user's current `ZDOTDIR`, if any. When `user_zdotdir` is `None`,
    /// also remove [`USER_ZDOTDIR_ENV`] from the child environment.
    #[must_use]
    pub fn shell_env(&self, user_zdotdir: Option<&OsStr>) -> Vec<(OsString, OsString)> {
        let mut vars = vec![(
            OsString::from("ZDOTDIR"),
            self.zdot_dir.as_os_str().to_owned(),
        )];
        if let Some(user) = user_zdotdir {
            vars.push((OsString::from(USER_ZDOTDIR_ENV), user.to_owned()));
        }
        vars
    }

    /// Removes the runtime directory now, reporting any failure.
    ///
    /// # Errors
    /// Returns an `io::Error` if the directory cannot be removed.
    pub fn cleanup(mut self) -> io::Result<()> {
        self.armed = false;
        remove(&self.root)
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        if self.armed {
            // Best effort: Drop cannot report errors; use `cleanup` to observe them.
            let _ignored = remove(&self.root);
        }
    }
}

/// Creates `path` as a FIFO with mode 0600 by running `mkfifo -m 0600`.
///
/// # Errors
/// Returns an `io::Error` if `mkfifo` cannot be run or exits unsuccessfully.
pub fn mkfifo_command(path: &Path) -> io::Result<()> {
    let output = Command::new("mkfifo")
        .args(["-m", "0600", "--"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "mkfifo {} failed: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

fn remove(root: &Path) -> io::Result<()> {
    match fs::remove_dir_all(root) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Lists where to create the runtime directory, best place first:
/// `$XDG_RUNTIME_DIR/zdeck-` and then the system temporary directory as a
/// fallback, or only `/tmp/zd-` without a `$XDG_RUNTIME_DIR` directory.
fn default_parents() -> Vec<(PathBuf, &'static str)> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .map_or_else(
            || vec![(PathBuf::from("/tmp"), "zd-")],
            |dir| vec![(dir, "zdeck-"), (std::env::temp_dir(), "zd-")],
        )
}

fn create_unique_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    let pid = std::process::id();
    for _ in 0..CREATE_ATTEMPTS {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("{prefix}{pid}-{n}"));
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {
                // Guard against a permissive umask-independent mode on exotic filesystems.
                if let Err(err) = fs::set_permissions(&path, Permissions::from_mode(0o700)) {
                    // Best effort: the permission error is the one worth reporting.
                    let _ignored = fs::remove_dir(&path);
                    return Err(err);
                }
                return Ok(path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("no free runtime directory name under {}", parent.display()),
    ))
}

fn validate_nonce(nonce: &str) -> io::Result<()> {
    if !nonce.is_empty()
        && nonce.len() <= MAX_NONCE_LEN
        && nonce.bytes().all(|b| b.is_ascii_hexdigit())
    {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "nonce must be 1-64 hex digits",
        ))
    }
}

fn utf8_path(path: &Path) -> io::Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("runtime path {} is not UTF-8", path.display()),
        )
    })
}

fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "00112233445566778899aabbccddeeff";

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn creates_private_layout_and_cleans_up_on_drop() {
        let parent = tempfile::tempdir().unwrap();
        let dir = RuntimeDir::create_in(parent.path(), "zd-", NONCE, mkfifo_command).unwrap();
        let root = dir.root().to_path_buf();
        let name = root.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with(&format!("zd-{}-", std::process::id())));
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(dir.zdot_dir()), 0o700);
        for fifo in [dir.req_fifo(), dir.rsp_fifo()] {
            assert!(fs::symlink_metadata(fifo).unwrap().file_type().is_fifo());
            assert_eq!(mode(fifo), 0o600);
        }
        for file in [".zshenv", ".zprofile", ".zshrc"] {
            let path = dir.zdot_dir().join(file);
            assert_eq!(mode(&path), 0o600);
            assert!(
                fs::read_to_string(&path)
                    .unwrap()
                    .starts_with("# zdeck shim")
            );
        }
        let rc = fs::read_to_string(dir.zdot_dir().join(".zshrc")).unwrap();
        assert!(rc.contains(NONCE));
        assert!(rc.contains(dir.req_fifo().to_str().unwrap()));
        drop(dir);
        assert!(!root.exists());
    }

    #[test]
    fn explicit_cleanup_removes_directory() {
        let parent = tempfile::tempdir().unwrap();
        let dir = RuntimeDir::create_in(parent.path(), "zdeck-", NONCE, mkfifo_command).unwrap();
        let root = dir.root().to_path_buf();
        dir.cleanup().unwrap();
        assert!(!root.exists());
    }

    #[test]
    fn names_are_unique() {
        let parent = tempfile::tempdir().unwrap();
        let a = RuntimeDir::create_in(parent.path(), "zd-", NONCE, mkfifo_command).unwrap();
        let b = RuntimeDir::create_in(parent.path(), "zd-", NONCE, mkfifo_command).unwrap();
        assert_ne!(a.root(), b.root());
    }

    #[test]
    fn rejects_invalid_nonces() {
        let parent = tempfile::tempdir().unwrap();
        for nonce in ["", "xyz", "abc'; rm -rf ~", &"a".repeat(65)] {
            let err =
                RuntimeDir::create_in(parent.path(), "zd-", nonce, mkfifo_command).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn failed_fifo_creation_removes_partial_directory() {
        let parent = tempfile::tempdir().unwrap();
        let err = RuntimeDir::create_in(parent.path(), "zd-", NONCE, |path: &Path| {
            fs::write(path, b"not a fifo")
        })
        .unwrap_err();
        assert!(err.to_string().contains("not a FIFO"));
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn unusable_first_parent_falls_back_to_the_next_one() {
        let base = tempfile::tempdir().unwrap();
        let good = base.path().join("good");
        fs::create_dir(&good).unwrap();
        let candidates = [
            (base.path().join("missing"), "zdeck-"),
            (good.clone(), "zd-"),
        ];
        let create = |candidates: &[(PathBuf, &str)], nonce: &str| {
            RuntimeDir::create_in_first_usable(
                candidates,
                ShellKind::Zsh,
                nonce,
                false,
                mkfifo_command,
            )
        };
        let dir = create(&candidates, NONCE).unwrap();
        assert_eq!(dir.root().parent(), Some(good.as_path()));
        assert_eq!(mode(dir.root()), 0o700);

        // A failure after `mkdir` falls back too and leaves nothing behind.
        let other = base.path().join("other");
        fs::create_dir(&other).unwrap();
        let mut calls = 0_u32;
        let moved = RuntimeDir::create_in_first_usable(
            &[(other.clone(), "zdeck-"), (good.clone(), "zd-")],
            ShellKind::Zsh,
            NONCE,
            false,
            |path: &Path| {
                calls = calls.saturating_add(1);
                if path.starts_with(&other) {
                    return Err(io::Error::from(io::ErrorKind::Unsupported));
                }
                mkfifo_command(path)
            },
        )
        .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(moved.root().parent(), Some(good.as_path()));
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);

        // When nothing works, the error names every place that was tried.
        let gone = [
            (base.path().join("missing"), "zdeck-"),
            (base.path().join("absent"), "zd-"),
        ];
        let err = create(&gone, NONCE).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        let text = err.to_string();
        assert!(
            text.contains("missing") && text.contains("absent"),
            "{text}"
        );
        // A bad nonce is the caller's mistake, not the directory's.
        let err = create(&candidates, "xyz").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn shell_env_points_at_shim_and_passes_user_zdotdir() {
        let parent = tempfile::tempdir().unwrap();
        let dir = RuntimeDir::create_in(parent.path(), "zd-", NONCE, mkfifo_command).unwrap();
        let env = dir.shell_env(Some(OsStr::new("/home/u/.config/zsh")));
        assert_eq!(env[0], ("ZDOTDIR".into(), dir.zdot_dir().into()));
        assert_eq!(
            env[1],
            (USER_ZDOTDIR_ENV.into(), "/home/u/.config/zsh".into())
        );
        assert_eq!(dir.shell_env(None).len(), 1);
    }

    #[test]
    fn bash_layout_writes_rcfile_without_zdot() {
        let parent = tempfile::tempdir().unwrap();
        let dir = RuntimeDir::create_in_for_shell(
            parent.path(),
            "zd-",
            ShellKind::Bash,
            NONCE,
            true,
            mkfifo_command,
        )
        .unwrap();
        assert_eq!(dir.kind(), ShellKind::Bash);
        assert_eq!(dir.bash_rcfile(), dir.root().join("bashrc"));
        assert_eq!(mode(&dir.bash_rcfile()), 0o600);
        let rc = fs::read_to_string(dir.bash_rcfile()).unwrap();
        assert!(rc.starts_with("# zdeck shim"));
        assert!(rc.contains("/etc/profile"), "login shim sources profiles");
        assert!(!dir.zdot_dir().exists());
        for fifo in [dir.req_fifo(), dir.rsp_fifo()] {
            assert!(fs::symlink_metadata(fifo).unwrap().file_type().is_fifo());
        }
    }

    #[test]
    fn zsh_layout_has_no_bashrc() {
        let parent = tempfile::tempdir().unwrap();
        let dir = RuntimeDir::create_in(parent.path(), "zd-", NONCE, mkfifo_command).unwrap();
        assert_eq!(dir.kind(), ShellKind::Zsh);
        assert!(dir.zdot_dir().join(".zshrc").exists());
        assert!(!dir.bash_rcfile().exists());
    }

    #[test]
    fn default_create_uses_runtime_or_tmp() {
        let dir = RuntimeDir::create(NONCE).unwrap();
        let name = dir.root().file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with("zdeck-") || name.starts_with("zd-"));
        assert_eq!(dir.nonce(), NONCE);
    }
}
