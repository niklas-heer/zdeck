//! Filesystem locations and limits the package backends work with.

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a catalog is served before its source files are checked again.
const RECHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Deadline for one package manager subprocess.
const TOOL_TIMEOUT: Duration = Duration::from_secs(3);

/// Where package databases and caches live on this machine.
///
/// [`PackagesEnv::from_process`] describes the real system. Tests use
/// [`PackagesEnv::isolated`], which never looks outside one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagesEnv {
    /// Directory that stands in for `/`.
    pub root: PathBuf,
    /// The user's home directory.
    pub home: Option<PathBuf>,
    /// `$XDG_CACHE_HOME`, if set.
    pub xdg_cache_home: Option<PathBuf>,
    /// `$XDG_STATE_HOME`, if set.
    pub xdg_state_home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`, if set.
    pub xdg_data_home: Option<PathBuf>,
    /// `$HOMEBREW_CACHE`, if set.
    pub homebrew_cache: Option<PathBuf>,
    /// `$HOMEBREW_PREFIX`, if set.
    pub homebrew_prefix: Option<PathBuf>,
    /// How long a catalog is served before its source files are checked again.
    pub recheck_interval: Duration,
    /// Deadline for one package manager subprocess.
    pub tool_timeout: Duration,
}

impl PackagesEnv {
    /// Reads the locations from the environment `zdeck` was started with.
    #[must_use]
    pub fn from_process() -> Self {
        let dir = |name: &str| {
            env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        Self {
            root: PathBuf::from("/"),
            home: dir("HOME"),
            xdg_cache_home: dir("XDG_CACHE_HOME"),
            xdg_state_home: dir("XDG_STATE_HOME"),
            xdg_data_home: dir("XDG_DATA_HOME"),
            homebrew_cache: dir("HOMEBREW_CACHE"),
            homebrew_prefix: dir("HOMEBREW_PREFIX"),
            recheck_interval: RECHECK_INTERVAL,
            tool_timeout: TOOL_TIMEOUT,
        }
    }

    /// Describes a system that lives entirely below `root`, with its home
    /// directory at `<root>/home`.
    #[must_use]
    pub fn isolated(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            home: Some(root.join("home")),
            root,
            xdg_cache_home: None,
            xdg_state_home: None,
            xdg_data_home: None,
            homebrew_cache: None,
            homebrew_prefix: None,
            recheck_interval: RECHECK_INTERVAL,
            tool_timeout: TOOL_TIMEOUT,
        }
    }

    /// The system path `/<path>`, below [`Self::root`].
    pub(super) fn system(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    /// User cache directories, preferred first.
    pub(super) fn cache_dirs(&self) -> Vec<PathBuf> {
        self.user_dirs(self.xdg_cache_home.as_deref(), ".cache")
    }

    /// User state directories, preferred first.
    pub(super) fn state_dirs(&self) -> Vec<PathBuf> {
        self.user_dirs(self.xdg_state_home.as_deref(), ".local/state")
    }

    /// User data directories, preferred first.
    pub(super) fn data_dirs(&self) -> Vec<PathBuf> {
        self.user_dirs(self.xdg_data_home.as_deref(), ".local/share")
    }

    fn user_dirs(&self, configured: Option<&Path>, default: &str) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = configured
            .map(Path::to_path_buf)
            .into_iter()
            .chain(self.home.as_ref().map(|home| home.join(default)))
            .collect();
        dirs.dedup();
        dirs
    }
}
