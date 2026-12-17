//! Debian and Ubuntu: the `dpkg` status file and APT's package cache.

use std::path::PathBuf;

use super::{CatalogKey, LoadContext, Loaded, columns};
use crate::packages::env::PackagesEnv;
use crate::packages::files::read_confined;
use crate::packages::index::{CatalogBuilder, PackageRecord};

const DPKG_DIR: &str = "var/lib/dpkg";
const STATUS_FILE: &str = "status";

/// Largest accepted `dpkg` status file.
const MAX_STATUS_BYTES: u64 = 32 * 1024 * 1024;

const LABEL: &str = "apt";

pub(super) fn installed_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    vec![env.system(DPKG_DIR).join(STATUS_FILE)]
}

pub(super) fn available_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    let mut paths = installed_sources(env);
    paths.push(env.system("var/cache/apt/pkgcache.bin"));
    paths.push(env.system("var/lib/apt/lists"));
    paths
}

/// Every name in APT's cache, with details for the installed ones.
pub(super) fn load_available(context: &LoadContext<'_>) -> Loaded {
    let mut problem = None;
    let installed = context.catalog(CatalogKey::AptInstalled, &mut problem);
    let mut loaded = Loaded::parse(context.run("apt-cache", &["pkgnames"]), |text, builder| {
        for name in text.lines().map(str::trim) {
            builder.push(installed.get(name).unwrap_or_else(|| PackageRecord {
                name,
                repo: LABEL,
                ..PackageRecord::default()
            }));
        }
    });
    loaded.problem = loaded.problem.or(problem);
    loaded
}

/// Row format for `dpkg-query`, which expands the placeholders itself.
#[allow(
    clippy::literal_string_with_formatting_args,
    reason = "dpkg placeholders, not Rust ones"
)]
const DPKG_QUERY_ARGS: &[&str] = &[
    "-W",
    "-f=${Status}\t${Package}\t${Version}\t${binary:Summary}\n",
];

/// Installed packages, from the status file or else `dpkg-query`.
pub(super) fn load_installed(context: &LoadContext<'_>) -> Loaded {
    let status = read_confined(
        &context.env().system(DPKG_DIR),
        &[STATUS_FILE],
        MAX_STATUS_BYTES,
    );
    if let Some(status) = status {
        return Loaded::parse(Ok(status), parse_status);
    }
    let output = context.run("dpkg-query", DPKG_QUERY_ARGS);
    Loaded::parse(output, |text, builder| {
        for line in text.lines() {
            let Some((status, rest)) = line.split_once('\t') else {
                continue;
            };
            if !is_installed(status.trim()) {
                continue;
            }
            let (name, version, summary) = columns(rest);
            builder.push(installed_record(name, version, summary));
        }
    })
}

const fn installed_record<'a>(
    name: &'a str,
    version: &'a str,
    summary: &'a str,
) -> PackageRecord<'a> {
    PackageRecord {
        name,
        repo: LABEL,
        version,
        summary,
        installed: true,
        kind: crate::packages::index::PackageKind::Repo,
    }
}

fn is_installed(status: &str) -> bool {
    status.split_whitespace().next_back() == Some("installed")
}

/// Parses blank-line separated stanzas, keeping the installed packages.
/// Removed packages stay listed as `deinstall ok config-files`.
fn parse_status(text: &str, builder: &mut CatalogBuilder) {
    let mut stanza = Stanza::default();
    for line in text.lines().chain([""]) {
        if line.trim().is_empty() {
            let Stanza {
                name,
                version,
                summary,
                installed,
            } = std::mem::take(&mut stanza);
            if installed {
                builder.push(installed_record(name, version, summary));
            }
            continue;
        }
        // Continuation lines start with a space and never hold a field.
        let Some((field, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match field {
            "Package" => stanza.name = value,
            "Version" => stanza.version = value,
            "Description" => stanza.summary = value,
            "Status" => {
                stanza.installed = is_installed(value);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Stanza<'a> {
    name: &'a str,
    version: &'a str,
    summary: &'a str,
    installed: bool,
}
