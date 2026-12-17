//! Choosing the hosted shell from flags, `config.toml`, `$SHELL`, and `PATH`.
//!
//! Precedence: `--shell`/`--zsh`/`--bash`, then `shell` in `config.toml`, then
//! automatic detection. Detection (also used by `auto`) follows `$SHELL` when
//! it is an absolute path to an executable Zsh or Bash, then looks for `zsh`
//! and then `bash` in the absolute directories of `PATH`. When nothing is
//! found, `zdeck` marks the fallback as missing for the reactor and doctor. Detection checks files only; nothing here runs a shell.
//!
//! The startup block of `zdeck daily` already knows the family, so it uses
//! [`daily_shell`], which never switches between Zsh and Bash.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use zdeck_shell::{
    ResolvedShell, ShellKind, ShellSelector, ShellSource, infer_kind_from_path, resolve_shell,
};

/// Shell requested on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellFlag {
    /// `--shell <auto|zsh|bash|PATH>`.
    Select(ShellSelector),
    /// `--zsh <path>`: this executable is Zsh, whatever its name.
    Zsh(PathBuf),
    /// `--bash <path>`: this executable is Bash, whatever its name.
    Bash(PathBuf),
}

impl ShellFlag {
    /// Flag spelling used in conflict messages.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Select(_) => "--shell",
            Self::Zsh(_) => "--zsh",
            Self::Bash(_) => "--bash",
        }
    }
}

/// File checks that shell detection needs, so tests can supply a fake system.
pub trait ShellHost {
    /// Whether `path` is an executable regular file (symlinks followed).
    fn is_executable(&self, path: &Path) -> bool;
    /// Absolute directories of `PATH`, in order. Empty and relative entries
    /// are left out, because they resolve against the working directory.
    fn path_dirs(&self) -> Vec<PathBuf>;
}

/// The real file system and the `PATH` of this process.
#[derive(Debug, Clone, Default)]
pub struct SystemHost {
    path: Option<OsString>,
}

impl SystemHost {
    /// Reads `PATH` from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            path: std::env::var_os("PATH"),
        }
    }
}

impl ShellHost for SystemHost {
    fn is_executable(&self, path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            meta.is_file()
        }
    }

    fn path_dirs(&self) -> Vec<PathBuf> {
        self.path
            .as_deref()
            .map(|path| {
                std::env::split_paths(path)
                    .filter(|dir| dir.is_absolute())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Picks a shell without an explicit choice.
///
/// Uses `$SHELL` when it is an absolute path that names Zsh or Bash and is
/// executable. A relative `$SHELL` is ignored, since it would resolve against
/// an untrusted working directory. Otherwise looks for `zsh`, then `bash`, on
/// `PATH`. Returns `None` when neither is found.
#[must_use]
pub fn detect_shell(env_shell: Option<&str>, host: &impl ShellHost) -> Option<ResolvedShell> {
    let from_env = env_shell
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && host.is_executable(path))
        .and_then(|path| {
            infer_kind_from_path(&path).map(|kind| ResolvedShell {
                kind,
                path,
                source: ShellSource::EnvShell,
            })
        });
    from_env.or_else(|| {
        let dirs = host.path_dirs();
        [ShellKind::Zsh, ShellKind::Bash]
            .into_iter()
            .find_map(|kind| {
                dirs.iter()
                    .map(|dir| dir.join(kind.as_str()))
                    .find(|candidate| host.is_executable(candidate))
                    .map(|path| ResolvedShell {
                        kind,
                        path,
                        source: ShellSource::Path,
                    })
            })
    })
}

/// [`detect_shell`], or `zsh` from `PATH` when nothing was found.
fn detect_or_zsh(env_shell: Option<&str>, host: &impl ShellHost) -> ResolvedShell {
    detect_shell(env_shell, host).unwrap_or_else(ResolvedShell::default_zsh)
}

/// Picks the executable for `zdeck --daily-start <kind>`.
///
/// Every candidate must be an absolute path to an executable that names `kind`:
/// the `shell` setting, then the `invoking` shell (`--daily-shell`), then
/// `$SHELL`, then the absolute directories of `PATH`. A candidate of the other
/// family is skipped, because the block runs from that family's startup file.
/// Returns `None` when no safe absolute executable is found so daily startup
/// falls back to the plain shell rather than searching relative `PATH` entries.
#[must_use]
pub fn daily_shell(
    kind: ShellKind,
    config_shell: Option<&str>,
    invoking: Option<&Path>,
    env_shell: Option<&str>,
    host: &impl ShellHost,
) -> Option<PathBuf> {
    let usable = |path: &Path| {
        path.is_absolute() && infer_kind_from_path(path) == Some(kind) && host.is_executable(path)
    };
    [
        config_shell.map(Path::new),
        invoking,
        env_shell.map(Path::new),
    ]
    .into_iter()
    .flatten()
    .find(|path| usable(path))
    .map(Path::to_path_buf)
    .or_else(|| {
        host.path_dirs()
            .into_iter()
            .map(|dir| dir.join(kind.as_str()))
            .find(|path| usable(path))
    })
}

/// Parses a `--shell` value, rejecting paths that name neither Zsh nor Bash.
///
/// # Errors
/// Returns a usage message for an empty value or an unrecognized executable.
pub fn parse_shell_value(value: Option<&str>) -> Result<ShellSelector, String> {
    let selector = ShellSelector::parse(value.unwrap_or_default())
        .map_err(|_| "--shell requires auto, zsh, bash, or a path".to_owned())?;
    if let ShellSelector::Path(path) = &selector
        && infer_kind_from_path(path).is_none()
    {
        return Err(format!(
            "--shell {}: cannot tell whether this is zsh or bash; use --zsh <path> or --bash <path>",
            path.display()
        ));
    }
    Ok(selector)
}

/// Resolves the session shell against this process's `PATH` and file system.
///
/// Returns the shell and, when the config file's `shell` value was unusable
/// and detection was used instead, a warning to show.
///
/// # Errors
/// Returns a message when a command-line selector cannot be resolved.
pub fn resolve_session_shell(
    flag: Option<&ShellFlag>,
    config_shell: Option<&str>,
    env_shell: Option<&str>,
) -> Result<(ResolvedShell, Option<String>), String> {
    resolve_session_shell_in(flag, config_shell, env_shell, &SystemHost::from_env())
}

/// [`resolve_session_shell`] with an explicit [`ShellHost`].
///
/// # Errors
/// Returns a message when a command-line selector cannot be resolved.
pub fn resolve_session_shell_in(
    flag: Option<&ShellFlag>,
    config_shell: Option<&str>,
    env_shell: Option<&str>,
    host: &impl ShellHost,
) -> Result<(ResolvedShell, Option<String>), String> {
    let explicit = |kind: ShellKind, path: &PathBuf| ResolvedShell {
        kind,
        path: path.clone(),
        source: ShellSource::Flag,
    };
    match flag {
        Some(ShellFlag::Zsh(path)) => return Ok((explicit(ShellKind::Zsh, path), None)),
        Some(ShellFlag::Bash(path)) => return Ok((explicit(ShellKind::Bash, path), None)),
        Some(ShellFlag::Select(ShellSelector::Auto)) => {
            return Ok((detect_or_zsh(env_shell, host), None));
        }
        Some(ShellFlag::Select(selector)) => {
            return resolve_shell(selector, env_shell).map(|shell| (shell, None));
        }
        None => {}
    }
    let Some(value) = config_shell else {
        return Ok((detect_or_zsh(env_shell, host), None));
    };
    match ShellSelector::parse(value) {
        Ok(ShellSelector::Auto) => Ok((detect_or_zsh(env_shell, host), None)),
        Ok(selector) => match resolve_shell(&selector, env_shell) {
            Ok(mut shell) => {
                shell.source = ShellSource::Config;
                Ok((shell, None))
            }
            Err(err) => Ok(invalid_config(value, &err, env_shell, host)),
        },
        Err(err) => Ok(invalid_config(value, &err, env_shell, host)),
    }
}

/// Falls back to detection for an unusable `shell` setting, with a warning.
fn invalid_config(
    value: &str,
    err: &str,
    env_shell: Option<&str>,
    host: &impl ShellHost,
) -> (ResolvedShell, Option<String>) {
    let shell = detect_or_zsh(env_shell, host);
    let warning = format!("shell = {value:?}: {err}; using {}", shell.kind);
    (shell, Some(warning))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// A fake system: a set of executable files and the `PATH` directories.
    struct FakeHost {
        executables: BTreeSet<PathBuf>,
        path: Vec<PathBuf>,
    }

    impl FakeHost {
        fn new(executables: &[&str], path: &[&str]) -> Self {
            Self {
                executables: executables.iter().map(PathBuf::from).collect(),
                path: path.iter().map(PathBuf::from).collect(),
            }
        }
    }

    impl ShellHost for FakeHost {
        fn is_executable(&self, path: &Path) -> bool {
            self.executables.contains(path)
        }

        fn path_dirs(&self) -> Vec<PathBuf> {
            self.path.clone()
        }
    }

    fn found(kind: ShellKind, path: &str, source: ShellSource) -> ResolvedShell {
        ResolvedShell {
            kind,
            path: PathBuf::from(path),
            source,
        }
    }

    const PATH: &[&str] = &["/usr/local/bin", "/usr/bin", "/bin"];

    fn plain(env: Option<&str>, host: &FakeHost) -> ResolvedShell {
        let (shell, warning) = resolve_session_shell_in(None, None, env, host).unwrap();
        assert_eq!(warning, None);
        shell
    }

    #[test]
    fn plain_zdeck_follows_an_executable_env_shell() {
        let host = FakeHost::new(&["/bin/bash", "/usr/bin/zsh"], PATH);
        assert_eq!(
            plain(Some("/bin/bash"), &host),
            found(ShellKind::Bash, "/bin/bash", ShellSource::EnvShell)
        );
        assert_eq!(
            plain(Some("/usr/bin/zsh"), &host),
            found(ShellKind::Zsh, "/usr/bin/zsh", ShellSource::EnvShell)
        );
    }

    #[test]
    fn plain_zdeck_finds_zsh_then_bash_on_path() {
        let both = FakeHost::new(&["/usr/bin/bash", "/usr/bin/zsh"], PATH);
        let bash_only = FakeHost::new(&["/bin/bash"], PATH);
        let zsh_only = FakeHost::new(&["/usr/local/bin/zsh"], PATH);
        for env in [None, Some("")] {
            assert_eq!(
                plain(env, &both),
                found(ShellKind::Zsh, "/usr/bin/zsh", ShellSource::Path)
            );
            assert_eq!(
                plain(env, &bash_only),
                found(ShellKind::Bash, "/bin/bash", ShellSource::Path)
            );
            assert_eq!(
                plain(env, &zsh_only),
                found(ShellKind::Zsh, "/usr/local/bin/zsh", ShellSource::Path)
            );
        }
    }

    #[test]
    fn unusable_env_shell_falls_back_to_path() {
        let host = FakeHost::new(&["/bin/bash", "/usr/bin/fish", "/tmp/zsh"], PATH);
        for env in [
            "/usr/bin/fish",   // not Zsh or Bash
            "/bin/zsh",        // not installed (inherited from another machine)
            "zsh",             // relative: would resolve against the cwd
            "./zsh",           // relative
            "../tmp/zsh",      // relative, even though /tmp/zsh exists
            "/usr/bin/zshrc/", // a directory-like path that is not executable
        ] {
            assert_eq!(
                plain(Some(env), &host),
                found(ShellKind::Bash, "/bin/bash", ShellSource::Path),
                "SHELL={env}"
            );
        }
    }

    #[test]
    fn nothing_found_asks_for_zsh() {
        let empty = FakeHost::new(&[], PATH);
        assert_eq!(plain(None, &empty), ResolvedShell::default_zsh());
        assert_eq!(
            plain(Some("/bin/bash"), &empty),
            ResolvedShell::default_zsh()
        );
    }

    #[test]
    fn auto_matches_plain_detection() {
        let host = FakeHost::new(&["/bin/bash"], PATH);
        let auto = ShellFlag::Select(ShellSelector::Auto);
        for config in [None, Some("zsh"), Some("auto")] {
            assert_eq!(
                resolve_session_shell_in(Some(&auto), config, Some("/bin/zsh"), &host),
                Ok((found(ShellKind::Bash, "/bin/bash", ShellSource::Path), None))
            );
        }
        assert_eq!(
            resolve_session_shell_in(None, Some("auto"), Some("/bin/bash"), &host),
            Ok((
                found(ShellKind::Bash, "/bin/bash", ShellSource::EnvShell),
                None
            ))
        );
    }

    #[test]
    fn flags_beat_config_and_env() {
        let host = FakeHost::new(&["/bin/bash", "/bin/zsh"], PATH);
        let (shell, warning) = resolve_session_shell_in(
            Some(&ShellFlag::Zsh(PathBuf::from("/opt/my-shell"))),
            Some("bash"),
            Some("/bin/bash"),
            &host,
        )
        .unwrap();
        assert_eq!(
            shell,
            found(ShellKind::Zsh, "/opt/my-shell", ShellSource::Flag)
        );
        assert_eq!(warning, None);

        let (shell, _) = resolve_session_shell_in(
            Some(&ShellFlag::Bash(PathBuf::from("/usr/local/bin/b5"))),
            None,
            Some("/bin/zsh"),
            &host,
        )
        .unwrap();
        assert_eq!(shell.kind, ShellKind::Bash);

        let (shell, _) = resolve_session_shell_in(
            Some(&ShellFlag::Select(ShellSelector::Zsh)),
            Some("bash"),
            Some("/bin/bash"),
            &host,
        )
        .unwrap();
        assert_eq!(shell, found(ShellKind::Zsh, "zsh", ShellSource::Flag));
    }

    #[test]
    fn config_beats_env_and_path() {
        // Explicit names are not probed: a missing shell is reported at spawn.
        let host = FakeHost::new(&["/bin/zsh"], PATH);
        let (shell, warning) =
            resolve_session_shell_in(None, Some("bash"), Some("/bin/zsh"), &host).unwrap();
        assert_eq!(
            (shell, warning),
            (found(ShellKind::Bash, "bash", ShellSource::Config), None)
        );
        let (shell, _) =
            resolve_session_shell_in(None, Some("/opt/bash"), Some("/bin/zsh"), &host).unwrap();
        assert_eq!(
            shell,
            found(ShellKind::Bash, "/opt/bash", ShellSource::Config)
        );
    }

    #[test]
    fn invalid_config_warns_and_detects() {
        let host = FakeHost::new(&["/bin/bash"], PATH);
        let (shell, warning) =
            resolve_session_shell_in(None, Some("/usr/bin/fish"), None, &host).unwrap();
        assert_eq!(
            shell,
            found(ShellKind::Bash, "/bin/bash", ShellSource::Path)
        );
        let warning = warning.expect("warning");
        assert!(
            warning.contains("fish") && warning.ends_with("using bash"),
            "{warning}"
        );

        let (shell, warning) =
            resolve_session_shell_in(None, Some(""), None, &FakeHost::new(&[], PATH)).unwrap();
        assert_eq!(shell, ResolvedShell::default_zsh());
        assert!(warning.is_some_and(|w| w.ends_with("using zsh")));
    }

    #[test]
    fn daily_shell_follows_the_documented_precedence() {
        let host = FakeHost::new(
            &[
                "/opt/homebrew/bin/bash",
                "/opt/homebrew/bin/zsh",
                "/usr/local/bin/bash",
                "/bin/bash",
                "/bin/zsh",
                "/usr/bin/bash",
            ],
            PATH,
        );
        let pick = |config: Option<&str>, invoking: Option<&str>, env: Option<&str>| {
            daily_shell(ShellKind::Bash, config, invoking.map(Path::new), env, &host)
        };
        let brew = "/opt/homebrew/bin/bash";
        let local = "/usr/local/bin/bash";
        let stock = "/bin/bash";
        assert_eq!(
            pick(Some(brew), Some(local), Some(stock)),
            Some(PathBuf::from(brew))
        );
        assert_eq!(
            pick(None, Some(local), Some(stock)),
            Some(PathBuf::from(local))
        );
        assert_eq!(pick(None, None, Some(stock)), Some(PathBuf::from(stock)));
        // `PATH` order, not a fixed location.
        assert_eq!(pick(None, None, None), Some(PathBuf::from(local)));
        // A name, a relative path, a missing file, and the other family never win.
        for unusable in ["bash", "auto", "./bash", "/missing/bash", "/bin/zsh", ""] {
            assert_eq!(
                pick(Some(unusable), Some(unusable), Some(unusable)),
                Some(PathBuf::from(local)),
                "{unusable:?}"
            );
        }
        assert_eq!(
            daily_shell(
                ShellKind::Zsh,
                Some(brew),
                Some(Path::new(local)),
                Some("/opt/homebrew/bin/zsh"),
                &host
            ),
            Some(PathBuf::from("/opt/homebrew/bin/zsh"))
        );
    }

    #[test]
    fn daily_shell_returns_none_when_nothing_is_installed() {
        let host = FakeHost::new(&["/bin/zsh"], PATH);
        assert_eq!(
            daily_shell(ShellKind::Bash, None, None, Some("/bin/zsh"), &host),
            None
        );
    }

    #[test]
    fn system_host_skips_relative_path_entries() {
        let dir = tempfile::tempdir().unwrap();
        let joined = std::env::join_paths([
            PathBuf::new(),
            PathBuf::from("relative/bin"),
            dir.path().to_path_buf(),
        ])
        .unwrap();
        let host = SystemHost { path: Some(joined) };
        assert_eq!(host.path_dirs(), vec![dir.path().to_path_buf()]);
        assert_eq!(SystemHost::default().path_dirs(), Vec::<PathBuf>::new());
    }

    #[cfg(unix)]
    #[test]
    fn system_host_requires_an_executable_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("bash");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        let host = SystemHost {
            path: Some(dir.path().as_os_str().to_owned()),
        };
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!host.is_executable(&script));
        assert_eq!(detect_shell(None, &host), None);
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(host.is_executable(&script));
        assert!(!host.is_executable(dir.path()));
        assert_eq!(
            detect_shell(None, &host),
            Some(ResolvedShell {
                kind: ShellKind::Bash,
                path: script,
                source: ShellSource::Path,
            })
        );
    }

    #[test]
    fn shell_values_are_validated_up_front() {
        assert_eq!(parse_shell_value(Some("bash")), Ok(ShellSelector::Bash));
        assert_eq!(
            parse_shell_value(Some("/bin/zsh")),
            Ok(ShellSelector::Path(PathBuf::from("/bin/zsh")))
        );
        assert!(parse_shell_value(None).is_err());
        assert!(parse_shell_value(Some("")).is_err());
        assert!(parse_shell_value(Some("/usr/bin/fish")).is_err());
    }
}
