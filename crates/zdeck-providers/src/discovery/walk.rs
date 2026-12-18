//! Follows typed words through learned help to the subcommand they reach.
//!
//! Only names a parent's own help listed are followed, and only those are
//! ever handed to a child probe; the user's words are matched, never passed.
//! Flags are skipped, along with the value of a flag the help says takes one.
//! A `help` subcommand is never descended into (some tools treat any unknown
//! word as a prompt, so `<tool> help --help` could start real work); after it
//! the parent's subcommands are offered instead.

use std::sync::Arc;

use zdeck_core::info::help::{HelpFlag, HelpSpec, HelpSubcommand};
use zdeck_core::{Candidate, CandidateKind, CommandInfoData, QueryError, SourceId, Suffix};

use super::cache::Learned;

/// Deepest subcommand chain probed.
pub const MAX_DEPTH: usize = 3;

/// Longest subcommand name probed.
const MAX_SUBCOMMAND_BYTES: usize = 64;

/// The subcommand that is never probed.
const HELP_SUBCOMMAND: &str = "help";

/// One command or subcommand reached by the walk.
#[derive(Debug, Clone)]
pub struct Level {
    /// Subcommand names from the command down to this level.
    pub chain: Vec<String>,
    /// What this level's help said; `None` when it was not learned.
    pub learned: Option<Arc<Learned>>,
    /// The parent's one-line description of this subcommand.
    pub described: Option<String>,
}

impl Level {
    /// This level's parsed help, if any.
    #[must_use]
    pub fn spec(&self) -> Option<&HelpSpec> {
        self.learned
            .as_deref()
            .and_then(|learned| learned.spec.as_ref())
    }
}

/// Where the typed words lead.
#[derive(Debug, Clone)]
pub struct Walk {
    /// The command, then each subcommand reached; never empty.
    pub levels: Vec<Level>,
    /// Positional words after the deepest subcommand.
    pub positionals: usize,
    /// Whether a `help` subcommand was typed at the deepest level.
    pub help_topic: bool,
}

impl Walk {
    /// The deepest level reached.
    #[must_use]
    pub fn deepest(&self) -> Option<&Level> {
        self.levels.last()
    }
}

/// Whether `name` may be passed to a child probe.
#[must_use]
pub fn is_probe_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= MAX_SUBCOMMAND_BYTES
        && name != HELP_SUBCOMMAND
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '+' | '-'))
}

/// Walks `words` (the words between the command and the cursor) from `root`.
///
/// `fetch` learns the help of a subcommand chain; it is called only with
/// names the parent listed.
///
/// # Errors
///
/// Returns [`QueryError::Cancelled`] when `fetch` does; other `fetch`
/// errors leave the subcommand unlearned.
pub fn walk<F>(root: Arc<Learned>, words: &[String], mut fetch: F) -> Result<Walk, QueryError>
where
    F: FnMut(&[String]) -> Result<Arc<Learned>, QueryError>,
{
    let mut walk = Walk {
        levels: vec![Level {
            chain: Vec::new(),
            learned: Some(root),
            described: None,
        }],
        positionals: 0,
        help_topic: false,
    };
    let mut after_double_dash = false;
    let mut index = 0_usize;
    while let Some(word) = words.get(index) {
        index = index.saturating_add(1);
        if after_double_dash {
            walk.positionals = walk.positionals.saturating_add(1);
            continue;
        }
        if word == "--" {
            after_double_dash = true;
            continue;
        }
        if word.starts_with('-') && word.len() > 1 {
            if takes_separate_value(&walk.levels, word) {
                index = index.saturating_add(1);
            }
            continue;
        }
        if walk.positionals == 0 && !walk.help_topic {
            let found = walk
                .deepest()
                .and_then(Level::spec)
                .and_then(|spec| find_subcommand(spec, word))
                .cloned();
            if let Some(sub) = found {
                descend(&mut walk, &sub, &mut fetch)?;
                continue;
            }
        }
        walk.positionals = walk.positionals.saturating_add(1);
    }
    Ok(walk)
}

/// Enters subcommand `sub`, learning its help when that is allowed.
fn descend<F>(walk: &mut Walk, sub: &HelpSubcommand, fetch: &mut F) -> Result<(), QueryError>
where
    F: FnMut(&[String]) -> Result<Arc<Learned>, QueryError>,
{
    if sub.name == HELP_SUBCOMMAND {
        walk.help_topic = true;
        return Ok(());
    }
    let mut chain = walk
        .deepest()
        .map(|level| level.chain.clone())
        .unwrap_or_default();
    chain.push(sub.name.clone());
    let learned = if chain.len() <= MAX_DEPTH && chain.iter().all(|name| is_probe_name(name)) {
        match fetch(&chain) {
            Ok(learned) => Some(learned),
            Err(QueryError::Cancelled) => return Err(QueryError::Cancelled),
            Err(_) => None,
        }
    } else {
        None
    };
    walk.levels.push(Level {
        chain,
        learned,
        described: sub.description.clone(),
    });
    Ok(())
}

fn find_subcommand<'a>(spec: &'a HelpSpec, word: &str) -> Option<&'a HelpSubcommand> {
    spec.subcommands
        .iter()
        .find(|sub| sub.name == word || sub.aliases.iter().any(|alias| alias == word))
}

/// Whether `word` is a flag whose value is the next word.
fn takes_separate_value(levels: &[Level], word: &str) -> bool {
    if word.contains('=') {
        return false;
    }
    let is_long = word.starts_with("--");
    if !is_long && word.chars().count() != 2 {
        return false;
    }
    find_flag(levels, word).is_some_and(|flag| flag.arg.is_some() && !flag.arg_optional)
}

/// Finds the flag spelled `word` (any `=value` ignored), deepest level first.
fn find_flag<'a>(levels: &'a [Level], word: &str) -> Option<&'a HelpFlag> {
    let spelling = word.split_once('=').map_or(word, |(name, _)| name);
    levels
        .iter()
        .rev()
        .filter_map(Level::spec)
        .find_map(|spec| {
            spec.flags.iter().find(|flag| {
                flag.long.as_deref() == Some(spelling) || flag.short.as_deref() == Some(spelling)
            })
        })
}

/// Completion candidates for `current` at the end of `walk`.
///
/// # Errors
///
/// Returns [`QueryError::Unavailable`] when the deepest level's help is unknown.
pub fn candidates(walk: &Walk, current: &str) -> Result<Vec<Candidate>, QueryError> {
    let spec = walk
        .deepest()
        .and_then(Level::spec)
        .ok_or(QueryError::Unavailable)?;
    if current.starts_with('-') {
        return Ok(flag_candidates(spec, current));
    }
    if walk.positionals > 0 {
        return Ok(Vec::new());
    }
    let subcommands = spec
        .subcommands
        .iter()
        .filter(|sub| !(walk.help_topic && sub.name == HELP_SUBCOMMAND));
    Ok(subcommands
        .flat_map(|sub| subcommand_candidates(sub, current))
        .collect())
}

fn flag_candidates(spec: &HelpSpec, current: &str) -> Vec<Candidate> {
    spec.flags
        .iter()
        .flat_map(|flag| {
            [flag.long.as_deref(), flag.short.as_deref()]
                .into_iter()
                .flatten()
                .filter(|spelling| spelling.starts_with(current))
                .map(|spelling| candidate(spelling, flag.description.clone(), CandidateKind::Flag))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn subcommand_candidates(sub: &HelpSubcommand, current: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    if sub.name.starts_with(current) {
        out.push(candidate(
            &sub.name,
            sub.description.clone(),
            CandidateKind::Subcommand,
        ));
    }
    for alias in sub
        .aliases
        .iter()
        .filter(|alias| alias.starts_with(current))
    {
        let description = sub.description.as_ref().map_or_else(
            || format!("alias of {}", sub.name),
            |text| format!("alias of {}: {text}", sub.name),
        );
        out.push(candidate(
            alias,
            Some(description),
            CandidateKind::Subcommand,
        ));
    }
    out
}

fn candidate(value: &str, description: Option<String>, kind: CandidateKind) -> Candidate {
    let tag = if kind == CandidateKind::Flag {
        "flags"
    } else {
        "subcommands"
    };
    Candidate {
        value: value.to_owned(),
        display: value.to_owned(),
        description,
        tag: Some(tag.to_owned()),
        kind,
        source: SourceId::Discovery,
        weight: None,
        suffix: Suffix::Space,
    }
}

/// Info panel data for the end of `walk`, with `flag` under the cursor.
///
/// The synopsis is empty when the reached level's help had no usage line.
///
/// # Errors
///
/// Returns [`QueryError::Unavailable`] when the command's own help is unknown.
pub fn command_info(walk: &Walk, flag: Option<&str>) -> Result<CommandInfoData, QueryError> {
    let root_known = walk.levels.first().and_then(Level::spec).is_some();
    let deepest = walk.deepest().ok_or(QueryError::Unavailable)?;
    if !root_known {
        return Err(QueryError::Unavailable);
    }
    let spec = deepest.spec();
    // Only a usage line the help printed counts; an invented `cmd sub` would
    // outrank a better synopsis from another source when the deck merges.
    let synopsis = spec.and_then(|spec| spec.usage.clone()).unwrap_or_default();
    let summary = spec
        .and_then(|spec| spec.summary.clone())
        .or_else(|| deepest.described.clone())
        .unwrap_or_default();
    let active_flag = flag
        .and_then(|word| find_flag(&walk.levels, word))
        .and_then(|found| found.description.clone().or_else(|| found.arg.clone()));
    let expected_arg = spec
        .and_then(|spec| spec.positionals.get(walk.positionals))
        .map(|positional| {
            positional.description.as_ref().map_or_else(
                || format!("<{}>", positional.name),
                |text| format!("<{}> {text}", positional.name),
            )
        });
    Ok(CommandInfoData {
        synopsis,
        summary,
        active_flag,
        expected_arg,
        examples: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zdeck_core::info::help::HelpPositional;

    fn sub(name: &str, aliases: &[&str]) -> HelpSubcommand {
        HelpSubcommand {
            name: name.to_owned(),
            aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
            description: Some(format!("{name} things")),
        }
    }

    fn flag(short: Option<&str>, long: &str, arg: Option<&str>) -> HelpFlag {
        HelpFlag {
            short: short.map(str::to_owned),
            long: Some(long.to_owned()),
            arg: arg.map(str::to_owned),
            arg_optional: false,
            description: Some(format!("{long} flag")),
        }
    }

    fn learned(spec: HelpSpec) -> Arc<Learned> {
        Arc::new(Learned {
            spec: Some(spec),
            flag: Some("--help".to_owned()),
        })
    }

    fn root() -> Arc<Learned> {
        learned(HelpSpec {
            summary: Some("Root tool".to_owned()),
            usage: Some("tool [OPTIONS] [COMMAND]".to_owned()),
            subcommands: vec![sub("mcp", &["m"]), sub("login", &[]), sub("help", &[])],
            flags: vec![
                flag(Some("-m"), "--model", Some("<MODEL>")),
                flag(Some("-v"), "--verbose", None),
            ],
            positionals: vec![HelpPositional {
                name: "PROMPT".to_owned(),
                description: Some("What to do".to_owned()),
                optional: true,
                repeatable: true,
            }],
        })
    }

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn child_fetch(
        chains: &mut Vec<Vec<String>>,
    ) -> impl FnMut(&[String]) -> Result<Arc<Learned>, QueryError> + '_ {
        move |chain| {
            chains.push(chain.to_vec());
            Ok(learned(HelpSpec {
                usage: Some(format!("tool {} [OPTIONS]", chain.join(" "))),
                subcommands: vec![sub("add", &[]), sub("list", &[])],
                flags: vec![flag(None, "--scope", Some("<SCOPE>"))],
                ..HelpSpec::default()
            }))
        }
    }

    #[test]
    fn descends_through_listed_names_only() {
        let mut chains = Vec::new();
        let walk = walk(root(), &words("-m mcp mcp add"), child_fetch(&mut chains)).unwrap();
        // `-m` takes `mcp` as its value; the second `mcp` is the subcommand.
        assert_eq!(chains, vec![words("mcp"), words("mcp add")]);
        assert_eq!(walk.levels.len(), 3);
        assert_eq!(walk.positionals, 0);
    }

    #[test]
    fn alias_descends_to_canonical_name() {
        let mut chains = Vec::new();
        let walk = walk(root(), &words("m"), child_fetch(&mut chains)).unwrap();
        assert_eq!(chains, vec![words("mcp")]);
        let names: Vec<_> = candidates(&walk, "")
            .unwrap()
            .into_iter()
            .map(|candidate| candidate.value)
            .collect();
        assert_eq!(names, ["add", "list"]);
    }

    #[test]
    fn unknown_words_are_positionals_and_never_probed() {
        let mut chains = Vec::new();
        let walk = walk(root(), &words("rm -rf mcp"), child_fetch(&mut chains)).unwrap();
        assert_eq!(chains.len(), 0);
        assert_eq!(walk.positionals, 2);
        assert_eq!(candidates(&walk, "").unwrap().len(), 0);
    }

    #[test]
    fn help_subcommand_is_never_probed() {
        let mut chains = Vec::new();
        let walk = walk(root(), &words("help"), child_fetch(&mut chains)).unwrap();
        assert_eq!(chains.len(), 0);
        let names: Vec<_> = candidates(&walk, "")
            .unwrap()
            .into_iter()
            .map(|candidate| candidate.value)
            .collect();
        assert_eq!(names, ["mcp", "m", "login"]);
    }

    #[test]
    fn depth_is_bounded() {
        let mut chains = Vec::new();
        let walk = walk(
            root(),
            &words("mcp add add add add"),
            |chain: &[String]| {
                chains.push(chain.to_vec());
                Ok(learned(HelpSpec {
                    subcommands: vec![sub("add", &[])],
                    ..HelpSpec::default()
                }))
            },
        )
        .unwrap();
        assert_eq!(chains.len(), MAX_DEPTH);
        assert!(walk.deepest().unwrap().learned.is_none());
    }

    #[test]
    fn flag_and_subcommand_candidates() {
        let walk = walk(root(), &[], |_: &[String]| Err(QueryError::Unavailable)).unwrap();
        let flags = candidates(&walk, "--m").unwrap();
        assert_eq!(flags.len(), 1);
        assert_eq!(flags[0].value, "--model");
        assert_eq!(flags[0].kind, CandidateKind::Flag);
        assert_eq!(flags[0].tag.as_deref(), Some("flags"));
        let short = candidates(&walk, "-").unwrap();
        assert_eq!(short.len(), 4);
        let subs = candidates(&walk, "l").unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].kind, CandidateKind::Subcommand);
        assert_eq!(subs[0].source, SourceId::Discovery);
        let alias = candidates(&walk, "m").unwrap();
        assert_eq!(
            alias[1].description.as_deref(),
            Some("alias of mcp: mcp things")
        );
    }

    #[test]
    fn info_uses_parent_description_and_flags() {
        let walk = walk(root(), &words("login"), |_: &[String]| {
            Err(QueryError::Timeout)
        })
        .unwrap();
        let info = command_info(&walk, Some("--verbose")).unwrap();
        assert_eq!(info.synopsis, "", "no usage line, no invented synopsis");
        assert_eq!(info.summary, "login things");
        assert_eq!(info.active_flag.as_deref(), Some("--verbose flag"));
        let top = walk_root();
        let info = command_info(&top, Some("-m")).unwrap();
        assert_eq!(info.synopsis, "tool [OPTIONS] [COMMAND]");
        assert_eq!(info.summary, "Root tool");
        assert_eq!(info.active_flag.as_deref(), Some("--model flag"));
        assert_eq!(info.expected_arg.as_deref(), Some("<PROMPT> What to do"));
    }

    fn walk_root() -> Walk {
        walk(root(), &[], |_: &[String]| Err(QueryError::Unavailable)).unwrap()
    }

    #[test]
    fn probe_names() {
        for good in ["mcp", "agent-host", "a.b", "x:y", "c++", "v2"] {
            assert!(is_probe_name(good), "{good}");
        }
        for bad in ["", "help", "-x", ".hidden", "a b", "a/b", "ä"] {
            assert!(!is_probe_name(bad), "{bad}");
        }
    }
}
