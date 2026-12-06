//! Choosing the hosted shell from flags, `config.toml`, and `$SHELL`.
//!
//! Precedence: `--shell`/`--zsh`/`--bash`, then `shell` in `config.toml`, then
//! Zsh. `$SHELL` is consulted only for `auto`. Nothing here runs a shell.

use std::path::PathBuf;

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

/// Resolves the session shell.
///
/// Returns the shell and, when the config file's `shell` value was unusable
/// and Zsh was used instead, a warning to show.
///
/// # Errors
/// Returns a message when a command-line selector cannot be resolved.
pub fn resolve_session_shell(
    flag: Option<&ShellFlag>,
    config_shell: Option<&str>,
    env_shell: Option<&str>,
) -> Result<(ResolvedShell, Option<String>), String> {
    let explicit = |kind: ShellKind, path: &PathBuf| ResolvedShell {
        kind,
        path: path.clone(),
        source: ShellSource::Flag,
    };
    match flag {
        Some(ShellFlag::Zsh(path)) => return Ok((explicit(ShellKind::Zsh, path), None)),
        Some(ShellFlag::Bash(path)) => return Ok((explicit(ShellKind::Bash, path), None)),
        Some(ShellFlag::Select(selector)) => {
            return resolve_shell(selector, env_shell).map(|shell| (shell, None));
        }
        None => {}
    }
    let Some(value) = config_shell else {
        return Ok((ResolvedShell::default_zsh(), None));
    };
    match ShellSelector::parse(value).and_then(|selector| resolve_shell(&selector, env_shell)) {
        Ok(mut shell) => {
            if shell.source == ShellSource::Flag {
                shell.source = ShellSource::Config;
            }
            Ok((shell, None))
        }
        Err(err) => Ok((
            ResolvedShell::default_zsh(),
            Some(format!("shell = {value:?}: {err}; using zsh")),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_selected_means_plain_zsh() {
        assert_eq!(
            resolve_session_shell(None, None, Some("/bin/bash")),
            Ok((ResolvedShell::default_zsh(), None))
        );
    }

    #[test]
    fn flags_beat_config() {
        let (shell, warning) = resolve_session_shell(
            Some(&ShellFlag::Zsh(PathBuf::from("/opt/my-shell"))),
            Some("bash"),
            None,
        )
        .unwrap();
        assert_eq!(
            (shell.kind, shell.path, shell.source),
            (
                ShellKind::Zsh,
                PathBuf::from("/opt/my-shell"),
                ShellSource::Flag
            )
        );
        assert_eq!(warning, None);

        let (shell, _) = resolve_session_shell(
            Some(&ShellFlag::Bash(PathBuf::from("/usr/local/bin/b5"))),
            None,
            None,
        )
        .unwrap();
        assert_eq!(shell.kind, ShellKind::Bash);

        let (shell, _) = resolve_session_shell(
            Some(&ShellFlag::Select(ShellSelector::Auto)),
            Some("zsh"),
            Some("/bin/bash"),
        )
        .unwrap();
        assert_eq!(
            (shell.kind, shell.source),
            (ShellKind::Bash, ShellSource::EnvShell)
        );
    }

    #[test]
    fn config_selects_shell_or_warns() {
        let (shell, warning) = resolve_session_shell(None, Some("bash"), None).unwrap();
        assert_eq!(
            (shell.kind, shell.source, warning),
            (ShellKind::Bash, ShellSource::Config, None)
        );
        let (shell, warning) = resolve_session_shell(None, Some("/usr/bin/fish"), None).unwrap();
        assert_eq!(shell, ResolvedShell::default_zsh());
        assert!(warning.is_some_and(|w| w.contains("fish")));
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
