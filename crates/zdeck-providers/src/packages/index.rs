//! Compact in-memory package catalog with bounded fuzzy search.
//!
//! The AUR alone lists well over 100,000 names, and every keystroke searches
//! all of them. A [`PackageCatalog`] therefore keeps names and descriptions in
//! two contiguous strings addressed by 24-byte entries. Each entry carries a
//! bitmask of the characters in its name, so most of the catalog is discarded
//! without touching a string, and only the winning rows become [`Candidate`]s.
//! A second mask of the characters that start a word does the same for short
//! queries, which match most names one way or another.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};

use zdeck_core::complete::{
    MatchClass, ScoreMatcher, ascii_char_mask, is_safe_package_name, sanitize_package_description,
};
use zdeck_core::{
    Candidate, CandidateKind, PackageManager, PackageQuery, PackageScope, QueryError, SourceId,
    Suffix,
};

use crate::CancelToken;

/// Entries visited between two cancellation checks.
const CANCEL_STRIDE: usize = 4_096;

/// Longest stored summary in bytes. The menu shows at most one row of it.
const MAX_SUMMARY_BYTES: usize = 400;

/// Longest stored version or repository name in bytes.
const MAX_LABEL_BYTES: usize = 96;

/// Group heading shared by every package row. A single heading keeps the
/// "group by tag" menu layout from reordering matches by repository.
const PACKAGE_TAG: &str = "package";

/// Separates the version from the summary in the description slab.
const DESC_SEPARATOR: char = '\t';

const INSTALLED: u8 = 1;
const FORMULA: u8 = 1 << 1;
const CASK: u8 = 1 << 2;
const AUR: u8 = 1 << 3;
/// Another entry with the same name is preferred for unqualified queries.
const SHADOWED: u8 = 1 << 4;

/// What kind of package a [`PackageRecord`] describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PackageKind {
    /// An ordinary package from a repository.
    #[default]
    Repo,
    /// A Homebrew formula.
    Formula,
    /// A Homebrew cask.
    Cask,
    /// A package from the Arch User Repository.
    Aur,
}

impl PackageKind {
    const fn flag(self) -> u8 {
        match self {
            Self::Repo => 0,
            Self::Formula => FORMULA,
            Self::Cask => CASK,
            Self::Aur => AUR,
        }
    }

    const fn from_flags(flags: u8) -> Self {
        if flags & AUR != 0 {
            Self::Aur
        } else if flags & CASK != 0 {
            Self::Cask
        } else if flags & FORMULA != 0 {
            Self::Formula
        } else {
            Self::Repo
        }
    }
}

/// One package as read from a package manager. Empty text means "unknown".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PackageRecord<'a> {
    /// Package name as the package manager accepts it.
    pub name: &'a str,
    /// Repository, or the label shown in its place (such as `apt`).
    ///
    /// For Arch packages this is also the prefix of a qualified name, so AUR
    /// packages use `aur`.
    pub repo: &'a str,
    /// Version, if the source reports one.
    pub version: &'a str,
    /// One-line summary, if the source reports one.
    pub summary: &'a str,
    /// Whether the package is installed on this machine.
    pub installed: bool,
    /// Kind of package.
    pub kind: PackageKind,
}

/// Fixed-size part of one catalog entry; the text lives in the slabs.
#[derive(Debug, Clone, Copy)]
struct PkgEntry {
    mask: u64,
    name_start: u32,
    desc_start: u32,
    name_len: u16,
    desc_len: u16,
    repo_id: u16,
    flags: u8,
}

impl PkgEntry {
    const fn has(&self, flags: u8) -> bool {
        self.flags & flags == flags
    }

    /// AUR packages the user has not installed sort behind everything else
    /// that matches equally well.
    const fn is_unvetted(&self) -> bool {
        self.has(AUR) && !self.has(INSTALLED)
    }
}

/// Collects [`PackageRecord`]s into a [`PackageCatalog`].
#[derive(Debug, Default)]
pub struct CatalogBuilder {
    names: String,
    descs: String,
    repos: Vec<String>,
    repo_ids: HashMap<String, u16>,
    entries: Vec<PkgEntry>,
}

impl CatalogBuilder {
    /// Creates an empty builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one package.
    ///
    /// Records whose name could not be typed unquoted into a shell are
    /// dropped, as are records beyond the 4 GiB of text a catalog can address.
    pub fn push(&mut self, record: PackageRecord<'_>) {
        if is_safe_package_name(record.name) {
            // `None` means the slabs are full; there is nothing left to do.
            let _ = self.try_push(record);
        }
    }

    fn try_push(&mut self, record: PackageRecord<'_>) -> Option<()> {
        let name_start = u32::try_from(self.names.len()).ok()?;
        let desc_start = u32::try_from(self.descs.len()).ok()?;
        let name_len = u16::try_from(record.name.len()).ok()?;
        let repo_id = self.intern(truncated(record.repo, MAX_LABEL_BYTES))?;

        self.names.push_str(record.name);
        let version = record
            .version
            .split(DESC_SEPARATOR)
            .next()
            .unwrap_or_default();
        self.descs.push_str(truncated(version, MAX_LABEL_BYTES));
        if !record.summary.is_empty() {
            self.descs.push(DESC_SEPARATOR);
            self.descs
                .push_str(truncated(record.summary, MAX_SUMMARY_BYTES));
        }
        let desc_end = u32::try_from(self.descs.len()).ok()?;

        self.entries.push(PkgEntry {
            mask: ascii_char_mask(record.name),
            name_start,
            desc_start,
            name_len,
            desc_len: u16::try_from(desc_end.saturating_sub(desc_start)).ok()?,
            repo_id,
            flags: record.kind.flag() | if record.installed { INSTALLED } else { 0 },
        });
        Some(())
    }

    fn intern(&mut self, repo: &str) -> Option<u16> {
        if let Some(id) = self.repo_ids.get(repo) {
            return Some(*id);
        }
        let id = u16::try_from(self.repos.len()).ok()?;
        self.repos.push(repo.to_owned());
        self.repo_ids.insert(repo.to_owned(), id);
        Some(id)
    }

    /// Sorts and deduplicates the records into a searchable catalog.
    ///
    /// Each `(repository, name)` pair is kept once. When several repositories
    /// offer the same name, an unqualified search shows one of them: the
    /// repository seen first, and any repository before the AUR.
    #[must_use]
    pub fn build(self) -> PackageCatalog {
        let Self {
            names,
            mut descs,
            repos,
            repo_ids: _,
            mut entries,
        } = self;
        let name = |entry: &PkgEntry| slice(&names, entry.name_start, entry.name_len);
        entries.sort_unstable_by(|a, b| {
            let rank = |entry: &PkgEntry| {
                (
                    entry.flags & (AUR | CASK),
                    entry.repo_id,
                    // Insertion order keeps duplicates deterministic.
                    entry.name_start,
                )
            };
            name(a).cmp(name(b)).then_with(|| rank(a).cmp(&rank(b)))
        });
        entries.dedup_by(|next, kept| {
            let duplicate = next.repo_id == kept.repo_id && name(next) == name(kept);
            if duplicate {
                kept.flags |= next.flags & INSTALLED;
                if kept.desc_len == 0 {
                    (kept.desc_start, kept.desc_len) = (next.desc_start, next.desc_len);
                }
            }
            duplicate
        });
        let mut previous = None;
        for entry in &mut entries {
            let current = name(entry);
            if previous == Some(current) {
                entry.flags |= SHADOWED;
            }
            previous = Some(current);
        }

        let names = in_entry_order(&names, &mut entries);
        descs.shrink_to_fit();
        entries.shrink_to_fit();
        let word_start_masks = entries
            .iter()
            .map(|entry| word_start_mask(slice(&names, entry.name_start, entry.name_len)))
            .collect();
        let repo_masks = repos
            .iter()
            .map(|repo| ascii_char_mask(repo) | ascii_char_mask("/"))
            .collect();
        PackageCatalog {
            names,
            descs,
            repos,
            repo_masks,
            word_start_masks,
            entries,
        }
    }
}

impl<'a> Extend<PackageRecord<'a>> for CatalogBuilder {
    fn extend<I: IntoIterator<Item = PackageRecord<'a>>>(&mut self, records: I) {
        for record in records {
            self.push(record);
        }
    }
}

impl<'a> FromIterator<PackageRecord<'a>> for PackageCatalog {
    fn from_iter<I: IntoIterator<Item = PackageRecord<'a>>>(records: I) -> Self {
        let mut builder = CatalogBuilder::new();
        builder.extend(records);
        builder.build()
    }
}

/// Immutable, searchable list of packages, sorted by name.
///
/// ```
/// use zdeck_core::{PackageManager, PackageQuery, PackageScope};
/// use zdeck_providers::CancelToken;
/// use zdeck_providers::packages::{PackageCatalog, PackageRecord};
///
/// let catalog: PackageCatalog = ["ripgrep", "ripgrep-all", "fd"]
///     .map(|name| PackageRecord { name, repo: "extra", version: "1.0-1", ..Default::default() })
///     .into_iter()
///     .collect();
/// let query = PackageQuery {
///     manager: PackageManager::Pacman,
///     scope: PackageScope::Available,
///     query: "rip".to_owned(),
///     already_selected: Vec::new(),
/// };
/// let (items, truncated) = catalog.search(&query, 1, &CancelToken::new())?;
/// assert_eq!(items[0].value, "ripgrep");
/// assert_eq!(items[0].description.as_deref(), Some("extra · 1.0-1"));
/// assert!(truncated);
/// # Ok::<(), zdeck_core::QueryError>(())
/// ```
#[derive(Debug, Default)]
pub struct PackageCatalog {
    names: String,
    descs: String,
    repos: Vec<String>,
    /// Characters of `<repo>/` per repository, for repository-qualified queries.
    repo_masks: Vec<u64>,
    /// Characters that start a word in the name of each entry. Kept apart from
    /// the entries because only broad queries need them.
    word_start_masks: Vec<u64>,
    entries: Vec<PkgEntry>,
}

impl PackageCatalog {
    /// Number of distinct `(repository, name)` pairs.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the catalog lists no package at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Heap memory held by the entries and their text, in bytes.
    #[must_use]
    pub const fn heap_bytes(&self) -> usize {
        self.entries
            .capacity()
            .saturating_mul(size_of::<PkgEntry>())
            .saturating_add(
                self.word_start_masks
                    .capacity()
                    .saturating_mul(size_of::<u64>()),
            )
            .saturating_add(self.names.capacity())
            .saturating_add(self.descs.capacity())
    }

    /// The package an unqualified search shows for exactly `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<PackageRecord<'_>> {
        let index = self.first_at_or_after(name);
        self.entries
            .get(index)
            .filter(|entry| self.name(entry) == name)
            .map(|entry| self.record(entry))
    }

    /// Every entry in name order, including those an unqualified search hides.
    pub fn records(&self) -> impl Iterator<Item = PackageRecord<'_>> {
        self.entries.iter().map(|entry| self.record(entry))
    }

    /// Finds the best `limit` packages for `query`.
    ///
    /// The flag is `true` when more packages matched than were returned.
    /// Better match classes come first, then higher fuzzy scores, packages
    /// outside the AUR, shorter names, and finally alphabetical order.
    /// Packages already named on the command line are left out.
    ///
    /// For `pacman` and the AUR helpers, a `/` in the query matches
    /// `<repo>/<name>` and returns names in that form. An empty query lists
    /// packages by name, with uninstalled AUR packages last.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Cancelled`] soon after `cancel` fires.
    pub fn search(
        &self,
        query: &PackageQuery,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<(Vec<Candidate>, bool), QueryError> {
        let search = Search::new(self, query, cancel);
        let limit = limit.min(self.entries.len());
        let (winners, truncated) = if query.query.is_empty() {
            search.first(limit)?
        } else {
            search.best(&query.query, limit)?
        };
        let items = winners
            .into_iter()
            .filter_map(|index| self.candidate(index, search.qualified))
            .collect();
        Ok((items, truncated))
    }

    fn name(&self, entry: &PkgEntry) -> &str {
        slice(&self.names, entry.name_start, entry.name_len)
    }

    fn repo(&self, entry: &PkgEntry) -> &str {
        self.repos
            .get(usize::from(entry.repo_id))
            .map_or("", String::as_str)
    }

    fn record(&self, entry: &PkgEntry) -> PackageRecord<'_> {
        let desc = slice(&self.descs, entry.desc_start, entry.desc_len);
        let (version, summary) = desc.split_once(DESC_SEPARATOR).unwrap_or((desc, ""));
        PackageRecord {
            name: self.name(entry),
            repo: self.repo(entry),
            version,
            summary,
            installed: entry.has(INSTALLED),
            kind: PackageKind::from_flags(entry.flags),
        }
    }

    fn first_at_or_after(&self, name: &str) -> usize {
        self.entries
            .partition_point(|entry| self.name(entry) < name)
    }

    fn candidate(&self, index: usize, qualified: bool) -> Option<Candidate> {
        let entry = self.entries.get(index)?;
        let record = self.record(entry);
        let value = if qualified {
            format!("{}/{}", record.repo, record.name)
        } else {
            record.name.to_owned()
        };
        is_safe_package_name(&value).then(|| Candidate {
            display: value.clone(),
            value,
            description: describe(&record),
            tag: Some(PACKAGE_TAG.to_owned()),
            kind: CandidateKind::Package,
            source: SourceId::Packages,
            // Carry the repo/installed preference over unvetted AUR entries into
            // `zdeck-core`'s `SortKey` (`frecency_bucket(Some(1)) == 1 > 0`), so
            // Deck merging and local refiltering preserve the exact same order.
            weight: (!entry.is_unvetted()).then_some(1),
            suffix: Suffix::Space,
        })
    }
}

/// Formats the metadata shown beside a package, such as
/// `extra · 14.1.1-1 · installed`.
fn describe(record: &PackageRecord<'_>) -> Option<String> {
    let label = if record.kind == PackageKind::Aur {
        "AUR"
    } else {
        record.repo
    };
    let installed = if record.installed { "installed" } else { "" };
    let parts: Vec<&str> = [label, record.version, installed, record.summary]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    let text = sanitize_package_description(&parts.join(" · "));
    (!text.is_empty()).then_some(text)
}

/// One search over a catalog: which entries are eligible, and for how long.
struct Search<'a> {
    catalog: &'a PackageCatalog,
    cancel: &'a CancelToken,
    /// Flags an entry must have.
    required: u8,
    /// Flags an entry must not have.
    excluded: u8,
    /// Whether the query names a repository (`extra/rip`).
    qualified: bool,
    /// Sorted indices of packages already on the command line.
    selected: Vec<usize>,
}

impl<'a> Search<'a> {
    fn new(catalog: &'a PackageCatalog, query: &PackageQuery, cancel: &'a CancelToken) -> Self {
        let qualified = accepts_qualified_names(query.manager) && query.query.contains('/');
        let (required, excluded) = match query.scope {
            PackageScope::Available => (0, AUR),
            PackageScope::Installed => (INSTALLED, 0),
            PackageScope::Formulae => (FORMULA, 0),
            PackageScope::Casks => (CASK, 0),
            PackageScope::InstalledFormulae => (INSTALLED | FORMULA, 0),
            PackageScope::InstalledCasks => (INSTALLED | CASK, 0),
            PackageScope::AurOnly => (AUR, 0),
            PackageScope::Taps | PackageScope::RepoAndAur => (0, 0),
        };
        // A scope limited to one kind, or a repository the user spelled out,
        // makes the entry preferred by a plain search irrelevant.
        let one_kind = required & (FORMULA | CASK | AUR) != 0;
        let hidden = if qualified || one_kind { 0 } else { SHADOWED };
        Self {
            catalog,
            cancel,
            required,
            excluded: excluded | hidden,
            qualified,
            selected: selected_entries(catalog, query),
        }
    }

    fn is_eligible(&self, index: usize, entry: &PkgEntry) -> bool {
        entry.has(self.required)
            && entry.flags & self.excluded == 0
            && (self.selected.is_empty() || self.selected.binary_search(&index).is_err())
    }

    /// Walks every entry, checking for cancellation along the way.
    fn entries(&self) -> impl Iterator<Item = Result<(usize, &'a PkgEntry), QueryError>> {
        let cancel = self.cancel;
        self.catalog
            .entries
            .iter()
            .enumerate()
            .map(move |(index, entry)| {
                if index.is_multiple_of(CANCEL_STRIDE) && cancel.is_cancelled() {
                    Err(QueryError::Cancelled)
                } else {
                    Ok((index, entry))
                }
            })
    }

    /// Whether a word of entry `index` may start with the query's first
    /// character, given as `first_mask`.
    ///
    /// Every [`MatchClass::WordBoundary`] match needs that, and it is much
    /// cheaper to check than the match itself. The repository of a qualified
    /// name has words too, so those queries are not narrowed.
    fn may_match_at_word_start(&self, index: usize, first_mask: u64) -> bool {
        self.qualified
            || self
                .catalog
                .word_start_masks
                .get(index)
                .is_none_or(|mask| mask & first_mask == first_mask)
    }

    /// Lists the first `limit` packages for an empty query.
    fn first(&self, limit: usize) -> Result<(Vec<usize>, bool), QueryError> {
        let mut found = Vec::with_capacity(limit);
        for unvetted in [false, true] {
            for step in self.entries() {
                let (index, entry) = step?;
                if entry.is_unvetted() != unvetted || !self.is_eligible(index, entry) {
                    continue;
                }
                if found.len() >= limit {
                    return Ok((found, true));
                }
                found.push(index);
            }
        }
        Ok((found, false))
    }

    /// Finds the `limit` best matches for a non-empty `query`.
    ///
    /// Names that start with the query always beat every other match. They are
    /// ranked first, so a short query, which matches most of the catalog,
    /// usually fills the list without scoring anything else.
    fn best(&self, query: &str, limit: usize) -> Result<(Vec<usize>, bool), QueryError> {
        let query_mask = ascii_char_mask(query);
        let first_mask = query.get(..1).map_or(0, ascii_char_mask);
        let mut matcher = ScoreMatcher::new(query);
        let mut top = TopMatches::new(limit);
        let mut total = 0_usize;
        let mut qualified_name = String::new();
        for prefix_pass in [true, false] {
            for step in self.entries() {
                let (index, entry) = step?;
                let mut mask = entry.mask;
                if self.qualified {
                    let repo = self.catalog.repo_masks.get(usize::from(entry.repo_id));
                    mask |= repo.copied().unwrap_or_default();
                }
                if mask & query_mask != query_mask {
                    continue;
                }
                let name = self.catalog.name(entry);
                let repo = if self.qualified {
                    self.catalog.repo(entry)
                } else {
                    ""
                };
                let text = if self.qualified {
                    if repo.is_empty() {
                        continue;
                    }
                    qualified_name.clear();
                    qualified_name.push_str(repo);
                    qualified_name.push('/');
                    qualified_name.push_str(name);
                    if !is_safe_package_name(&qualified_name) {
                        continue;
                    }
                    qualified_name.as_str()
                } else {
                    name
                };
                if starts_with_ignore_case(text, query) != prefix_pass
                    || !self.is_eligible(index, entry)
                {
                    continue;
                }
                // Once more than `limit` matches are known, only entries that can
                // still enter the list matter.
                let mut worst = MatchClass::Fuzzy;
                if !prefix_pass && total > limit {
                    if top.beats(MatchClass::WordBoundary) {
                        return Ok((top.into_indices(), true));
                    }
                    if top.beats(MatchClass::Fuzzy) {
                        if !self.may_match_at_word_start(index, first_mask) {
                            continue;
                        }
                        worst = MatchClass::WordBoundary;
                    }
                }
                if let Some((class, score)) = matcher.score_within(text, worst) {
                    total = total.saturating_add(1);
                    top.offer(Ranked {
                        class,
                        unvetted: entry.is_unvetted(),
                        score: Reverse(score),
                        len: text.len(),
                        display: DisplayName { repo, name },
                        index,
                    });
                }
            }
        }
        Ok((top.into_indices(), total > limit))
    }
}

/// Zero-allocation comparator for either `<name>` or `<repo>/<name>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DisplayName<'a> {
    repo: &'a str,
    name: &'a str,
}

impl DisplayName<'_> {
    fn bytes(&self) -> impl Iterator<Item = u8> + '_ {
        let prefix = if self.repo.is_empty() {
            None
        } else {
            Some(self.repo.bytes().chain(*b"/"))
        };
        prefix.into_iter().flatten().chain(self.name.bytes())
    }
}

impl Ord for DisplayName<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.repo.is_empty() && other.repo.is_empty() {
            return self.name.cmp(other.name);
        }
        self.bytes().cmp(other.bytes())
    }
}

impl PartialOrd for DisplayName<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Sort key of one match. The smallest key is the best match.
///
/// Order matches `zdeck-core::complete::SortKey`: match class first, then
/// vetted packages ahead of uninstalled AUR entries, then fuzzy score, length,
/// and complete candidate spelling.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Ranked<'a> {
    class: MatchClass,
    unvetted: bool,
    score: Reverse<u32>,
    len: usize,
    display: DisplayName<'a>,
    index: usize,
}

/// The best matches seen so far, with the worst of them on top of the heap.
struct TopMatches<'a> {
    heap: BinaryHeap<Ranked<'a>>,
    limit: usize,
}

impl<'a> TopMatches<'a> {
    fn new(limit: usize) -> Self {
        Self {
            heap: BinaryHeap::with_capacity(limit),
            limit,
        }
    }

    fn offer(&mut self, ranked: Ranked<'a>) {
        if self.heap.len() < self.limit {
            self.heap.push(ranked);
        } else if let Some(mut worst) = self.heap.peek_mut()
            && ranked.cmp(&worst) == Ordering::Less
        {
            *worst = ranked;
        }
    }

    /// Whether the list is full of matches better than any in `class`.
    fn beats(&self, class: MatchClass) -> bool {
        self.heap.len() >= self.limit && self.heap.peek().is_none_or(|worst| worst.class < class)
    }

    fn into_indices(self) -> Vec<usize> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|ranked| ranked.index)
            .collect()
    }
}

/// Whether `<repo>/<name>` is a package argument for `manager`.
const fn accepts_qualified_names(manager: PackageManager) -> bool {
    matches!(
        manager,
        PackageManager::Pacman
            | PackageManager::Yay
            | PackageManager::Paru
            | PackageManager::OmarchyPkg
    )
}

/// Sorted indices of the entries named by `query.already_selected`, whether
/// they were typed bare or with a repository.
fn selected_entries(catalog: &PackageCatalog, query: &PackageQuery) -> Vec<usize> {
    let mut indices = Vec::new();
    for value in &query.already_selected {
        let bare = match query.manager {
            // `apt install nginx/stable` names the release after the slash.
            PackageManager::Apt => value.split('/').next(),
            _ => value.rsplit('/').next(),
        };
        for name in [Some(value.as_str()), bare].into_iter().flatten() {
            let start = catalog.first_at_or_after(name);
            let same_name = catalog
                .entries
                .iter()
                .enumerate()
                .skip(start)
                .take_while(|(_, entry)| catalog.name(entry) == name);
            indices.extend(same_name.map(|(index, _)| index));
        }
    }
    indices.sort_unstable();
    indices.dedup();
    indices
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// [`ascii_char_mask`] of the characters that start a word in `name`.
///
/// Words start after a separator or at a capital letter that follows a small
/// one.
fn word_start_mask(name: &str) -> u64 {
    let mut previous = ' ';
    let starts: String = name
        .chars()
        .filter(|ch| {
            let starts_word = !previous.is_ascii_alphanumeric()
                || (previous.is_ascii_lowercase() && ch.is_ascii_uppercase());
            previous = *ch;
            starts_word
        })
        .collect();
    ascii_char_mask(&starts)
}

/// Rewrites the name slab in the order of `entries`, without dropped names.
///
/// A search walks the entries in order, so it then reads the names front to
/// back instead of jumping through megabytes of text.
fn in_entry_order(names: &str, entries: &mut [PkgEntry]) -> String {
    let length = entries
        .iter()
        .map(|entry| usize::from(entry.name_len))
        .fold(0, usize::saturating_add);
    let mut ordered = String::with_capacity(length);
    for entry in entries {
        // No longer than `names`, whose length fits.
        let start = u32::try_from(ordered.len()).unwrap_or(u32::MAX);
        ordered.push_str(slice(names, entry.name_start, entry.name_len));
        entry.name_start = start;
    }
    ordered
}

fn slice(slab: &str, start: u32, len: u16) -> &str {
    usize::try_from(start)
        .ok()
        .and_then(|start| slab.get(start..start.checked_add(usize::from(len))?))
        .unwrap_or_default()
}

/// The longest prefix of `text` with at most `max` bytes.
fn truncated(text: &str, max: usize) -> &str {
    text.get(..text.floor_char_boundary(max))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_stay_compact() {
        assert_eq!(size_of::<PkgEntry>(), 24);
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncated("aé", 2), "a");
        assert_eq!(truncated("aé", 3), "aé");
        assert_eq!(truncated("a", 9), "a");
    }
}
