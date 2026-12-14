//! `zdeck config check|backup|restore|migrate`: inspect, protect, repair and
//! migrate the settings file.
//!
//! Every command reads the config file without changing it unless the user
//! passes `--yes`. Writes always take a backup first, keep comments and keys
//! zdeck does not know, refuse to follow symlinks, and replace the file
//! atomically only when it still holds what was read. Output names keys, never
//! values, because abbreviations and history filters can hold secrets.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use jiff::Timestamp;
use serde_json::json;
use toml_edit::{DocumentMut, Item, Value};
use zdeck_core::DeckConfig;
use zdeck_providers::plugin::Capability;

use crate::config::FileConfig;

/// Largest config or backup file the commands read (1 MiB).
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
/// Directory next to the config file that holds backups.
pub const BACKUP_DIR: &str = "backups";

const USAGE: &str = "use config check [--json], config backup, config restore [<backup>|latest] [--yes] or config migrate [--yes], each with an optional --config <path>";

static TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

/// A parsed `zdeck config` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// Explicit `--config` path, if given.
    pub config: Option<PathBuf>,
    /// The subcommand.
    pub action: Action,
}

/// `zdeck config` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Report problems without changing anything.
    Check {
        /// Print a JSON report instead of text.
        json: bool,
    },
    /// Copy the config into the backup directory.
    Backup,
    /// List backups, or restore one.
    Restore {
        /// `latest`, a backup name, or a path. `None` lists backups.
        from: Option<String>,
        /// Actually replace the config.
        yes: bool,
    },
    /// Preview or apply migrations.
    Migrate {
        /// Actually rewrite the config.
        yes: bool,
    },
}

/// Runs `zdeck config ...`. `args` are the arguments after `config`
/// (a leading `config` is skipped too).
///
/// # Errors
///
/// Returns a message for usage errors, refused or failed writes, and for
/// `check` when it finds at least one error.
pub fn run(args: &[String]) -> Result<(), String> {
    let invocation = parse(args)?;
    let path = locate(invocation.config)?;
    let text = match invocation.action {
        Action::Check { json } => {
            let report = check(&path);
            let text = if json {
                format!("{:#}\n", report.to_json())
            } else {
                report.render()
            };
            emit(&text)?;
            let errors = report.count(Severity::Error);
            return if errors == 0 {
                Ok(())
            } else {
                Err(format!(
                    "config check found {errors} {}",
                    plural(errors, "error", "errors")
                ))
            };
        }
        Action::Backup => backup_command(&path, Timestamp::now())?,
        Action::Restore { from: None, .. } => list_command(&path)?,
        Action::Restore {
            from: Some(from),
            yes,
        } => restore_command(&path, &from, yes, Timestamp::now())?,
        Action::Migrate { yes } => migrate_command(&path, yes, Timestamp::now())?,
    };
    emit(&text)
}

/// Writes `text` to stdout, treating a closed pipe as success.
fn emit(text: &str) -> Result<(), String> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(err) if err.kind() != io::ErrorKind::BrokenPipe => {
            Err(format!("cannot write output: {err}"))
        }
        _ => Ok(()),
    }
}

/// Parses the arguments after `config`.
///
/// # Errors
///
/// Returns a usage message for unknown or repeated arguments.
pub fn parse(args: &[String]) -> Result<Invocation, String> {
    let mut iter = args.iter().map(String::as_str).peekable();
    if iter.peek() == Some(&"config") {
        iter.next();
    }
    let sub = iter.next().ok_or_else(|| USAGE.to_owned())?;
    let mut config = None;
    let mut json = false;
    let mut yes = false;
    let mut positional: Option<String> = None;
    while let Some(arg) = iter.next() {
        let value = if arg == "--config" {
            Some(iter.next().ok_or("--config needs a path")?)
        } else {
            arg.strip_prefix("--config=")
        };
        if let Some(value) = value {
            if value.is_empty() {
                return Err("--config needs a path".into());
            }
            if config.replace(PathBuf::from(value)).is_some() {
                return Err("--config given twice".into());
            }
            continue;
        }
        match (sub, arg) {
            ("check", "--json") => json = true,
            ("restore" | "migrate", "--yes" | "-y") => yes = true,
            ("restore", other) if !other.starts_with('-') && positional.is_none() => {
                positional = Some(other.to_owned());
            }
            _ => return Err(format!("unknown config {sub} argument '{arg}'")),
        }
    }
    let action = match sub {
        "check" => Action::Check { json },
        "backup" => Action::Backup,
        "restore" => {
            if yes && positional.is_none() {
                return Err("config restore --yes needs a backup name or 'latest'".into());
            }
            Action::Restore {
                from: positional,
                yes,
            }
        }
        "migrate" => Action::Migrate { yes },
        other => return Err(format!("unknown config command '{other}'; {USAGE}")),
    };
    Ok(Invocation { config, action })
}

/// Returns the config file the commands act on: the explicit path, or the
/// default `config.toml`, or `config.mr` when only that exists.
///
/// # Errors
///
/// Returns a message when no path can be derived from the environment.
pub fn locate(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    let toml = FileConfig::default_path()
        .ok_or("cannot find the config: set HOME or XDG_CONFIG_HOME, or pass --config <path>")?;
    let morrow = toml.with_extension("mr");
    if fs::symlink_metadata(&toml).is_err() && fs::symlink_metadata(&morrow).is_ok() {
        return Ok(morrow);
    }
    Ok(toml)
}

fn is_morrow(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mr"))
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// What sits at the config path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// Nothing: zdeck uses defaults.
    Missing,
    /// A regular file.
    File,
    /// A symbolic link (to anything).
    Symlink,
    /// A directory, FIFO, socket or device.
    Other,
}

/// Describes `path` without following a final symlink.
///
/// # Errors
///
/// Returns a message when the entry cannot be inspected.
pub fn entry(path: &Path) -> Result<Entry, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Ok(Entry::Symlink),
        Ok(meta) if meta.is_file() => Ok(Entry::File),
        Ok(_) => Ok(Entry::Other),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Entry::Missing),
        Err(err) => Err(format!("cannot inspect {}: {err}", path.display())),
    }
}

/// Reads a regular file of at most [`MAX_CONFIG_BYTES`], following symlinks
/// only when `follow` is set.
fn read_bounded(path: &Path, follow: bool) -> Result<Vec<u8>, String> {
    let shown = path.display();
    match entry(path)? {
        Entry::Missing => return Err(format!("{shown} does not exist")),
        Entry::Symlink if !follow => {
            return Err(format!(
                "{shown} is a symlink; refusing to use it. Pass --config with the file it points to"
            ));
        }
        Entry::Other => return Err(format!("{shown} is not a regular file")),
        Entry::File | Entry::Symlink => {}
    }
    let file = File::open(path).map_err(|err| format!("cannot read {shown}: {err}"))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("cannot read {shown}: {err}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read {shown}: {err}"))?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_CONFIG_BYTES) {
        return Err(format!("{shown} is larger than 1 MiB; refusing to use it"));
    }
    Ok(bytes)
}

/// Converts a TOML parse span start into a 1-based line and column.
fn line_col(source: &str, offset: usize) -> (usize, usize) {
    let before = source.get(..offset).unwrap_or(source);
    let line = before.matches('\n').count().saturating_add(1);
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |tail| tail.chars().count())
        .saturating_add(1);
    (line, column)
}

/// Makes a parser or validation message safe to print: drops control
/// characters, keeps the first line, and hides quoted values, which may be
/// secrets copied from the file.
#[must_use]
pub fn sanitize(message: &str) -> String {
    let first = message
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut out = String::new();
    let mut in_quote = false;
    let mut hide_tick = first.starts_with("unknown variant `");
    let mut in_tick = false;
    for ch in first.chars() {
        match ch {
            '"' => {
                if !in_quote {
                    out.push_str("\"…\"");
                }
                in_quote = !in_quote;
            }
            '`' if hide_tick => {
                if in_tick {
                    hide_tick = false;
                    out.push_str("…`");
                } else {
                    out.push('`');
                }
                in_tick = !in_tick;
            }
            _ if in_quote || in_tick => {}
            _ if ch.is_control() => out.push(' '),
            _ => out.push(ch),
        }
    }
    out.trim().chars().take(240).collect()
}

/// Makes a key name safe to print.
fn shown_key(key: &str) -> String {
    let clean: String = key
        .chars()
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .take(64)
        .collect();
    if clean.chars().count() < key.chars().count() {
        format!("{clean}…")
    } else {
        clean
    }
}

/// Parses TOML into the zdeck schema, returning a printable error with its
/// location and no file content.
fn parse_schema(source: &str) -> Result<FileConfig, String> {
    toml::from_str::<FileConfig>(source)
        .map(|_| ())
        .map_err(|err| {
            let at = err.span().map(|span| line_col(source, span.start));
            let message = sanitize(err.message());
            match at {
                Some((line, column)) => format!("line {line}, column {column}: {message}"),
                None => message,
            }
        })?;
    // `from_toml` also clamps numbers, which every later comparison relies on.
    FileConfig::from_toml(source).map_err(|_| "invalid config".to_owned())
}

/// Validates a config text the way zdeck would load it.
fn validate(source: &str, morrow: bool, origin: &Path) -> Result<FileConfig, String> {
    if morrow {
        FileConfig::from_morrow(source, Some(origin)).map_err(|err| sanitize(&err.to_string()))
    } else {
        parse_schema(source)
    }
}

// ---------------------------------------------------------------------------
// Check
// ---------------------------------------------------------------------------

/// Finding severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Informational.
    Info,
    /// zdeck works, but something is ignored or adjusted.
    Warning,
    /// zdeck cannot use the file as written.
    Error,
}

impl Severity {
    const fn label(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warn",
            Self::Error => "error",
        }
    }
}

/// One `check` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// How serious it is.
    pub severity: Severity,
    /// Stable machine-readable code.
    pub code: &'static str,
    /// Key path, when the finding is about one key.
    pub key: Option<String>,
    /// Human explanation. Never contains config values.
    pub message: String,
}

impl Finding {
    fn new(severity: Severity, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            severity,
            code,
            key: None,
            message: message.into(),
        }
    }

    fn at(mut self, key: &str) -> Self {
        self.key = Some(shown_key(key));
        self
    }
}

/// Result of [`check`].
#[derive(Debug, Clone)]
pub struct Report {
    /// Config path inspected.
    pub path: PathBuf,
    /// Whether the file exists.
    pub exists: bool,
    /// Whether it is a Morrow `.mr` config.
    pub morrow: bool,
    /// Problems and notes, in discovery order.
    pub findings: Vec<Finding>,
    /// Migrations `zdeck config migrate` would apply.
    pub migrations: Vec<Migration>,
    /// Existing backups, oldest first.
    pub backups: Vec<Backup>,
}

impl Report {
    /// Counts findings of `severity`.
    #[must_use]
    pub fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.severity == severity)
            .count()
    }

    /// Renders the plain-text report.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        let format = if self.morrow { "Morrow" } else { "TOML" };
        let _ = writeln!(out, "Config: {} ({format})", self.path.display());
        if self.findings.is_empty() {
            let _ = writeln!(out, "  ok     no problems found");
        }
        for finding in &self.findings {
            let key = finding
                .key
                .as_deref()
                .map(|key| format!("{key}: "))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  {:<6} {key}{}",
                finding.severity.label(),
                finding.message
            );
        }
        if !self.migrations.is_empty() {
            let _ = writeln!(
                out,
                "Migrations: {} pending. Preview them with `zdeck config migrate`.",
                self.migrations.len()
            );
            for migration in &self.migrations {
                let _ = writeln!(out, "  {}: {}", migration.key, migration.message);
            }
        }
        match self.backups.last() {
            Some(latest) => {
                let _ = writeln!(
                    out,
                    "Backups: {} (latest {})",
                    self.backups.len(),
                    latest.name
                );
            }
            None => {
                let _ = writeln!(
                    out,
                    "Backups: none yet. Create one with `zdeck config backup`."
                );
            }
        }
        let errors = self.count(Severity::Error);
        let warnings = self.count(Severity::Warning);
        let _ = writeln!(
            out,
            "Result: {errors} {}, {warnings} {}",
            plural(errors, "error", "errors"),
            plural(warnings, "warning", "warnings")
        );
        out
    }

    /// Builds the JSON report.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "path": self.path.display().to_string(),
            "exists": self.exists,
            "format": if self.morrow { "morrow" } else { "toml" },
            "ok": self.count(Severity::Error) == 0,
            "findings": self.findings.iter().map(|finding| json!({
                "severity": finding.severity.label(),
                "code": finding.code,
                "key": finding.key,
                "message": finding.message,
            })).collect::<Vec<_>>(),
            "migrations": self.migrations.iter().map(|migration| json!({
                "id": migration.id,
                "key": migration.key,
                "message": migration.message,
            })).collect::<Vec<_>>(),
            "backups": {
                "dir": backup_dir(&self.path).display().to_string(),
                "count": self.backups.len(),
                "latest": self.backups.last().map(|backup| backup.name.clone()),
            },
        })
    }
}

const fn plural(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

/// Inspects the config at `path` without changing anything.
#[must_use]
pub fn check(path: &Path) -> Report {
    let morrow = is_morrow(path);
    let mut report = Report {
        path: path.to_path_buf(),
        exists: false,
        morrow,
        findings: Vec::new(),
        migrations: Vec::new(),
        backups: Vec::new(),
    };
    match list_backups(path) {
        Ok(backups) => report.backups = backups,
        Err(message) => report
            .findings
            .push(Finding::new(Severity::Warning, "backups", message)),
    }
    report.findings.extend(stale_temp_files(path));
    let kind = match entry(path) {
        Ok(kind) => kind,
        Err(message) => {
            report
                .findings
                .push(Finding::new(Severity::Error, "unreadable", message));
            return report;
        }
    };
    match kind {
        Entry::Missing => {
            report.findings.push(Finding::new(
                Severity::Info,
                "missing",
                "no config file; zdeck uses built-in defaults",
            ));
            return report;
        }
        Entry::Other => {
            report.exists = true;
            report.findings.push(Finding::new(
                Severity::Error,
                "not_a_file",
                "the config path is not a regular file",
            ));
            return report;
        }
        Entry::Symlink => {
            let target = fs::read_link(path)
                .map(|target| target.display().to_string())
                .unwrap_or_default();
            report.findings.push(Finding::new(
                Severity::Warning,
                "symlink",
                format!(
                    "the config is a symlink to {target}; restore and migrate refuse symlinks, so pass --config with the real file"
                ),
            ));
        }
        Entry::File => {}
    }
    report.exists = true;
    let bytes = match read_bounded(path, true) {
        Ok(bytes) => bytes,
        Err(message) => {
            report
                .findings
                .push(Finding::new(Severity::Error, "unreadable", message));
            return report;
        }
    };
    report.findings.extend(permission_findings(path));
    let Ok(source) = String::from_utf8(bytes) else {
        report.findings.push(Finding::new(
            Severity::Error,
            "encoding",
            "the config is not valid UTF-8",
        ));
        return report;
    };
    if morrow {
        if let Err(message) = validate(&source, true, path) {
            report
                .findings
                .push(Finding::new(Severity::Error, "morrow", message));
        }
        return report;
    }
    check_toml(&source, &mut report);
    report
}

/// Checks the TOML syntax, unknown keys, schema and theme of `source`.
fn check_toml(source: &str, report: &mut Report) {
    let doc = match source.parse::<DocumentMut>() {
        Ok(doc) => doc,
        Err(err) => {
            let at = err
                .span()
                .map(|span| line_col(source, span.start))
                .map(|(line, column)| format!("line {line}, column {column}: "))
                .unwrap_or_default();
            report.findings.push(Finding::new(
                Severity::Error,
                "syntax",
                format!(
                    "{at}{}; zdeck ignores the whole file. Fix it or run `zdeck config restore latest`",
                    sanitize(err.message())
                ),
            ));
            return;
        }
    };
    report.findings.extend(unknown_keys(&doc));
    match parse_schema(source) {
        Ok(config) => {
            report.findings.extend(abbr_findings(&doc, &config));
            let rejected = config.key_aliases().1.len();
            if rejected > 0 {
                report.findings.push(
                    Finding::new(
                        Severity::Warning,
                        "shortcut",
                        format!("{rejected} skipped shortcuts. Run zdeck doctor for details."),
                    )
                    .at("keys"),
                );
            }
            if let Err(err) = config.try_resolve_theme() {
                report.findings.push(
                    Finding::new(
                        Severity::Warning,
                        "theme",
                        format!(
                            "{}; zdeck falls back to terminal colors",
                            sanitize(&err.to_string())
                        ),
                    )
                    .at("theme"),
                );
            }
        }
        Err(message) => {
            let optional_only = {
                let mut trimmed = doc.clone();
                for name in ["statusbar", "keys", "accessibility"] {
                    trimmed.remove(name);
                }
                parse_schema(&trimmed.to_string()).is_ok()
            };
            let statusbar_only = doc.get("statusbar").is_some() && {
                let mut trimmed = doc;
                trimmed.remove("statusbar");
                parse_schema(&trimmed.to_string()).is_ok()
            };
            let consequence = if statusbar_only {
                "the status bar falls back to its defaults; other settings still load"
            } else if optional_only {
                "invalid optional sections use defaults. Other settings still load"
            } else {
                "zdeck ignores the whole file until this is fixed"
            };
            report.findings.push(Finding::new(
                Severity::Error,
                "schema",
                format!("{message}; {consequence}"),
            ));
        }
    }
    report.migrations = plan_migrations(source)
        .map(|(_, migrations)| migrations)
        .unwrap_or_default();
}

/// Reports group- or world-writable config files.
fn permission_findings(path: &Path) -> Vec<Finding> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(meta) = fs::metadata(path)
            && meta.permissions().mode() & 0o022 != 0
        {
            return vec![Finding::new(
                Severity::Warning,
                "permissions",
                "other users can change this file; run `chmod go-w` on it",
            )];
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Vec::new()
}

/// Leftover temporary files from interrupted saves.
fn stale_temp_files(path: &Path) -> Vec<Finding> {
    let (Some(dir), Some(name)) = (parent_dir(path), path.file_name()) else {
        return Vec::new();
    };
    let prefix = format!(".{}.zdeck-", name.to_string_lossy());
    let count = fs::read_dir(dir).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with(&prefix) && name.ends_with(".tmp")
            })
            .count()
    });
    if count == 0 {
        return Vec::new();
    }
    vec![Finding::new(
        Severity::Warning,
        "temp_files",
        format!(
            "{count} leftover temporary {} from an interrupted save next to the config; safe to delete once zdeck is closed",
            plural(count, "file", "files")
        ),
    )]
}

/// Probe values with no type in common: a string setting rejects `true`, a
/// boolean setting rejects the date, and tables and lists reject both.
const fn probe_values() -> [toml::Value; 2] {
    [
        toml::Value::Boolean(true),
        toml::Value::Datetime(toml::value::Datetime {
            date: Some(toml::value::Date {
                year: 1979,
                month: 5,
                day: 27,
            }),
            time: None,
            offset: None,
        }),
    ]
}

/// Returns whether zdeck reads `key` at the top level (`table` = `None`) or in `[table]`.
///
/// Asks the schema itself instead of keeping a second list of keys: a known
/// key rejects at least one probe value, an unknown key is ignored.
fn known_key(table: Option<&str>, key: &str) -> bool {
    probe_values().into_iter().any(|value| {
        let mut probe = toml::Table::new();
        probe.insert(key.to_owned(), value);
        let root = match table {
            None => probe,
            Some(table) => {
                let mut root = toml::Table::new();
                root.insert(table.to_owned(), toml::Value::Table(probe));
                root
            }
        };
        toml::Value::Table(root).try_into::<FileConfig>().is_err()
    })
}

/// Keys zdeck ignores silently. `[statusbar]` rejects unknown keys, which the
/// schema check reports instead.
fn unknown_keys(doc: &DocumentMut) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (key, _) in doc.iter() {
        if !known_key(None, key) {
            findings.push(
                Finding::new(
                    Severity::Warning,
                    "unknown_key",
                    "zdeck does not use this key; it stays in the file",
                )
                .at(key),
            );
        }
    }
    if let Some(plugins) = doc.get("plugins").and_then(Item::as_table_like) {
        for (key, _) in plugins.iter() {
            if !known_key(Some("plugins"), key) {
                findings.push(
                    Finding::new(
                        Severity::Warning,
                        "unknown_key",
                        "zdeck does not use this plugin setting; it stays in the file",
                    )
                    .at(&format!("plugins.{key}")),
                );
            }
        }
    }
    findings
}

/// Abbreviations zdeck drops while loading.
fn abbr_findings(doc: &DocumentMut, config: &FileConfig) -> Vec<Finding> {
    let Some(table) = doc.get("abbr").and_then(Item::as_table_like) else {
        return Vec::new();
    };
    table
        .iter()
        .filter(|(name, _)| !config.abbr.contains_key(*name))
        .map(|(name, _)| {
            Finding::new(
                Severity::Warning,
                "abbr_ignored",
                "ignored: an abbreviation needs a one-word name and a non-empty expansion",
            )
            .at(&format!("abbr.{name}"))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Migrations
// ---------------------------------------------------------------------------

/// One change `migrate` makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    /// Stable identifier.
    pub id: &'static str,
    /// Key path it changes.
    pub key: String,
    /// What changes and why. Never contains user values.
    pub message: String,
}

/// Plans and applies migrations to `source`, returning the rewritten text and
/// what changed. Comments, formatting and unknown keys stay as they are.
///
/// Every migration keeps zdeck's behavior identical; [`migrate_text`] verifies it.
///
/// # Errors
///
/// Returns a message when `source` is not valid TOML.
pub fn plan_migrations(source: &str) -> Result<(String, Vec<Migration>), String> {
    let mut doc = source.parse::<DocumentMut>().map_err(|err| {
        let at = err
            .span()
            .map(|span| line_col(source, span.start))
            .map(|(line, column)| format!(" at line {line}, column {column}"))
            .unwrap_or_default();
        format!(
            "the config is not valid TOML{at}: {}. Fix it or run `zdeck config restore latest`",
            sanitize(err.message())
        )
    })?;
    let mut migrations = Vec::new();
    migrate_capability_names(&mut doc, &mut migrations);
    migrate_cobra_allowlist(&mut doc, &mut migrations);
    if let Ok(config) = FileConfig::from_toml(source) {
        migrate_ranges(&mut doc, &config, &mut migrations);
    }
    Ok((doc.to_string(), migrations))
}

/// Replaces `value` and keeps its surrounding whitespace and comments.
fn replace_value(slot: &mut Value, new: Value) {
    let decor = slot.decor().clone();
    *slot = new;
    *slot.decor_mut() = decor;
}

/// Before Morrow 0.5 shipped in zdeck 0.4, `[plugins] allow_capabilities` only took full
/// binding names such as `zdeck.git_branches`. Short names are the documented form.
fn migrate_capability_names(doc: &mut DocumentMut, migrations: &mut Vec<Migration>) {
    let Some(list) = doc
        .get_mut("plugins")
        .and_then(Item::as_table_like_mut)
        .and_then(|plugins| plugins.get_mut("allow_capabilities"))
        .and_then(Item::as_array_mut)
    else {
        return;
    };
    let mut seen = BTreeSet::new();
    let mut renamed = BTreeSet::new();
    let mut duplicates = Vec::new();
    for (index, item) in list.iter_mut().enumerate() {
        let Some(name) = item.as_str() else {
            continue;
        };
        let short = Capability::from_name(name)
            .filter(|_| Capability::from_short_name(name).is_none())
            .map(Capability::short_name);
        let canonical = short.unwrap_or(name).to_owned();
        if let Some(short) = short {
            renamed.insert(short);
            if seen.contains(short) {
                duplicates.push(index);
            } else {
                replace_value(item, Value::from(short));
            }
        }
        seen.insert(canonical);
    }
    for index in duplicates.into_iter().rev() {
        list.remove(index);
    }
    if !renamed.is_empty() {
        let names = renamed.into_iter().collect::<Vec<_>>().join(", ");
        migrations.push(Migration {
            id: "plugin_capability_short_names",
            key: "plugins.allow_capabilities".into(),
            message: format!(
                "use the short capability names ({names}) instead of the pre-0.4 `zdeck.` binding names"
            ),
        });
    }
}

/// A non-empty `cobra_allowlist` without `cobra_complete` silently switches
/// Cobra probing to allowlist mode (kept from 0.2). Writing the mode out makes
/// the file say what zdeck does.
fn migrate_cobra_allowlist(doc: &mut DocumentMut, migrations: &mut Vec<Migration>) {
    let has_list = doc
        .get("cobra_allowlist")
        .and_then(Item::as_array)
        .is_some_and(|list| list.iter().any(|item| item.as_str().is_some()));
    if !has_list || doc.get("cobra_complete").is_some() {
        return;
    }
    doc.insert("cobra_complete", toml_edit::value("allowlist"));
    migrations.push(Migration {
        id: "cobra_explicit_allowlist",
        key: "cobra_complete".into(),
        message: "add cobra_complete = \"allowlist\"; a cobra_allowlist alone already selects it, now the file says so".into(),
    });
}

/// Rewrites out-of-range numbers to the value zdeck already uses.
fn migrate_ranges(doc: &mut DocumentMut, config: &FileConfig, migrations: &mut Vec<Migration>) {
    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);
    let limits = config.plugin_config().limits;
    let top: [(&str, Option<u64>); 6] = [
        ("max_menu_rows", config.max_menu_rows.map(u64::from)),
        ("max_editor_lines", config.max_editor_lines.map(u64::from)),
        ("boot_timeout_ms", config.boot_timeout_ms),
        ("completion_debounce_ms", config.completion_debounce_ms),
        ("cursor_query_timeout_ms", config.cursor_query_timeout_ms),
        (
            "output_capture_bytes",
            config
                .output_capture_bytes
                .and_then(|_| u64::try_from(deck.output_capture_bytes).ok()),
        ),
    ];
    for (key, effective) in top {
        if let Some(effective) = effective
            && let Some(slot) = doc.get_mut(key).and_then(Item::as_value_mut)
        {
            clamp_slot(slot, key, effective, migrations);
        }
    }
    let plugin: [(&str, Option<u64>); 3] = [
        (
            "fuel_limit",
            config.plugins.fuel_limit.map(|_| limits.vm.fuel),
        ),
        (
            "memory_limit_bytes",
            config
                .plugins
                .memory_limit_bytes
                .map(|_| limits.vm.memory_bytes),
        ),
        (
            "slice_fuel",
            config.plugins.slice_fuel.map(|_| limits.slice_fuel),
        ),
    ];
    let Some(plugins) = doc.get_mut("plugins").and_then(Item::as_table_like_mut) else {
        return;
    };
    for (key, effective) in plugin {
        if let Some(effective) = effective
            && let Some(slot) = plugins.get_mut(key).and_then(Item::as_value_mut)
        {
            clamp_slot(slot, &format!("plugins.{key}"), effective, migrations);
        }
    }
}

fn clamp_slot(slot: &mut Value, key: &str, effective: u64, migrations: &mut Vec<Migration>) {
    let Some(raw) = slot.as_integer() else {
        return;
    };
    if u64::try_from(raw).ok() == Some(effective) {
        return;
    }
    let Ok(new) = i64::try_from(effective) else {
        return;
    };
    replace_value(slot, Value::from(new));
    migrations.push(Migration {
        id: "clamp_out_of_range",
        key: key.to_owned(),
        message: format!(
            "{raw} is outside the allowed range; write {new}, the value zdeck already uses"
        ),
    });
}

/// Applies migrations and proves zdeck behaves the same before and after.
///
/// # Errors
///
/// Returns a message when `source` is invalid TOML or the result would change
/// behavior or stop loading.
pub fn migrate_text(source: &str) -> Result<(String, Vec<Migration>), String> {
    let (rewritten, migrations) = plan_migrations(source)?;
    if migrations.is_empty() {
        return Ok((source.to_owned(), migrations));
    }
    if let Ok(before) = FileConfig::from_toml(source) {
        let after = FileConfig::from_toml(&rewritten)
            .map_err(|_| "migration would make the config invalid; nothing changed".to_owned())?;
        if fingerprint(&before) != fingerprint(&after) {
            return Err("migration would change zdeck's behavior; nothing changed".into());
        }
    }
    Ok((rewritten, migrations))
}

/// Everything zdeck derives from a config, for behavior comparisons.
fn fingerprint(config: &FileConfig) -> String {
    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);
    let plugins = config.plugin_config();
    format!(
        "{deck:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        config.theme_spec(),
        config.shell,
        config.up_key_setting(),
        config.cobra_mode(),
        config.nerd_font_icons(),
        config.abbr,
        (
            config.local_history,
            config.history_limit,
            &config.history_exclude
        ),
        (&config.statusbar, &config.keys, &config.accessibility),
        plugins.enabled,
        plugins.dir,
        plugins.policy,
        (plugins.limits, plugins.builtins_enabled),
    )
}

// ---------------------------------------------------------------------------
// Backups
// ---------------------------------------------------------------------------

/// A backup file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    /// File name inside the backup directory.
    pub name: String,
    /// Full path.
    pub path: PathBuf,
    /// Sort key: timestamp and sequence.
    order: (String, u32),
}

fn parent_dir(path: &Path) -> Option<&Path> {
    match path.parent() {
        Some(dir) if dir.as_os_str().is_empty() => Some(Path::new(".")),
        other => other,
    }
}

/// The backup directory for `config`: `backups/` next to it.
#[must_use]
pub fn backup_dir(config: &Path) -> PathBuf {
    parent_dir(config)
        .unwrap_or_else(|| Path::new("."))
        .join(BACKUP_DIR)
}

/// File stem and extension backups of `config` use.
fn backup_parts(config: &Path) -> (String, String) {
    let stem = config.file_stem().map_or_else(
        || "config".into(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let ext = config
        .extension()
        .map_or_else(|| "toml".into(), |ext| ext.to_string_lossy().into_owned());
    (stem, ext)
}

/// Parses `<stem>-<YYYYMMDDTHHMMSSZ>[-<n>].<ext>` into its sort key.
fn backup_order(name: &str, stem: &str, ext: &str) -> Option<(String, u32)> {
    let middle = name
        .strip_prefix(stem)?
        .strip_prefix('-')?
        .strip_suffix(ext)?
        .strip_suffix('.')?;
    let (stamp, sequence) = match middle.split_once('-') {
        Some((stamp, sequence)) => (stamp, sequence.parse::<u32>().ok()?),
        None => (middle, 1),
    };
    let valid = stamp.len() == 16
        && stamp.ends_with('Z')
        && stamp.chars().nth(8) == Some('T')
        && stamp
            .chars()
            .enumerate()
            .all(|(index, ch)| matches!(index, 8 | 15) || ch.is_ascii_digit());
    valid.then(|| (stamp.to_owned(), sequence))
}

/// Lists backups of `config`, oldest first. Symlinks and other entries are skipped.
///
/// # Errors
///
/// Returns a message when the backup directory exists but cannot be read or is a symlink.
pub fn list_backups(config: &Path) -> Result<Vec<Backup>, String> {
    let dir = backup_dir(config);
    match entry(&dir)? {
        Entry::Missing => return Ok(Vec::new()),
        Entry::Symlink => {
            return Err(format!(
                "{} is a symlink; zdeck does not use it",
                dir.display()
            ));
        }
        Entry::File => return Err(format!("{} is not a directory", dir.display())),
        Entry::Other => {}
    }
    let (stem, ext) = backup_parts(config);
    let entries =
        fs::read_dir(&dir).map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
    let mut backups: Vec<Backup> = entries
        .filter_map(Result::ok)
        .filter(|item| item.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|item| {
            let name = item.file_name().into_string().ok()?;
            let order = backup_order(&name, &stem, &ext)?;
            Some(Backup {
                path: item.path(),
                name,
                order,
            })
        })
        .collect();
    backups.sort_by(|a, b| a.order.cmp(&b.order));
    Ok(backups)
}

/// Result of [`backup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupOutcome {
    /// A new backup was written.
    Created(PathBuf),
    /// The latest backup already holds these bytes.
    Unchanged(PathBuf),
}

impl BackupOutcome {
    /// The backup holding the config.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Created(path) | Self::Unchanged(path) => path,
        }
    }
}

/// Saves `bytes` (the contents of `config`) as a new backup unless the latest
/// backup already holds them. Never overwrites a backup.
///
/// # Errors
///
/// Returns a message when the backup directory is unusable or the write fails.
pub fn backup(config: &Path, bytes: &[u8], now: Timestamp) -> Result<BackupOutcome, String> {
    let existing = list_backups(config)?;
    if let Some(latest) = existing.last()
        && read_bounded(&latest.path, false).is_ok_and(|old| old == bytes)
    {
        return Ok(BackupOutcome::Unchanged(latest.path.clone()));
    }
    let dir = backup_dir(config);
    create_private_dir(&dir)?;
    let (stem, ext) = backup_parts(config);
    let stamp = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    for sequence in 1..=999_u32 {
        let name = if sequence == 1 {
            format!("{stem}-{stamp}.{ext}")
        } else {
            format!("{stem}-{stamp}-{sequence}.{ext}")
        };
        let path = dir.join(&name);
        match write_new_private(&path, bytes) {
            Ok(()) => {
                sync_dir(&dir);
                return Ok(BackupOutcome::Created(path));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("cannot write {}: {err}", path.display())),
        }
    }
    Err(format!("too many backups for {stamp} in {}", dir.display()))
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    match entry(dir)? {
        Entry::Other => return Ok(()),
        Entry::Symlink => {
            return Err(format!(
                "{} is a symlink; refusing to write backups through it",
                dir.display()
            ));
        }
        Entry::File => return Err(format!("{} is not a directory", dir.display())),
        Entry::Missing => {}
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|err| format!("cannot create {}: {err}", dir.display()))
}

/// Creates `path` (it must not exist) readable only by the owner.
fn write_new_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

/// Replaces `target` with `content`, but only if it still holds `expected`
/// (`None` = must not exist). Keeps the old permissions, or uses `0600`.
fn replace_atomically(
    target: &Path,
    content: &[u8],
    expected: Option<&[u8]>,
) -> Result<(), String> {
    let dir = parent_dir(target).unwrap_or_else(|| Path::new("."));
    if entry(target)? == Entry::Symlink {
        return Err(format!(
            "{} is a symlink; refusing to replace it",
            target.display()
        ));
    }
    let permissions = fs::metadata(target).ok().map(|meta| meta.permissions());
    let name = target
        .file_name()
        .map_or_else(|| "config.toml".into(), |name| name.to_string_lossy());
    let count = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".{name}.zdeck-{}-{count}.tmp", std::process::id()));
    let written = write_new_private(&temp, content).and_then(|()| {
        permissions.map_or(Ok(()), |permissions| {
            fs::set_permissions(&temp, permissions)
        })
    });
    if let Err(err) = written {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot write {}: {err}", temp.display()));
    }
    let current = match entry(target)? {
        Entry::Missing => None,
        Entry::File => Some(read_bounded(target, false)?),
        Entry::Symlink | Entry::Other => {
            let _ = fs::remove_file(&temp);
            return Err(format!(
                "{} changed type; nothing written",
                target.display()
            ));
        }
    };
    if current.as_deref() != expected {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "{} changed while zdeck was working; nothing written. Run the command again",
            target.display()
        ));
    }
    if let Err(err) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot replace {}: {err}", target.display()));
    }
    sync_dir(dir);
    Ok(())
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn backup_command(path: &Path, now: Timestamp) -> Result<String, String> {
    let bytes = match entry(path)? {
        Entry::Missing => {
            return Err(format!(
                "{} does not exist; there is nothing to back up",
                path.display()
            ));
        }
        _ => read_bounded(path, true)?,
    };
    Ok(match backup(path, &bytes, now)? {
        BackupOutcome::Created(saved) => {
            format!("Backed up {} to {}\n", path.display(), saved.display())
        }
        BackupOutcome::Unchanged(saved) => format!(
            "The latest backup {} already matches {}; nothing new written\n",
            saved.display(),
            path.display()
        ),
    })
}

fn list_command(path: &Path) -> Result<String, String> {
    let backups = list_backups(path)?;
    let dir = backup_dir(path);
    if backups.is_empty() {
        return Ok(format!(
            "No backups in {}. Create one with `zdeck config backup`.\n",
            dir.display()
        ));
    }
    let mut out = format!("Backups of {} in {}:\n", path.display(), dir.display());
    for backup in &backups {
        let _ = writeln!(out, "  {}", backup.name);
    }
    out.push_str("Restore one with `zdeck config restore <name>` (or `latest`), then add --yes.\n");
    Ok(out)
}

/// Finds the backup `from` names: `latest`, a backup file name, or a path.
fn select_backup(config: &Path, from: &str) -> Result<PathBuf, String> {
    let backups = list_backups(config)?;
    if from == "latest" {
        return backups
            .last()
            .map(|backup| backup.path.clone())
            .ok_or_else(|| format!("no backups in {}", backup_dir(config).display()));
    }
    if let Some(found) = backups.iter().find(|backup| backup.name == from) {
        return Ok(found.path.clone());
    }
    if from.contains(std::path::MAIN_SEPARATOR) || from.contains('/') {
        return Ok(PathBuf::from(from));
    }
    Err(format!(
        "no backup named '{}'; run `zdeck config restore` to list them",
        shown_key(from)
    ))
}

/// Dotted key paths whose values differ between two TOML texts. Values are not returned.
fn changed_keys(old: &str, new: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let flat = |text: &str| {
        let mut out = BTreeMap::new();
        if let Ok(table) = toml::from_str::<toml::Table>(text) {
            flatten("", &toml::Value::Table(table), &mut out);
        }
        out
    };
    let (old, new) = (flat(old), flat(new));
    let added = new
        .keys()
        .filter(|key| !old.contains_key(*key))
        .cloned()
        .collect();
    let removed = old
        .keys()
        .filter(|key| !new.contains_key(*key))
        .cloned()
        .collect();
    let changed = new
        .iter()
        .filter(|(key, value)| old.get(*key).is_some_and(|old| old != *value))
        .map(|(key, _)| key.clone())
        .collect();
    (added, removed, changed)
}

fn flatten(prefix: &str, value: &toml::Value, out: &mut BTreeMap<String, toml::Value>) {
    match value {
        toml::Value::Table(table) if prefix.is_empty() || !table.is_empty() => {
            for (key, child) in table {
                let key = shown_key(key);
                let path = if prefix.is_empty() {
                    key
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(&path, child, out);
            }
        }
        _ => {
            out.insert(prefix.to_owned(), value.clone());
        }
    }
}

fn restore_command(config: &Path, from: &str, yes: bool, now: Timestamp) -> Result<String, String> {
    if entry(config)? == Entry::Symlink {
        return Err(format!(
            "{} is a symlink; refusing to replace it. Pass --config with the file it points to",
            config.display()
        ));
    }
    let source = select_backup(config, from)?;
    let morrow = is_morrow(config);
    if is_morrow(&source) != morrow {
        return Err("the backup and the config use different formats (TOML vs Morrow)".into());
    }
    let restored = read_bounded(&source, false)?;
    let restored_text = String::from_utf8(restored.clone()).map_err(|_| {
        format!(
            "{} is not valid UTF-8; refusing to restore it",
            source.display()
        )
    })?;
    validate(&restored_text, morrow, config).map_err(|message| {
        format!(
            "{} is not a valid zdeck config ({message}); refusing to restore it",
            source.display()
        )
    })?;
    let current = match entry(config)? {
        Entry::Missing => None,
        Entry::File => Some(read_bounded(config, false)?),
        Entry::Symlink => {
            return Err(format!(
                "{} is a symlink; refusing to replace it. Pass --config with the file it points to",
                config.display()
            ));
        }
        Entry::Other => return Err(format!("{} is not a regular file", config.display())),
    };
    if current.as_deref() == Some(restored.as_slice()) {
        return Ok(format!(
            "{} already matches {}; nothing to restore\n",
            config.display(),
            source.display()
        ));
    }
    let mut out = format!("Restore {} from {}\n", config.display(), source.display());
    let current_text = current
        .as_deref()
        .map(String::from_utf8_lossy)
        .unwrap_or_default();
    if current.is_some() && !morrow {
        let (added, removed, changed) = changed_keys(&current_text, &restored_text);
        for (label, keys) in [("adds", added), ("removes", removed), ("changes", changed)] {
            if !keys.is_empty() {
                let _ = writeln!(out, "  {label}: {}", keys.join(", "));
            }
        }
        if toml::from_str::<toml::Table>(&current_text).is_err() {
            out.push_str("  the current file is not valid TOML; it is replaced as a whole\n");
        }
    } else if current.is_none() {
        out.push_str("  the config does not exist yet; it is created\n");
    }
    if !yes {
        out.push_str("Nothing changed. Run again with --yes to restore.\n");
        return Ok(out);
    }
    if let Some(bytes) = &current {
        let saved = backup(config, bytes, now)?;
        let _ = writeln!(
            out,
            "Saved the current config as {}",
            saved.path().display()
        );
    }
    replace_atomically(config, &restored, current.as_deref())?;
    out.push_str("Restored. Restart zdeck to use it.\n");
    Ok(out)
}

fn migrate_command(config: &Path, yes: bool, now: Timestamp) -> Result<String, String> {
    if is_morrow(config) {
        return Err(
            "Morrow configs are programs; migrate only rewrites config.toml. Use `zdeck config check` to validate it"
                .into(),
        );
    }
    let current = match entry(config)? {
        Entry::Missing => {
            return Ok(format!(
                "{} does not exist; nothing to migrate\n",
                config.display()
            ));
        }
        Entry::File => read_bounded(config, false)?,
        Entry::Symlink => {
            return Err(format!(
                "{} is a symlink; refusing to rewrite it. Pass --config with the file it points to",
                config.display()
            ));
        }
        Entry::Other => return Err(format!("{} is not a regular file", config.display())),
    };
    let source = String::from_utf8(current.clone())
        .map_err(|_| format!("{} is not valid UTF-8", config.display()))?;
    let (rewritten, migrations) = migrate_text(&source)?;
    if migrations.is_empty() {
        return Ok(format!(
            "{} is up to date; nothing to migrate\n",
            config.display()
        ));
    }
    let mut out = format!(
        "{} {} for {}:\n",
        migrations.len(),
        plural(migrations.len(), "migration", "migrations"),
        config.display()
    );
    for migration in &migrations {
        let _ = writeln!(out, "  {}: {}", migration.key, migration.message);
    }
    if !yes {
        out.push_str("Nothing changed. Run again with --yes to apply. A backup is taken first.\n");
        return Ok(out);
    }
    let saved = backup(config, &current, now)?;
    let _ = writeln!(
        out,
        "Saved the current config as {}",
        saved.path().display()
    );
    replace_atomically(config, rewritten.as_bytes(), Some(&current))?;
    out.push_str("Migrated. Comments and unknown keys were kept.\n");
    Ok(out)
}
