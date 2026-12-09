//! Safe, pure-Rust `~/.ssh/config` host alias extraction backing `zdeck.ssh_hosts`.
//!
//! Only literal `Host` aliases are returned. Values of every other keyword
//! (`User`, `HostName`, `IdentityFile`, `ProxyCommand`, ...) are never exposed,
//! `Match` blocks are never evaluated, and `ssh` is never spawned.
//!
//! `Include` directives are followed only when they resolve strictly inside the
//! SSH directory: every component is opened with `O_NOFOLLOW` relative to the
//! directory descriptor, `..` is rejected, nesting is capped at
//! [`MAX_INCLUDE_DEPTH`], and the total work is capped by
//! [`MAX_SSH_CONFIG_FILES`], [`MAX_SSH_CONFIG_BYTES`], and [`MAX_SSH_HOSTS`].

use std::collections::BTreeSet;
use std::fs::File;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{Dir, FileType, Mode, OFlags, openat};

use super::fs_safe::{Probe, open_confined_regular, open_dir, read_capped_text};
use crate::CancelToken;

/// Maximum `Include` nesting depth below the top-level `config` file.
pub const MAX_INCLUDE_DEPTH: usize = 4;

/// Maximum number of SSH config files parsed per call.
pub const MAX_SSH_CONFIG_FILES: usize = 16;

/// Maximum size of a single SSH config file (64 KiB); larger files are skipped.
pub const MAX_SSH_CONFIG_BYTES: u64 = 64 * 1024;

/// Maximum number of host aliases returned.
pub const MAX_SSH_HOSTS: usize = 256;

/// Maximum path components in an `Include` target relative to the SSH directory.
const MAX_INCLUDE_COMPONENTS: usize = 4;

/// Maximum directory entries scanned while expanding one `Include` glob.
const MAX_GLOB_ENTRIES: usize = 256;

/// Maximum byte length of a returned alias.
const MAX_ALIAS_LEN: usize = 253;

struct Parser<'a> {
    ssh_dir: &'a Path,
    home: Option<&'a Path>,
    dir_fd: OwnedFd,
    files_read: usize,
    hosts: Vec<String>,
    seen: BTreeSet<String>,
    cancel: &'a CancelToken,
}

/// Parses `<ssh_dir>/config` (plus confined `Include`s) and returns literal host aliases.
///
/// `home` expands `~/` in `Include` paths. Returns an empty list when the
/// directory or config file is missing or unsafe.
#[must_use]
pub fn read_ssh_hosts(ssh_dir: &Path, home: Option<&Path>, cancel: &CancelToken) -> Vec<String> {
    let Some(dir_fd) = open_dir(ssh_dir) else {
        return Vec::new();
    };
    let mut parser = Parser {
        ssh_dir,
        home,
        dir_fd,
        files_read: 0,
        hosts: Vec::new(),
        seen: BTreeSet::new(),
        cancel,
    };
    parser.parse_file(&["config"], 0);
    parser.hosts
}

impl Parser<'_> {
    fn full(&self) -> bool {
        self.hosts.len() >= MAX_SSH_HOSTS
            || self.files_read >= MAX_SSH_CONFIG_FILES
            || self.cancel.is_cancelled()
    }

    fn parse_file(&mut self, components: &[&str], depth: usize) {
        if self.full() {
            return;
        }
        let file = if depth == 0 && components == ["config"] {
            let Some(file) = open_top_level_config(&self.dir_fd) else {
                return;
            };
            file
        } else {
            let Probe::Found(file) = open_confined_regular(&self.dir_fd, components) else {
                return;
            };
            file
        };
        self.files_read = self.files_read.saturating_add(1);
        let Some(text) = read_capped_text(&file, MAX_SSH_CONFIG_BYTES) else {
            return;
        };
        for line in text.lines() {
            if self.hosts.len() >= MAX_SSH_HOSTS || self.cancel.is_cancelled() {
                return;
            }
            let Some((keyword, rest)) = split_keyword(line) else {
                continue;
            };
            if keyword.eq_ignore_ascii_case("host") {
                for token in tokenize(rest) {
                    self.add_host(&token);
                }
            } else if keyword.eq_ignore_ascii_case("include") && depth < MAX_INCLUDE_DEPTH {
                for token in tokenize(rest) {
                    self.include(&token, depth.saturating_add(1));
                }
            }
        }
    }

    fn add_host(&mut self, token: &str) {
        if !is_literal_alias(token) || self.seen.contains(token) {
            return;
        }
        self.seen.insert(token.to_owned());
        self.hosts.push(token.to_owned());
    }

    fn include(&mut self, raw: &str, depth: usize) {
        let Some(relative) = self.confine_include(raw) else {
            return;
        };
        let components: Vec<&str> = relative.split('/').collect();
        if components.is_empty()
            || components.len() > MAX_INCLUDE_COMPONENTS
            || components
                .iter()
                .any(|c| c.is_empty() || *c == "." || *c == ".." || c.contains('\0'))
        {
            return;
        }
        let Some((last, parents)) = components.split_last() else {
            return;
        };
        if parents.iter().any(|c| has_glob(c)) {
            return;
        }
        if !has_glob(last) {
            self.parse_file(&components, depth);
            return;
        }
        for name in self.glob_dir(parents, last) {
            if self.full() {
                return;
            }
            let mut path: Vec<&str> = parents.to_vec();
            path.push(&name);
            self.parse_file(&path, depth);
        }
    }

    /// Resolves an `Include` argument to a path relative to the SSH directory.
    fn confine_include(&self, raw: &str) -> Option<String> {
        let absolute = if let Some(rest) = raw.strip_prefix("~/") {
            self.home?.join(rest)
        } else if raw.starts_with('/') {
            Path::new(raw).to_path_buf()
        } else {
            return Some(raw.to_owned());
        };
        let relative = absolute.strip_prefix(self.ssh_dir).ok()?;
        relative.to_str().map(str::to_owned)
    }

    /// Lists regular entries of `parents` (opened with `O_NOFOLLOW`) matching `pattern`, sorted.
    fn glob_dir(&self, parents: &[&str], pattern: &str) -> Vec<String> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut owned: Option<OwnedFd> = None;
        for component in parents {
            let parent = owned.as_ref().unwrap_or(&self.dir_fd);
            match openat(parent.as_fd(), *component, flags, Mode::empty()) {
                Ok(fd) => owned = Some(fd),
                Err(_) => return Vec::new(),
            }
        }
        let parent = owned.as_ref().unwrap_or(&self.dir_fd);
        let Ok(mut dir) = Dir::read_from(parent.as_fd()) else {
            return Vec::new();
        };
        let mut names = Vec::new();
        let mut scanned = 0_usize;
        while let Some(Ok(entry)) = dir.read() {
            scanned = scanned.saturating_add(1);
            if scanned > MAX_GLOB_ENTRIES {
                break;
            }
            if entry.file_type() == FileType::Directory {
                continue;
            }
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            if name.starts_with('.') && !pattern.starts_with('.') {
                continue;
            }
            if glob_match(pattern, name) {
                names.push(name.to_owned());
            }
        }
        names.sort();
        names
    }
}

/// Splits a config line into `(keyword, arguments)`, skipping blanks and comments.
fn split_keyword(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let (keyword, rest) = line.split_at(end);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
    if keyword.is_empty() {
        None
    } else {
        Some((keyword, rest))
    }
}

/// Splits whitespace-separated arguments, honouring simple double quotes.
fn tokenize(rest: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in rest.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            '#' if !in_quotes && current.is_empty() => break,
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Returns `true` for literal aliases (no wildcard/negation, conservative charset).
fn is_literal_alias(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_ALIAS_LEN
        && !token.starts_with('-')
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
}

fn has_glob(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

/// Matches `name` against a pattern supporting `*` wildcards (`?` and `[` never match).
fn glob_match(pattern: &str, name: &str) -> bool {
    if pattern.contains(['?', '[']) {
        return false;
    }
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let pieces: Vec<&str> = parts.collect();
    let Some((last, middle)) = pieces.split_last() else {
        return rest.is_empty();
    };
    for piece in middle {
        let Some(pos) = rest.find(piece) else {
            return false;
        };
        let Some(after) = rest.get(pos.saturating_add(piece.len())..) else {
            return false;
        };
        rest = after;
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// Opens the top-level `~/.ssh/config` file, permitting a symlink target (as used
/// by GNU Stow or Nix Home Manager) while still requiring a regular file owned
/// by the current effective user and non-blocking open.
fn open_top_level_config(ssh_dir: &OwnedFd) -> Option<File> {
    let fd = openat(
        ssh_dir.as_fd(),
        "config",
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let meta = file.metadata().ok()?;
    let euid = rustix::process::geteuid().as_raw();
    if !meta.is_file() || meta.uid() != euid {
        return None;
    }
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_and_tokens() {
        assert_eq!(split_keyword("  Host a b"), Some(("Host", "a b")));
        assert_eq!(split_keyword("Host=a"), Some(("Host", "a")));
        assert_eq!(split_keyword("Host = a"), Some(("Host", "a")));
        assert_eq!(split_keyword("# Host a"), None);
        assert_eq!(tokenize(r#"a "b c" d # tail"#), vec!["a", "b c", "d"]);
    }

    #[test]
    fn aliases_skip_patterns() {
        assert!(is_literal_alias("prod-db.example.com"));
        assert!(!is_literal_alias("*.example.com"));
        assert!(!is_literal_alias("!bastion"));
        assert!(!is_literal_alias("web?"));
        assert!(!is_literal_alias("a;b"));
    }

    #[test]
    fn star_globs() {
        assert!(glob_match("*", "work"));
        assert!(glob_match("*.conf", "a.conf"));
        assert!(!glob_match("*.conf", "a.conf.bak"));
        assert!(glob_match("a*b*c", "aXbYc"));
        assert!(!glob_match("a*b*c", "aXc"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exactly"));
        assert!(!glob_match("a?", "ab"));
    }
}
