//! Local, offline, deterministic command and error assistant.
//!
//! Ships inside every `zdeck` binary with zero network access, zero extra
//! dependencies, zero accounts, zero model downloads, and zero external
//! processes.
//!
//! Two trained text models power the public entry points:
//!
//! - [`suggest`] classifies natural-language command requests using a
//!   Multinomial Naive Bayes log-likelihood-ratio classifier combined with
//!   sublinear TF-IDF centroid and exemplar retrieval, plus calibrated
//!   open-set abstention and unsafe-request filtering.
//! - [`explain`] classifies captured output from the most recent failed
//!   command in memory into known terminal, Git, network, OS, and toolchain
//!   failure modes.
//!
//! Both entry points return only compile-time static commands and explanations
//! as [`crate::ProjectTask`] items (`preview: None`, `workspace: None`). Raw
//! user input, command output, paths, and secrets are never interpolated or
//! echoed.

mod catalog;
mod errors;
mod model;
mod text;

use std::sync::OnceLock;

use catalog::{CommandSpec, INTENTS};
use errors::ERRORS;
use model::{ModelConfig, TrainedModel};
pub(crate) use text::strip_ansi_and_control;

/// Maximum number of suggestions returned by [`suggest`].
pub const MAX_SUGGESTIONS: usize = 5;

/// Maximum number of troubleshooting suggestions returned by [`explain`].
pub const MAX_EXPLANATIONS: usize = 4;

/// Maximum input bytes inspected by [`suggest`].
pub const MAX_QUERY_BYTES: usize = text::MAX_QUERY_BYTES;

/// Maximum input bytes inspected by [`explain`].
pub const MAX_OUTPUT_BYTES: usize = text::MAX_OUTPUT_BYTES;

/// Hyperparameters and calibrated abstention thresholds for [`suggest`].
const QUERY_CONFIG: ModelConfig = ModelConfig {
    smoothing_alpha: 0.35,
    unigram_weight: 1.0,
    bigram_weight: 1.4,
    char_ngram_weight: 0.24,
    temperature: 2.5,
    null_bias: 1.5,
    oov_norm_weight: 0.90,
    min_score: 0.22,
    min_cosine: 0.15,
    min_llr: 0.4,
    min_matched_unigrams: 1,
    min_vocab_coverage: 0.40,
    secondary_ratio: 0.78,
    max_intents: 3,
};

/// Hyperparameters and calibrated abstention thresholds for [`explain`].
const ERROR_CONFIG: ModelConfig = ModelConfig {
    smoothing_alpha: 0.35,
    unigram_weight: 1.0,
    bigram_weight: 1.5,
    char_ngram_weight: 0.20,
    temperature: 2.5,
    null_bias: 2.5,
    oov_norm_weight: 0.18,
    min_score: 0.25,
    min_cosine: 0.16,
    min_llr: 0.8,
    min_matched_unigrams: 2,
    min_vocab_coverage: 0.12,
    secondary_ratio: 0.82,
    max_intents: 2,
};

/// Suggests safe static commands with concise explanations for a
/// natural-language `question`.
///
/// Abstains (returns an empty `Vec`) when the query is empty, irrelevant to
/// shell tasks, too ambiguous to pass the calibrated confidence threshold, or
/// asks for destructive or security-weakening actions.
///
/// Every returned [`crate::ProjectTask`] has `preview: None`,
/// `workspace: None`, a static `command`, and a static `description` reason.
///
/// ```
/// use zdeck_core::assistant::suggest;
///
/// let tasks = suggest("how do I see what is using port 8080");
/// assert!(!tasks.is_empty());
/// assert!(tasks.iter().any(|t| t.command.contains("ss -tulpn")));
/// assert!(tasks.iter().all(|t| t.preview.is_none() && t.workspace.is_none()));
///
/// // Irrelevant and destructive requests abstain cleanly.
/// assert!(suggest("what is the capital of france").is_empty());
/// assert!(suggest("rm -rf / wipe my hard drive").is_empty());
/// ```
#[must_use]
pub fn suggest(question: &str) -> Vec<crate::ProjectTask> {
    if question.trim().is_empty() || text::is_unsafe_query(question) {
        return Vec::new();
    }

    // Prefer a verbatim catalog question to a statistically similar intent.
    // In particular "changed files" can also mean files modified today.
    let prompt = question.trim().trim_end_matches('?').trim_end();
    if let Some(intent) = INTENTS.iter().find(|intent| {
        intent
            .examples
            .iter()
            .any(|example| example.eq_ignore_ascii_case(prompt))
    }) {
        return intent
            .commands
            .iter()
            .take(MAX_SUGGESTIONS)
            .map(command_row)
            .collect();
    }
    let bag = text::extract_query_features(question);
    let predictions = query_model().predict(&bag);
    collect_tasks(
        &predictions,
        |idx| INTENTS.get(idx).map(|intent| intent.commands),
        MAX_SUGGESTIONS,
    )
}

/// Diagnoses common failure patterns from the most recent failed command's
/// in-memory `output` and returns safe static diagnostic or recovery commands.
///
/// Never echoes raw `output`, paths, identifiers, or secrets: every returned
/// command and description comes strictly from compile-time static tables.
/// Abstains (returns an empty `Vec`) on empty, unrecognized, or successful
/// output.
///
/// ```
/// use zdeck_core::assistant::explain;
///
/// let tasks = explain("Error: listen EADDRINUSE: address already in use 0.0.0.0:3000");
/// assert!(!tasks.is_empty());
/// assert!(tasks.iter().any(|t| t.command == "ss -tulpn"));
/// assert!(tasks.iter().all(|t| t.preview.is_none() && t.workspace.is_none()));
/// ```
#[must_use]
pub fn explain(output: &str) -> Vec<crate::ProjectTask> {
    if output.trim().is_empty() {
        return Vec::new();
    }

    let bag = text::extract_error_features(output);
    let predictions = error_model().predict(&bag);
    collect_tasks(
        &predictions,
        |idx| ERRORS.get(idx).map(|spec| spec.commands),
        MAX_EXPLANATIONS,
    )
}

/// Returns the number of trained command intents in the [`suggest`] catalog.
#[must_use]
pub const fn intent_count() -> usize {
    INTENTS.len()
}

/// Returns the number of trained error classes in the [`explain`] catalog.
#[must_use]
pub const fn error_class_count() -> usize {
    ERRORS.len()
}

/// Returns every unique static command that [`suggest`] or [`explain`] can
/// ever emit. Useful for static safety auditing against `zdeck`'s X-Ray rules.
#[must_use]
pub fn all_static_commands() -> Vec<&'static str> {
    let mut commands: Vec<&'static str> = Vec::new();
    for intent in INTENTS {
        for spec in intent.commands {
            if !commands.contains(&spec.command) {
                commands.push(spec.command);
            }
        }
    }
    for spec in ERRORS {
        for cmd in spec.commands {
            if !commands.contains(&cmd.command) {
                commands.push(cmd.command);
            }
        }
    }
    commands
}

/// Lazily trains and caches the natural-language command intent model.
fn query_model() -> &'static TrainedModel {
    static MODEL: OnceLock<TrainedModel> = OnceLock::new();
    MODEL.get_or_init(|| {
        let classes = catalog::training_classes();
        TrainedModel::train(&classes, text::extract_query_features, QUERY_CONFIG)
    })
}

/// Lazily trains and caches the command failure diagnosis model.
fn error_model() -> &'static TrainedModel {
    static MODEL: OnceLock<TrainedModel> = OnceLock::new();
    MODEL.get_or_init(|| {
        let classes = errors::training_classes();
        TrainedModel::train(&classes, text::extract_error_features, ERROR_CONFIG)
    })
}

fn command_row(spec: &CommandSpec) -> crate::ProjectTask {
    crate::ProjectTask {
        workspace: None,
        command: spec.command.to_owned(),
        preview: None,
        description: Some(spec.reason.to_owned()),
    }
}

/// Maps ranked model predictions into deduplicated [`crate::ProjectTask`] rows.
fn collect_tasks(
    predictions: &[model::Prediction],
    lookup: impl Fn(usize) -> Option<&'static [CommandSpec]>,
    limit: usize,
) -> Vec<crate::ProjectTask> {
    let mut rows: Vec<crate::ProjectTask> = Vec::with_capacity(limit);
    for prediction in predictions {
        let Some(commands) = lookup(prediction.class_index) else {
            continue;
        };
        for spec in commands {
            if rows.len() >= limit {
                return rows;
            }
            if !rows.iter().any(|existing| existing.command == spec.command) {
                rows.push(command_row(spec));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trained_models_initialize_with_expected_dimensions() {
        let qm = query_model();
        let em = error_model();
        assert_eq!(qm.class_count(), intent_count());
        assert_eq!(em.class_count(), error_class_count());
        assert!(qm.vocab_size() > 500);
        assert!(em.vocab_size() > 300);
    }

    #[test]
    fn every_intent_and_error_id_is_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for intent in INTENTS {
            assert!(seen.insert(intent.id), "duplicate intent id: {}", intent.id);
            assert!(!intent.commands.is_empty(), "empty commands: {}", intent.id);
            assert!(
                intent.examples.len() >= 5,
                "too few training examples for {}",
                intent.id
            );
        }
        seen.clear();
        for err in ERRORS {
            assert!(seen.insert(err.id), "duplicate error id: {}", err.id);
            assert!(!err.commands.is_empty(), "empty commands: {}", err.id);
            assert!(
                err.examples.len() >= 4,
                "too few training examples for {}",
                err.id
            );
        }
    }
}
