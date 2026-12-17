//! Flatpak applications and runtimes.

use std::path::PathBuf;

use super::{CatalogKey, LoadContext, Loaded, columns};
use crate::packages::env::PackagesEnv;
use crate::packages::files::with_subdirectories;
use crate::packages::index::PackageRecord;

const LABEL: &str = "flatpak";

/// Flatpak touches `.changed` after every install, update, or removal.
pub(super) fn installed_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    let user = env.data_dirs().into_iter().map(|dir| dir.join("flatpak"));
    std::iter::once(env.system("var/lib/flatpak"))
        .chain(user)
        .flat_map(|dir| [dir.join(".changed"), dir.join("app"), dir.join("runtime")])
        .collect()
}

pub(super) fn available_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    let mut paths = installed_sources(env);
    let caches = env
        .cache_dirs()
        .into_iter()
        .map(|dir| dir.join("flatpak/system-cache"));
    paths.extend(caches.flat_map(with_subdirectories));
    paths
}

pub(super) fn load_installed(context: &LoadContext<'_>) -> Loaded {
    let output = context.run("flatpak", &["list", "--columns=application,name,version"]);
    Loaded::parse(output, |text, builder| {
        builder.extend(text.lines().map(|line| {
            let (name, summary, version) = columns(line);
            PackageRecord {
                name,
                repo: LABEL,
                version,
                summary,
                installed: true,
                ..PackageRecord::default()
            }
        }));
    })
}

/// Applications in the remote metadata that is already cached.
pub(super) fn load_available(context: &LoadContext<'_>) -> Loaded {
    let mut problem = None;
    let installed = context.catalog(CatalogKey::FlatpakInstalled, &mut problem);
    let output = context.run(
        "flatpak",
        &["remote-ls", "--cached", "--columns=application,name"],
    );
    let mut loaded = Loaded::parse(output, |text, builder| {
        builder.extend(text.lines().map(|line| {
            let (name, summary, _) = columns(line);
            let local = installed.get(name);
            PackageRecord {
                name,
                repo: LABEL,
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
