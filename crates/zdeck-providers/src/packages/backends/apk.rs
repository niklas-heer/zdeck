//! Alpine Linux: the installed database and cached repository indexes.

use std::path::PathBuf;

use super::{LoadContext, Loaded, join};
use crate::packages::env::PackagesEnv;
use crate::packages::files::read_confined;
use crate::packages::index::{CatalogBuilder, PackageRecord};

/// Installed database below `/lib`.
const INSTALLED_DB: &[&str] = &["apk", "db", "installed"];

/// Largest accepted installed database.
const MAX_DB_BYTES: u64 = 32 * 1024 * 1024;

const LABEL: &str = "apk";

pub(super) fn installed_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    vec![join(&env.system("lib"), INSTALLED_DB)]
}

pub(super) fn available_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    let mut paths = installed_sources(env);
    paths.push(env.system("var/cache/apk"));
    paths.push(env.system("etc/apk/repositories"));
    paths
}

pub(super) fn load_installed(context: &LoadContext<'_>) -> Loaded {
    let database = read_confined(&context.env().system("lib"), INSTALLED_DB, MAX_DB_BYTES);
    database.map_or_else(Loaded::default, |text| {
        Loaded::parse(Ok(text), parse_installed)
    })
}

/// Parses records such as `P:musl`, `V:1.2.5-r0`, `T:the C library`, separated
/// by blank lines.
fn parse_installed(text: &str, builder: &mut CatalogBuilder) {
    let (mut name, mut version, mut summary) = ("", "", "");
    for line in text.lines().chain([""]) {
        match line.split_once(':') {
            Some(("P", value)) => name = value,
            Some(("V", value)) => version = value,
            Some(("T", value)) => summary = value,
            None if line.trim().is_empty() => {
                builder.push(PackageRecord {
                    name,
                    repo: LABEL,
                    version,
                    summary,
                    installed: true,
                    ..PackageRecord::default()
                });
                (name, version, summary) = ("", "", "");
            }
            _ => {}
        }
    }
}

pub(super) fn load_available(context: &LoadContext<'_>) -> Loaded {
    let output = context.run("apk", &["list", "--available", "--no-network"]);
    Loaded::parse(output, |text, builder| {
        builder.extend(text.lines().filter_map(parse_available_line));
    })
}

/// Parses `<name>-<version>-r<n> <arch> {<origin>} (<license>) [installed]`.
fn parse_available_line(line: &str) -> Option<PackageRecord<'_>> {
    let package = line.split_whitespace().next()?;
    let (rest, release) = package.rsplit_once('-')?;
    let (name, _) = rest.rsplit_once('-')?;
    release.strip_prefix('r')?.parse::<u32>().ok()?;
    Some(PackageRecord {
        name,
        repo: LABEL,
        version: package.get(name.len()..)?.strip_prefix('-')?,
        // `[upgradable from: ...]` is installed in an older version.
        installed: line.ends_with("[installed]") || line.contains(" [upgradable from"),
        ..PackageRecord::default()
    })
}
