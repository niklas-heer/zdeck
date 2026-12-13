//! Shell selection, Bash version tiers, and capability reporting.
//!
//! Everything here is pure: resolving a shell never runs the binary, and
//! [`BashVersion::parse_version`] only parses text the caller already has
//! (for example `bash --version` output gathered by `zdeck doctor`).

use std::fmt;
use std::path::{Path, PathBuf};

/// Shell family hosted by `zdeck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ShellKind {
    /// Zsh with the headless-ZLE bridge (the default).
    #[default]
    Zsh,
    /// GNU Bash 3.2 or later with the Readline `bind -x` bridge.
    Bash,
}

impl ShellKind {
    /// Lowercase name used in flags, config, and reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
        }
    }
}

impl fmt::Display for ShellKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// GNU Bash version triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BashVersion {
    /// Major version (`5` in `5.2.21`).
    pub major: u32,
    /// Minor version (`2` in `5.2.21`).
    pub minor: u32,
    /// Patch level (`21` in `5.2.21`).
    pub patch: u32,
}

impl BashVersion {
    /// Creates a version triple.
    #[must_use]
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parses the first `X.Y[.Z]` version found in `output`.
    ///
    /// Accepts `bash --version` output (`GNU bash, version 5.3.0(1)-release
    /// (x86_64-pc-linux-gnu)`), a bare `$BASH_VERSION` (`3.2.57(1)-release`),
    /// or a plain `5.2.21`. A missing patch level parses as `0`.
    #[must_use]
    pub fn parse_version(output: &str) -> Option<Self> {
        output
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .find_map(Self::parse_triple)
    }

    fn parse_triple(token: &str) -> Option<Self> {
        let mut parts = token.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = match parts.next() {
            Some(patch) => patch.parse().ok()?,
            None => 0,
        };
        Some(Self::new(major, minor, patch))
    }

    /// Whether this version is at least `major.minor`.
    #[must_use]
    pub const fn at_least(self, major: u32, minor: u32) -> bool {
        self.major > major || (self.major == major && self.minor >= minor)
    }
}

impl fmt::Display for BashVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Bash integration tier; each tier includes everything below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BashTier {
    /// Bash 3.2–4.2: unified `eval` submit, no typeahead recovery.
    Tier1Basic,
    /// Bash 4.3–4.4: `READLINE_LINE` typeahead recovery.
    Tier2Typeahead,
    /// Bash 5.0: `EPOCHREALTIME` command durations.
    Tier3Micros,
    /// Bash 5.1+: `PROMPT_COMMAND` array chaining.
    Tier4ArrayPrompt,
}

impl BashTier {
    /// Returns the tier unlocked by `version`.
    #[must_use]
    pub const fn for_version(version: BashVersion) -> Self {
        if version.at_least(5, 1) {
            Self::Tier4ArrayPrompt
        } else if version.at_least(5, 0) {
            Self::Tier3Micros
        } else if version.at_least(4, 3) {
            Self::Tier2Typeahead
        } else {
            Self::Tier1Basic
        }
    }

    /// Tier number, `1` to `4`.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::Tier1Basic => 1,
            Self::Tier2Typeahead => 2,
            Self::Tier3Micros => 3,
            Self::Tier4ArrayPrompt => 4,
        }
    }

    /// Short human-readable label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tier1Basic => "basic",
            Self::Tier2Typeahead => "typeahead recovery",
            Self::Tier3Micros => "microsecond durations",
            Self::Tier4ArrayPrompt => "PROMPT_COMMAND arrays",
        }
    }
}

/// Bash features available to the bridge, derived from the version alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(clippy::struct_excessive_bools)]
pub struct BashCapabilities {
    /// Detected version.
    pub version: BashVersion,
    /// Integration tier.
    pub tier: BashTier,
    /// `READLINE_LINE` lets `bind -x` recover typeahead (4.3+).
    pub typeahead_recovery: bool,
    /// `EPOCHREALTIME` gives microsecond timestamps (5.0+).
    pub epoch_realtime: bool,
    /// Bash 5.0 exits on `eval` syntax errors, so submit needs a parse precheck.
    pub eval_50_precheck: bool,
    /// `PROMPT_COMMAND` may be an array (5.1+).
    pub prompt_command_array: bool,
}

impl BashCapabilities {
    /// Derives the capabilities of `version`.
    #[must_use]
    pub const fn for_version(version: BashVersion) -> Self {
        Self {
            version,
            tier: BashTier::for_version(version),
            typeahead_recovery: version.at_least(4, 3),
            epoch_realtime: version.at_least(5, 0),
            eval_50_precheck: version.major == 5 && version.minor == 0,
            prompt_command_array: version.at_least(5, 1),
        }
    }

    /// One-line summary such as `bash 5.2.21, tier 4 (PROMPT_COMMAND arrays)`.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "bash {}, tier {} ({})",
            self.version,
            self.tier.number(),
            self.tier.label()
        )
    }

    /// Features this version lacks, each with the version that unlocks it.
    #[must_use]
    pub fn missing_notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if !self.typeahead_recovery {
            notes.push(
                "typeahead typed while a command runs is not recovered (needs bash 4.3+)"
                    .to_owned(),
            );
        }
        if !self.epoch_realtime {
            notes.push("command durations use whole seconds (needs bash 5.0+)".to_owned());
        }
        if !self.prompt_command_array {
            notes.push("PROMPT_COMMAND is chained as a string (needs bash 5.1+)".to_owned());
        }
        if self.eval_50_precheck {
            notes
                .push("bash 5.0 exits on eval syntax errors; zdeck prechecks each line".to_owned());
        }
        notes
    }
}

/// Requested shell, from a flag or the config file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ShellSelector {
    /// Follow an absolute `$SHELL` that names Zsh or Bash. [`resolve_shell`]
    /// falls back to Zsh; the CLI first looks for `zsh`, then `bash`, on `PATH`.
    Auto,
    /// `zsh` from `PATH`.
    Zsh,
    /// `bash` from `PATH`.
    Bash,
    /// An explicit executable; its family is inferred from the file name.
    Path(PathBuf),
}

impl ShellSelector {
    /// Parses `auto`, `zsh`, `bash`, or any other non-empty value as a path.
    ///
    /// # Errors
    /// Returns a message when `value` is empty.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "" => Err("shell must be auto, zsh, bash, or a path".to_owned()),
            "auto" => Ok(Self::Auto),
            "zsh" => Ok(Self::Zsh),
            "bash" => Ok(Self::Bash),
            path => Ok(Self::Path(PathBuf::from(path))),
        }
    }
}

/// Where the resolved shell choice came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShellSource {
    /// `--shell`, `--zsh`, or `--bash`.
    Flag,
    /// `shell = "..."` in `config.toml`.
    Config,
    /// `$SHELL`, consulted by [`ShellSelector::Auto`].
    EnvShell,
    /// Found on `PATH` because `$SHELL` named no usable Zsh or Bash.
    Path,
    /// Nothing selected a shell, so `zdeck` uses Zsh.
    Default,
}

/// Shell family, executable, and the origin of that choice.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedShell {
    /// Shell family.
    pub kind: ShellKind,
    /// Executable to spawn (a bare name is looked up on `PATH`).
    pub path: PathBuf,
    /// Where the choice came from.
    pub source: ShellSource,
}

impl ResolvedShell {
    /// `zsh` from `PATH`, used when nothing selects a shell.
    #[must_use]
    pub fn default_zsh() -> Self {
        Self {
            kind: ShellKind::Zsh,
            path: PathBuf::from(ShellKind::Zsh.as_str()),
            source: ShellSource::Default,
        }
    }
}

/// Infers the shell family from the file name of `path` without running it.
///
/// A leading `-` (login-shell `argv[0]`) is ignored, so `/bin/zsh`, `zsh-5.9`,
/// and `-bash` all resolve.
#[must_use]
pub fn infer_kind_from_path(path: &Path) -> Option<ShellKind> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_prefix('-').unwrap_or(name);
    if name.starts_with("zsh") {
        Some(ShellKind::Zsh)
    } else if name.starts_with("bash") {
        Some(ShellKind::Bash)
    } else {
        None
    }
}

/// Resolves `selector` to a shell family and executable.
///
/// Explicit selectors report [`ShellSource::Flag`]; a caller that read the
/// selector from `config.toml` overwrites [`ResolvedShell::source`] with
/// [`ShellSource::Config`]. `env_shell` is the value of `$SHELL`, consulted
/// only by [`ShellSelector::Auto`], which ignores a relative `$SHELL` because
/// it would resolve against an untrusted working directory. Nothing is
/// executed or probed.
///
/// # Errors
/// Returns a message when a [`ShellSelector::Path`] names neither Zsh nor Bash.
pub fn resolve_shell(
    selector: &ShellSelector,
    env_shell: Option<&str>,
) -> Result<ResolvedShell, String> {
    let named = |kind: ShellKind| ResolvedShell {
        kind,
        path: PathBuf::from(kind.as_str()),
        source: ShellSource::Flag,
    };
    match selector {
        ShellSelector::Zsh => Ok(named(ShellKind::Zsh)),
        ShellSelector::Bash => Ok(named(ShellKind::Bash)),
        ShellSelector::Path(path) => infer_kind_from_path(path)
            .map(|kind| ResolvedShell {
                kind,
                path: path.clone(),
                source: ShellSource::Flag,
            })
            .ok_or_else(|| {
                format!(
                    "cannot tell whether {} is zsh or bash; use --zsh <path> or --bash <path>",
                    path.display()
                )
            }),
        ShellSelector::Auto => Ok(env_shell
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .and_then(|path| {
                infer_kind_from_path(&path).map(|kind| ResolvedShell {
                    kind,
                    path,
                    source: ShellSource::EnvShell,
                })
            })
            .unwrap_or_else(ResolvedShell::default_zsh)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bash_version_output() {
        assert_eq!(
            BashVersion::parse_version(
                "GNU bash, version 5.3.20(1)-release (x86_64-pc-linux-gnu)\nCopyright (C) 2025"
            ),
            Some(BashVersion::new(5, 3, 20))
        );
        assert_eq!(
            BashVersion::parse_version("3.2.57(1)-release"),
            Some(BashVersion::new(3, 2, 57))
        );
        assert_eq!(
            BashVersion::parse_version("4.4"),
            Some(BashVersion::new(4, 4, 0))
        );
        assert_eq!(BashVersion::parse_version("no version here"), None);
        assert_eq!(BashVersion::parse_version(""), None);
    }

    #[test]
    fn tiers_follow_version_boundaries() {
        let tier = |major, minor| BashTier::for_version(BashVersion::new(major, minor, 0));
        assert_eq!(tier(3, 2), BashTier::Tier1Basic);
        assert_eq!(tier(4, 2), BashTier::Tier1Basic);
        assert_eq!(tier(4, 3), BashTier::Tier2Typeahead);
        assert_eq!(tier(4, 4), BashTier::Tier2Typeahead);
        assert_eq!(tier(5, 0), BashTier::Tier3Micros);
        assert_eq!(tier(5, 1), BashTier::Tier4ArrayPrompt);
        assert_eq!(tier(5, 3), BashTier::Tier4ArrayPrompt);
        assert_eq!(tier(6, 0), BashTier::Tier4ArrayPrompt);
        assert!(BashTier::Tier1Basic < BashTier::Tier4ArrayPrompt);
    }

    #[test]
    fn capabilities_and_notes() {
        let old = BashCapabilities::for_version(BashVersion::new(3, 2, 57));
        assert!(!old.typeahead_recovery && !old.epoch_realtime && !old.prompt_command_array);
        assert_eq!(old.missing_notes().len(), 3);
        assert_eq!(old.summary(), "bash 3.2.57, tier 1 (basic)");

        let five = BashCapabilities::for_version(BashVersion::new(5, 0, 18));
        assert!(five.eval_50_precheck && five.epoch_realtime && !five.prompt_command_array);
        assert_eq!(five.tier, BashTier::Tier3Micros);

        let new = BashCapabilities::for_version(BashVersion::new(5, 2, 21));
        assert!(!new.eval_50_precheck && new.prompt_command_array && new.typeahead_recovery);
        assert_eq!(new.missing_notes(), Vec::<String>::new());
        assert_eq!(new.summary(), "bash 5.2.21, tier 4 (PROMPT_COMMAND arrays)");
    }

    #[test]
    fn infers_kind_from_basename_only() {
        let infer = |p: &str| infer_kind_from_path(Path::new(p));
        assert_eq!(infer("/bin/zsh"), Some(ShellKind::Zsh));
        assert_eq!(infer("zsh-5.9"), Some(ShellKind::Zsh));
        assert_eq!(infer("-zsh"), Some(ShellKind::Zsh));
        assert_eq!(infer("/opt/homebrew/bin/bash"), Some(ShellKind::Bash));
        assert_eq!(infer("-bash"), Some(ShellKind::Bash));
        assert_eq!(infer("/usr/bin/fish"), None);
        assert_eq!(infer("/zsh/bin/sh"), None);
        assert_eq!(infer(""), None);
    }

    #[test]
    fn resolves_explicit_selectors_without_probing() {
        assert_eq!(
            resolve_shell(&ShellSelector::Zsh, Some("/bin/bash")),
            Ok(ResolvedShell {
                kind: ShellKind::Zsh,
                path: PathBuf::from("zsh"),
                source: ShellSource::Flag,
            })
        );
        assert_eq!(
            resolve_shell(&ShellSelector::Bash, None).map(|r| (r.kind, r.path)),
            Ok((ShellKind::Bash, PathBuf::from("bash")))
        );
        let path = ShellSelector::Path(PathBuf::from("/usr/local/bin/bash"));
        assert_eq!(
            resolve_shell(&path, None).map(|r| (r.kind, r.path)),
            Ok((ShellKind::Bash, PathBuf::from("/usr/local/bin/bash")))
        );
        let err = resolve_shell(&ShellSelector::Path(PathBuf::from("/bin/fish")), None)
            .expect_err("fish is unsupported");
        assert!(err.contains("--zsh") && err.contains("--bash"), "{err}");
    }

    #[test]
    fn auto_follows_env_shell_or_defaults_to_zsh() {
        assert_eq!(
            resolve_shell(&ShellSelector::Auto, Some("/opt/bash-5.3/bin/bash")),
            Ok(ResolvedShell {
                kind: ShellKind::Bash,
                path: PathBuf::from("/opt/bash-5.3/bin/bash"),
                source: ShellSource::EnvShell,
            })
        );
        assert_eq!(
            resolve_shell(&ShellSelector::Auto, Some("/bin/zsh")).map(|r| (r.kind, r.path)),
            Ok((ShellKind::Zsh, PathBuf::from("/bin/zsh")))
        );
        for env in [
            None,
            Some(""),
            Some("/usr/bin/fish"),
            Some("bash"),
            Some("./zsh"),
        ] {
            assert_eq!(
                resolve_shell(&ShellSelector::Auto, env),
                Ok(ResolvedShell::default_zsh())
            );
        }
    }

    #[test]
    fn selector_parse_and_kind_display() {
        assert_eq!(ShellSelector::parse("auto"), Ok(ShellSelector::Auto));
        assert_eq!(ShellSelector::parse("zsh"), Ok(ShellSelector::Zsh));
        assert_eq!(ShellSelector::parse("bash"), Ok(ShellSelector::Bash));
        assert_eq!(
            ShellSelector::parse("/bin/bash"),
            Ok(ShellSelector::Path(PathBuf::from("/bin/bash")))
        );
        assert!(ShellSelector::parse("").is_err());
        assert_eq!(ShellKind::default(), ShellKind::Zsh);
        assert_eq!(ShellKind::Bash.to_string(), "bash");
    }
}
