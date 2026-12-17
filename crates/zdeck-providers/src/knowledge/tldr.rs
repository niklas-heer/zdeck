//! Local `tldr` / `tealdeer` markdown page reader and parser.
//!
//! Reads cached markdown pages already present on disk without spawning any
//! subprocess or making network requests. Provides human-friendly summaries
//! and curated usage examples for thousands of commands and subcommands
//! (`<cmd>.md` and `<cmd>-<subcmd>.md`).

use std::cmp::Reverse;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use super::read_regular_file;
use super::whatis::sanitize_summary;

/// Maximum bytes read from a single `tldr` markdown file.
const MAX_PAGE_BYTES: usize = 32 * 1024;

/// Maximum number of parsed pages retained in memory.
const MAX_CACHED_PAGES: usize = 64;

/// Maximum number of examples returned by [`parse_tldr_markdown`] and [`TldrStore::lookup`].
const MAX_EXAMPLES: usize = 2;

/// Maximum number of examples retained per cached page for contextual ranking.
const MAX_PARSED_EXAMPLES: usize = 24;

/// Parsed summary and usage examples from one `tldr` page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TldrPage {
    /// Clean one-line summary assembled from `> ...` lines.
    pub summary: String,
    /// Up to two concrete usage examples with `{{...}}` placeholders simplified.
    pub examples: Vec<String>,
}

/// Internal parsed example carrying its caption and mnemonic flag spellings for ranking.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedExample {
    command: String,
    description: String,
    flag_aliases: Vec<String>,
}

/// Full parsed page cached inside [`TldrStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedTldrPage {
    summary: String,
    examples: Vec<ParsedExample>,
}

/// Result of a contextual lookup against local `tldr` pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TldrLookup {
    pub summary: String,
    pub examples: Vec<String>,
    /// `true` when the page itself matched the requested command/subcommand scope
    /// (rather than falling back to `<cmd>.md` while subcommands were requested).
    pub exact_scope: bool,
    /// `true` when at least one returned example matched the requested subcommands.
    pub matched_subcommand: bool,
}

/// Local on-disk `tldr` page cache reader with bounded in-memory memoization.
#[derive(Debug)]
pub struct TldrStore {
    roots: Vec<PathBuf>,
    cache: Mutex<PageCache>,
}

/// Parsed pages, and pages known to be missing, for one state of the roots.
#[derive(Debug, Default)]
struct PageCache {
    stamp: RootsStamp,
    pages: HashMap<String, Option<ParsedTldrPage>>,
}

/// Modification times of every root and its platform directories. They change
/// when a client creates or updates its cache.
type RootsStamp = Vec<Option<SystemTime>>;

impl TldrStore {
    /// Discovers standard local `tldr` and `tealdeer` page cache directories.
    #[must_use]
    pub fn discover(home: Option<&Path>) -> Self {
        Self::with_roots(discover_tldr_roots(home))
    }

    /// Creates a `TldrStore` searching explicit `pages/` root directories.
    #[must_use]
    pub fn with_roots(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            cache: Mutex::new(PageCache::default()),
        }
    }

    /// Returns the first discovered existing `tldr` pages root directory, if any.
    #[must_use]
    pub fn active_root(&self) -> Option<&Path> {
        self.roots
            .iter()
            .map(PathBuf::as_path)
            .find(|root| root.is_dir())
    }

    /// Looks up a local `tldr` page for `command` and optional `subcommands`.
    ///
    /// When `subcommands` is non-empty, checks `<command>-<sub1>.md` (and
    /// `<command>-<sub1>-<sub2>.md` when present) before falling back to
    /// `<command>.md`, ranking examples against the requested subcommands.
    #[must_use]
    pub fn lookup(&self, command: &str, subcommands: &[String]) -> Option<TldrPage> {
        let found = self.lookup_contextual(command, subcommands, None, MAX_EXAMPLES)?;
        Some(TldrPage {
            summary: found.summary,
            examples: found.examples,
        })
    }

    /// Looks up a local `tldr` page and returns up to `max_examples` examples
    /// ranked by subcommand and optional flag context.
    #[must_use]
    pub(crate) fn lookup_contextual(
        &self,
        command: &str,
        subcommands: &[String],
        flag: Option<&str>,
        max_examples: usize,
    ) -> Option<TldrLookup> {
        if self.roots.is_empty() || !is_safe_page_stem(command) {
            return None;
        }
        let mut keys: Vec<(String, bool)> = Vec::with_capacity(3);
        if let (Some(sub1), Some(sub2)) = (subcommands.first(), subcommands.get(1))
            && is_safe_page_stem(sub1)
            && is_safe_page_stem(sub2)
        {
            keys.push((format!("{command}-{sub1}-{sub2}"), subcommands.len() <= 2));
        }
        if let Some(sub1) = subcommands.first()
            && is_safe_page_stem(sub1)
        {
            keys.push((format!("{command}-{sub1}"), subcommands.len() <= 1));
        }
        keys.push((command.to_owned(), subcommands.is_empty()));

        let stamp = self.roots_stamp();
        for (key, exact_scope) in keys {
            if let Some(page) = self.lookup_stem(&key, &stamp) {
                let (examples, matched_subcommand) =
                    rank_parsed_examples(&page.examples, subcommands, flag, max_examples);
                return Some(TldrLookup {
                    summary: page.summary,
                    examples,
                    exact_scope,
                    matched_subcommand: exact_scope || matched_subcommand,
                });
            }
        }
        None
    }

    /// Stamps every root. Roots that do not exist cost a single `stat`.
    fn roots_stamp(&self) -> RootsStamp {
        let mtime = |path: &Path| fs::metadata(path).and_then(|meta| meta.modified()).ok();
        let mut stamp = Vec::with_capacity(self.roots.len());
        for root in &self.roots {
            let root_mtime = mtime(root);
            stamp.push(root_mtime);
            if root_mtime.is_some() {
                stamp.extend(platform_dirs().iter().map(|dir| mtime(&root.join(dir))));
            }
        }
        stamp
    }

    /// Returns the page called `stem`, remembering it (or its absence) until
    /// the roots no longer match `stamp`, for example after `tldr --update`.
    fn lookup_stem(&self, stem: &str, stamp: &RootsStamp) -> Option<ParsedTldrPage> {
        {
            let mut guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stamp != *stamp {
                guard.stamp.clone_from(stamp);
                guard.pages.clear();
            }
            if let Some(cached) = guard.pages.get(stem) {
                return cached.clone();
            }
        }
        let parsed = self.read_from_disk(stem);
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.stamp == *stamp {
            if guard.pages.len() >= MAX_CACHED_PAGES {
                guard.pages.clear();
            }
            guard.pages.insert(stem.to_owned(), parsed.clone());
        }
        drop(guard);
        parsed
    }

    fn read_from_disk(&self, stem: &str) -> Option<ParsedTldrPage> {
        let filename = format!("{stem}.md");
        let platforms = platform_dirs();
        for root in &self.roots {
            if !root.is_dir() {
                continue;
            }
            for platform in platforms {
                let candidate = root.join(platform).join(&filename);
                if let Some(src) = read_regular_file(&candidate, MAX_PAGE_BYTES)
                    && let Some(page) = parse_tldr_full(&src)
                {
                    return Some(page);
                }
            }
        }
        None
    }
}

/// Parses a `tldr` client-specification markdown page into summary + up to two examples.
#[must_use]
pub fn parse_tldr_markdown(src: &str) -> Option<TldrPage> {
    let parsed = parse_tldr_full(src)?;
    let examples = parsed
        .examples
        .into_iter()
        .take(MAX_EXAMPLES)
        .map(|ex| ex.command)
        .collect();
    Some(TldrPage {
        summary: parsed.summary,
        examples,
    })
}

/// Parses a `tldr` page retaining all examples (up to [`MAX_PARSED_EXAMPLES`])
/// together with their preceding `- Description:` lines for contextual ranking.
fn parse_tldr_full(src: &str) -> Option<ParsedTldrPage> {
    let mut desc_lines: Vec<String> = Vec::new();
    let mut examples: Vec<ParsedExample> = Vec::new();
    let mut pending_description = String::new();

    for raw in src.lines() {
        let line = raw.trim();
        if let Some(quote) = line.strip_prefix('>') {
            let text = quote.trim();
            if text.is_empty()
                || text.starts_with("More information:")
                || text.starts_with("See also:")
            {
                continue;
            }
            if desc_lines.len() < 2 {
                desc_lines.push(text.to_owned());
            }
        } else if let Some(bullet) = line.strip_prefix("- ") {
            pending_description = sanitize_summary(bullet.trim_end_matches(':'));
        } else if examples.len() < MAX_PARSED_EXAMPLES
            && let Some(inner) = line.strip_prefix('`').and_then(|s| s.strip_suffix('`'))
        {
            let (formatted, flag_aliases) = format_tldr_example_with_aliases(inner.trim());
            if !formatted.is_empty() {
                examples.push(ParsedExample {
                    command: formatted,
                    description: std::mem::take(&mut pending_description),
                    flag_aliases,
                });
            }
        }
    }

    let summary = sanitize_summary(&desc_lines.join(" "));
    if summary.is_empty() && examples.is_empty() {
        return None;
    }
    Some(ParsedTldrPage { summary, examples })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct TldrRankScore {
    cmd_subcommand: u16,
    flag: u16,
    desc_subcommand: u16,
    order: Reverse<usize>,
}

/// Ranks parsed `tldr` examples by subcommand and flag relevance, preserving
/// original page order on ties.
fn rank_parsed_examples(
    examples: &[ParsedExample],
    subcommands: &[String],
    flag: Option<&str>,
    max_examples: usize,
) -> (Vec<String>, bool) {
    if examples.is_empty() || max_examples == 0 {
        return (Vec::new(), false);
    }
    let normalized_flag = flag.map(strip_flag_value).filter(|f| f.len() > 1);

    let mut scored: Vec<(TldrRankScore, &str)> = examples
        .iter()
        .enumerate()
        .map(|(idx, ex)| {
            let cmd_subcommand = subcommand_match_score(&ex.command, subcommands);
            let flag_score = normalized_flag.map_or(0, |f| example_flag_score(ex, f));
            let desc_subcommand = if cmd_subcommand == 0 {
                description_subcommand_score(&ex.description, subcommands)
            } else {
                0
            };
            let score = TldrRankScore {
                cmd_subcommand,
                flag: flag_score,
                desc_subcommand,
                order: Reverse(idx),
            };
            (score, ex.command.as_str())
        })
        .collect();

    scored.sort_by_key(|(score, _)| Reverse(*score));

    let matched_subcommand = !subcommands.is_empty()
        && scored
            .first()
            .is_some_and(|(score, _)| score.cmd_subcommand > 0);

    let mut out: Vec<String> = Vec::with_capacity(max_examples.min(scored.len()));
    for (_, cmd) in scored {
        if out.len() >= max_examples {
            break;
        }
        if !out.iter().any(|existing| existing == cmd) {
            out.push(cmd.to_owned());
        }
    }
    (out, matched_subcommand)
}

/// Scores how many requested subcommands appear in order after the command word.
pub(crate) fn subcommand_match_score(example: &str, subcommands: &[String]) -> u16 {
    if subcommands.is_empty() {
        return 0;
    }
    let positionals: Vec<&str> = example
        .split_whitespace()
        .skip(1)
        .take_while(|tok| *tok != "--")
        .filter(|tok| !tok.starts_with('-'))
        .collect();
    let mut matched: u16 = 0;
    let mut from: usize = 0;
    for sub in subcommands {
        let pos = positionals
            .get(from..)
            .and_then(|slice| slice.iter().position(|tok| tok.eq_ignore_ascii_case(sub)));
        if let Some(offset) = pos {
            matched = matched.saturating_add(1);
            from = from.saturating_add(offset).saturating_add(1);
        } else {
            break;
        }
    }
    matched.saturating_mul(100)
}

fn description_subcommand_score(description: &str, subcommands: &[String]) -> u16 {
    if description.is_empty() || subcommands.is_empty() {
        return 0;
    }
    let Some(first_sub) = subcommands.first() else {
        return 0;
    };
    if first_sub.len() < 2 {
        return 0;
    }
    let matched = description
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_')
        .any(|word| word.eq_ignore_ascii_case(first_sub));
    u16::from(matched).saturating_mul(25)
}

fn example_flag_score(example: &ParsedExample, flag: &str) -> u16 {
    let mut best = raw_flag_match_score(&example.command, flag);
    if example.flag_aliases.iter().any(|alias| {
        alias == flag || (flag.starts_with("--") && flag.len() >= 4 && alias.starts_with(flag))
    }) {
        best = best.max(180);
    }
    best
}

/// Scores how well a command example string uses `flag` (exact, bundled short, or prefix).
pub(crate) fn raw_flag_match_score(example: &str, flag: &str) -> u16 {
    let raw = strip_flag_value(flag);
    if raw.len() < 2 || !raw.starts_with('-') {
        return 0;
    }
    let mut best: u16 = 0;
    let short_bundle = raw
        .strip_prefix('-')
        .filter(|rest| !rest.is_empty() && !rest.starts_with('-') && rest.len() <= 6)
        .filter(|rest| rest.bytes().all(|b| b.is_ascii_alphanumeric()));

    for token in example.split_whitespace().skip(1) {
        if token == "--" {
            break;
        }
        if !token.starts_with('-') || token.len() < 2 {
            continue;
        }
        let name = strip_flag_value(token);
        if name == raw {
            return 220;
        }
        if raw.starts_with("--") && raw.len() >= 4 && name.starts_with(raw) {
            best = best.max(100);
        }
        if let Some(wanted) = short_bundle
            && let Some(tok_rest) = name.strip_prefix('-')
            && !tok_rest.starts_with('-')
            && tok_rest.len() <= 6
            && tok_rest.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            let matched: u16 = wanted
                .chars()
                .filter(|ch| tok_rest.contains(*ch))
                .count()
                .try_into()
                .unwrap_or(u16::MAX);
            if matched > 0 {
                best = best.max(120_u16.saturating_add(matched.saturating_mul(25)));
            }
        }
    }
    best
}

fn strip_flag_value(token: &str) -> &str {
    token
        .split_once('=')
        .filter(|_| token.starts_with("--"))
        .map_or(token, |(name, _)| name)
}

/// Replaces `{{placeholder}}` markers with `<placeholder>`, simplifies modern
/// `tldr` flag-choice syntax `{{[-s|--long]}}` to `-s` while recording every
/// spelling in `flag_aliases`, and strips control characters.
fn format_tldr_example_with_aliases(raw: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(raw.len());
    let mut aliases: Vec<String> = Vec::new();
    let mut rest = raw;
    while let Some((before, after_open)) = rest.split_once("{{") {
        push_clean(&mut out, before);
        if let Some((token, after_close)) = after_open.split_once("}}") {
            if let Some(choice) = parse_flag_choice(token) {
                push_clean(&mut out, choice.primary);
                for spelling in choice.all {
                    if !aliases.iter().any(|existing| existing == spelling) {
                        aliases.push(spelling.to_owned());
                    }
                }
            } else {
                out.push('<');
                push_clean(&mut out, token);
                out.push('>');
            }
            rest = after_close;
        } else {
            push_clean(&mut out, "{{");
            rest = after_open;
            break;
        }
    }
    push_clean(&mut out, rest);
    (out.trim().to_owned(), aliases)
}

struct FlagChoice<'a> {
    primary: &'a str,
    all: Vec<&'a str>,
}

/// Parses `tldr` v2.1 flag-choice placeholders such as `[-m|--message]` or
/// `[-czf|--create --gzip --file]`.
fn parse_flag_choice(token: &str) -> Option<FlagChoice<'_>> {
    let inner = token.strip_prefix('[')?.strip_suffix(']')?;
    if !inner.contains('|') {
        return None;
    }
    let parts: Vec<&str> = inner
        .split('|')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    if !parts.iter().all(|part| part.starts_with('-')) {
        return None;
    }
    let primary = *parts.first()?;
    let mut all = Vec::new();
    for part in parts {
        for flag in part.split_whitespace() {
            if flag.starts_with('-') && flag.len() > 1 {
                all.push(flag);
            }
        }
    }
    Some(FlagChoice { primary, all })
}

fn push_clean(out: &mut String, text: &str) {
    for ch in text.chars() {
        if !ch.is_control() {
            out.push(ch);
        }
    }
}

fn is_safe_page_stem(stem: &str) -> bool {
    !stem.is_empty()
        && stem.len() <= 64
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
        && !stem.starts_with('.')
        && !stem.contains("..")
}

const fn platform_dirs() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &["osx", "common"]
    }
    #[cfg(target_os = "linux")]
    {
        &["linux", "common"]
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        &["common"]
    }
}

fn discover_tldr_roots(home: Option<&Path>) -> Vec<PathBuf> {
    let dir_var = |name: &str| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let home = home.map(Path::to_path_buf).or_else(|| dir_var("HOME"));
    tldr_roots(&TldrEnv {
        tealdeer_cache: dir_var("TEALDEER_CACHE_DIR"),
        xdg_cache: dir_var("XDG_CACHE_HOME"),
        xdg_data: dir_var("XDG_DATA_HOME"),
        home,
    })
}

/// Base directories that decide where `tldr` clients keep their pages.
#[derive(Debug, Default)]
struct TldrEnv {
    tealdeer_cache: Option<PathBuf>,
    xdg_cache: Option<PathBuf>,
    xdg_data: Option<PathBuf>,
    home: Option<PathBuf>,
}

/// Lists candidate page roots in priority order, without duplicates.
///
/// Current clients store English pages in `pages.en`, older ones in `pages`.
/// The newer layout goes first, because an update may leave the old one behind.
fn tldr_roots(env: &TldrEnv) -> Vec<PathBuf> {
    /// Page directories below a tealdeer cache directory.
    const TEALDEER: &[&str] = &["tldr-pages/pages.en", "tldr-pages/pages"];
    /// Page directories below a `tlrc` or generic `tldr` cache directory.
    const PLAIN: &[&str] = &["pages.en", "pages"];

    let mut bases: Vec<(PathBuf, &[&str])> = Vec::new();
    if let Some(dir) = &env.tealdeer_cache {
        bases.push((dir.clone(), TEALDEER));
    }
    if let Some(xdg) = &env.xdg_cache {
        bases.push((xdg.join("tealdeer"), TEALDEER));
        bases.push((xdg.join("tlrc"), PLAIN));
        bases.push((xdg.join("tldr"), PLAIN));
        bases.push((xdg.join("tldr/cache"), PLAIN));
    }
    if let Some(xdg_data) = &env.xdg_data {
        bases.push((xdg_data.join("tldr"), PLAIN));
    }
    if let Some(home) = &env.home {
        bases.push((home.join(".cache/tealdeer"), TEALDEER));
        bases.push((home.join("Library/Caches/tealdeer"), TEALDEER));
        bases.push((home.join("Library/Application Support/tealdeer"), TEALDEER));
        bases.push((home.join(".cache/tlrc"), PLAIN));
        bases.push((home.join("Library/Caches/tlrc"), PLAIN));
        bases.push((home.join(".cache/tldr"), PLAIN));
        bases.push((home.join(".tldr/cache"), PLAIN));
        bases.push((home.join(".local/share/tldr"), PLAIN));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for (base, layouts) in bases {
        for layout in layouts {
            let root = base.join(layout);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_cover_modern_and_legacy_layouts_of_every_client() {
        let roots = tldr_roots(&TldrEnv {
            tealdeer_cache: Some("/td".into()),
            xdg_cache: Some("/xdg".into()),
            xdg_data: None,
            home: Some("/h".into()),
        });
        for expected in [
            "/td/tldr-pages/pages.en",
            "/td/tldr-pages/pages",
            "/xdg/tealdeer/tldr-pages/pages.en",
            "/xdg/tealdeer/tldr-pages/pages",
            "/xdg/tlrc/pages.en",
            "/xdg/tlrc/pages",
            "/h/.cache/tealdeer/tldr-pages/pages.en",
            "/h/Library/Caches/tealdeer/tldr-pages/pages.en",
            "/h/Library/Caches/tealdeer/tldr-pages/pages",
            "/h/Library/Application Support/tealdeer/tldr-pages/pages.en",
            "/h/Library/Application Support/tealdeer/tldr-pages/pages",
            "/h/.cache/tlrc/pages.en",
            "/h/.cache/tlrc/pages",
            "/h/Library/Caches/tlrc/pages.en",
            "/h/Library/Caches/tlrc/pages",
            "/h/.cache/tldr/pages",
            "/h/.tldr/cache/pages",
            "/h/.local/share/tldr/pages",
        ] {
            assert!(roots.contains(&PathBuf::from(expected)), "{expected}");
        }
        // `XDG_CACHE_HOME=~/.cache` must not list a root twice.
        let same = tldr_roots(&TldrEnv {
            xdg_cache: Some("/h/.cache".into()),
            home: Some("/h".into()),
            ..TldrEnv::default()
        });
        let unique: std::collections::HashSet<_> = same.iter().collect();
        assert_eq!(unique.len(), same.len());
    }
}
