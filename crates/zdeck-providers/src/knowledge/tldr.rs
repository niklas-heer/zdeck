//! Local `tldr` / `tealdeer` markdown page reader and parser.
//!
//! Reads cached markdown pages already present on disk without spawning any
//! subprocess or making network requests. Provides human-friendly summaries
//! and curated usage examples for thousands of commands and subcommands
//! (`<cmd>.md` and `<cmd>-<subcmd>.md`).

use std::collections::HashMap;
use std::env;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::whatis::sanitize_summary;

/// Maximum bytes read from a single `tldr` markdown file.
const MAX_PAGE_BYTES: usize = 32 * 1024;

/// Maximum number of parsed pages retained in memory.
const MAX_CACHED_PAGES: usize = 64;

/// Maximum number of examples extracted from one `tldr` page.
const MAX_EXAMPLES: usize = 2;

/// Parsed summary and usage examples from one `tldr` page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TldrPage {
    /// Clean one-line summary assembled from `> ...` lines.
    pub summary: String,
    /// Up to two concrete usage examples with `{{...}}` placeholders simplified.
    pub examples: Vec<String>,
}

/// Local on-disk `tldr` page cache reader with bounded in-memory memoization.
#[derive(Debug)]
pub struct TldrStore {
    roots: Vec<PathBuf>,
    cache: Mutex<HashMap<String, Option<TldrPage>>>,
}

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
            cache: Mutex::new(HashMap::new()),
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
    /// `<command>.md`.
    #[must_use]
    pub fn lookup(&self, command: &str, subcommands: &[String]) -> Option<TldrPage> {
        if self.roots.is_empty() || !is_safe_page_stem(command) {
            return None;
        }
        let mut keys = Vec::with_capacity(3);
        if let (Some(sub1), Some(sub2)) = (subcommands.first(), subcommands.get(1))
            && is_safe_page_stem(sub1)
            && is_safe_page_stem(sub2)
        {
            keys.push(format!("{command}-{sub1}-{sub2}"));
        }
        if let Some(sub1) = subcommands.first()
            && is_safe_page_stem(sub1)
        {
            keys.push(format!("{command}-{sub1}"));
        }
        keys.push(command.to_owned());

        for key in keys {
            if let Some(page) = self.lookup_stem(&key) {
                return Some(page);
            }
        }
        None
    }

    fn lookup_stem(&self, stem: &str) -> Option<TldrPage> {
        {
            let guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cached) = guard.get(stem) {
                return cached.clone();
            }
        }
        let parsed = self.read_from_disk(stem);
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= MAX_CACHED_PAGES {
            guard.clear();
        }
        guard.insert(stem.to_owned(), parsed.clone());
        parsed
    }

    fn read_from_disk(&self, stem: &str) -> Option<TldrPage> {
        let filename = format!("{stem}.md");
        let platforms = platform_dirs();
        for root in &self.roots {
            if !root.is_dir() {
                continue;
            }
            for platform in platforms {
                let candidate = root.join(platform).join(&filename);
                if let Some(src) = read_page_file(&candidate)
                    && let Some(page) = parse_tldr_markdown(&src)
                {
                    return Some(page);
                }
            }
        }
        None
    }
}

/// Parses a `tldr` client-specification markdown page into summary + examples.
#[must_use]
pub fn parse_tldr_markdown(src: &str) -> Option<TldrPage> {
    let mut desc_lines: Vec<String> = Vec::new();
    let mut examples: Vec<String> = Vec::new();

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
        } else if examples.len() < MAX_EXAMPLES
            && let Some(inner) = line.strip_prefix('`').and_then(|s| s.strip_suffix('`'))
        {
            let formatted = format_tldr_example(inner.trim());
            if !formatted.is_empty() {
                examples.push(formatted);
            }
        }
    }

    let summary = sanitize_summary(&desc_lines.join(" "));
    if summary.is_empty() && examples.is_empty() {
        return None;
    }
    Some(TldrPage { summary, examples })
}

/// Replaces `{{placeholder}}` markers with `<placeholder>` and strips control chars.
fn format_tldr_example(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, after_open)) = rest.split_once("{{") {
        push_clean(&mut out, before);
        if let Some((token, after_close)) = after_open.split_once("}}") {
            out.push('<');
            push_clean(&mut out, token);
            out.push('>');
            rest = after_close;
        } else {
            push_clean(&mut out, "{{");
            rest = after_open;
            break;
        }
    }
    push_clean(&mut out, rest);
    out.trim().to_owned()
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
    let mut roots = Vec::new();
    if let Some(dir) = env::var_os("TEALDEER_CACHE_DIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir).join("tldr-pages").join("pages"));
    }
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(xdg);
        roots.push(base.join("tealdeer").join("tldr-pages").join("pages"));
        roots.push(base.join("tldr").join("pages"));
        roots.push(base.join("tldr").join("cache").join("pages"));
    }
    if let Some(xdg_data) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(xdg_data).join("tldr").join("pages"));
    }
    let home_buf = home
        .map(Path::to_path_buf)
        .or_else(|| env::var_os("HOME").map(PathBuf::from));
    if let Some(home_dir) = home_buf {
        roots.push(
            home_dir
                .join(".cache")
                .join("tealdeer")
                .join("tldr-pages")
                .join("pages"),
        );
        roots.push(
            home_dir
                .join("Library")
                .join("Caches")
                .join("tealdeer")
                .join("tldr-pages")
                .join("pages"),
        );
        roots.push(home_dir.join(".cache").join("tldr").join("pages"));
        roots.push(home_dir.join(".tldr").join("cache").join("pages"));
        roots.push(
            home_dir
                .join(".local")
                .join("share")
                .join("tldr")
                .join("pages"),
        );
    }
    // Deduplicate while preserving priority order.
    let mut unique = Vec::with_capacity(roots.len());
    for root in roots {
        if !unique.contains(&root) {
            unique.push(root);
        }
    }
    unique
}

fn read_page_file(path: &Path) -> Option<String> {
    let mut opts = OpenOptions::new();
    opts.read(true).custom_flags(o_nofollow_flag());
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > u64::try_from(MAX_PAGE_BYTES).unwrap_or(u64::MAX) {
        return None;
    }
    let mut out = String::new();
    file.take(u64::try_from(MAX_PAGE_BYTES).unwrap_or(u64::MAX))
        .read_to_string(&mut out)
        .ok()?;
    Some(out)
}

const fn o_nofollow_flag() -> i32 {
    #[cfg(target_os = "linux")]
    {
        0x20000
    }
    #[cfg(target_os = "macos")]
    {
        0x0100
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0
    }
}
