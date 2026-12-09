//! Thread-safe view of the hosted shell's live `$PATH`.
//!
//! Updated whenever the shell reports a `ShellFrame::Names` frame containing
//! `$PATH` (such as after `direnv`, `mise activate`, `nix develop`, or
//! `export PATH=...`). Providers read the live directories without touching
//! `zdeck`'s startup environment, and can observe the monotonic generation
//! counter to invalidate resolved-path caches.

use std::env;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Shared live `$PATH` directory list with a change generation counter.
#[derive(Debug, Clone, Default)]
pub struct SharedPath {
    inner: Arc<SharedPathInner>,
}

#[derive(Debug, Default)]
struct SharedPathInner {
    dirs: RwLock<Option<Vec<PathBuf>>>,
    generation: AtomicU64,
}

impl SharedPath {
    /// Creates a new `SharedPath` that falls back to `zdeck`'s process `PATH`
    /// until the hosted shell reports its live `$PATH`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a `SharedPath` pre-populated with explicit directories (for tests).
    #[must_use]
    pub fn with_dirs(dirs: Vec<PathBuf>) -> Self {
        Self {
            inner: Arc::new(SharedPathInner {
                dirs: RwLock::new(Some(dirs)),
                generation: AtomicU64::new(1),
            }),
        }
    }

    /// Replaces the tracked directories from a colon-separated `$PATH` string.
    ///
    /// No-ops if the parsed directory list matches the current one, so caches
    /// keyed by [`Self::generation`] stay warm across unrelated `Names` updates.
    pub fn update_from_env(&self, path_env: &str) {
        let next: Vec<PathBuf> = env::split_paths(path_env)
            .filter(|dir| !dir.as_os_str().is_empty())
            .collect();
        let mut guard = self
            .inner
            .dirs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref() == Some(&next) {
            return;
        }
        *guard = Some(next);
        drop(guard);
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns the live `$PATH` directories, falling back to `std::env::var_os("PATH")`.
    #[must_use]
    pub fn dirs(&self) -> Vec<PathBuf> {
        let guard = self
            .inner
            .dirs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(dirs) = guard.as_ref() {
            return dirs.clone();
        }
        drop(guard);
        env::var_os("PATH").map_or_else(Vec::new, |path| env::split_paths(&path).collect())
    }

    /// Monotonic generation incremented whenever the live `$PATH` changes.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }
}
