//! Where each package manager keeps its catalogs, and how to read them.
//!
//! Every backend offers two functions per catalog: one lists the paths whose
//! changes make the catalog stale, the other loads it. Subprocesses run only
//! through [`LoadContext::run`] with fixed arguments.

mod apk;
mod apt;
mod arch;
mod brew;
mod flatpak;
mod nix;
mod rpm;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use zdeck_core::{PackageManager, PackageScope, QueryError};

use super::cache::{Caller, CatalogCache};
use super::env::PackagesEnv;
use super::files::{Fingerprint, into_text};
use super::index::{CatalogBuilder, PackageCatalog};
use crate::knowledge::shared_path::PathSnapshot;
use crate::pool::BoundedCommand;
use crate::{resolve_trusted_tool, trusted_child_path};

/// Largest accepted output of one package manager command.
const MAX_TOOL_OUTPUT: usize = 32 * 1024 * 1024;

/// Environment for package manager commands: stable English output and no
/// Homebrew housekeeping.
const TOOL_ENV: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("HOMEBREW_NO_ANALYTICS", "1"),
    ("HOMEBREW_NO_AUTO_UPDATE", "1"),
    ("HOMEBREW_NO_ENV_HINTS", "1"),
];

/// One catalog on this machine. Package managers that read the same database
/// share its key, and with it the cached catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum CatalogKey {
    BrewAvailable,
    BrewInstalled,
    BrewTaps,
    /// Packages in the configured Arch repositories.
    ArchSync,
    ArchInstalled,
    /// Arch repositories together with the AUR names cached by a helper.
    ArchWithAur,
    AptAvailable,
    AptInstalled,
    DnfAvailable,
    ZypperAvailable,
    RpmInstalled,
    ApkAvailable,
    ApkInstalled,
    FlatpakAvailable,
    FlatpakInstalled,
    NixInstalled,
}

impl CatalogKey {
    /// The catalog that answers a query, or `None` for a scope the package
    /// manager does not have.
    pub(super) const fn for_query(manager: PackageManager, scope: PackageScope) -> Option<Self> {
        use PackageManager as M;
        use PackageScope as S;
        Some(match (manager, scope) {
            (M::Brew, S::Available | S::Formulae | S::Casks) => Self::BrewAvailable,
            (M::Brew, S::Installed | S::InstalledFormulae | S::InstalledCasks) => {
                Self::BrewInstalled
            }
            (M::Brew, S::Taps) => Self::BrewTaps,
            (M::Pacman | M::Yay | M::Paru | M::OmarchyPkg, S::Available) => Self::ArchSync,
            (M::Pacman | M::Yay | M::Paru | M::OmarchyPkg, S::Installed) => Self::ArchInstalled,
            (M::Yay | M::Paru | M::OmarchyPkg, S::RepoAndAur | S::AurOnly) => Self::ArchWithAur,
            (M::Apt, S::Available) => Self::AptAvailable,
            (M::Apt, S::Installed) => Self::AptInstalled,
            (M::Dnf, S::Available) => Self::DnfAvailable,
            (M::Zypper, S::Available) => Self::ZypperAvailable,
            (M::Dnf | M::Zypper, S::Installed) => Self::RpmInstalled,
            (M::Apk, S::Available) => Self::ApkAvailable,
            (M::Apk, S::Installed) => Self::ApkInstalled,
            (M::Flatpak, S::Available) => Self::FlatpakAvailable,
            (M::Flatpak, S::Installed) => Self::FlatpakInstalled,
            (M::NixProfile, S::Installed) => Self::NixInstalled,
            _ => return None,
        })
    }

    /// Current state of the files this catalog is built from.
    pub(super) fn fingerprint(self, env: &PackagesEnv, snapshot: &PathSnapshot) -> Fingerprint {
        let prefix = match self {
            Self::BrewAvailable | Self::BrewInstalled | Self::BrewTaps => {
                brew::detect_prefix(env, snapshot)
            }
            _ => None,
        };
        let paths = match self {
            Self::BrewAvailable => brew::available_sources(env, prefix.as_deref()),
            Self::BrewInstalled => brew::installed_sources(prefix.as_deref()),
            Self::BrewTaps => brew::tap_sources(prefix.as_deref()),
            Self::ArchSync => arch::sync_sources(env),
            Self::ArchInstalled => arch::installed_sources(env),
            Self::ArchWithAur => arch::with_aur_sources(env),
            Self::AptAvailable => apt::available_sources(env),
            Self::AptInstalled => apt::installed_sources(env),
            Self::DnfAvailable => rpm::dnf_sources(env),
            Self::ZypperAvailable => rpm::zypper_sources(env),
            Self::RpmInstalled => rpm::installed_sources(env),
            Self::ApkAvailable => apk::available_sources(env),
            Self::ApkInstalled => apk::installed_sources(env),
            Self::FlatpakAvailable => flatpak::available_sources(env),
            Self::FlatpakInstalled => flatpak::installed_sources(env),
            Self::NixInstalled => nix::installed_sources(env),
        };
        Fingerprint::new(prefix, paths)
    }

    /// Reads the catalog. Runs on a background thread.
    pub(super) fn load(self, context: &LoadContext<'_>) -> Loaded {
        match self {
            Self::BrewAvailable => brew::load_available(context),
            Self::BrewInstalled => brew::load_installed(context),
            Self::BrewTaps => brew::load_taps(context),
            Self::ArchSync => arch::load_sync(context),
            Self::ArchInstalled => arch::load_installed(context),
            Self::ArchWithAur => arch::load_with_aur(context),
            Self::AptAvailable => apt::load_available(context),
            Self::AptInstalled => apt::load_installed(context),
            Self::DnfAvailable => rpm::load_dnf(context),
            Self::ZypperAvailable => rpm::load_zypper(context),
            Self::RpmInstalled => rpm::load_installed(context),
            Self::ApkAvailable => apk::load_available(context),
            Self::ApkInstalled => apk::load_installed(context),
            Self::FlatpakAvailable => flatpak::load_available(context),
            Self::FlatpakInstalled => flatpak::load_installed(context),
            Self::NixInstalled => nix::load_installed(context),
        }
    }
}

/// Result of one load. A problem with part of the sources keeps the rest.
#[derive(Debug, Default)]
pub(super) struct Loaded {
    pub catalog: PackageCatalog,
    /// First problem met, which makes the load worth repeating later.
    pub problem: Option<QueryError>,
    /// Whether a bounded directory scan stopped at a safety limit, so the
    /// catalog may omit matching packages even though no error occurred.
    pub truncated: bool,
}

impl Loaded {
    pub(super) fn failed(problem: QueryError) -> Self {
        Self {
            problem: Some(problem),
            ..Self::default()
        }
    }

    fn new(builder: CatalogBuilder, problem: Option<QueryError>) -> Self {
        Self {
            catalog: builder.build(),
            problem,
            truncated: false,
        }
    }

    fn bounded(builder: CatalogBuilder, problem: Option<QueryError>, truncated: bool) -> Self {
        Self {
            catalog: builder.build(),
            problem,
            truncated,
        }
    }

    /// Parses `text` into a catalog, or records why there is none.
    fn parse(
        text: Result<String, QueryError>,
        parse: impl FnOnce(&str, &mut CatalogBuilder),
    ) -> Self {
        match text {
            Ok(text) => {
                let mut builder = CatalogBuilder::new();
                parse(&text, &mut builder);
                Self::new(builder, None)
            }
            Err(error) => Self::failed(error),
        }
    }
}

/// What a load may use: files, other catalogs, and fixed tool invocations.
pub(super) struct LoadContext<'a> {
    pub cache: &'a Arc<CatalogCache>,
    /// Live `$PATH` the load was started for.
    pub snapshot: &'a PathSnapshot,
    /// Homebrew prefix, for Homebrew catalogs.
    pub prefix: Option<&'a Path>,
}

impl LoadContext<'_> {
    fn env(&self) -> &PackagesEnv {
        &self.cache.env
    }

    /// Runs `tool` from the live `$PATH` and returns its output.
    ///
    /// Arguments are compile-time constants, so nothing typed by the user can
    /// reach the command. The child starts in `/`, away from the files of a
    /// repository the user may be in.
    fn run(&self, tool: &str, args: &'static [&'static str]) -> Result<String, QueryError> {
        let program =
            resolve_trusted_tool(tool, self.snapshot, None).ok_or(QueryError::Unavailable)?;
        let child_path = trusted_child_path(self.snapshot, None);
        BoundedCommand::new(
            program.as_os_str(),
            args,
            self.env().tool_timeout,
            MAX_TOOL_OUTPUT,
        )
        .cwd(Some(Path::new("/")))
        .env(TOOL_ENV)
        .path(Some(&child_path))
        .stdout(&self.cache.shutdown)
        .map(into_text)
    }

    /// Another catalog this one builds on, up to date with its sources.
    ///
    /// What went wrong there is noted as a problem of this load too, so this
    /// catalog does not stay incomplete once the other one recovers.
    fn catalog(&self, key: CatalogKey, problem: &mut Option<QueryError>) -> Arc<PackageCatalog> {
        let (catalog, error) = match self.cache.get(key, Caller::Load, &self.cache.shutdown) {
            Ok(settled) => (settled.catalog, settled.problem),
            Err(error) => (Arc::default(), Some(error)),
        };
        if problem.is_none() {
            *problem = error;
        }
        catalog
    }
}

/// `base/<component>/...` for a watched file that is read confined to `base`.
fn join(base: &Path, components: &[&str]) -> PathBuf {
    components
        .iter()
        .fold(base.to_path_buf(), |path, part| path.join(part))
}

/// Splits a tab-separated line into its first three columns.
fn columns(line: &str) -> (&str, &str, &str) {
    let mut parts = line.splitn(3, '\t').map(str::trim);
    let mut next = || parts.next().unwrap_or_default();
    (next(), next(), next())
}
