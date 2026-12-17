//! Carapace external completion and command-info provider.
//!
//! Completions come from `carapace <cmd> export <cmd> <args...>`, which prints
//! a JSON document describing the candidates for the words typed so far. The
//! set of completer names is discovered once per live `PATH` with
//! `carapace --list`, so unknown commands never spawn Carapace on every keystroke.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use zdeck_core::{
    Candidate, CandidateKind, CommandInfoData, CursorContext, QueryData, QueryError, QueryKind,
    QueryReply, QueryRequest, SourceId, Suffix,
};

use crate::knowledge::shared_path::SharedPath;
use crate::pool::BoundedCommand;
use crate::tool_path::{LocatedTool, ToolLocator};
use crate::{CancelToken, Provider};

/// Binary looked up on `PATH` when no explicit path is configured.
const DEFAULT_BINARY: &str = "carapace";
/// Discovery runs tried by one query while the live `PATH` keeps changing.
const MAX_DISCOVERY_ATTEMPTS: usize = 3;
/// Deadline for one `export` query, keeping completion responsive.
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(300);
/// Deadline for the one-time `--list` discovery, which is slower on cold start.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
/// Largest subprocess stdout accepted before the child is killed.
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Provider invoking the local `carapace` binary.
#[derive(Debug)]
pub struct CarapaceProvider {
    binary: ToolLocator,
    timeout: Duration,
    /// Lazily discovered completer names. Only deterministic outcomes are
    /// stored; timeouts and cancellations are retried on the next query.
    discovered: Mutex<Option<(DiscoveryKey, Discovery)>>,
}

/// What a cached [`Discovery`] is about. Any difference makes it stale.
#[derive(Debug, PartialEq, Eq)]
struct DiscoveryKey {
    program: PathBuf,
    /// Live `PATH` generation, `None` without a [`SharedPath`].
    generation: Option<u64>,
}

/// Cached result of `carapace --list`.
#[derive(Debug)]
enum Discovery {
    /// Completer names reported by Carapace.
    Known(BTreeSet<String>),
    /// The binary is not installed, so every query is unavailable.
    Missing,
}

/// Parsed Carapace `export` document for one cursor position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarapaceExportParsed {
    /// Synopsis reported by Carapace, empty when the completer omits it.
    pub usage: String,
    /// Characters after which Carapace suppresses the trailing space.
    pub nospace: String,
    /// Candidates ready for the completion menu.
    pub candidates: Vec<Candidate>,
}

#[derive(Deserialize)]
struct ExportDocument {
    #[serde(default)]
    nospace: String,
    #[serde(default)]
    usage: String,
    #[serde(default)]
    values: Vec<ExportValue>,
}

#[derive(Deserialize)]
struct ExportValue {
    value: String,
    display: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tag: String,
}

impl Default for CarapaceProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CarapaceProvider {
    /// Creates a provider that runs `carapace` from `PATH` with the default timeout.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_timeout(DEFAULT_TIMEOUT)
    }

    /// Creates a provider that runs the Carapace binary at `binary`.
    #[must_use]
    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self::with_binary_and_timeout(binary, DEFAULT_TIMEOUT)
    }

    /// Creates a provider that bounds each `export` query by `timeout`.
    #[must_use]
    pub const fn with_timeout(timeout: Duration) -> Self {
        Self {
            binary: ToolLocator::new(DEFAULT_BINARY),
            timeout,
            discovered: Mutex::new(None),
        }
    }

    /// Creates a provider with both an explicit binary path and query timeout.
    #[must_use]
    pub fn with_binary_and_timeout(binary: impl Into<PathBuf>, timeout: Duration) -> Self {
        let mut provider = Self::with_timeout(timeout);
        provider.binary.inject(binary);
        provider
    }

    /// Runs the first trusted `carapace` on the live `shared_path` and hands
    /// it that `PATH`, unless an explicit binary was set.
    ///
    /// The discovered completer names, or the fact that Carapace is missing,
    /// are looked up again whenever the live `PATH` changes.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        self.binary.attach(shared_path);
        self
    }

    /// Returns the Carapace binary if it has a completer for `command`.
    ///
    /// The first call per live `PATH` runs `carapace --list` and caches the
    /// result. A result that was overtaken by a `PATH` change is discarded.
    fn tool_for(
        &self,
        command: &str,
        cwd: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Option<LocatedTool>, QueryError> {
        let mut slot = self
            .discovered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for _ in 0..MAX_DISCOVERY_ATTEMPTS {
            let tool = self.binary.locate(cwd).ok_or(QueryError::Unavailable)?;
            let key = DiscoveryKey {
                program: tool.program.clone(),
                generation: tool.generation,
            };
            if let Some((cached, discovery)) = slot.as_ref()
                && *cached == key
            {
                return match discovery {
                    Discovery::Known(names) => Ok(names.contains(command).then_some(tool)),
                    Discovery::Missing => Err(QueryError::Unavailable),
                };
            }
            let discovery = match discover(&tool, cancel) {
                Ok(names) => Discovery::Known(names),
                Err(QueryError::Unavailable) => Discovery::Missing,
                Err(error) => return Err(error),
            };
            // The next round answers from the cache unless `PATH` moved on.
            if self.binary.generation() == key.generation {
                *slot = Some((key, discovery));
            }
        }
        drop(slot);
        Err(QueryError::Timeout)
    }

    /// Runs `carapace <command> export <command> <args...>` in `cwd` when it is a directory.
    fn export(
        &self,
        tool: &LocatedTool,
        command: &str,
        args: &[String],
        cwd: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<String, QueryError> {
        let mut invocation = vec![command, "export", command];
        invocation.extend(args.iter().map(String::as_str));
        let dir = cwd.map(Path::new).filter(|dir| dir.is_dir());
        run_binary(tool, &invocation, dir, self.timeout, cancel)
    }

    fn complete(
        &self,
        context: &CursorContext,
        cwd: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<Candidate>, QueryError> {
        let Some(command) = context.command.as_deref() else {
            return Ok(Vec::new());
        };
        if context.word_index == 0 {
            return Ok(Vec::new());
        }
        let Some(tool) = self.tool_for(command, Some(cwd), cancel)? else {
            return Ok(Vec::new());
        };
        let args = export_args(context);
        let json = self.export(&tool, command, &args, Some(cwd), cancel)?;
        Ok(parse_carapace_export(&json, context.word_index)?.candidates)
    }

    fn command_info(
        &self,
        command: &str,
        subcommands: &[String],
        flag: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Option<CommandInfoData>, QueryError> {
        let Some(tool) = self.tool_for(command, None, cancel)? else {
            return Ok(None);
        };
        let mut args = subcommands.to_vec();
        args.push(flag.unwrap_or_default().to_owned());
        let json = self.export(&tool, command, &args, None, cancel)?;
        let parsed = parse_carapace_export(&json, args.len())?;

        let active_flag = flag.and_then(|name| {
            parsed
                .candidates
                .iter()
                .find(|candidate| candidate.value == name)
                .and_then(|candidate| candidate.description.clone())
        });
        let summary = match subcommands.split_last() {
            Some((last, parents)) => {
                let mut parent_args = parents.to_vec();
                parent_args.push(String::new());
                let json = self.export(&tool, command, &parent_args, None, cancel)?;
                parse_carapace_export(&json, parent_args.len())?
                    .candidates
                    .into_iter()
                    .find(|candidate| candidate.value == *last)
                    .and_then(|candidate| candidate.description)
                    .unwrap_or_default()
            }
            None => String::new(),
        };
        let synopsis = if parsed.usage.is_empty() {
            std::iter::once(command)
                .chain(subcommands.iter().map(String::as_str))
                .collect::<Vec<&str>>()
                .join(" ")
        } else {
            parsed.usage
        };

        Ok(Some(CommandInfoData {
            synopsis,
            summary,
            active_flag,
            expected_arg: None,
            examples: Vec::new(),
        }))
    }

    fn execute(&self, kind: &QueryKind, cancel: &CancelToken) -> Result<QueryData, QueryError> {
        match kind {
            QueryKind::Complete { context, cwd, .. } => self
                .complete(context, cwd, cancel)
                .map(QueryData::Candidates),
            QueryKind::CommandInfo {
                command,
                subcommands,
                flag,
            } => self
                .command_info(command, subcommands, flag.as_deref(), cancel)
                .map(QueryData::CommandInfo),
            _ => Err(QueryError::Unavailable),
        }
    }
}

impl Provider for CarapaceProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Carapace
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Carapace,
            outcome: self.execute(&request.kind, cancel),
        }
    }
}

/// Lists the completer names Carapace knows.
fn discover(tool: &LocatedTool, cancel: &CancelToken) -> Result<BTreeSet<String>, QueryError> {
    let json = run_binary(tool, &["--list"], None, DISCOVERY_TIMEOUT, cancel)?;
    parse_carapace_list(&json)
}

/// Runs the Carapace binary through the bounded runner, so a cancelled or
/// timed-out query also kills and reaps any children Carapace spawned.
fn run_binary(
    tool: &LocatedTool,
    args: &[&str],
    cwd: Option<&Path>,
    timeout: Duration,
    cancel: &CancelToken,
) -> Result<String, QueryError> {
    let bytes = BoundedCommand::new(tool.program.as_os_str(), args, timeout, MAX_OUTPUT_BYTES)
        .cwd(cwd)
        .path(tool.child_path())
        .stdout(cancel)?;
    String::from_utf8(bytes).map_err(|error| QueryError::InvalidOutput(error.to_string()))
}

/// Builds the words passed after `<cmd> export <cmd>`.
///
/// The words are the active command's arguments up to the current word. A
/// cursor after a trailing space adds an empty final argument.
fn export_args(context: &CursorContext) -> Vec<String> {
    let mut args: Vec<String> = context.words.iter().skip(1).cloned().collect();
    if context.current_word.is_empty() && args.last().is_none_or(|last| !last.is_empty()) {
        args.push(String::new());
    }
    args
}

/// Parses the JSON printed by `carapace --list` into completer names.
///
/// # Errors
///
/// Returns [`QueryError::InvalidOutput`] when `json` is not a JSON object.
pub fn parse_carapace_list(json: &str) -> Result<BTreeSet<String>, QueryError> {
    let entries: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(json).map_err(|error| QueryError::InvalidOutput(error.to_string()))?;
    Ok(entries.into_iter().map(|(name, _)| name).collect())
}

/// Parses one Carapace `export` document into candidates for `word_index`.
///
/// `word_index` is the zero-based position of the current word. Index `1`
/// is the first argument of the command, where values are subcommands.
///
/// # Errors
///
/// Returns [`QueryError::InvalidOutput`] when `json` is malformed.
pub fn parse_carapace_export(
    json: &str,
    word_index: usize,
) -> Result<CarapaceExportParsed, QueryError> {
    let ExportDocument {
        nospace,
        usage,
        values,
    } = serde_json::from_str(json).map_err(|error| QueryError::InvalidOutput(error.to_string()))?;
    let candidates = values
        .into_iter()
        .map(|entry| export_candidate(entry, &nospace, word_index))
        .collect();
    Ok(CarapaceExportParsed {
        usage,
        nospace,
        candidates,
    })
}

fn export_candidate(entry: ExportValue, nospace: &str, word_index: usize) -> Candidate {
    let kind = candidate_kind(&entry.value, &entry.tag, word_index);
    let suffix = candidate_suffix(&entry.value, nospace);
    let display = entry.display.unwrap_or_else(|| entry.value.clone());
    Candidate {
        value: entry.value,
        display,
        description: Some(entry.description).filter(|text| !text.is_empty()),
        tag: Some(entry.tag).filter(|text| !text.is_empty()),
        kind,
        source: SourceId::Carapace,
        weight: None,
        suffix,
    }
}

fn candidate_kind(value: &str, tag: &str, word_index: usize) -> CandidateKind {
    if value.starts_with('-') {
        return CandidateKind::Flag;
    }
    if value.ends_with('/') {
        return CandidateKind::Directory;
    }
    if word_index == 1 && !value.contains('/') {
        return CandidateKind::Subcommand;
    }
    let tag_lower = tag.to_ascii_lowercase();
    if tag_lower.contains("branch")
        || tag_lower.contains("tag")
        || tag_lower.contains("head")
        || tag_lower.contains("ref")
        || tag_lower.contains("commit")
    {
        CandidateKind::Branch
    } else if tag_lower.contains("alias") {
        CandidateKind::Alias
    } else if tag_lower.contains("director") {
        CandidateKind::Directory
    } else if tag_lower.contains("file") || tag_lower.contains("path") {
        CandidateKind::File
    } else {
        CandidateKind::Value
    }
}

/// Chooses the suffix inserted after a candidate.
///
/// Carapace's `nospace` lists the characters after which no space should follow.
/// `*` suppresses the space for every value. Any other listed character
/// suppresses it only when the value ends with that character.
fn candidate_suffix(value: &str, nospace: &str) -> Suffix {
    let suppressed = nospace.contains('*')
        || nospace.chars().any(|ch| value.ends_with(ch))
        || value.ends_with('/')
        || value.ends_with('=');
    if suppressed {
        Suffix::None
    } else {
        Suffix::Space
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_args_add_empty_word_after_trailing_space() {
        let context = CursorContext {
            command: Some("git".to_owned()),
            words: vec!["git".to_owned()],
            word_index: 1,
            ..CursorContext::default()
        };
        assert_eq!(export_args(&context), vec![String::new()]);
    }

    #[test]
    fn export_args_keep_partial_word_without_extra_empty_arg() {
        let context = CursorContext {
            command: Some("git".to_owned()),
            words: vec!["git".to_owned(), "chec".to_owned()],
            word_index: 1,
            current_word: "chec".to_owned(),
            ..CursorContext::default()
        };
        assert_eq!(export_args(&context), vec!["chec".to_owned()]);
    }
}
