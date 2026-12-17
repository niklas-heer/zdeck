//! Homebrew: API name lists, the Cellar, the Caskroom, and taps.
//!
//! Strictly offline and disk-only: Homebrew's API name lists cover
//! `homebrew/core` and `homebrew/cask`, while installed packages and
//! third-party tap packages come from bounded, `O_NOFOLLOW` directory scans
//! under the Homebrew prefix. `brew` is never spawned for completions.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{LoadContext, Loaded, join};
use crate::knowledge::shared_path::PathSnapshot;
use crate::packages::env::PackagesEnv;
use crate::packages::files::{ConfinedDir, has_confined_regular, read_confined};
use crate::packages::index::{CatalogBuilder, PackageKind, PackageRecord};
use crate::resolve_trusted_tool;

/// Standard prefixes on Apple Silicon, Intel Macs, and Linux.
const DEFAULT_PREFIXES: &[&str] = &["opt/homebrew", "usr/local", "home/linuxbrew/.linuxbrew"];

/// Directories that identify a Homebrew prefix.
const PREFIX_MARKERS: &[&str] = &["Cellar", "Caskroom", "Library/Taps", "Homebrew"];

/// Tap directories below a prefix. Homebrew keeps its repository in a
/// subdirectory on Intel Macs and Linux.
const TAP_ROOT_COMPONENTS: &[&[&str]] = &[&["Library", "Taps"], &["Homebrew", "Library", "Taps"]];

/// Largest accepted name list. The real ones are below 200 KiB.
const MAX_NAMES_BYTES: u64 = 8 * 1024 * 1024;

/// Most taps discovered and scanned across all tap roots.
const MAX_SCANNED_TAPS: usize = 64;

/// Aggregate directory-entry budget for discovering taps under `Taps/`.
const MAX_TAP_DISCOVERY_ENTRIES: usize = 4_096;

/// Aggregate directory-entry budget for scanning package `.rb` files across taps.
const MAX_TAP_SCAN_ENTRIES: usize = 65_536;

/// Directory-entry budget for reading `Cellar` or `Caskroom`.
const MAX_INSTALLED_ENTRIES: usize = 16_384;

/// Most packages of each family taken from one third-party tap.
const MAX_TAP_PACKAGES: usize = 2_048;

/// The same limit for `homebrew/core` and `homebrew/cask`, which are scanned
/// only when Homebrew's own API name lists are unavailable.
const MAX_CORE_PACKAGES: usize = 32_768;

/// Most subdirectories read below `Formula` or `Casks`. Large taps have one
/// per initial letter.
const MAX_TAP_SHARDS: usize = 64;

/// Differences between formulae and casks.
struct Family {
    kind: PackageKind,
    label: &'static str,
    /// Name list Homebrew keeps next to its large JSON API files.
    names_file: &'static str,
    /// Directory with one subdirectory per installed package.
    installed_dir: &'static str,
    /// Directories of a tap that may hold the packages. Homebrew uses the
    /// first one that exists.
    tap_dirs: &'static [&'static str],
    /// The tap that `names_file` covers.
    core_tap: (&'static str, &'static str),
}

const FAMILIES: &[Family] = &[
    Family {
        kind: PackageKind::Formula,
        label: "formula",
        names_file: "formula_names.txt",
        installed_dir: "Cellar",
        tap_dirs: &["Formula", "HomebrewFormula"],
        core_tap: ("homebrew", "core"),
    },
    Family {
        kind: PackageKind::Cask,
        label: "cask",
        names_file: "cask_names.txt",
        installed_dir: "Caskroom",
        tap_dirs: &["Casks"],
        core_tap: ("homebrew", "cask"),
    },
];

impl Family {
    fn record<'a>(&self, name: &'a str, installed: bool) -> PackageRecord<'a> {
        PackageRecord {
            name,
            repo: self.label,
            installed,
            kind: self.kind,
            ..PackageRecord::default()
        }
    }
}

/// A tap checked out at `Taps/<owner>/homebrew-<repo>`, held as an already-open
/// descriptor obtained via `O_NOFOLLOW`.
struct Tap {
    owner: String,
    repo: String,
    path: PathBuf,
    dir: ConfinedDir,
}

impl Tap {
    fn name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    fn is_core_of(&self, family: &Family) -> bool {
        (self.owner.as_str(), self.repo.as_str()) == family.core_tap
    }

    /// Opens the subdirectory of this tap that holds packages of `family`
    /// without following symlinks.
    fn open_package_dir(&self, family: &Family) -> Option<(&'static str, ConfinedDir)> {
        family
            .tap_dirs
            .iter()
            .find_map(|name| self.dir.open_subdir(name).map(|dir| (*name, dir)))
    }

    /// Sorted names of the packages this tap defines, from `<name>.rb` files,
    /// bounded by `scan_budget` across the whole catalog load, plus whether
    /// any scan cap cut the list short.
    fn packages(&self, family: &Family, scan_budget: &mut usize) -> (Vec<String>, bool) {
        let mut names = BTreeSet::new();
        let mut truncated = false;
        let limit = if self.is_core_of(family) {
            MAX_CORE_PACKAGES
        } else {
            MAX_TAP_PACKAGES
        };
        if let Some((_, pkg_dir)) = self.open_package_dir(family) {
            let listing = pkg_dir.list_bounded(scan_budget);
            truncated |= listing.truncated;
            truncated |= collect_rb_stems(listing.files, limit, &mut names);
            let mut shards = listing.dirs;
            shards.sort_unstable();
            if shards.len() > MAX_TAP_SHARDS {
                truncated = true;
                shards.truncate(MAX_TAP_SHARDS);
            }
            for shard in shards {
                if names.len() >= limit || *scan_budget == 0 {
                    truncated = true;
                    break;
                }
                if let Some(shard_dir) = pkg_dir.open_subdir(&shard) {
                    let shard_listing = shard_dir.list_bounded(scan_budget);
                    truncated |= shard_listing.truncated;
                    truncated |= collect_rb_stems(shard_listing.files, limit, &mut names);
                }
            }
        } else if family.kind == PackageKind::Formula {
            if *scan_budget == 0 {
                truncated = true;
            } else {
                let root_listing = self.dir.list_bounded(scan_budget);
                truncated |= root_listing.truncated;
                truncated |= collect_rb_stems(root_listing.files, limit, &mut names);
            }
        }
        (names.into_iter().collect(), truncated)
    }
}

/// Inserts sorted `.rb` stems up to `limit`, returning `true` if any valid
/// `.rb` file was omitted because `limit` was already full.
fn collect_rb_stems(mut files: Vec<String>, limit: usize, names: &mut BTreeSet<String>) -> bool {
    files.sort_unstable();
    let mut truncated = false;
    for stem in files
        .iter()
        .filter(|file| !file.starts_with('.'))
        .filter_map(|file| file.strip_suffix(".rb"))
    {
        if names.contains(stem) {
            continue;
        }
        if names.len() >= limit {
            truncated = true;
            break;
        }
        names.insert(stem.to_owned());
    }
    truncated
}

/// Discovers added taps under `prefix` using descriptor-relative `O_NOFOLLOW`
/// opens, bounded by both [`MAX_SCANNED_TAPS`] and [`MAX_TAP_DISCOVERY_ENTRIES`]
/// across the entire traversal. Also returns whether any tap was omitted by a cap.
fn discover_taps(prefix: Option<&Path>) -> (Vec<Tap>, bool) {
    let Some(prefix) = prefix else {
        return (Vec::new(), false);
    };
    let Some(root_fd) = ConfinedDir::open_trusted(prefix) else {
        return (Vec::new(), false);
    };
    let mut taps = Vec::new();
    let mut truncated = false;
    let mut budget = MAX_TAP_DISCOVERY_ENTRIES;
    for components in TAP_ROOT_COMPONENTS {
        if truncated && taps.len() >= MAX_SCANNED_TAPS {
            break;
        }
        let Some(taps_dir) = root_fd.open_subpath(components) else {
            continue;
        };
        if budget == 0 {
            truncated = true;
            break;
        }
        let taps_path = join(prefix, components);
        let owners_listing = taps_dir.list_bounded(&mut budget);
        truncated |= owners_listing.truncated;
        let mut owners = owners_listing.dirs;
        owners.sort_unstable();
        for owner in owners {
            if truncated && taps.len() >= MAX_SCANNED_TAPS {
                break;
            }
            if budget == 0 {
                truncated = true;
                break;
            }
            let Some(owner_dir) = taps_dir.open_subdir(&owner) else {
                continue;
            };
            let owner_path = taps_path.join(&owner);
            let repos_listing = owner_dir.list_bounded(&mut budget);
            truncated |= repos_listing.truncated;
            let mut repos = repos_listing.dirs;
            repos.sort_unstable();
            for dir_name in repos {
                let Some(repo) = dir_name.strip_prefix("homebrew-") else {
                    continue;
                };
                if taps.len() >= MAX_SCANNED_TAPS {
                    truncated = true;
                    break;
                }
                if let Some(dir) = owner_dir.open_subdir(&dir_name) {
                    taps.push(Tap {
                        owner: owner.clone(),
                        repo: repo.to_owned(),
                        path: owner_path.join(&dir_name),
                        dir,
                    });
                }
            }
        }
    }
    taps.sort_unstable_by(|a, b| (&a.owner, &a.repo).cmp(&(&b.owner, &b.repo)));
    (taps, truncated)
}

/// Lists installed package directory names under `<prefix>/<installed_dir>`
/// without following symlinks below `prefix`, plus whether the listing hit its cap.
fn read_installed_dir(prefix: Option<&Path>, family: &Family) -> (Vec<String>, bool) {
    let Some(prefix) = prefix else {
        return (Vec::new(), false);
    };
    let Some(root_fd) = ConfinedDir::open_trusted(prefix) else {
        return (Vec::new(), false);
    };
    let Some(dir) = root_fd.open_subdir(family.installed_dir) else {
        return (Vec::new(), false);
    };
    let mut budget = MAX_INSTALLED_ENTRIES;
    let listing = dir.list_bounded(&mut budget);
    (listing.dirs, listing.truncated)
}

/// Finds the active Homebrew installation: the configured prefix, the one
/// `brew` on the live `$PATH` belongs to, or a standard location.
pub(super) fn detect_prefix(env: &PackagesEnv, snapshot: &PathSnapshot) -> Option<PathBuf> {
    let from_tool = || {
        let brew = resolve_trusted_tool("brew", snapshot, None)?;
        Some(brew.parent()?.parent()?.to_path_buf())
    };
    let is_prefix = |dir: &PathBuf| {
        PREFIX_MARKERS
            .iter()
            .any(|marker| dir.join(marker).is_dir())
    };
    env.homebrew_prefix
        .clone()
        .filter(is_prefix)
        .or_else(|| from_tool().filter(is_prefix))
        .or_else(|| {
            DEFAULT_PREFIXES
                .iter()
                .map(|prefix| env.system(prefix))
                .find(is_prefix)
        })
}

/// Homebrew's API cache directories as a trusted base and the confined rest.
fn api_dirs(env: &PackagesEnv) -> Vec<(PathBuf, &'static [&'static str])> {
    const DIRECT: &[&str] = &["api"];
    const BELOW: &[&str] = &["Homebrew", "api"];
    let configured = env.homebrew_cache.iter().map(|dir| (dir.clone(), DIRECT));
    let mac = env
        .home
        .iter()
        .map(|home| (home.join("Library/Caches"), BELOW));
    let xdg = env.cache_dirs().into_iter().map(|dir| (dir, BELOW));
    configured.chain(mac).chain(xdg).collect()
}

pub(super) fn installed_sources(prefix: Option<&Path>) -> Vec<PathBuf> {
    let dirs = FAMILIES.iter().map(|family| family.installed_dir);
    prefix
        .map(|prefix| dirs.map(|dir| prefix.join(dir)).collect())
        .unwrap_or_default()
}

pub(super) fn available_sources(env: &PackagesEnv, prefix: Option<&Path>) -> Vec<PathBuf> {
    let api_dirs = api_dirs(env);
    let mut paths = installed_sources(prefix);
    for (base, components) in &api_dirs {
        let dir = join(base, components);
        paths.extend(FAMILIES.iter().map(|family| dir.join(family.names_file)));
    }
    paths.extend(tap_sources(prefix));
    let mut budget = MAX_TAP_SCAN_ENTRIES;
    let (taps, _) = discover_taps(prefix);
    // Match `load_available` traversal order and core-tap skipping so a cached
    // core tap cannot consume the fingerprint budget before later third-party shards.
    for family in FAMILIES {
        let has_core_names = api_dirs.iter().any(|(base, components)| {
            let path: Vec<&str> = components
                .iter()
                .copied()
                .chain([family.names_file])
                .collect();
            has_confined_regular(base, &path, MAX_NAMES_BYTES)
        });
        for tap in &taps {
            if tap.is_core_of(family) && has_core_names {
                continue;
            }
            if let Some((dir_name, pkg_dir)) = tap.open_package_dir(family) {
                let pkg_path = tap.path.join(dir_name);
                let mut shards = pkg_dir.list_bounded(&mut budget).dirs;
                shards.sort_unstable();
                shards.truncate(MAX_TAP_SHARDS);
                paths.extend(shards.iter().map(|shard| pkg_path.join(shard)));
                paths.push(pkg_path);
            }
        }
    }
    paths.extend(taps.into_iter().map(|tap| tap.path));
    paths
}

pub(super) fn tap_sources(prefix: Option<&Path>) -> Vec<PathBuf> {
    let Some(prefix) = prefix else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let root_fd = ConfinedDir::open_trusted(prefix);
    let mut budget = MAX_TAP_DISCOVERY_ENTRIES;
    for components in TAP_ROOT_COMPONENTS {
        let taps_path = join(prefix, components);
        if let Some(taps_dir) = root_fd
            .as_ref()
            .and_then(|root| root.open_subpath(components))
        {
            let mut owners = taps_dir.list_bounded(&mut budget).dirs;
            owners.sort_unstable();
            owners.truncate(MAX_SCANNED_TAPS);
            paths.extend(owners.iter().map(|owner| taps_path.join(owner)));
        }
        paths.push(taps_path);
    }
    paths
}

/// Every formula and cask Homebrew knows on disk, marked with what is installed.
///
/// Packages outside the core taps are listed as `<owner>/<repo>/<name>`, which
/// `brew` accepts even when a core package has the same name. Never invokes
/// `brew` as a subprocess, preserving both confined-read symlink rejections and
/// the strictly offline guarantee.
pub(super) fn load_available(context: &LoadContext<'_>) -> Loaded {
    let api_dirs = api_dirs(context.env());
    let (taps, mut truncated) = discover_taps(context.prefix);
    let mut builder = CatalogBuilder::new();
    let mut scan_budget = MAX_TAP_SCAN_ENTRIES;
    for family in FAMILIES {
        let (installed_names, installed_truncated) = read_installed_dir(context.prefix, family);
        truncated |= installed_truncated;
        let installed: BTreeSet<String> = installed_names.into_iter().collect();
        let cached = api_dirs.iter().find_map(|(base, components)| {
            let path: Vec<&str> = components
                .iter()
                .copied()
                .chain([family.names_file])
                .collect();
            read_confined(base, &path, MAX_NAMES_BYTES)
        });
        let has_core_names = cached.is_some();
        if let Some(names) = cached {
            builder.extend(
                names
                    .lines()
                    .map(str::trim)
                    .map(|name| family.record(name, installed.contains(name))),
            );
        }
        for tap in &taps {
            let is_core = tap.is_core_of(family);
            if is_core && has_core_names {
                continue;
            }
            if scan_budget == 0 {
                truncated = true;
                break;
            }
            let (stems, tap_truncated) = tap.packages(family, &mut scan_budget);
            truncated |= tap_truncated;
            for stem in stems {
                let name = if is_core {
                    stem.clone()
                } else {
                    format!("{}/{stem}", tap.name())
                };
                builder.push(family.record(&name, installed.contains(&stem)));
            }
        }
    }
    Loaded::bounded(builder, None, truncated)
}

/// Installed formulae and casks, strictly from `Cellar` and `Caskroom`.
pub(super) fn load_installed(context: &LoadContext<'_>) -> Loaded {
    let mut builder = CatalogBuilder::new();
    let mut truncated = false;
    for family in FAMILIES {
        let (names, family_truncated) = read_installed_dir(context.prefix, family);
        truncated |= family_truncated;
        builder.extend(names.iter().map(|name| family.record(name, true)));
    }
    Loaded::bounded(builder, None, truncated)
}

/// Added taps as `<owner>/<repo>`.
pub(super) fn load_taps(context: &LoadContext<'_>) -> Loaded {
    let mut builder = CatalogBuilder::new();
    let (taps, truncated) = discover_taps(context.prefix);
    for tap in taps {
        builder.push(PackageRecord {
            name: &tap.name(),
            repo: "tap",
            ..PackageRecord::default()
        });
    }
    Loaded::bounded(builder, None, truncated)
}
