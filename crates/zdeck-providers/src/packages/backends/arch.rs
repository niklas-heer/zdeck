//! Arch Linux: `pacman` databases and the AUR name caches of `yay` and `paru`.

use std::path::{Path, PathBuf};

use super::{CatalogKey, LoadContext, Loaded, join};
use crate::packages::env::PackagesEnv;
use crate::packages::files::{read_confined, subdirectories};
use crate::packages::index::{CatalogBuilder, PackageKind, PackageRecord};

const LOCAL_DB: &str = "var/lib/pacman/local";

/// Largest accepted AUR name cache.
const MAX_AUR_CACHE_BYTES: u64 = 16 * 1024 * 1024;

/// AUR name lists below a user cache directory.
const AUR_CACHES: &[&[&str]] = &[&["yay", "completion.cache"], &["paru", "packages.aur"]];

/// Repository name of AUR packages, as `yay` and `paru` accept it in
/// `aur/<name>`.
const AUR_REPO: &str = "aur";

pub(super) fn installed_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    vec![env.system(LOCAL_DB)]
}

pub(super) fn sync_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    vec![
        env.system(LOCAL_DB),
        env.system("var/lib/pacman/sync"),
        env.system("etc/pacman.conf"),
    ]
}

pub(super) fn with_aur_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    let mut paths = sync_sources(env);
    for dir in env.cache_dirs() {
        paths.extend(AUR_CACHES.iter().map(|cache| join(&dir, cache)));
    }
    paths
}

/// Packages in the configured repositories, from the local sync databases.
pub(super) fn load_sync(context: &LoadContext<'_>) -> Loaded {
    Loaded::parse(context.run("pacman", &["-Sl"]), |text, builder| {
        builder.extend(text.lines().filter_map(parse_sync_line));
    })
}

/// Parses `<repo> <name> <version> [installed]`. A package installed in
/// another version ends in `[installed: <version>]`.
fn parse_sync_line(line: &str) -> Option<PackageRecord<'_>> {
    let mut words = line.split_whitespace();
    Some(PackageRecord {
        repo: words.next()?,
        name: words.next()?,
        version: words.next().unwrap_or_default(),
        installed: words
            .next()
            .is_some_and(|word| word.starts_with("[installed")),
        ..PackageRecord::default()
    })
}

/// Installed packages, from the directory names of the local database.
pub(super) fn load_installed(context: &LoadContext<'_>) -> Loaded {
    let local = subdirectories(&context.env().system(LOCAL_DB)).unwrap_or_default();
    if local.is_empty() {
        return Loaded::parse(context.run("pacman", &["-Q"]), |text, builder| {
            for (name, version) in text.lines().filter_map(|line| line.split_once(' ')) {
                push_installed(builder, name, version.trim());
            }
        });
    }
    let mut builder = CatalogBuilder::new();
    for (name, version) in local.iter().filter_map(|entry| split_version(entry)) {
        push_installed(&mut builder, name, version);
    }
    Loaded::new(builder, None)
}

/// Splits `<name>-<version>-<release>`. Names may contain dashes themselves.
fn split_version(entry: &str) -> Option<(&str, &str)> {
    let (rest, _release) = entry.rsplit_once('-')?;
    let (name, _version) = rest.rsplit_once('-')?;
    let version = entry.get(name.len()..)?.strip_prefix('-')?;
    Some((name, version))
}

fn push_installed(builder: &mut CatalogBuilder, name: &str, version: &str) {
    builder.push(PackageRecord {
        name,
        version,
        installed: true,
        ..PackageRecord::default()
    });
}

/// The repositories together with the AUR names a helper cached.
pub(super) fn load_with_aur(context: &LoadContext<'_>) -> Loaded {
    let mut problem = None;
    let sync = context.catalog(CatalogKey::ArchSync, &mut problem);
    let installed = context.catalog(CatalogKey::ArchInstalled, &mut problem);

    let mut builder = CatalogBuilder::new();
    builder.extend(sync.records());
    for dir in context.env().cache_dirs() {
        for text in read_aur_caches(&dir) {
            for name in text.lines().filter_map(parse_aur_line) {
                // A name the repositories offer too was installed from there.
                let local = installed.get(name).filter(|_| sync.get(name).is_none());
                builder.push(PackageRecord {
                    name,
                    repo: AUR_REPO,
                    version: local.map_or("", |package| package.version),
                    summary: "",
                    installed: local.is_some(),
                    kind: PackageKind::Aur,
                });
            }
        }
    }
    Loaded::new(builder, problem)
}

fn read_aur_caches(dir: &Path) -> impl Iterator<Item = String> {
    AUR_CACHES
        .iter()
        .filter_map(move |cache| read_confined(dir, cache, MAX_AUR_CACHE_BYTES))
}

/// Parses `<name>\t<repo>` or a bare `<name>`.
///
/// `yay` lists repository packages too. Those come from `pacman` itself,
/// which knows versions and what is installed.
fn parse_aur_line(line: &str) -> Option<&str> {
    let (name, repo) = line.split_once('\t').unwrap_or((line, AUR_REPO));
    repo.trim()
        .eq_ignore_ascii_case(AUR_REPO)
        .then(|| name.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_entries_keep_dashes_in_names() {
        assert_eq!(
            split_version("gcc-libs-14.2.1+r134-1"),
            Some(("gcc-libs", "14.2.1+r134-1"))
        );
        assert_eq!(split_version("java-1:2.0-3"), Some(("java", "1:2.0-3")));
        assert_eq!(split_version("ALPM_DB_VERSION"), None);
    }
}
