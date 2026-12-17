//! Fedora and openSUSE: the RPM database, DNF, and Zypper.

use std::path::PathBuf;

use zdeck_core::QueryError;

use super::{CatalogKey, LoadContext, Loaded, columns};
use crate::packages::env::PackagesEnv;
use crate::packages::files::with_subdirectories;
use crate::packages::index::{CatalogBuilder, PackageRecord};

/// RPM database directories, old and new.
const RPM_DB_DIRS: &[&str] = &["var/lib/rpm", "usr/lib/sysimage/rpm"];

/// Database files of the `sqlite`, `ndb`, and `bdb` formats. `SQLite` may
/// leave recent changes in its write-ahead log.
const RPM_DB_FILES: &[&str] = &[
    "rpmdb.sqlite",
    "rpmdb.sqlite-wal",
    "Packages.db",
    "Packages",
];

/// `dnf5` does not end rows by itself, while `dnf` 4 does. Empty lines are
/// ignored, so asking for a newline suits both.
const REPOQUERY_ARGS: &[&str] = &[
    "repoquery",
    "--cacheonly",
    "--qf",
    "%{name}\t%{reponame}\t%{summary}\n",
];

pub(super) fn installed_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    RPM_DB_DIRS
        .iter()
        .flat_map(|dir| RPM_DB_FILES.iter().map(|file| env.system(dir).join(file)))
        .collect()
}

pub(super) fn dnf_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    let mut paths = installed_sources(env);
    let system = ["var/cache/libdnf5", "var/cache/dnf"].map(|dir| env.system(dir));
    let user = env.cache_dirs().into_iter().map(|dir| dir.join("libdnf5"));
    paths.extend(system.into_iter().chain(user).flat_map(with_subdirectories));
    paths.push(env.system("etc/yum.repos.d"));
    paths
}

pub(super) fn zypper_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    let mut paths = installed_sources(env);
    paths.extend(with_subdirectories(env.system("var/cache/zypp/solv")));
    paths.push(env.system("etc/zypp/repos.d"));
    paths
}

/// Installed packages, for `dnf` and `zypper` alike.
pub(super) fn load_installed(context: &LoadContext<'_>) -> Loaded {
    let output = context.run("rpm", &["-qa", "--qf", "%{NAME}\t%{VERSION}\t%{SUMMARY}\n"]);
    Loaded::parse(output, |text, builder| {
        builder.extend(text.lines().map(|line| {
            let (name, version, summary) = columns(line);
            PackageRecord {
                name,
                repo: "rpm",
                version,
                summary,
                installed: true,
                ..PackageRecord::default()
            }
        }));
    })
}

/// Packages in DNF's cached repository metadata.
pub(super) fn load_dnf(context: &LoadContext<'_>) -> Loaded {
    let output = match context.run("dnf", REPOQUERY_ARGS) {
        // A second slow attempt would not be any faster.
        Err(error) if error != QueryError::Timeout => {
            context.run("dnf5", REPOQUERY_ARGS).map_err(|_| error)
        }
        output => output,
    };
    let mut problem = None;
    let installed = context.catalog(CatalogKey::RpmInstalled, &mut problem);
    let mut loaded = Loaded::parse(output, |text, builder| {
        builder.extend(text.lines().map(|line| {
            let (name, repo, summary) = columns(line);
            let local = installed.get(name);
            PackageRecord {
                name,
                repo,
                version: local.map_or("", |package| package.version),
                summary,
                installed: local.is_some(),
                ..PackageRecord::default()
            }
        }));
    });
    loaded.problem = loaded.problem.or(problem);
    loaded
}

/// Packages in Zypper's cached repositories.
pub(super) fn load_zypper(context: &LoadContext<'_>) -> Loaded {
    let output = context.run("zypper", &["--no-refresh", "--non-interactive", "packages"]);
    Loaded::parse(output, parse_zypper_table)
}

/// Parses `S | Repository | Name | Version | Arch` rows below the table rule.
fn parse_zypper_table(text: &str, builder: &mut CatalogBuilder) {
    let rows = text
        .lines()
        .skip_while(|line| !line.starts_with("---"))
        .skip(1);
    for row in rows {
        let mut cells = row.split('|').map(str::trim);
        let (Some(status), Some(repo), Some(name), Some(version)) =
            (cells.next(), cells.next(), cells.next(), cells.next())
        else {
            continue;
        };
        builder.push(PackageRecord {
            name,
            repo,
            version,
            // `i` and `i+` are installed, `v` is installed in another version.
            installed: status.starts_with(['i', 'v']),
            ..PackageRecord::default()
        });
    }
}
