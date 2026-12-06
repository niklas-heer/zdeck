//! Parser for Cobra `__complete` output and its trailing directive line.
//!
//! Cobra prints one candidate per line, either `value` or
//! `value<TAB>description`, followed by a final line `:<directive>` holding a
//! decimal bitmask of `ShellCompDirective` flags. Lines starting with
//! `_activeHelp_ ` carry help text for the user rather than candidates.

use zdeck_core::{Candidate, CandidateKind, QueryError, SourceId, Suffix};

/// Prefix of Cobra's active-help lines, which are not candidates.
const ACTIVE_HELP_PREFIX: &str = "_activeHelp_";

/// Cobra's `ShellCompDirective` bitmask from the last output line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Directive(pub u32);

impl Directive {
    /// `ShellCompDirectiveError`: completion failed; ignore the output.
    pub const ERROR: u32 = 1;
    /// `ShellCompDirectiveNoSpace`: do not add a space after the completion.
    pub const NO_SPACE: u32 = 2;
    /// `ShellCompDirectiveNoFileComp`: do not fall back to file completion.
    pub const NO_FILE_COMP: u32 = 4;
    /// `ShellCompDirectiveFilterFileExt`: lines are file extensions to offer.
    pub const FILTER_FILE_EXT: u32 = 8;
    /// `ShellCompDirectiveFilterDirs`: offer directories only.
    pub const FILTER_DIRS: u32 = 16;
    /// `ShellCompDirectiveKeepOrder`: keep the order the program printed.
    pub const KEEP_ORDER: u32 = 32;

    const fn has(self, flag: u32) -> bool {
        self.0 & flag != 0
    }

    /// Whether the program reported a completion error.
    #[must_use]
    pub const fn is_error(self) -> bool {
        self.has(Self::ERROR)
    }

    /// Whether accepted candidates must not get a trailing space.
    #[must_use]
    pub const fn no_space(self) -> bool {
        self.has(Self::NO_SPACE)
    }

    /// Whether file completion should be suppressed.
    #[must_use]
    pub const fn no_file_comp(self) -> bool {
        self.has(Self::NO_FILE_COMP)
    }

    /// Whether the output lines are file extension filters.
    #[must_use]
    pub const fn filter_file_ext(self) -> bool {
        self.has(Self::FILTER_FILE_EXT)
    }

    /// Whether only directories should be completed.
    #[must_use]
    pub const fn filter_dirs(self) -> bool {
        self.has(Self::FILTER_DIRS)
    }

    /// Whether candidates must keep the program's order.
    #[must_use]
    pub const fn keep_order(self) -> bool {
        self.has(Self::KEEP_ORDER)
    }
}

/// Parsed `__complete` output.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CobraOutput {
    /// Candidates for the menu; empty for error and filter directives.
    pub candidates: Vec<Candidate>,
    /// The directive line's flags.
    pub directive: Directive,
    /// File extensions (`FilterFileExt`) or the directory to search
    /// (`FilterDirs`), which the program sends instead of candidates.
    pub filters: Vec<String>,
}

/// Parses `__complete` output for a cursor on word `word_index`.
///
/// # Errors
///
/// Returns [`QueryError::InvalidOutput`] when the last non-empty line is not
/// a `:<decimal>` directive.
pub fn parse_cobra_output(text: &str, word_index: usize) -> Result<CobraOutput, QueryError> {
    let mut lines: Vec<&str> = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .filter(|line| !line.is_empty())
        .collect();
    let last = lines
        .pop()
        .ok_or_else(|| QueryError::InvalidOutput("cobra output has no directive".into()))?;
    let directive = parse_directive(last)?;
    let lines: Vec<&str> = lines
        .into_iter()
        .filter(|line| !line.starts_with(ACTIVE_HELP_PREFIX))
        .collect();

    if directive.is_error() {
        return Ok(CobraOutput {
            directive,
            ..CobraOutput::default()
        });
    }
    if directive.filter_file_ext() || directive.filter_dirs() {
        return Ok(CobraOutput {
            candidates: Vec::new(),
            directive,
            filters: lines.iter().map(|line| value_of(line).to_owned()).collect(),
        });
    }

    let total = lines.len();
    let candidates = lines
        .iter()
        .enumerate()
        .filter_map(|(position, line)| {
            let weight = directive
                .keep_order()
                .then(|| order_weight(total, position));
            candidate(line, word_index, directive, weight)
        })
        .collect();
    Ok(CobraOutput {
        candidates,
        directive,
        filters: Vec::new(),
    })
}

/// Parses `:<decimal>` into a directive.
fn parse_directive(line: &str) -> Result<Directive, QueryError> {
    line.strip_prefix(':')
        .and_then(|digits| digits.trim().parse::<u32>().ok())
        .map(Directive)
        .ok_or_else(|| QueryError::InvalidOutput(format!("bad cobra directive line: {line}")))
}

/// The value part of a `value<TAB>description` line.
fn value_of(line: &str) -> &str {
    line.split_once('\t').map_or(line, |(value, _)| value)
}

/// Weight that ranks earlier lines higher: the first of `total` gets `total`.
fn order_weight(total: usize, position: usize) -> u32 {
    u32::try_from(total.saturating_sub(position)).unwrap_or(u32::MAX)
}

/// Builds one candidate, or `None` for a line without a value.
fn candidate(
    line: &str,
    word_index: usize,
    directive: Directive,
    weight: Option<u32>,
) -> Option<Candidate> {
    let (value, description) = match line.split_once('\t') {
        Some((value, description)) => (value, Some(description.trim())),
        None => (line, None),
    };
    if value.is_empty() {
        return None;
    }
    let kind = classify(value, word_index);
    let suffix = if directive.no_space() || value.ends_with('/') || value.ends_with('=') {
        Suffix::None
    } else {
        Suffix::Space
    };
    Some(Candidate {
        value: value.to_owned(),
        display: value.to_owned(),
        description: description
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        tag: None,
        kind,
        source: SourceId::Cobra,
        weight,
        suffix,
    })
}

/// Flags start with `-`; other values right after the command are subcommands.
fn classify(value: &str, word_index: usize) -> CandidateKind {
    if value.starts_with('-') {
        CandidateKind::Flag
    } else if word_index == 1 {
        CandidateKind::Subcommand
    } else {
        CandidateKind::Value
    }
}
