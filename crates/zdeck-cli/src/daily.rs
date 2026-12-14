//! `zdeck daily`: opt-in startup integration that opens `zdeck` whenever a
//! local interactive Bash or Zsh starts.
//!
//! The integration is one marked block appended to `~/.bashrc` or
//! `${ZDOTDIR:-$HOME}/.zshrc`. Everything outside the markers is preserved byte
//! for byte, every change writes a timestamped backup first, and the block
//! guards against SSH, non-interactive shells, dumb terminals and nesting (the
//! hosted shell sources the same rc file). If `zdeck` fails, the user stays in
//! the plain shell with a hint instead of being locked out.
//!
//! Pure text transforms ([`render_block`], [`insert_block`], [`remove_block`],
//! [`block_state`], [`scan_rc`]) are separate from file I/O ([`DailyEnv`]).

use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead, IsTerminal as _, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use zdeck_shell::ShellKind;

/// First line of the managed block.
pub const BEGIN_MARKER: &str = "# >>> zdeck daily >>>";
const NEEDS_LF: &str = "# zdeck added a final newline above this block";
/// Last line of the managed block.
pub const END_MARKER: &str = "# <<< zdeck daily <<<";
/// Exported inside a daily session so nested shells never start `zdeck` again.
pub const ACTIVE_ENV: &str = "ZDECK_DAILY_ACTIVE";
/// Set to `0` to skip daily startup for one shell (`ZDECK_DAILY=0 bash`).
pub const SKIP_ENV: &str = "ZDECK_DAILY";
/// Infix of backup file names written next to the rc file.
const BACKUP_INFIX: &str = ".zdeck-backup-";

const USAGE: &str = "\
Usage: zdeck daily [<command>] [--shell bash|zsh]

Opens zdeck automatically in local interactive terminals.

Commands:
  (none)     Guided setup: shows the change and asks before writing
  status     Show the rc file, integration state, backups and conflicts
  preview    Print the startup block without changing anything
  enable     Add or refresh the startup block (backs up the rc file first)
  disable    Remove the startup block (backs up the rc file first)
  pause      Skip daily startup everywhere without editing the rc file
  resume     Undo pause
  restore    Confirm replacing the whole file with the newest backup (--yes for scripts)

Escape hatches: run `ZDECK_DAILY=0 bash` (or zsh) for one plain shell,
`zdeck --native` for raw passthrough, or `zdeck daily pause`.
";

/// Whether the rc file contains the managed block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockState {
    /// No markers.
    Absent,
    /// Exactly one well-formed block.
    Present,
    /// Unbalanced or repeated markers; editing is refused.
    Malformed,
}

/// Severity of something found in the rc file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingKind {
    /// A framework that works with daily startup; reported for context.
    Framework,
    /// Something that fights with daily startup and needs a decision.
    Conflict,
}

/// One framework or conflict found in an rc file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Framework or conflict.
    pub kind: FindingKind,
    /// Short name, such as `oh-my-zsh` or `tmux auto-start`.
    pub name: &'static str,
    /// Concrete guidance.
    pub guidance: &'static str,
    /// 1-based line in the rc file.
    pub line: usize,
}

/// Returns the rc file a shell reads for interactive sessions.
#[must_use]
pub fn rc_path(kind: ShellKind, home: &Path, zdotdir: Option<&Path>) -> PathBuf {
    match kind {
        ShellKind::Bash => home.join(".bashrc"),
        ShellKind::Zsh => zdotdir.unwrap_or(home).join(".zshrc"),
    }
}

/// Quotes `text` for POSIX shells.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Renders the managed startup block, ending with a newline.
///
/// `zdeck_bin` is a fixed absolute path. `off_file`
/// is the pause marker.
#[must_use]
pub fn render_block(kind: ShellKind, zdeck_bin: &Path, off_file: &Path) -> String {
    let shell = kind.as_str();
    let bin = shell_quote(&zdeck_bin.display().to_string());
    let off = shell_quote(&off_file.display().to_string());
    format!(
        r#"{BEGIN_MARKER}
# Opens zdeck in local interactive terminals. Added by `zdeck daily enable`.
# Review: zdeck daily status    Remove: zdeck daily disable
# Skip once: {SKIP_ENV}=0 {shell}      Pause everywhere: zdeck daily pause
if [ -z "${{{ACTIVE_ENV}:-}}" ] && [ "${{{SKIP_ENV}:-1}}" != 0 ] && [ ! -e {off} ] \
  && [ -t 0 ] && [ -t 1 ] && [ "${{TERM:-dumb}}" != dumb ] && [ "${{TERM:-}}" != linux ] \
  && [ -z "${{SSH_CONNECTION:-}}${{SSH_CLIENT:-}}${{SSH_TTY:-}}" ] \
  && [ -z "${{INSIDE_EMACS:-}}" ]; then
  case $- in
    *i*)
      __zdeck_bin={bin}
      if [ -x "$__zdeck_bin" ]; then
        export {ACTIVE_ENV}=1
        if "$__zdeck_bin" --daily-start {shell}; then exit 0; else __zdeck_status=$?; fi
        printf 'zdeck daily: zdeck exited with status %s; staying in plain {shell}. Run `zdeck daily status`.\n' "$__zdeck_status" >&2
        unset {ACTIVE_ENV} __zdeck_status
      fi
      unset __zdeck_bin
      ;;
  esac
fi
{END_MARKER}
"#
    )
}

/// Returns the line ranges of marker lines: `(begin_lines, end_lines)`.
fn marker_lines(text: &str) -> (Vec<usize>, Vec<usize>) {
    let mut begins = Vec::new();
    let mut ends = Vec::new();
    for (index, line) in text.lines().enumerate() {
        match line.trim_end() {
            BEGIN_MARKER => begins.push(index),
            END_MARKER => ends.push(index),
            _ => {}
        }
    }
    (begins, ends)
}

/// Classifies the managed block in `text`.
#[must_use]
pub fn block_state(text: &str) -> BlockState {
    match marker_lines(text) {
        (begins, ends) if begins.is_empty() && ends.is_empty() => BlockState::Absent,
        (begins, ends) => match (begins.as_slice(), ends.as_slice()) {
            ([begin], [end]) if begin < end => BlockState::Present,
            _ => BlockState::Malformed,
        },
    }
}

/// Splits `text` into lines that keep their terminators.
fn split_keep(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Returns `text` with the managed block replaced (in place) or appended.
///
/// # Errors
/// Returns an error when the markers are malformed.
pub fn insert_block(text: &str, block: &str) -> Result<String, String> {
    let block =
        if (!text.is_empty() && !text.ends_with('\n') && block_state(text) == BlockState::Absent)
            || text.contains(&format!("{BEGIN_MARKER}\n{NEEDS_LF}\n"))
        {
            block.replacen(BEGIN_MARKER, &format!("{BEGIN_MARKER}\n{NEEDS_LF}"), 1)
        } else {
            block.to_owned()
        };
    match block_state(text) {
        BlockState::Malformed => Err(malformed_message()),
        BlockState::Present => {
            let removed = remove_range(text)?;
            Ok(format!("{}{block}{}", removed.0, removed.1))
        }
        BlockState::Absent => {
            let mut out = text.to_owned();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&block);
            Ok(out)
        }
    }
}

/// Returns `text` without the managed block. Text without a block is returned unchanged.
///
/// # Errors
/// Returns an error when the markers are malformed.
pub fn remove_block(text: &str) -> Result<String, String> {
    match block_state(text) {
        BlockState::Absent => Ok(text.to_owned()),
        BlockState::Malformed => Err(malformed_message()),
        BlockState::Present => {
            let (before, after) = remove_range(text)?;
            // Drop the blank separator line `insert_block` added.
            let before =
                if after.is_empty() && text.contains(&format!("{BEGIN_MARKER}\n{NEEDS_LF}\n")) {
                    before.strip_suffix("\n\n").unwrap_or(&before).to_owned()
                } else if after.is_empty() {
                    before
                        .strip_suffix("\n\n")
                        .map_or_else(|| before.clone(), |b| format!("{b}\n"))
                } else {
                    before
                };
            Ok(format!("{before}{after}"))
        }
    }
}

/// Returns the text before and after the single well-formed block.
fn remove_range(text: &str) -> Result<(String, String), String> {
    let (begins, ends) = marker_lines(text);
    let (Some(&begin), Some(&end)) = (begins.first(), ends.first()) else {
        return Err(malformed_message());
    };
    let lines = split_keep(text);
    let before: String = lines.iter().take(begin).copied().collect();
    let after: String = lines.iter().skip(end.saturating_add(1)).copied().collect();
    Ok((before, after))
}

fn malformed_message() -> String {
    format!(
        "the rc file has unbalanced or repeated `{BEGIN_MARKER}` / `{END_MARKER}` lines; \
         zdeck will not edit it. Delete the leftover lines by hand, \
         then retry"
    )
}

/// Patterns that identify frameworks and conflicts: `(needle, kind, name, guidance, shell)`.
/// `shell` is `None` when the pattern applies to both shells.
type Pattern = (
    &'static str,
    FindingKind,
    &'static str,
    &'static str,
    Option<ShellKind>,
);

const PATTERNS: &[Pattern] = &[
    (
        "oh-my-zsh.sh",
        FindingKind::Framework,
        "oh-my-zsh",
        "works; it loads again inside zdeck, so heavy plugins slow both startups",
        Some(ShellKind::Zsh),
    ),
    (
        "zprezto",
        FindingKind::Framework,
        "prezto",
        "works; zdeck owns line editing, so prezto's editor module has no effect inside zdeck",
        Some(ShellKind::Zsh),
    ),
    (
        "zinit",
        FindingKind::Framework,
        "zinit",
        "works; turbo-mode plugins load inside the hosted shell as usual",
        Some(ShellKind::Zsh),
    ),
    (
        "antidote",
        FindingKind::Framework,
        "antidote",
        "works",
        Some(ShellKind::Zsh),
    ),
    (
        "antigen",
        FindingKind::Framework,
        "antigen",
        "works; consider a faster manager if startup feels slow twice",
        Some(ShellKind::Zsh),
    ),
    (
        "zimfw",
        FindingKind::Framework,
        "zim",
        "works",
        Some(ShellKind::Zsh),
    ),
    (
        "starship init",
        FindingKind::Framework,
        "starship",
        "works; zdeck can render it with `prompt = \"starship\"`",
        None,
    ),
    (
        "bash_it.sh",
        FindingKind::Framework,
        "bash-it",
        "works; its prompt themes render inside zdeck",
        Some(ShellKind::Bash),
    ),
    (
        "oh-my-bash.sh",
        FindingKind::Framework,
        "oh-my-bash",
        "works; its prompt themes render inside zdeck",
        Some(ShellKind::Bash),
    ),
    (
        "p10k-instant-prompt",
        FindingKind::Conflict,
        "p10k instant prompt",
        "draws a prompt before zdeck takes over; set POWERLEVEL9K_INSTANT_PROMPT=off or guard it with `[ -n \"$ZDECK_DAILY_ACTIVE\" ] ||`",
        Some(ShellKind::Zsh),
    ),
    (
        "zsh-autocomplete",
        FindingKind::Conflict,
        "zsh-autocomplete",
        "replaces ZLE widgets that zdeck drives; load it only outside zdeck with `[ -n \"$ZDECK_DAILY_ACTIVE\" ] ||`",
        Some(ShellKind::Zsh),
    ),
    (
        "zsh-vi-mode",
        FindingKind::Conflict,
        "zsh-vi-mode",
        "rebinds every key at startup and fights zdeck's editor; load it only outside zdeck",
        Some(ShellKind::Zsh),
    ),
    (
        "ble.sh",
        FindingKind::Conflict,
        "ble.sh",
        "replaces Readline, which zdeck's bind -x bridge needs; load it only outside zdeck with `[ -n \"$ZDECK_DAILY_ACTIVE\" ] ||`",
        Some(ShellKind::Bash),
    ),
    (
        "bash-preexec",
        FindingKind::Framework,
        "bash-preexec",
        "works; zdeck chains its hooks after existing PROMPT_COMMAND entries",
        Some(ShellKind::Bash),
    ),
    (
        "tmux attach",
        FindingKind::Conflict,
        "tmux auto-start",
        "both try to own new terminals; start tmux outside zdeck or remove the tmux auto-start",
        None,
    ),
    (
        "tmux new",
        FindingKind::Conflict,
        "tmux auto-start",
        "both try to own new terminals; start tmux outside zdeck or remove the tmux auto-start",
        None,
    ),
    (
        "exec tmux",
        FindingKind::Conflict,
        "tmux auto-start",
        "replaces the shell before zdeck starts, so daily startup never runs outside tmux",
        None,
    ),
    (
        "exec zellij",
        FindingKind::Conflict,
        "zellij auto-start",
        "replaces the shell before zdeck starts; zdeck still runs inside zellij panes",
        None,
    ),
    (
        "exec screen",
        FindingKind::Conflict,
        "screen auto-start",
        "replaces the shell before zdeck starts; zdeck still runs inside screen windows",
        None,
    ),
    (
        "exec fish",
        FindingKind::Conflict,
        "exec fish",
        "switches to fish before zdeck starts; zdeck hosts only bash and zsh",
        None,
    ),
    (
        "exec nu",
        FindingKind::Conflict,
        "exec nu",
        "switches to nushell before zdeck starts; zdeck hosts only bash and zsh",
        None,
    ),
];

/// Finds frameworks and conflicts on uncommented lines outside the managed block.
#[must_use]
pub fn scan_rc(kind: ShellKind, text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut inside = false;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line == BEGIN_MARKER {
            inside = true;
            continue;
        }
        if line == END_MARKER {
            inside = false;
            continue;
        }
        if inside || line.starts_with('#') || line.is_empty() {
            continue;
        }
        let code = line.split(" #").next().unwrap_or(line);
        for &(needle, finding, name, guidance, shell) in PATTERNS {
            let applies = shell.is_none_or(|only| only == kind);
            let seen = findings.iter().any(|f: &Finding| f.name == name);
            if applies && !seen && code.contains(needle) {
                findings.push(Finding {
                    kind: finding,
                    name,
                    guidance,
                    line: index.saturating_add(1),
                });
            }
        }
        let manual = (code.starts_with("zdeck") || code.contains("exec zdeck"))
            && !findings.iter().any(|f| f.name == "manual zdeck start");
        if manual {
            findings.push(Finding {
                kind: FindingKind::Conflict,
                name: "manual zdeck start",
                guidance: "starts zdeck without the daily guards (SSH, nesting, failure fallback); remove it and use `zdeck daily enable`",
                line: index.saturating_add(1),
            });
        }
    }
    findings
}

/// Locations and settings used by the file operations.
#[derive(Debug, Clone)]
pub struct DailyEnv {
    /// Home directory.
    pub home: PathBuf,
    /// `$ZDOTDIR`, when set.
    pub zdotdir: Option<PathBuf>,
    /// zdeck config directory (holds the pause marker).
    pub config_dir: PathBuf,
    /// Absolute path of the zdeck binary written into the block.
    pub zdeck_bin: PathBuf,
}

impl DailyEnv {
    /// Builds the environment from `$HOME`, `$ZDOTDIR` and `$XDG_CONFIG_HOME`.
    ///
    /// # Errors
    /// Returns an error when `$HOME` is unset.
    pub fn from_env() -> Result<Self, String> {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = var("HOME").ok_or("zdeck daily: $HOME is not set")?;
        let config_dir = var("XDG_CONFIG_HOME")
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".config"))
            .join("zdeck");
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let zdeck_bin = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("zdeck"))
            .find(|bin| bin.canonicalize().is_ok_and(|p| p == exe))
            .unwrap_or(exe);
        let zdotdir = var("ZDOTDIR");
        for path in [
            &home,
            &config_dir,
            &zdeck_bin,
            zdotdir.as_ref().unwrap_or(&home),
        ] {
            if !path.is_absolute() || path.to_str().is_none_or(|s| s.contains(char::is_control)) {
                return Err("zdeck daily requires absolute, printable paths".into());
            }
        }
        Ok(Self {
            home,
            zdotdir,
            config_dir,
            zdeck_bin,
        })
    }

    /// The rc file for `kind`.
    #[must_use]
    pub fn rc(&self, kind: ShellKind) -> PathBuf {
        rc_path(kind, &self.home, self.zdotdir.as_deref())
    }

    /// The pause marker file.
    #[must_use]
    pub fn off_file(&self) -> PathBuf {
        self.config_dir.join("daily.off")
    }

    /// The startup block for `kind`.
    #[must_use]
    pub fn block(&self, kind: ShellKind) -> String {
        render_block(kind, &self.zdeck_bin, &self.off_file())
    }

    /// Whether daily startup is paused.
    #[must_use]
    pub fn paused(&self) -> bool {
        self.off_file().exists()
    }
}

/// Resolves a symlinked rc file (dotfile managers) to the file actually edited.
fn edit_target(rc: &Path) -> PathBuf {
    match fs::symlink_metadata(rc) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(rc).unwrap_or_else(|_| rc.to_path_buf())
        }
        _ => rc.to_path_buf(),
    }
}

pub fn read_startup(path: &Path) -> Result<String, String> {
    read_rc(&edit_target(path))
}

fn read_rc(path: &Path) -> Result<String, String> {
    read_regular(path).or_else(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            Ok(String::new())
        } else {
            Err(format!("cannot read {}: {e}", path.display()))
        }
    })
}

fn read_regular(path: &Path) -> io::Result<String> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read as _;
    const LIMIT: u64 = 2 * 1024 * 1024;
    let file = fs::File::from(open(
        path,
        OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::RDONLY,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut bytes = Vec::new();
    if file.take(LIMIT + 1).read_to_end(&mut bytes)? > 2 * 1024 * 1024 {
        return Err(io::Error::other("startup file exceeds 2 MiB"));
    }
    String::from_utf8(bytes).map_err(|_| io::Error::other("startup file is not UTF-8"))
}

fn create_private(
    path: &Path,
    text: &str,
    permissions: Option<fs::Permissions>,
) -> Result<(), String> {
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    output
        .write_all(text.as_bytes())
        .and_then(|()| {
            if let Some(mode) = permissions {
                output.set_permissions(mode)?;
            }
            output.sync_all()
        })
        .map_err(|e| {
            let _ = fs::remove_file(path);
            format!("cannot write {}: {e}", path.display())
        })
}

/// Copies `path` to a timestamped backup next to it. Returns `None` when `path` is missing.
fn backup(path: &Path, old: &str) -> Result<Option<PathBuf>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let stamp = jiff::Timestamp::now()
        .strftime("%Y%m%dT%H%M%S%.fZ")
        .to_string();
    let mut name = path.as_os_str().to_owned();
    name.push(format!("{BACKUP_INFIX}{stamp}"));
    let target = PathBuf::from(name);
    create_private(&target, old, None)?;
    Ok(Some(target))
}

/// Writes `text` to `path` via a temporary file and rename, keeping permissions.
fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".zdeck-tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let permissions = fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|m| m.permissions());
    create_private(&tmp, text, permissions)?;
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("cannot replace {}: {err}", path.display())
    })
}

/// Lists backups of `rc`, oldest first.
#[must_use]
pub fn backups(rc: &Path) -> Vec<PathBuf> {
    let target = edit_target(rc);
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}{BACKUP_INFIX}", name.to_string_lossy());
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// Result of an enable, disable or restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// File that was edited (the symlink target when the rc file is a link).
    pub path: PathBuf,
    /// Backup written before the edit.
    pub backup: Option<PathBuf>,
    /// Whether the file content changed.
    pub changed: bool,
}

/// Adds or refreshes the startup block for `kind`.
///
/// # Errors
/// Returns an error for malformed markers or I/O failures.
pub fn enable(env: &DailyEnv, kind: ShellKind) -> Result<Change, String> {
    let path = edit_target(&env.rc(kind));
    let text = read_rc(&path)?;
    let updated = insert_block(&text, &env.block(kind))?;
    apply(&path, &text, &updated)
}

/// Removes the startup block for `kind`.
///
/// # Errors
/// Returns an error for malformed markers or I/O failures.
pub fn disable(env: &DailyEnv, kind: ShellKind) -> Result<Change, String> {
    let path = edit_target(&env.rc(kind));
    let text = read_rc(&path)?;
    let updated = remove_block(&text)?;
    apply(&path, &text, &updated)
}

/// Restores the newest backup of the rc file, backing up the current file first.
///
/// # Errors
/// Returns an error when there is no backup or I/O fails.
pub fn restore(env: &DailyEnv, kind: ShellKind) -> Result<Change, String> {
    let rc = env.rc(kind);
    let latest = backups(&rc)
        .pop()
        .ok_or_else(|| format!("no zdeck backup of {} found", rc.display()))?;
    let path = edit_target(&rc);
    restore_file(&path, &latest)
}

fn restore_file(path: &Path, latest: &Path) -> Result<Change, String> {
    let saved = read_regular(latest).map_err(|e| e.to_string())?;
    let current = read_rc(path)?;
    let mut change = apply(path, &current, &saved)?;
    change.path = latest.to_path_buf();
    Ok(change)
}

fn apply(path: &Path, old: &str, new: &str) -> Result<Change, String> {
    if old == new {
        return Ok(Change {
            path: path.to_path_buf(),
            backup: None,
            changed: false,
        });
    }
    if read_rc(path)? != old {
        return Err("startup file changed during edit, retry the command".into());
    }
    let backup = backup(path, old)?;
    write_atomic(path, new)?;
    Ok(Change {
        path: path.to_path_buf(),
        backup,
        changed: true,
    })
}

/// Creates the pause marker.
///
/// # Errors
/// Returns an error when the marker cannot be written.
pub fn pause(env: &DailyEnv) -> Result<(), String> {
    let off = env.off_file();
    write_atomic(&off, "Delete this file or run `zdeck daily resume`.\n")
}

/// Removes the pause marker.
///
/// # Errors
/// Returns an error when the marker exists but cannot be removed.
pub fn resume(env: &DailyEnv) -> Result<(), String> {
    match fs::remove_file(env.off_file()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot remove {}: {err}", env.off_file().display())),
    }
}

/// Builds the `status` report for `kind`.
#[must_use]
pub fn status_text(env: &DailyEnv, kind: ShellKind) -> String {
    let rc = env.rc(kind);
    let target = edit_target(&rc);
    let mut out = String::new();
    let _ = writeln!(out, "zdeck daily ({kind})");
    let _ = writeln!(out, "rc file:  {}", rc.display());
    if target != rc {
        let _ = writeln!(
            out,
            "          symlink to {} (edits go there)",
            target.display()
        );
    }
    let text = read_rc(&target);
    let (state, findings) = match &text {
        Ok(text) => (
            state_label(block_state(text), env.paused()),
            scan_rc(kind, text),
        ),
        Err(err) => (err.clone(), Vec::new()),
    };
    let _ = writeln!(out, "state:    {state}");
    if text
        .as_deref()
        .is_ok_and(|t| block_state(t) == BlockState::Present)
        && text.as_deref().is_ok_and(|t| !t.contains(&env.block(kind)))
    {
        let _ = writeln!(
            out,
            "          block differs from this zdeck build; run `zdeck daily enable` to refresh it"
        );
    }
    if std::env::var_os(ACTIVE_ENV).is_some() {
        let _ = writeln!(
            out,
            "session:  this shell runs inside a daily zdeck session"
        );
    }
    if kind == ShellKind::Bash
        && let Some(note) = bash_profile_note(&env.home)
    {
        let _ = writeln!(out, "note:     {note}");
    }
    for finding in &findings {
        let label = match finding.kind {
            FindingKind::Framework => "found",
            FindingKind::Conflict => "conflict",
        };
        let _ = writeln!(
            out,
            "{label:<9} {} (line {}): {}",
            finding.name, finding.line, finding.guidance
        );
    }
    let list = backups(&rc);
    match list.last() {
        Some(latest) => {
            let _ = writeln!(
                out,
                "backups:  {} (newest {})",
                list.len(),
                latest.display()
            );
        }
        None => {
            let _ = writeln!(out, "backups:  none");
        }
    }
    out
}

fn state_label(state: BlockState, paused: bool) -> String {
    match (state, paused) {
        (BlockState::Absent, _) => "disabled (no startup block)".to_owned(),
        (BlockState::Present, false) => "enabled".to_owned(),
        (BlockState::Present, true) => {
            "enabled but paused (`zdeck daily resume` to continue)".to_owned()
        }
        (BlockState::Malformed, _) => format!("broken: {}", malformed_message()),
    }
}

/// Warns when a login Bash would skip `~/.bashrc` (macOS terminals start login shells).
#[must_use]
pub fn bash_profile_note(home: &Path) -> Option<String> {
    let profile = home.join(".bash_profile");
    let text = read_regular(&edit_target(&profile)).ok()?;
    (!text.contains("bashrc")).then(|| {
        format!(
            "{} does not source ~/.bashrc, so login shells skip daily startup; add `[ -f ~/.bashrc ] && . ~/.bashrc`",
            profile.display()
        )
    })
}

/// Parsed `zdeck daily` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// Subcommand, or `None` for the guided flow.
    pub command: Option<String>,
    /// Explicit `--shell`.
    pub shell: Option<ShellKind>,
    pub yes: bool,
}

/// Parses `zdeck daily` arguments (without the leading `daily`).
///
/// # Errors
/// Returns a usage error.
pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        command: None,
        shell: None,
        yes: false,
    };
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        let value = match arg {
            "--shell" => Some(iter.next().ok_or("--shell needs bash or zsh")?),
            _ => arg.strip_prefix("--shell="),
        };
        if let Some(value) = value {
            parsed.shell = Some(match value {
                "bash" => ShellKind::Bash,
                "zsh" => ShellKind::Zsh,
                other => {
                    return Err(format!(
                        "zdeck daily supports --shell bash or zsh, not {other:?}"
                    ));
                }
            });
            continue;
        }
        match arg {
            "--yes" => parsed.yes = true,
            "-h" | "--help" | "help" => parsed.command = Some("help".to_owned()),
            "status" | "preview" | "enable" | "disable" | "pause" | "resume" | "restore"
                if parsed.command.is_none() =>
            {
                parsed.command = Some(arg.to_owned());
            }
            other => {
                return Err(format!(
                    "unexpected argument {other:?} for zdeck daily\n\n{USAGE}"
                ));
            }
        }
    }
    if parsed.yes && parsed.command.as_deref() != Some("restore") {
        return Err("--yes is only valid for restore".into());
    }
    Ok(parsed)
}

/// Picks the shell from `--shell`, then `$SHELL`'s file name.
fn pick_shell(flag: Option<ShellKind>, env_shell: Option<&str>) -> Result<ShellKind, String> {
    if let Some(kind) = flag {
        return Ok(kind);
    }
    match env_shell.and_then(|s| Path::new(s).file_name()).and_then(|n| n.to_str()) {
        Some("bash") => Ok(ShellKind::Bash),
        Some("zsh") => Ok(ShellKind::Zsh),
        _ => Err("zdeck daily: cannot tell your login shell from $SHELL; pass --shell bash or --shell zsh".to_owned()),
    }
}

/// Entry point for `zdeck daily`.
///
/// # Errors
/// Returns a message for the caller to print.
pub fn run(args: &[String]) -> Result<(), String> {
    let parsed = parse_args(args)?;
    if parsed.command.as_deref() == Some("help") {
        return emit(USAGE);
    }
    let env = DailyEnv::from_env()?;
    let kind = pick_shell(parsed.shell, std::env::var("SHELL").ok().as_deref())?;
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let mut out = Vec::new();
    match parsed.command.as_deref() {
        None => {
            let stdin = io::stdin();
            return guided(
                &env,
                kind,
                interactive,
                &mut stdin.lock(),
                &mut io::stdout().lock(),
            );
        }
        Some("restore") if !parsed.yes => {
            let rc = env.rc(kind);
            let latest = backups(&rc).pop().ok_or("no zdeck backup found")?;
            eprintln!(
                "Replace all of {} with {}? This can discard later edits or re-enable startup.",
                rc.display(),
                latest.display()
            );
            if !interactive {
                return Err("restore needs confirmation at a terminal or --yes".into());
            }
            eprint!("Restore [y/N] ");
            let mut answer = String::new();
            io::stdin()
                .read_line(&mut answer)
                .map_err(|e| e.to_string())?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                return emit("No changes.\n");
            }
            return emit(&describe(
                &restore_file(&edit_target(&rc), &latest)?,
                "restored",
                "already matches",
            ));
        }
        Some(command) => execute(&env, kind, command, &mut out)?,
    }
    emit(&String::from_utf8_lossy(&out))
}

/// Writes to stdout, ignoring a closed pipe.
fn emit(text: &str) -> Result<(), String> {
    match io::stdout().lock().write_all(text.as_bytes()) {
        Err(err) if err.kind() != io::ErrorKind::BrokenPipe => Err(err.to_string()),
        _ => Ok(()),
    }
}

/// Runs one explicit subcommand, writing its report to `out`.
///
/// # Errors
/// Returns a message when the command fails.
pub fn execute(
    env: &DailyEnv,
    kind: ShellKind,
    command: &str,
    out: &mut impl Write,
) -> Result<(), String> {
    let text = match command {
        "status" => status_text(env, kind),
        "preview" => env.block(kind),
        "enable" => {
            let change = enable(env, kind)?;
            let mut text = describe(
                &change,
                "added the startup block to",
                "startup block already up to date in",
            );
            if env.paused() {
                text.push_str("daily startup is paused; run `zdeck daily resume` to turn it on\n");
            }
            text.push_str("open a new terminal to start zdeck; undo with `zdeck daily disable`\n");
            text
        }
        "disable" => describe(
            &disable(env, kind)?,
            "removed the startup block from",
            "no startup block in",
        ),
        "restore" => describe(&restore(env, kind)?, "restored", "already matches"),
        "pause" => {
            pause(env)?;
            format!("paused: new terminals open plain {kind}; `zdeck daily resume` undoes this\n")
        }
        "resume" => {
            resume(env)?;
            "resumed: new terminals open zdeck again\n".to_owned()
        }
        other => return Err(format!("unknown zdeck daily command {other:?}")),
    };
    out.write_all(text.as_bytes())
        .map_err(|err| err.to_string())
}

fn describe(change: &Change, did: &str, same: &str) -> String {
    let mut text = if change.changed {
        format!("{did} {}\n", change.path.display())
    } else {
        format!("{same} {}\n", change.path.display())
    };
    if let Some(backup) = &change.backup {
        let _ = writeln!(text, "backup: {}", backup.display());
    }
    text
}

/// Guided setup: shows status and the change, then asks before writing.
///
/// Without a terminal it only prints and explains the explicit commands.
///
/// # Errors
/// Returns a message when a confirmed change fails.
pub fn guided(
    env: &DailyEnv,
    kind: ShellKind,
    interactive: bool,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<(), String> {
    let mut say = |text: &str| {
        out.write_all(text.as_bytes())
            .map_err(|err| err.to_string())
    };
    say(&status_text(env, kind))?;
    let rc = env.rc(kind);
    let state = read_rc(&edit_target(&rc)).map(|text| block_state(&text))?;
    if state == BlockState::Malformed {
        return say("\nFix the rc file first; nothing was changed.\n");
    }
    if !interactive {
        return say(
            "\nNo terminal attached, so nothing was changed.\nReview with `zdeck daily preview`, then run `zdeck daily enable` (or `disable`).\n",
        );
    }
    let (question, command) = match (state, env.paused()) {
        (BlockState::Present, true) => (
            "\nDaily startup is paused. Resume it? [y/N] ".to_owned(),
            "resume",
        ),
        (BlockState::Present, false) => (
            format!("\nRemove the startup block from {}? [y/N] ", rc.display()),
            "disable",
        ),
        _ => (
            format!(
                "\nThis block will be appended to {} (a backup is saved first):\n\n{}\nAdd it? [y/N] ",
                rc.display(),
                env.block(kind)
            ),
            "enable",
        ),
    };
    say(&question)?;
    out.flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    input
        .read_line(&mut answer)
        .map_err(|err| err.to_string())?;
    if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
        return out
            .write_all(b"Nothing changed.\n")
            .map_err(|e| e.to_string());
    }
    let mut report = Vec::new();
    execute(env, kind, command, &mut report)?;
    out.write_all(&report).map_err(|e| e.to_string())
}
