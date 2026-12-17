//! Thread-safe view of the hosted shell's live `$PATH` and `$MANPATH`.
//!
//! Updated whenever the shell reports a `ShellFrame::Names` frame containing
//! `$PATH` (such as after `direnv`, `mise activate`, `nix develop`, or
//! `export PATH=...`). Providers read the live directories without touching
//! `zdeck`'s startup environment, and can observe the monotonic generation
//! counter to invalidate resolved-path caches.
//!
//! Everything lives in one immutable [`PathSnapshot`] that is replaced as a
//! whole, so a reader never pairs directories from one report with the
//! generation, `$MANPATH`, or raw `$PATH` of another.

use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

/// Immutable view of the hosted shell's command lookup environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSnapshot {
    dirs: Vec<PathBuf>,
    path_env: OsString,
    manpath: Option<String>,
    cwd: Option<PathBuf>,
    generation: u64,
    reported: bool,
}

impl PathSnapshot {
    /// Non-empty `$PATH` entries in lookup order, relative ones included.
    #[must_use]
    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    /// Raw `$PATH` value, exactly as reported.
    ///
    /// Pass [`crate::trusted_child_path`] to child processes instead: it drops
    /// the entries a repository could control.
    #[must_use]
    pub fn path_env(&self) -> &OsStr {
        &self.path_env
    }

    /// Live `$MANPATH`, or `None` when it is unset or empty.
    #[must_use]
    pub fn manpath(&self) -> Option<&str> {
        self.manpath.as_deref()
    }

    /// The shell's last known working directory, if the host reported one.
    #[must_use]
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// Monotonic generation of `$PATH` and `$MANPATH`.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether the values come from the hosted shell rather than from the
    /// environment `zdeck` was started with.
    #[must_use]
    pub const fn is_reported(&self) -> bool {
        self.reported
    }
}

/// Shared live `$PATH` snapshot with a change generation counter.
#[derive(Debug, Clone)]
pub struct SharedPath {
    inner: Arc<RwLock<Arc<PathSnapshot>>>,
}

impl Default for SharedPath {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedPath {
    /// Creates a new `SharedPath` that falls back to `zdeck`'s process `PATH`
    /// until the hosted shell reports its live `$PATH`.
    #[must_use]
    pub fn new() -> Self {
        let path_env = env::var_os("PATH").unwrap_or_default();
        Self::from_snapshot(PathSnapshot {
            dirs: split_dirs(&path_env),
            path_env,
            manpath: env::var("MANPATH").ok().filter(|value| !value.is_empty()),
            cwd: None,
            generation: 0,
            reported: false,
        })
    }

    /// Creates a `SharedPath` pre-populated with explicit directories (for tests).
    ///
    /// The directories count as reported by the shell.
    #[must_use]
    pub fn with_dirs(dirs: Vec<PathBuf>) -> Self {
        let path_env = env::join_paths(&dirs).unwrap_or_default();
        Self::from_snapshot(PathSnapshot {
            dirs,
            path_env,
            manpath: None,
            cwd: None,
            generation: 1,
            reported: true,
        })
    }

    fn from_snapshot(snapshot: PathSnapshot) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Arc::new(snapshot))),
        }
    }

    /// Replaces the tracked directories from a colon-separated `$PATH` string,
    /// keeping the known `$MANPATH`.
    ///
    /// No-ops if the shell already reported the same value, so caches keyed by
    /// [`Self::generation`] stay warm across unrelated `Names` updates.
    pub fn update_from_env(&self, path_env: &str) {
        self.publish(path_env, |current| current.manpath.clone(), None);
    }

    /// Replaces `$PATH` and `$MANPATH` with the values the shell just reported.
    ///
    /// The generation grows when either value changed, and on the first report
    /// even when the values match `zdeck`'s startup environment.
    pub fn update_from_shell(&self, path_env: &str, manpath: Option<&str>) {
        let manpath = manpath.filter(|value| !value.is_empty()).map(str::to_owned);
        self.publish(path_env, |_| manpath, None);
    }

    /// Atomically publishes `$PATH`, `$MANPATH`, and `cwd` in one snapshot.
    ///
    /// Use this when a directory change arrived with a new `names_stamp`, so
    /// no reader ever pairs the new `cwd` with the previous repository's `$PATH`.
    pub fn update_from_shell_with_cwd(
        &self,
        path_env: &str,
        manpath: Option<&str>,
        cwd: Option<&str>,
    ) {
        let manpath = manpath.filter(|value| !value.is_empty()).map(str::to_owned);
        self.publish(path_env, |_| manpath, cwd);
    }

    /// Records the shell's working directory without changing the generation.
    ///
    /// Tool lookups that have no directory of their own (such as a directory
    /// jump or a command-info query) use it to reject executables planted in
    /// the repository the user is standing in. An empty `cwd` clears it.
    pub fn update_cwd(&self, cwd: &str) {
        let cwd = Some(cwd).filter(|dir| !dir.is_empty()).map(PathBuf::from);
        let mut guard = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if guard.cwd != cwd {
            *guard = Arc::new(PathSnapshot {
                cwd,
                ..PathSnapshot::clone(&guard)
            });
        }
    }

    /// Publishes a reported snapshot, deriving `$MANPATH` from the current one.
    fn publish(
        &self,
        path_env: &str,
        manpath: impl FnOnce(&PathSnapshot) -> Option<String>,
        cwd: Option<&str>,
    ) {
        let dirs = split_dirs(OsStr::new(path_env));
        let mut guard = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        let manpath = manpath(&guard);
        let next_cwd = cwd.map_or_else(
            || guard.cwd.clone(),
            |dir| (!dir.is_empty()).then(|| PathBuf::from(dir)),
        );
        if guard.reported
            && guard.path_env == path_env
            && guard.manpath == manpath
            && guard.cwd == next_cwd
        {
            return;
        }
        let bump = !guard.reported || guard.path_env != path_env || guard.manpath != manpath;
        let generation = if bump {
            guard.generation.saturating_add(1)
        } else {
            guard.generation
        };
        *guard = Arc::new(PathSnapshot {
            dirs,
            path_env: OsString::from(path_env),
            manpath,
            cwd: next_cwd,
            generation,
            reported: true,
        });
    }

    /// Returns the current snapshot. Its values always belong together.
    #[must_use]
    pub fn snapshot(&self) -> Arc<PathSnapshot> {
        Arc::clone(&self.inner.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Returns the live `$PATH` directories, or those `zdeck` was started with
    /// while the shell has not reported any.
    #[must_use]
    pub fn dirs(&self) -> Vec<PathBuf> {
        self.snapshot().dirs.clone()
    }

    /// Monotonic generation incremented whenever the live `$PATH` or
    /// `$MANPATH` changes, and when the shell first reports them.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.snapshot().generation
    }

    /// Whether the hosted shell has reported its live `$PATH` yet.
    #[must_use]
    pub fn is_reported(&self) -> bool {
        self.snapshot().reported
    }
}

/// Splits a `$PATH` value, dropping empty entries (which mean "here").
fn split_dirs(path_env: &OsStr) -> Vec<PathBuf> {
    env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect()
}
