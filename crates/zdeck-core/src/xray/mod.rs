//! Live command X-Ray: advisory footgun guardrails and preview target extraction.
//!
//! Everything here is pure and deterministic. [`analyze_risk`] reads the
//! whole command buffer, splits it into simple commands across pipes and
//! lists (`|`, `&&`, `||`, `;`, newlines), expands each command's alias one
//! level with [`ShellNames::alias_values`], strips precommand wrappers such
//! as `sudo` and `env`, and reports high-signal footguns such as `rm -rf /`
//! or `git push --force` to `main`.
//!
//! The diagnostics are strictly advisory. Nothing in this module can block,
//! delay, or change what `Enter` submits.
//!
//! [`extract_globs`] and [`extract_var_names`] pick the targets that the
//! asynchronous glob preview provider and the shell's `vars` request
//! inspect. They never evaluate anything.

mod extract;
mod lex;
mod rules;

use crate::proto::{GitStatusInfo, RiskDiagnostic, RiskSeverity, ShellNames};

/// Maximum glob patterns extracted for preview.
pub const MAX_GLOBS: usize = 3;
/// Maximum variable names extracted for an existence lookup.
pub const MAX_VARS: usize = 6;
/// Maximum diagnostics reported for one buffer, most severe first.
pub const MAX_DIAGNOSTICS: usize = 4;
/// Longest buffer prefix analyzed, so huge pastes stay cheap.
pub const MAX_ANALYZED_BYTES: usize = 64 * 1024;

/// Reports advisory footgun diagnostics for every simple command in `buffer`.
///
/// `git` supplies the current branch for `git push --force` without an
/// explicit refspec. Results are deduplicated, sorted with
/// [`RiskSeverity::Danger`] first, and capped at [`MAX_DIAGNOSTICS`].
///
/// ```
/// use zdeck_core::xray::analyze_risk;
/// use zdeck_core::{RiskSeverity, ShellNames};
///
/// let risks = analyze_risk("sudo rm -rf /", &ShellNames::default(), None);
/// assert_eq!(risks[0].severity, RiskSeverity::Danger);
/// assert!(analyze_risk("ls -la", &ShellNames::default(), None).is_empty());
/// ```
#[must_use]
pub fn analyze_risk(
    buffer: &str,
    names: &ShellNames,
    git: Option<&GitStatusInfo>,
) -> Vec<RiskDiagnostic> {
    let mut found = Vec::new();
    rules::analyze(bounded(buffer), names, git, 0, &mut found);
    let mut out: Vec<RiskDiagnostic> = Vec::with_capacity(found.len());
    for diagnostic in found {
        if !out.contains(&diagnostic) {
            out.push(diagnostic);
        }
    }
    out.sort_by_key(|diagnostic| std::cmp::Reverse(diagnostic.severity));
    out.truncate(MAX_DIAGNOSTICS);
    out
}

/// Highest severity among `diagnostics`, if any.
#[must_use]
pub fn highest_severity(diagnostics: &[RiskDiagnostic]) -> Option<RiskSeverity> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.severity)
        .max()
}

/// Extracts up to [`MAX_GLOBS`] distinct unquoted glob words (`*`, `?`, `[...]`).
///
/// Skips recursive `**` patterns, patterns directly under `/`, patterns with
/// wildcards outside their last path component, options, and words that
/// contain expansions.
///
/// ```
/// use zdeck_core::xray::extract_globs;
///
/// assert_eq!(extract_globs("rm *.log 'x*' src/*.rs"), ["*.log", "src/*.rs"]);
/// ```
#[must_use]
pub fn extract_globs(buffer: &str) -> Vec<String> {
    extract::globs(bounded(buffer))
}

/// Extracts up to [`MAX_VARS`] distinct variable names (`$VAR`, `${VAR}`)
/// referenced outside single quotes.
///
/// ```
/// use zdeck_core::xray::extract_var_names;
///
/// assert_eq!(extract_var_names(r#"echo "$A" '$B' ${C:-x} $1"#), ["A", "C"]);
/// ```
#[must_use]
pub fn extract_var_names(buffer: &str) -> Vec<String> {
    extract::var_names(bounded(buffer))
}

/// Whether `name` is an ASCII shell identifier (`[A-Za-z_][A-Za-z0-9_]*`).
#[must_use]
pub fn is_valid_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The first [`MAX_ANALYZED_BYTES`] of `buffer`, cut at a character boundary.
fn bounded(buffer: &str) -> &str {
    let mut end = buffer.len().min(MAX_ANALYZED_BYTES);
    while !buffer.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    buffer.get(..end).unwrap_or_default()
}
