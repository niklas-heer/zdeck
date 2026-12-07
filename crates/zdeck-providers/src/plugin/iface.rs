//! Canonical `zdeck` Morrow host interface and `HostValue` conversions.
//!
//! Plugins `import zdeck` and export `pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate>`.
//! The embedded interface matches Morrow's reference `examples/zdeck.mr` verbatim.

use morrow::{FromValue, HostValue, IntoValue, ValueConversionError};
use zdeck_core::{Candidate, CandidateKind, CursorContext, SourceId, Suffix};

/// Module name exposed to Morrow completer plugins.
pub const ZDECK_MODULE: &str = "zdeck";

/// Exported entry point every completer plugin must define.
pub const COMPLETE_EXPORT: &str = "complete";

/// Expected parameter type name of `complete`.
pub const EXPECTED_PARAM_TYPE: &str = "zdeck.Context";

/// Expected return type name of `complete`.
pub const EXPECTED_RETURN_TYPE: &str = "List<zdeck.Candidate>";

/// Embedded Morrow source for the `zdeck` host interface module.
pub const ZDECK_INTERFACE: &str = "\
/// Host interface for zdeck, a shell completion engine that loads Morrow completer plugins.
///
/// The host implements every `extern fn` below and calls a plugin's `pub fn complete`.

/// What a completion candidate inserts.
pub enum Kind {
    Subcommand,
    Flag,
    Branch,
    File,
}

/// One row in the completion menu. Higher `weight` sorts first.
pub record Candidate {
    value: String,
    description: Option<String>,
    kind: Kind,
    weight: Int = 0,
}

/// The command line being completed.
pub record Context {
    words: List<String>,
    current: String,
    cwd: String,
}

/// Local branch names of the Git repository at `cwd`, most recently used first.
pub extern fn git_branches(cwd: String) -> List<String>

/// Remote names configured for the Git repository at `cwd`.
pub extern fn git_remotes(cwd: String) -> List<String>

/// Value of environment variable `name`, if the host chooses to expose it.
pub extern fn env(name: String) -> Option<String>
";

/// Encodes a `zdeck` [`CursorContext`] and working directory as a Morrow `zdeck.Context` record.
///
/// `words` carries the completed tokens strictly preceding the word under the cursor
/// (`context.words[..context.word_index]`), matching `zdeck.mr`'s contract.
#[must_use]
pub fn context_to_host_value(context: &CursorContext, cwd: &str) -> HostValue {
    let preceding = context
        .words
        .get(..context.word_index)
        .unwrap_or_default()
        .iter()
        .map(|word| HostValue::String(word.clone()))
        .collect();
    HostValue::Record {
        type_name: EXPECTED_PARAM_TYPE.to_owned(),
        fields: vec![
            HostValue::List(preceding),
            HostValue::String(context.current_word.clone()),
            HostValue::String(cwd.to_owned()),
        ],
    }
}

/// Decodes a Morrow `List<zdeck.Candidate>` return value into `zdeck_core::Candidate` rows.
///
/// At most `max_candidates` non-empty candidates are returned.
///
/// # Errors
///
/// Returns [`ValueConversionError`] if `value` does not match `List<zdeck.Candidate>`.
pub fn candidates_from_host_value(
    value: &HostValue,
    max_candidates: usize,
) -> Result<Vec<Candidate>, ValueConversionError> {
    let HostValue::List(items) = value else {
        return Err(ValueConversionError::new(
            "expected List<zdeck.Candidate> from complete",
        ));
    };
    let mut out = Vec::with_capacity(items.len().min(max_candidates));
    for item in items.iter().take(max_candidates) {
        if let Some(candidate) = decode_candidate(item)? {
            out.push(candidate);
        }
    }
    Ok(out)
}

/// Decodes one `zdeck.Candidate` record. Empty `value` rows are dropped.
fn decode_candidate(value: &HostValue) -> Result<Option<Candidate>, ValueConversionError> {
    let HostValue::Record { type_name, fields } = value else {
        return Err(ValueConversionError::new("expected zdeck.Candidate record"));
    };
    if type_name != "zdeck.Candidate" {
        return Err(ValueConversionError::new(format!(
            "expected zdeck.Candidate record, got {type_name}"
        )));
    }
    let Some([raw_value, raw_desc, raw_kind, raw_weight]) = fields.get(..4) else {
        return Err(ValueConversionError::new(
            "zdeck.Candidate record missing expected 4 fields",
        ));
    };
    let text = String::from_value(raw_value)?;
    if text.is_empty() {
        return Ok(None);
    }
    let description = Option::<String>::from_value(raw_desc)?
        .map(|desc| desc.trim().to_owned())
        .filter(|desc| !desc.is_empty());
    let kind = decode_kind(raw_kind)?;
    let raw_weight = i64::from_value(raw_weight)?;
    let weight = if raw_weight > 0 {
        Some(u32::try_from(raw_weight).unwrap_or(u32::MAX))
    } else {
        None
    };
    let suffix = if text.ends_with('/') || text.ends_with('=') {
        Suffix::None
    } else {
        Suffix::Space
    };
    Ok(Some(Candidate {
        display: text.clone(),
        value: text,
        description,
        tag: None,
        kind,
        source: SourceId::Plugin,
        weight,
        suffix,
    }))
}

/// Decodes a `zdeck.Kind` enum variant into [`CandidateKind`].
fn decode_kind(value: &HostValue) -> Result<CandidateKind, ValueConversionError> {
    let HostValue::Variant {
        type_name,
        variant_name,
        fields,
    } = value
    else {
        return Err(ValueConversionError::new("expected zdeck.Kind enum"));
    };
    if type_name != "zdeck.Kind" || !fields.is_empty() {
        return Err(ValueConversionError::new(format!(
            "invalid zdeck.Kind variant `{type_name}::{variant_name}`"
        )));
    }
    match variant_name.as_str() {
        "Subcommand" => Ok(CandidateKind::Subcommand),
        "Flag" => Ok(CandidateKind::Flag),
        "Branch" => Ok(CandidateKind::Branch),
        "File" => Ok(CandidateKind::File),
        other => Err(ValueConversionError::new(format!(
            "unknown zdeck.Kind variant `{other}`"
        ))),
    }
}

/// Encodes a `Vec<String>` into a Morrow `List<String>` host value.
///
/// # Errors
///
/// Returns [`ValueConversionError`] if encoding fails.
pub fn string_list_to_host_value(items: Vec<String>) -> Result<HostValue, ValueConversionError> {
    items.into_value()
}

/// Encodes an `Option<String>` into a Morrow `Option<String>` host value.
///
/// # Errors
///
/// Returns [`ValueConversionError`] if encoding fails.
pub fn option_string_to_host_value(
    value: Option<String>,
) -> Result<HostValue, ValueConversionError> {
    value.into_value()
}
