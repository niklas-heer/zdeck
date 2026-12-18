//! Recognizes single rows of a help text: flags, subcommands, and positionals.
//!
//! A row is a line with a left column (spellings or names) and an optional
//! description column. The description starts after the first gap of two or
//! more spaces, or, for subcommand tables whose name overflows the column, at
//! the description column established by earlier rows.

use super::HelpFlag;
use super::text::{
    MAX_ROW_TOKENS, Sep, char_count, is_command_name, is_identifier, is_positional_name,
    is_short_flag_char, is_upper_placeholder, starts_flag, strip_ellipsis, tokenize, unwrap_pair,
};

/// Most aliases kept for one subcommand.
const MAX_ALIASES: usize = 16;

/// Lowercase value-type words that Go's `flag` package and cobra print after a
/// flag name, accepted even without a column gap.
const VALUE_TYPES: &[&str] = &[
    "bool",
    "duration",
    "float",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "string",
    "strings",
    "stringArray",
    "stringSlice",
    "value",
];

/// A row's left column and the description beside it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Split<'a> {
    /// Spellings or names.
    pub(super) left: &'a str,
    /// Description text on the same line, if any.
    pub(super) desc: Option<&'a str>,
    /// Absolute column (in characters) where the description starts.
    pub(super) desc_col: Option<usize>,
}

/// Splits trimmed row `text` (starting at column `indent`) into its columns.
///
/// Uses the first gap of two or more spaces; failing that, `known_col` (the
/// description column of earlier rows) when a word starts exactly there.
pub(super) fn split_row(text: &str, indent: usize, known_col: Option<usize>) -> Split<'_> {
    if let Some(gap) = text.find("  ")
        && let Some(left) = text.get(..gap)
    {
        let desc = text.get(gap..).unwrap_or("").trim_start();
        if !desc.is_empty() {
            let offset = text.len().saturating_sub(desc.len());
            return Split {
                left: left.trim_end(),
                desc: Some(desc),
                desc_col: Some(indent.saturating_add(char_count(text.get(..offset)))),
            };
        }
    }
    if let Some(col) = known_col
        && let Some((left, desc)) = split_at_column(text, indent, col)
    {
        return Split {
            left,
            desc: Some(desc),
            desc_col: Some(col),
        };
    }
    Split {
        left: text,
        desc: None,
        desc_col: None,
    }
}

/// Splits `text` where absolute column `col` starts a word after a single space.
fn split_at_column(text: &str, indent: usize, col: usize) -> Option<(&str, &str)> {
    let relative = col.checked_sub(indent).filter(|r| *r > 0)?;
    let (at, c) = text.char_indices().nth(relative)?;
    let (left, right) = text.split_at_checked(at)?;
    (left.ends_with(' ') && !c.is_whitespace()).then(|| (left.trim_end(), right))
}

/// A parsed flag row.
#[derive(Debug, Clone)]
pub(super) struct FlagRow<'a> {
    /// The flag, without a description.
    pub(super) flag: HelpFlag,
    /// Description text on the same line.
    pub(super) desc: Option<&'a str>,
    /// Absolute description column, when the row had a column gap.
    pub(super) desc_col: Option<usize>,
}

/// Parses a flag row such as `-a, --all  desc`, `--color[=WHEN]`,
/// `-m, --model <MODEL>`, `-f FOO, --foo FOO`, or Go's `-name string`.
pub(super) fn parse_flag_row(text: &str, indent: usize) -> Option<FlagRow<'_>> {
    if !starts_flag(text) {
        return None;
    }
    let split = split_row(text, indent, None);
    let gapped = split.desc.is_some();
    let tokens = tokenize(split.left, MAX_ROW_TOKENS);
    let mut flag = HelpFlag::default();
    let mut want_arg = false;
    let mut rest_at = None;
    let count = tokens.len();
    for (position, token) in tokens.iter().enumerate() {
        if let Some(spelling) = flag_spelling(token.text) {
            want_arg = spelling.arg.is_none();
            record_spelling(&mut flag, spelling);
            continue;
        }
        let last = position.saturating_add(1) == count;
        if want_arg && let Some((arg, optional)) = flag_argument(token.text, gapped || last) {
            if flag.arg.is_none() {
                flag.arg = Some(arg.to_owned());
                flag.arg_optional = optional;
            }
            want_arg = false;
            continue;
        }
        rest_at = Some(token.start);
        break;
    }
    if flag.short.is_none() && flag.long.is_none() {
        return None;
    }
    let desc = split
        .desc
        .or_else(|| rest_at.and_then(|at| split.left.get(at..)));
    Some(FlagRow {
        flag,
        desc,
        desc_col: split.desc_col,
    })
}

/// One spelling of a flag.
#[derive(Debug, Clone, Copy)]
struct Spelling<'a> {
    /// The spelling with its dashes, for example `--all`.
    text: &'a str,
    /// Whether it is a one-character short spelling.
    short: bool,
    /// An attached value such as `WHEN` in `--color[=WHEN]`, and whether it is optional.
    arg: Option<(&'a str, bool)>,
}

/// Stores `spelling` in the first free slot of `flag`.
fn record_spelling(flag: &mut HelpFlag, spelling: Spelling<'_>) {
    let slot = if spelling.short {
        &mut flag.short
    } else {
        &mut flag.long
    };
    if slot.is_none() {
        *slot = Some(spelling.text.to_owned());
    }
    if let Some((arg, optional)) = spelling.arg
        && flag.arg.is_none()
    {
        flag.arg = Some(arg.to_owned());
        flag.arg_optional = optional;
    }
}

/// Parses one flag spelling token, with any attached value.
fn flag_spelling(token: &str) -> Option<Spelling<'_>> {
    let (token, _) = strip_ellipsis(token);
    let body = token.strip_prefix('-')?;
    let (double, body) = body.strip_prefix('-').map_or((false, body), |b| (true, b));
    let name_end = body.find(['=', '[', '<']).unwrap_or(body.len());
    let (name, attached) = body.split_at_checked(name_end)?;
    let mut chars = name.chars();
    let first = chars.next()?;
    let one_char = chars.next().is_none();
    let short = !double && one_char;
    let valid_first = if short {
        is_short_flag_char(first)
    } else {
        first.is_ascii_alphanumeric()
    };
    let valid_rest = name
        .chars()
        .skip(1)
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid_first || !valid_rest || name.len() > super::text::MAX_NAME_BYTES {
        return None;
    }
    let dashes: usize = if double { 2 } else { 1 };
    let text = token.get(..dashes.saturating_add(name.len()))?;
    Some(Spelling {
        text,
        short,
        arg: attached_argument(attached),
    })
}

/// Parses a value attached to a spelling: `[=WHEN]`, `=SIZE`, `[<ID>]`, `<x>`.
fn attached_argument(attached: &str) -> Option<(&str, bool)> {
    if attached.is_empty() {
        return None;
    }
    if let Some(inner) = unwrap_pair(attached, '[', ']') {
        let inner = inner.strip_prefix('=').unwrap_or(inner);
        return (!inner.is_empty()).then_some((inner, true));
    }
    if let Some(value) = attached.strip_prefix('=') {
        if let Some(inner) = unwrap_pair(value, '[', ']') {
            return (!inner.is_empty()).then_some((inner, true));
        }
        return (!value.is_empty()).then_some((value, false));
    }
    attached.starts_with('<').then_some((attached, false))
}

/// Parses a separate value token after a spelling: `<MODEL>`, `[<ID>]`, `FOO`,
/// `{a,b}`, or (when `loose`) a lowercase type word such as `string`.
fn flag_argument(token: &str, loose: bool) -> Option<(&str, bool)> {
    let (core, _) = strip_ellipsis(token);
    if core.is_empty() || core.starts_with('-') {
        return None;
    }
    if let Some(inner) = unwrap_pair(core, '[', ']') {
        let inner = inner.strip_prefix('=').unwrap_or(inner);
        return (!inner.is_empty() && !inner.starts_with('-')).then_some((inner, true));
    }
    let wrapped = unwrap_pair(core, '<', '>').is_some() || unwrap_pair(core, '{', '}').is_some();
    let accepted = wrapped
        || is_upper_placeholder(core)
        || (loose && is_identifier(core))
        || VALUE_TYPES.contains(&core);
    accepted.then_some((core, false))
}

/// A parsed subcommand row.
#[derive(Debug, Clone)]
pub(super) enum SubRow<'a> {
    /// One subcommand with its aliases and same-line description.
    One {
        /// Name to type.
        name: &'a str,
        /// Alternative names from the left column (`build, b`, `status|whoami`, `list (ls)`).
        aliases: Vec<&'a str>,
        /// Description text on the same line.
        desc: Option<&'a str>,
        /// Absolute description column.
        desc_col: Option<usize>,
    },
    /// Several names without descriptions (`a, b, c` lists).
    Many(Vec<&'a str>),
}

/// Parses an argparse-style choice set `{add,list,done}` into its names.
pub(super) fn parse_choice_set(text: &str) -> Option<Vec<&str>> {
    let close = text.find('}')?;
    let inner = text.get(1..close).filter(|_| text.starts_with('{'))?;
    let names: Vec<&str> = inner
        .split(',')
        .map(str::trim)
        .filter(|n| is_command_name(n))
        .collect();
    (!names.is_empty()).then_some(names)
}

/// Parses a row of a commands section.
///
/// Accepts `name  desc`, `name, alias  desc`, `name:  desc`, `name*  desc`,
/// `name|alias [options]  desc`, `name ARG…  desc`, `[name [ARG]]  desc`,
/// and comma lists such as `access, adduser, audit,`. Rejects rows whose left
/// column holds ordinary words, which are prose rather than a table.
pub(super) fn parse_sub_row(
    text: &str,
    indent: usize,
    known_col: Option<usize>,
) -> Option<SubRow<'_>> {
    if !text.contains("  ")
        && let Some(names) = comma_list(text)
    {
        return Some(SubRow::Many(names));
    }
    let split = split_row(text, indent, known_col);
    let left = bracketed_row(split.left).unwrap_or(split.left);
    let tokens = tokenize(left, MAX_ROW_TOKENS);
    let mut tokens = tokens.iter().copied().peekable();
    let name = command_name(tokens.next()?.text)?;
    let mut aliases = Vec::new();
    while let Some(token) = tokens.next_if(|t| t.sep == Sep::List) {
        if let Some(alias) = command_name(token.text)
            && aliases.len() < MAX_ALIASES
        {
            aliases.push(alias);
        }
    }
    for token in tokens {
        if let Some(inner) = unwrap_pair(token.text, '(', ')') {
            aliases.extend(
                inner
                    .split(',')
                    .map(str::trim)
                    .filter(|a| is_command_name(a))
                    .take(MAX_ALIASES.saturating_sub(aliases.len())),
            );
        } else if !is_placeholder(token.text) {
            return None;
        }
    }
    Some(SubRow::One {
        name,
        aliases,
        desc: split.desc,
        desc_col: split.desc_col,
    })
}

/// Unwraps systemctl's `[list-units [PATTERN…]]` into `list-units [PATTERN…]`.
fn bracketed_row(left: &str) -> Option<&str> {
    let inner = unwrap_pair(left, '[', ']')?;
    let first = inner.split_whitespace().next()?;
    is_command_name(first).then_some(inner)
}

/// Parses a description-less comma list of names (`access, adduser, audit,`),
/// or returns `None`. Items that are not valid names (busybox's `[`) are dropped.
fn comma_list(text: &str) -> Option<Vec<&str>> {
    let items: Vec<&str> = text
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .collect();
    let is_list = items.iter().all(|item| !item.contains(char::is_whitespace))
        && (items.len() > 1 || text.ends_with(','));
    is_list.then(|| items.into_iter().filter_map(command_name).collect())
}

/// Cleans a subcommand name token (`auth:` → `auth`, `buildx*` → `buildx`).
fn command_name(token: &str) -> Option<&str> {
    let name = token.trim_end_matches([':', '*', ',']);
    is_command_name(name).then_some(name)
}

/// Whether a token after a subcommand name is an argument placeholder rather
/// than a prose word: `[PATTERN…]`, `<file>`, `UNIT…`, `KEY=VALUE`, `-x`, `...`.
fn is_placeholder(token: &str) -> bool {
    let (core, _) = strip_ellipsis(token);
    core.is_empty() || core.starts_with(['[', '<', '{', '-']) || is_upper_placeholder(core)
}

/// A parsed positional-argument row.
#[derive(Debug, Clone)]
pub(super) struct PositionalRow<'a> {
    /// Placeholder name without brackets.
    pub(super) name: &'a str,
    /// Whether the row wraps the name in `[...]`.
    pub(super) optional: bool,
    /// Whether the row marks the name with `...`.
    pub(super) repeatable: bool,
    /// Description text on the same line.
    pub(super) desc: Option<&'a str>,
    /// Absolute description column.
    pub(super) desc_col: Option<usize>,
}

/// Parses an arguments-section row such as `[PROMPT]...  desc`, `<FILE>  desc`,
/// or `files  desc`.
pub(super) fn parse_positional_row(text: &str, indent: usize) -> Option<PositionalRow<'_>> {
    let split = split_row(text, indent, None);
    let tokens = tokenize(split.left, 3);
    let (first, rest) = tokens.split_first()?;
    let (name, optional, mut repeatable) = placeholder(first.text)?;
    match rest {
        [] => {}
        [more] if strip_ellipsis(more.text).0.is_empty() => repeatable = true,
        _ => return None,
    }
    Some(PositionalRow {
        name,
        optional,
        repeatable,
        desc: split.desc,
        desc_col: split.desc_col,
    })
}

/// Parses a placeholder token into its name, optionality, and repetition:
/// `[PROMPT]...`, `[prompt...]`, `<FILE>`, `[<args>]`, `+toolchain`.
pub(super) fn placeholder(token: &str) -> Option<(&str, bool, bool)> {
    let (core, outer_repeat) = strip_ellipsis(token);
    let (inner, optional) = unwrap_pair(core, '[', ']').map_or((core, false), |i| (i, true));
    let (inner, inner_repeat) = strip_ellipsis(inner);
    let inner = unwrap_pair(inner, '<', '>').unwrap_or(inner);
    let (name, angle_repeat) = strip_ellipsis(inner);
    is_positional_name(name).then_some((
        name,
        optional,
        outer_repeat || inner_repeat || angle_repeat,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag(text: &str) -> HelpFlag {
        parse_flag_row(text, 2).expect("flag row").flag
    }

    #[test]
    fn flag_spellings_and_arguments() {
        let f = flag("-m, --model <MODEL>  Model ID");
        assert_eq!(f.short.as_deref(), Some("-m"));
        assert_eq!(f.long.as_deref(), Some("--model"));
        assert_eq!(f.arg.as_deref(), Some("<MODEL>"));
        assert!(!f.arg_optional);

        let f = flag("--color[=WHEN]");
        assert_eq!(f.long.as_deref(), Some("--color"));
        assert_eq!(f.arg.as_deref(), Some("WHEN"));
        assert!(f.arg_optional);

        let f = flag("-r, --resume [<ID>]");
        assert_eq!(f.arg.as_deref(), Some("<ID>"));
        assert!(f.arg_optional);

        let f = flag("-name string");
        assert_eq!(f.long.as_deref(), Some("-name"));
        assert_eq!(f.arg.as_deref(), Some("string"));

        let row = parse_flag_row("-a, --all do not ignore", 2).expect("row");
        assert_eq!(row.flag.arg, None);
        assert_eq!(row.desc, Some("do not ignore"));
    }

    #[test]
    fn sub_rows_reject_prose() {
        assert!(parse_sub_row("Update Rust toolchains and rustup", 2, None).is_none());
        assert!(parse_sub_row("$ rustup update", 2, None).is_none());
        let Some(SubRow::One { name, aliases, .. }) = parse_sub_row("build, b    Compile", 4, None)
        else {
            panic!("row expected");
        };
        assert_eq!((name, aliases), ("build", vec!["b"]));
    }

    #[test]
    fn sub_row_splits_at_known_column() {
        let Some(SubRow::One { name, desc, .. }) =
            parse_sub_row("auto-update Auto update containers", 2, Some(14))
        else {
            panic!("row expected");
        };
        assert_eq!(
            (name, desc),
            ("auto-update", Some("Auto update containers"))
        );
    }
}
