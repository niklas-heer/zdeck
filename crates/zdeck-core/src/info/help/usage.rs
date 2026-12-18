//! Reads positional arguments out of a usage synopsis.

use super::rows::placeholder;
use super::text::{is_upper_placeholder, strip_ellipsis, tokenize, unwrap_pair};
use super::{HelpPositional, MAX_POSITIONALS};

/// Most tokens read from one usage synopsis.
const MAX_USAGE_TOKENS: usize = 128;

/// Placeholder names that stand for flags or subcommands, not positionals.
const NOT_POSITIONAL: &[&str] = &[
    "cmd",
    "command",
    "commands",
    "flag",
    "flags",
    "option",
    "options",
    "opts",
    "subcommand",
    "subcommands",
];

/// Extracts positional placeholders from a usage synopsis such as
/// `agent [OPTIONS] [PROMPT]... [COMMAND]`.
///
/// Skips the program name, literal lowercase words (subcommand paths), flags,
/// choice sets, and placeholders that stand for options or subcommands.
/// `[X]` is optional, `<X>` and bare `X` are required, and `...` marks the
/// preceding placeholder as repeatable.
pub(super) fn usage_positionals(usage: &str) -> Vec<HelpPositional> {
    let mut out: Vec<HelpPositional> = Vec::new();
    let mut last_pushed = false;
    for token in tokenize(usage, MAX_USAGE_TOKENS).iter().skip(1) {
        let text = token.text;
        if strip_ellipsis(text).0.is_empty() {
            if last_pushed && let Some(last) = out.last_mut() {
                last.repeatable = true;
            }
            continue;
        }
        last_pushed = false;
        let Some((name, optional, repeatable)) = usage_placeholder(text) else {
            continue;
        };
        if NOT_POSITIONAL.contains(&name.to_ascii_lowercase().as_str())
            || out.iter().any(|p| p.name.eq_ignore_ascii_case(name))
            || out.len() >= MAX_POSITIONALS
        {
            continue;
        }
        out.push(HelpPositional {
            name: name.to_owned(),
            description: None,
            optional,
            repeatable,
        });
        last_pushed = true;
    }
    out
}

/// Interprets one usage token as a positional placeholder, if it is one.
fn usage_placeholder(text: &str) -> Option<(&str, bool, bool)> {
    if text.starts_with(['-', '{']) {
        return None;
    }
    let (core, outer_repeat) = strip_ellipsis(text);
    if let Some(inner) = unwrap_pair(core, '[', ']') {
        // `[PATH ...]` (ripgrep, argparse): one placeholder and an ellipsis.
        let mut words = inner.split_whitespace();
        let first = words.next()?;
        let spaced_repeat = match words.next() {
            None => false,
            Some(more) if strip_ellipsis(more).0.is_empty() && words.next().is_none() => true,
            Some(_) => return None,
        };
        if first.starts_with(['-', '{', '[']) || first.contains(['|', '[']) {
            return None;
        }
        let (name, _, repeatable) = placeholder(first)?;
        return Some((name, true, outer_repeat || spaced_repeat || repeatable));
    }
    if core.starts_with('<') {
        return placeholder(text);
    }
    if is_upper_placeholder(core) && !core.contains('=') {
        return placeholder(text);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::usage_positionals;

    fn names(usage: &str) -> Vec<(String, bool, bool)> {
        usage_positionals(usage)
            .into_iter()
            .map(|p| (p.name, p.optional, p.repeatable))
            .collect()
    }

    #[test]
    fn reads_clap_usage() {
        assert_eq!(
            names("agent [OPTIONS] [PROMPT]... [COMMAND]"),
            [("PROMPT".to_owned(), true, true)]
        );
    }

    #[test]
    fn reads_required_and_spaced_ellipsis() {
        assert_eq!(
            names("rg [OPTIONS] PATTERN [PATH ...]"),
            [
                ("PATTERN".to_owned(), false, false),
                ("PATH".to_owned(), true, true)
            ]
        );
        assert_eq!(
            names("naval_fate ship new <name>..."),
            [("name".to_owned(), false, true)]
        );
    }
}
