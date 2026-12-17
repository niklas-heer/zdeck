//! Confined reads of package databases and caches, and change detection.
//!
//! Package managers own these files, but some live in user-writable cache
//! directories. Every path component below the base directory is opened
//! without following symlinks, only regular files are read, and reads stop at
//! a size cap (see [`crate::plugin::fs_safe`]).

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat};

use crate::plugin::fs_safe::{Probe, open_confined_regular, open_dir};

/// Most names taken from one directory.
const MAX_DIR_ENTRIES: usize = 65_536;

/// Most subdirectories watched for changes below one directory.
const MAX_WATCHED_CHILDREN: usize = 256;

/// An opened directory traversed exclusively with descriptor-relative,
/// `O_NOFOLLOW` operations.
pub(super) struct ConfinedDir {
    fd: OwnedFd,
}

impl ConfinedDir {
    /// Opens a trusted base directory (which may itself be reached through a
    /// symlink, such as `/opt/homebrew` or a symlinked temp root).
    pub(super) fn open_trusted(path: &Path) -> Option<Self> {
        open_dir(path).map(|fd| Self { fd })
    }

    /// Opens a direct child directory without following symlinks.
    pub(super) fn open_subdir(&self, name: &str) -> Option<Self> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return None;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        openat(self.fd.as_fd(), name, flags, Mode::empty())
            .ok()
            .map(|fd| Self { fd })
    }

    /// Walks a slice of relative path components without following symlinks at
    /// any step.
    pub(super) fn open_subpath(&self, components: &[&str]) -> Option<Self> {
        let mut iter = components.iter();
        let first = iter.next()?;
        let mut current = self.open_subdir(first)?;
        for component in iter {
            current = current.open_subdir(component)?;
        }
        Some(current)
    }

    /// Lists direct real subdirectories and regular files from the already-open
    /// descriptor, decrementing `budget` for every directory entry inspected.
    ///
    /// Symlinks, FIFOs, sockets, and devices are skipped without following
    /// them. A fresh descriptor at offset 0 is opened via `"."` on `self.fd` so
    /// repeated calls never share a cursor and never reopen by path string.
    pub(super) fn list_bounded(&self, budget: &mut usize) -> Listing {
        let mut listing = Listing::default();
        if *budget == 0 {
            listing.truncated = true;
            return listing;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let Ok(read_fd) = openat(self.fd.as_fd(), ".", flags, Mode::empty()) else {
            return listing;
        };
        let Ok(dir) = Dir::new(read_fd) else {
            return listing;
        };
        for entry in dir {
            if *budget == 0 {
                listing.truncated = true;
                break;
            }
            *budget = budget.saturating_sub(1);
            let Ok(entry) = entry else {
                break;
            };
            let raw_name = entry.file_name();
            let bytes = raw_name.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            let file_type = match entry.file_type() {
                FileType::Unknown => {
                    match statat(self.fd.as_fd(), raw_name, AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                        Err(_) => continue,
                    }
                }
                known => known,
            };
            let target = match file_type {
                FileType::Directory => &mut listing.dirs,
                FileType::RegularFile => &mut listing.files,
                _ => continue,
            };
            if let Ok(name) = std::str::from_utf8(bytes) {
                target.push(name.to_owned());
            }
        }
        listing
    }
}

/// Returns `true` when `components` below `base` names a regular file within
/// `max_bytes`, without following symlinks and without reading its contents.
pub(super) fn has_confined_regular(base: &Path, components: &[&str], max_bytes: u64) -> bool {
    let Some(base) = open_dir(base) else {
        return false;
    };
    let Probe::Found(file) = open_confined_regular(&base, components) else {
        return false;
    };
    file.metadata().is_ok_and(|meta| meta.len() <= max_bytes)
}

/// Reads the regular file at `components` below `base`.
///
/// `base` is a trusted directory and may itself be a symlink. Returns `None`
/// when the file is missing, larger than `max_bytes`, or reached through a
/// symlink. Invalid UTF-8 is replaced, because one bad description should not
/// hide a whole package database.
pub(super) fn read_confined(base: &Path, components: &[&str], max_bytes: u64) -> Option<String> {
    let base = open_dir(base)?;
    let Probe::Found(file) = open_confined_regular(&base, components) else {
        return None;
    };
    read_capped(&file, max_bytes)
}

fn read_capped(file: &File, max_bytes: u64) -> Option<String> {
    let size = file.metadata().ok()?.len();
    if size > max_bytes {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(size).ok()?);
    // The file may have grown since its size was read.
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if u64::try_from(bytes.len()).ok()? > max_bytes {
        return None;
    }
    Some(into_text(bytes))
}

/// Converts tool output or file contents to text, replacing invalid UTF-8.
pub(super) fn into_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// Names of the real (not symlinked) directories directly inside `dir`.
pub(super) fn subdirectories(dir: &Path) -> io::Result<Vec<String>> {
    list(dir).map(|listing| listing.dirs)
}

/// What one directory contains directly. Symlinks are left out.
#[derive(Debug, Default)]
pub(super) struct Listing {
    pub dirs: Vec<String>,
    pub files: Vec<String>,
    /// Whether the directory had more entries than the scan budget allowed.
    pub truncated: bool,
}

pub(super) fn list(dir: &Path) -> io::Result<Listing> {
    let mut listing = Listing::default();
    for entry in fs::read_dir(dir)?
        .take(MAX_DIR_ENTRIES)
        .filter_map(Result::ok)
    {
        let names = match entry.file_type() {
            Ok(kind) if kind.is_dir() => &mut listing.dirs,
            Ok(kind) if kind.is_file() => &mut listing.files,
            _ => continue,
        };
        names.extend(entry.file_name().into_string());
    }
    Ok(listing)
}

/// `dir` followed by its subdirectories, for databases that are updated one
/// level down.
pub(super) fn with_subdirectories(dir: PathBuf) -> Vec<PathBuf> {
    let mut children = subdirectories(&dir).unwrap_or_default();
    children.sort_unstable();
    children.truncate(MAX_WATCHED_CHILDREN);
    let mut paths: Vec<PathBuf> = children.iter().map(|child| dir.join(child)).collect();
    paths.push(dir);
    paths
}

/// Identity of one version of a file or directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
    size: u64,
}

impl Stamp {
    fn new(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            size: meta.size(),
        }
    }
}

/// State of the files a catalog was built from. Any difference makes the
/// catalog stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Fingerprint {
    /// Homebrew prefix the catalog describes. Another prefix is another
    /// installation, not a newer version of the same one.
    pub prefix: Option<PathBuf>,
    /// Each watched path with the link itself and what it points to.
    stamps: Vec<(PathBuf, Option<Stamp>, Option<Stamp>)>,
}

impl Fingerprint {
    pub(super) fn new(prefix: Option<PathBuf>, paths: Vec<PathBuf>) -> Self {
        let stamps = paths
            .into_iter()
            .map(|path| {
                let link = fs::symlink_metadata(&path).ok();
                let target = link
                    .as_ref()
                    .filter(|meta| meta.is_symlink())
                    .and_then(|_| fs::metadata(&path).ok());
                let stamp = |meta: &Option<fs::Metadata>| meta.as_ref().map(Stamp::new);
                (path, stamp(&link), stamp(&target))
            })
            .collect();
        Self { prefix, stamps }
    }
}
