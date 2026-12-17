//! Package name completion from local package manager databases.
//!
//! [`PackagesProvider`] answers [`QueryKind::Packages`] for Homebrew, Arch
//! (`pacman` and the AUR helpers), APT, DNF, Zypper, APK, Flatpak, and Nix
//! profiles. It works strictly offline: catalogs come from databases and
//! caches already on disk, or from package manager commands told not to touch
//! the network. Nothing the user typed is ever passed to a subprocess.
//!
//! - [`index`](PackageCatalog) holds one catalog compactly and searches it.
//! - `cache` loads each catalog once in the background and notices changes.
//! - `backends` knows where each package manager keeps its data.

mod backends;
mod cache;
mod env;
mod files;
mod index;

use std::sync::Arc;

use zdeck_core::{
    PackageQuery, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

pub use env::PackagesEnv;
pub use index::{CatalogBuilder, PackageCatalog, PackageKind, PackageRecord};

use crate::knowledge::shared_path::SharedPath;
use crate::{CancelToken, Provider};
use backends::CatalogKey;
use cache::{Caller, CatalogCache};

/// Most packages returned for one query.
pub const MAX_PACKAGE_RESULTS: usize = 64;

/// Provider for package names after a package manager command.
#[derive(Debug)]
pub struct PackagesProvider {
    cache: Arc<CatalogCache>,
}

impl Default for PackagesProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl PackagesProvider {
    /// Creates a provider for the package managers on this machine.
    #[must_use]
    pub fn new() -> Self {
        Self::with_env(PackagesEnv::from_process())
    }

    /// Creates a provider that reads the databases and caches in `env`.
    ///
    /// Combined with [`Self::with_shared_path`] and
    /// [`PackagesEnv::isolated`], tests can supply every file and executable.
    #[must_use]
    pub fn with_env(env: PackagesEnv) -> Self {
        Self {
            cache: Arc::new(CatalogCache::new(env, SharedPath::new())),
        }
    }

    /// Finds package managers on the live `shared_path`.
    ///
    /// A change of the live `$PATH` is noticed by the next query, which then
    /// uses the Homebrew installation found there.
    #[must_use]
    pub fn with_shared_path(self, shared_path: SharedPath) -> Self {
        Self {
            cache: Arc::new(CatalogCache::new(self.cache.env.clone(), shared_path)),
        }
    }

    fn search(&self, query: &PackageQuery, cancel: &CancelToken) -> Result<QueryData, QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        let (items, truncated) = match CatalogKey::for_query(query.manager, query.scope) {
            Some(key) => {
                let (catalog, incomplete) =
                    self.cache.get(key, Caller::Query, cancel)?.for_query()?;
                let (items, truncated) = catalog.search(query, MAX_PACKAGE_RESULTS, cancel)?;
                let truncated = truncated || (!items.is_empty() && incomplete);
                (items, truncated)
            }
            None => (Vec::new(), false),
        };
        Ok(QueryData::PackageCandidates { items, truncated })
    }
}

impl Provider for PackagesProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Packages
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::Packages(query) => self.search(query, cancel),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Packages,
            outcome,
        }
    }
}

impl Drop for PackagesProvider {
    fn drop(&mut self) {
        // Loads outlive queries, but not the provider.
        self.cache.shutdown.cancel();
    }
}
