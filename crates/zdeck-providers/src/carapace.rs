//! Carapace external completion and command-info provider.
//!
//! Completions come from `carapace <cmd> export <cmd> <args...>`, which prints
//! a JSON document describing the candidates for the words typed so far. The
//! set of completer names is discovered once with `carapace --list`, so unknown
//! commands never spawn Carapace on every keystroke.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use zdeck_core::{
    Candidate, CandidateKind, CommandInfoData, CursorContext, QueryData, QueryError, QueryKind,
    QueryReply, QueryRequest, SourceId, Suffix,
};

use crate::pool::run_subprocess_bounded;
use crate::{CancelToken, Provider};

/// Binary looked up on `PATH` when no explicit path is configured.
const DEFAULT_BINARY: &str = "carapace";
/// Deadline for one `export` query, keeping completion responsive.
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(300);
/// Deadline for the one-time `--list` discovery, which is slower on cold start.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
/// Largest subprocess stdout accepted before the child is killed.
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Provider invoking the local `carapace` binary.
#[derive(Debug)]
pub struct CarapaceProvider {
    binary: PathBuf,
    timeout: Duration,
    /// Lazily discovered completer names. Only deterministic outcomes are
    /// stored; timeouts and cancellations are retried on the next query.
    discovered: Mutex<Option<Discovery>>,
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
    pub fn new() -> Self {
        Self::with_binary_and_timeout(DEFAULT_BINARY, DEFAULT_TIMEOUT)
    }

    /// Creates a provider that runs the Carapace binary at `binary`.
    #[must_use]
    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self::with_binary_and_timeout(binary, DEFAULT_TIMEOUT)
    }

    /// Creates a provider that bounds each `export` query by `timeout`.
    #[must_use]
    pub fn with_timeout(timeout: Duration) -> Self {
        Self::with_binary_and_timeout(DEFAULT_BINARY, timeout)
    }

    /// Creates a provider with both an explicit binary path and query timeout.
    #[must_use]
    pub fn with_binary_and_timeout(binary: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            binary: binary.into(),
            timeout,
            discovered: Mutex::new(None),
        }
    }

    /// Returns whether `command` is a completer Carapace reports.
    ///
    /// The first call runs `carapace --list` and caches the result.
    fn is_known_command(&self, command: &str, cancel: &CancelToken) -> Result<bool, QueryError> {
        let mut slot = self
            .discovered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(match self.discover(cancel) {
                Ok(names) => Discovery::Known(names),
                Err(QueryError::Unavailable) => Discovery::Missing,
                Err(error) => return Err(error),
            });
        }
        match slot.as_ref() {
            Some(Discovery::Known(names)) => Ok(names.contains(command)),
            Some(Discovery::Missing) | None => Err(QueryError::Unavailable),
        }
    }

    fn discover(&self, cancel: &CancelToken) -> Result<BTreeSet<String>, QueryError> {
        let json = self.run_binary(&["--list"], None, DISCOVERY_TIMEOUT, cancel)?;
        parse_carapace_list(&json)
    }

    /// Runs `carapace <command> export <command> <args...>` in `cwd` when it is a directory.
    fn export(
        &self,
        command: &str,
        args: &[String],
        cwd: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<String, QueryError> {
        let mut invocation = vec![command, "export", command];
        invocation.extend(args.iter().map(String::as_str));
        let dir = cwd.map(Path::new).filter(|dir| dir.is_dir());
        self.run_binary(&invocation, dir, self.timeout, cancel)
    }

    /// Runs the Carapace binary through the bounded runner, so a cancelled or
    /// timed-out query also kills and reaps any children Carapace spawned.
    fn run_binary(
        &self,
        args: &[&str],
        cwd: Option<&Path>,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> Result<String, QueryError> {
        let program = self
            .binary
            .to_str()
            .ok_or_else(|| QueryError::Io("carapace binary path is not valid UTF-8".to_owned()))?;
        let bytes =
            run_subprocess_bounded(program, args, cwd, &[], timeout, MAX_OUTPUT_BYTES, cancel)?;
        String::from_utf8(bytes).map_err(|error| QueryError::InvalidOutput(error.to_string()))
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
        if context.word_index == 0 || !self.is_known_command(command, cancel)? {
            return Ok(Vec::new());
        }
        let args = export_args(context);
        let json = self.export(command, &args, Some(cwd), cancel)?;
        Ok(parse_carapace_export(&json, context.word_index)?.candidates)
    }

    fn command_info(
        &self,
        command: &str,
        subcommands: &[String],
        flag: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Option<CommandInfoData>, QueryError> {
        if !self.is_known_command(command, cancel)? {
            return Ok(None);
        }
        let mut args = subcommands.to_vec();
        args.push(flag.unwrap_or_default().to_owned());
        let json = self.export(command, &args, None, cancel)?;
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
                let json = self.export(command, &parent_args, None, cancel)?;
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
