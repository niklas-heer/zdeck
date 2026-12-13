//! Trust-prompted repository plugins from `<repo>/.zdeck/plugins/*.mr`.
//!
//! A repository can ship completer plugins, but nothing from a repository ever
//! runs until the user approves that exact file version. The pipeline is:
//!
//! 1. **Discovery** walks upward from the shell's `cwd` with `symlink_metadata`
//!    (never a `git` subprocess) to find the repository root and its Git common
//!    directory. Linked worktrees resolve their `.git` file and `commondir`, so
//!    every worktree of one repository shares approvals. Roots not owned by the
//!    effective uid are refused, which blocks a planted `/tmp/.git`.
//! 2. **Scanning** accepts only regular `*.mr` files owned by the effective uid,
//!    at most [`MAX_REPO_PLUGIN_BYTES`] each and [`MAX_REPO_PLUGINS`] in total.
//!    Symlinks (on `.zdeck`, `.zdeck/plugins`, or a plugin) and `.mrb` bytecode
//!    are refused.
//! 3. **Single read**: each file is opened once with `O_NOFOLLOW`, read into
//!    memory, and hashed. The hash keys the trust decision and the bytecode
//!    cache, and the very same bytes are compiled. Approving a pending plugin
//!    promotes the already-compiled program; the file is never reopened, so an
//!    edit between review and approval cannot swap in different code.
//! 4. **Ceiling**: repository plugins compile and run under
//!    [`CapabilityPolicy::repo_ceiling`] and must declare a non-empty
//!    `pub const COMMANDS`, so they never reach `ssh_hosts` or `env` and never
//!    run as wildcard completers.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use morrow::sha256::sha256_hex;
use morrow::{ReachSnapshot, reach_diff};
use rustix::fs::{Dir, Mode, OFlags, openat};
use zdeck_core::{PendingTrustPlugin, PluginStatus, TrustDecision};

use super::capabilities::CapabilityPolicy;
use super::iface::sanitize_display;
use super::runtime::{LoadedPlugin, PluginLimits, plugin_module_name};
use super::trust::{TrustKey, TrustStore, TrustStoreError};

/// Repository-relative directory scanned for plugins.
pub const REPO_PLUGIN_DIR: &str = ".zdeck/plugins";

/// Largest accepted repository plugin source (64 KiB).
pub const MAX_REPO_PLUGIN_BYTES: u64 = 65_536;

/// Most repository plugins considered per repository.
pub const MAX_REPO_PLUGINS: usize = 16;

/// Most directory entries inspected in `<repo>/.zdeck/plugins`.
const MAX_SCAN_ENTRIES: usize = 64;

/// Most scan issues reported per repository.
const MAX_SCAN_ISSUES: usize = 16;

/// Most commands declared by a single repository plugin.
const MAX_REPO_COMMANDS: usize = 16;

/// Longest command name accepted from a repository plugin.
const MAX_COMMAND_LEN: usize = 64;

/// Largest `.git` or `commondir` pointer file read during discovery.
const MAX_GIT_POINTER_BYTES: u64 = 4096;

/// Number of leading hex digits of a source hash shown in notices.
const SHORT_HASH_LEN: usize = 12;

/// A discovered Git repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoLocation {
    /// Working tree root (the directory holding `.git`).
    pub root: PathBuf,
    /// Canonical Git common directory, shared by all linked worktrees.
    pub git_common_dir: PathBuf,
}

/// One repository plugin file read exactly once into memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoPluginSource {
    /// Path relative to the repository root, e.g. `.zdeck/plugins/deploy.mr`.
    pub rel_path: String,
    /// Raw source bytes, exactly as hashed.
    pub bytes: Vec<u8>,
    /// Lowercase hex SHA-256 of `bytes`.
    pub source_sha256: String,
}

/// A plugin file that was refused during scanning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoScanIssue {
    /// Sanitized repository-relative path of the refused entry.
    pub rel_path: String,
    /// Why it was refused.
    pub reason: String,
}

/// Result of scanning one repository's plugin directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoScan {
    /// Accepted plugin sources, sorted by file name.
    pub files: Vec<RepoPluginSource>,
    /// Refused entries with reasons.
    pub issues: Vec<RepoScanIssue>,
}

/// Effective uid of this process.
fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Reads at most `cap` bytes from a regular file opened without following symlinks.
///
/// Refuses symlinks, non-regular files, files over `cap`, and files
/// not owned by the effective uid when `require_owner` is set.
fn read_regular_nofollow(path: &Path, cap: u64, require_owner: bool) -> Result<Vec<u8>, String> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|err| match err {
        rustix::io::Errno::LOOP => String::from("symlinks are not allowed"),
        other => io::Error::from(other).to_string(),
    })?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err(String::from("not a regular file"));
    }
    if require_owner && meta.uid() != euid() {
        return Err(String::from("not owned by the current user"));
    }
    if meta.len() > cap {
        return Err(format!("larger than {cap} bytes"));
    }
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > cap) {
        return Err(format!("larger than {cap} bytes"));
    }
    Ok(bytes)
}

/// Reads a `gitdir:`-style pointer file and resolves it against `base`.
fn read_pointer(path: &Path, prefix: &str, base: &Path) -> Option<PathBuf> {
    let bytes = read_regular_nofollow(path, MAX_GIT_POINTER_BYTES, false).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let line = text.lines().next()?.trim();
    let target = line.strip_prefix(prefix)?.trim();
    if target.is_empty() {
        return None;
    }
    let target = PathBuf::from(target);
    Some(if target.is_absolute() {
        target
    } else {
        base.join(target)
    })
}

/// Finds the Git repository containing `cwd` without running `git`.
///
/// Walks upward from `cwd` to the first `.git` entry. A `.git` directory is the
/// Git directory itself; a `.git` file (linked worktree or submodule) points to
/// it via `gitdir:`, and a `commondir` file inside it points to the shared
/// common directory. Returns `None` when there is no repository, when `.git` is
/// a symlink, when the root or `.git` is not owned by the effective uid, or
/// when the common directory cannot be resolved (fail closed).
#[must_use]
pub fn discover_repo(cwd: &Path) -> Option<RepoLocation> {
    if !cwd.is_absolute() {
        return None;
    }
    let uid = euid();
    for dir in cwd.ancestors() {
        let dot_git = dir.join(".git");
        let meta = match fs::symlink_metadata(&dot_git) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let file_type = meta.file_type();
        if file_type.is_symlink() || meta.uid() != uid {
            return None;
        }
        let root_meta = fs::symlink_metadata(dir).ok()?;
        if !root_meta.is_dir() || root_meta.uid() != uid {
            return None;
        }
        let git_dir = if file_type.is_dir() {
            dot_git
        } else if file_type.is_file() {
            read_pointer(&dot_git, "gitdir:", dir)?
        } else {
            return None;
        };
        let common = read_pointer(&git_dir.join("commondir"), "", &git_dir).unwrap_or(git_dir);
        let git_common_dir = fs::canonicalize(common).ok()?;
        return Some(RepoLocation {
            root: dir.to_path_buf(),
            git_common_dir,
        });
    }
    None
}

fn has_extension(name: &str, ext: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|found| found.to_str())
        .is_some_and(|found| found.eq_ignore_ascii_case(ext))
}

/// Opens a single owned subdirectory relative to `parent` with `O_DIRECTORY | O_NOFOLLOW`.
fn open_pinned_subdir(
    parent: &rustix::fd::OwnedFd,
    name: &str,
    label: &str,
    uid: u32,
    scan: &mut RepoScan,
) -> Option<rustix::fd::OwnedFd> {
    let fd = match openat(
        parent.as_fd(),
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return None,
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            scan.issues.push(RepoScanIssue {
                rel_path: label.to_owned(),
                reason: String::from("must be a real directory, not a symlink"),
            });
            return None;
        }
        Err(err) => {
            scan.issues.push(RepoScanIssue {
                rel_path: label.to_owned(),
                reason: io::Error::from(err).to_string(),
            });
            return None;
        }
    };
    if rustix::fs::fstat(&fd).map_or(true, |st| st.st_uid != uid) {
        scan.issues.push(RepoScanIssue {
            rel_path: label.to_owned(),
            reason: String::from("not owned by the current user"),
        });
        return None;
    }
    Some(fd)
}

/// Scans `<root>/.zdeck/plugins` for repository plugins via pinned descriptors.
///
/// Opens `.zdeck` and `.zdeck/plugins` with `O_DIRECTORY | O_NOFOLLOW` and reads
/// each `.mr` file via `openat` relative to the pinned directory descriptor.
#[must_use]
pub fn scan_repo_plugins(root: &Path) -> RepoScan {
    let mut scan = RepoScan::default();
    let uid = euid();
    let Ok(root_fd) = rustix::fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return scan;
    };
    let Some(zdeck_fd) = open_pinned_subdir(&root_fd, ".zdeck", ".zdeck", uid, &mut scan) else {
        return scan;
    };
    let Some(plugins_fd) =
        open_pinned_subdir(&zdeck_fd, "plugins", REPO_PLUGIN_DIR, uid, &mut scan)
    else {
        return scan;
    };
    let Ok(dir_iter) = Dir::read_from(&plugins_fd) else {
        return scan;
    };
    let mut names: Vec<String> = Vec::new();
    let mut seen_entries: usize = 0;
    for entry in dir_iter.flatten() {
        let raw_bytes = entry.file_name().to_bytes();
        if raw_bytes == b"." || raw_bytes == b".." {
            continue;
        }
        seen_entries = seen_entries.saturating_add(1);
        if seen_entries > MAX_SCAN_ENTRIES {
            if scan.issues.len() < MAX_SCAN_ISSUES {
                scan.issues.push(RepoScanIssue {
                    rel_path: String::from(REPO_PLUGIN_DIR),
                    reason: format!("directory has more than {MAX_SCAN_ENTRIES} entries"),
                });
            }
            break;
        }
        let Ok(name) = std::str::from_utf8(raw_bytes) else {
            if scan.issues.len() < MAX_SCAN_ISSUES {
                scan.issues.push(RepoScanIssue {
                    rel_path: format!(
                        "{REPO_PLUGIN_DIR}/{}",
                        sanitize_display(&String::from_utf8_lossy(raw_bytes))
                    ),
                    reason: String::from("file name is not valid UTF-8"),
                });
            }
            continue;
        };
        if has_extension(name, "mrb") {
            if scan.issues.len() < MAX_SCAN_ISSUES {
                scan.issues.push(RepoScanIssue {
                    rel_path: format!("{REPO_PLUGIN_DIR}/{}", sanitize_display(name)),
                    reason: String::from("bytecode plugins are not allowed in repositories"),
                });
            }
        } else if has_extension(name, "mr") {
            names.push(name.to_owned());
        }
    }
    names.sort();
    for (index, name) in names.into_iter().enumerate() {
        let rel_path = format!("{REPO_PLUGIN_DIR}/{name}");
        if index >= MAX_REPO_PLUGINS {
            if scan.issues.len() < MAX_SCAN_ISSUES {
                scan.issues.push(RepoScanIssue {
                    rel_path: sanitize_display(&rel_path),
                    reason: format!("more than {MAX_REPO_PLUGINS} repository plugins"),
                });
            }
            continue;
        }
        match read_regular_nofollow_at(&plugins_fd, &name, MAX_REPO_PLUGIN_BYTES, true) {
            Ok(bytes) => {
                let source_sha256 = sha256_hex(&bytes);
                scan.files.push(RepoPluginSource {
                    rel_path,
                    bytes,
                    source_sha256,
                });
            }
            Err(reason) => {
                if scan.issues.len() < MAX_SCAN_ISSUES {
                    scan.issues.push(RepoScanIssue {
                        rel_path: sanitize_display(&rel_path),
                        reason,
                    });
                }
            }
        }
    }
    scan
}

/// Reads at most `cap` bytes from a regular file opened via `openat` relative
/// to `dir_fd` with `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`.
fn read_regular_nofollow_at(
    dir_fd: &rustix::fd::OwnedFd,
    name: &str,
    cap: u64,
    require_owner: bool,
) -> Result<Vec<u8>, String> {
    let fd = openat(
        dir_fd.as_fd(),
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|err| match err {
        rustix::io::Errno::LOOP => String::from("symlinks are not allowed"),
        other => io::Error::from(other).to_string(),
    })?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err(String::from("not a regular file"));
    }
    if require_owner && meta.uid() != euid() {
        return Err(String::from("not owned by the current user"));
    }
    if meta.len() > cap {
        return Err(format!("larger than {cap} bytes"));
    }
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > cap) {
        return Err(format!("larger than {cap} bytes"));
    }
    Ok(bytes)
}

/// Immutable snapshot of approved repository plugins bound to their repository root.
#[derive(Debug, Clone)]
pub struct RepoSnapshot {
    /// Repository root these plugins belong to (`None` when empty).
    pub repo_root: Option<PathBuf>,
    /// Approved plugins for `repo_root`.
    pub plugins: Arc<[Arc<LoadedPlugin>]>,
}

impl Default for RepoSnapshot {
    fn default() -> Self {
        Self {
            repo_root: None,
            plugins: Arc::from(Vec::new()),
        }
    }
}

impl RepoSnapshot {
    /// Returns `true` when `cwd` lies inside the repository this snapshot belongs to,
    /// preventing approved plugins from one repository from ever running against
    /// another repository during an asynchronous directory switch.
    #[must_use]
    pub fn matches_cwd(&self, cwd: &str) -> bool {
        let Some(root) = self.repo_root.as_deref() else {
            return false;
        };
        let path = Path::new(cwd);
        if path.starts_with(root) {
            return true;
        }
        fs::canonicalize(path).is_ok_and(|canon| canon.starts_with(root))
    }

    /// Returns `true` when no approved plugins are present.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Number of approved plugins.
    #[must_use]
    pub fn len(&self) -> usize {
        self.plugins.len()
    }
}

/// Lock-protected snapshot of approved repository plugins, shared between the
/// repository plugin manager and the completion provider, together with the
/// capability policy they run under.
#[derive(Debug)]
pub struct RepoLayer {
    policy: CapabilityPolicy,
    state: RwLock<RepoSnapshot>,
}

impl Default for RepoLayer {
    fn default() -> Self {
        Self::new(&CapabilityPolicy::repo_ceiling())
    }
}

impl RepoLayer {
    /// Creates an empty layer whose plugins run under `policy` clamped to
    /// [`CapabilityPolicy::repo_ceiling`].
    #[must_use]
    pub fn new(policy: &CapabilityPolicy) -> Self {
        Self {
            policy: clamp_to_ceiling(policy),
            state: RwLock::new(RepoSnapshot::default()),
        }
    }

    /// Capability policy repository plugins compile and run under.
    #[must_use]
    pub const fn policy(&self) -> &CapabilityPolicy {
        &self.policy
    }

    /// Returns the current approved plugin snapshot bound to its repository root.
    #[must_use]
    pub fn snapshot(&self) -> RepoSnapshot {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Atomically replaces the approved plugin set and its owning repository root.
    pub fn replace(&self, repo_root: Option<PathBuf>, plugins: Vec<Arc<LoadedPlugin>>) {
        let root = if plugins.is_empty() { None } else { repo_root };
        *self.state.write().unwrap_or_else(PoisonError::into_inner) = RepoSnapshot {
            repo_root: root,
            plugins: plugins.into(),
        };
    }

    /// Number of approved plugins.
    #[must_use]
    pub fn len(&self) -> usize {
        self.snapshot().len()
    }

    /// Returns `true` when no repository plugin is approved.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.snapshot().is_empty()
    }
}

/// Intersects `policy` with [`CapabilityPolicy::repo_ceiling`]; repository
/// plugins never read environment variables.
fn clamp_to_ceiling(policy: &CapabilityPolicy) -> CapabilityPolicy {
    let ceiling = CapabilityPolicy::repo_ceiling();
    CapabilityPolicy {
        allowed: policy
            .allowed
            .intersection(&ceiling.allowed)
            .copied()
            .collect(),
        allowed_env: std::collections::BTreeSet::new(),
        require_declared_reads: true,
    }
}

/// Failure while applying a trust decision.
#[derive(Debug)]
pub enum ResolveTrustError {
    /// No pending plugin has this identifier (already resolved or rescanned away).
    UnknownPlugin(String),
    /// The decision applies for this session but could not be persisted.
    Persist(TrustStoreError),
}

impl fmt::Display for ResolveTrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPlugin(_) => f.write_str("no pending repository plugin with that id"),
            Self::Persist(err) => write!(f, "trust decision kept for this session only: {err}"),
        }
    }
}

impl std::error::Error for ResolveTrustError {}

/// A compiled plugin awaiting the user's decision, holding the exact program
/// that approval would activate.
#[derive(Debug, Clone)]
struct PendingRepoPlugin {
    summary: PendingTrustPlugin,
    key: TrustKey,
    plugin: Arc<LoadedPlugin>,
}

/// Discovers, audits, and activates trust-gated repository plugins.
#[derive(Debug)]
pub struct RepoPluginManager {
    store: TrustStore,
    cache_dir: Option<PathBuf>,
    limits: PluginLimits,
    layer: Arc<RepoLayer>,
    repo: Option<RepoLocation>,
    active: BTreeMap<String, Arc<LoadedPlugin>>,
    pending: BTreeMap<String, PendingRepoPlugin>,
    notices: Vec<String>,
}

impl RepoPluginManager {
    /// Creates a manager persisting decisions in `store` and caching bytecode
    /// under `<cache_dir>/repo/<source_sha256>.mrbc`.
    #[must_use]
    pub fn new(store: TrustStore, cache_dir: Option<PathBuf>, limits: PluginLimits) -> Self {
        Self {
            store,
            cache_dir,
            limits,
            layer: Arc::new(RepoLayer::default()),
            repo: None,
            active: BTreeMap::new(),
            pending: BTreeMap::new(),
            notices: Vec::new(),
        }
    }

    /// Narrows the repository capability ceiling to what `user` also allows,
    /// so a user who disabled a capability never gets it back from a repo.
    ///
    /// Call before the first [`Self::sync`]; it starts a fresh, empty layer.
    #[must_use]
    pub fn with_user_policy(mut self, user: &CapabilityPolicy) -> Self {
        self.layer = Arc::new(RepoLayer::new(user));
        self.active.clear();
        self.pending.clear();
        self
    }

    /// Shared layer of approved plugins, to attach to a `PluginProvider`.
    #[must_use]
    pub fn layer(&self) -> Arc<RepoLayer> {
        Arc::clone(&self.layer)
    }

    /// The trust store backing this manager.
    #[must_use]
    pub const fn store(&self) -> &TrustStore {
        &self.store
    }

    /// Repository discovered by the last [`Self::sync`], if any.
    #[must_use]
    pub const fn repo(&self) -> Option<&RepoLocation> {
        self.repo.as_ref()
    }

    /// Approved, active repository plugins in deterministic order.
    #[must_use]
    pub fn active_plugins(&self) -> Vec<Arc<LoadedPlugin>> {
        self.active.values().cloned().collect()
    }

    /// Plugins awaiting the user's decision.
    #[must_use]
    pub fn pending(&self) -> Vec<PendingTrustPlugin> {
        self.pending
            .values()
            .map(|entry| entry.summary.clone())
            .collect()
    }

    /// Sanitized notices from the last sync or decision.
    #[must_use]
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// Builds the status snapshot for `zdeck-core`, given whether the base
    /// (user and built-in) plugin layer is active and how many it loaded.
    #[must_use]
    pub fn status(&self, base_active: bool, base_loaded: usize) -> PluginStatus {
        PluginStatus {
            active: base_active || !self.active.is_empty(),
            loaded_count: base_loaded.saturating_add(self.active.len()),
            pending_trust: self.pending(),
            task_manifest_cwd: None,
            notices: self.notices.clone(),
        }
    }

    /// Rediscovers the repository for `cwd` and rebuilds the active and
    /// pending plugin sets from one fresh read of each plugin file.
    pub fn sync(&mut self, cwd: &Path) {
        self.notices.clear();
        let Some(repo) = discover_repo(cwd) else {
            self.repo = None;
            self.active.clear();
            self.pending.clear();
            self.publish();
            return;
        };
        let scan = scan_repo_plugins(&repo.root);
        for issue in &scan.issues {
            self.notices.push(format!(
                "{}: {}",
                issue.rel_path,
                sanitize_display(&issue.reason)
            ));
        }
        let common = repo.git_common_dir.to_string_lossy().into_owned();
        let persisted = self.store.load_persisted();
        let mut active = BTreeMap::new();
        let mut pending = BTreeMap::new();
        for file in scan.files {
            let key = TrustKey::new(
                common.clone(),
                file.rel_path.clone(),
                file.source_sha256.clone(),
            );
            let id = key.id();
            let decision = self
                .store
                .session_decision(&key)
                .or_else(|| persisted.get(&key).copied());
            match decision {
                Some(TrustDecision::Deny) => {}
                Some(TrustDecision::AllowSession | TrustDecision::AllowAlways) => {
                    if let Some(existing) = self.active.remove(&id) {
                        active.insert(id, existing);
                        continue;
                    }
                    match self.compile(&repo, &file, true) {
                        Ok(plugin) => {
                            active.insert(id, Arc::new(plugin));
                        }
                        Err(reason) => self.push_notice(&file, &reason),
                    }
                }
                None => {
                    if let Some(existing) = self.pending.remove(&id) {
                        pending.insert(id, existing);
                        continue;
                    }
                    // Do not write bytecode caches for unapproved plugins.
                    match self.compile(&repo, &file, false) {
                        Ok(plugin) => {
                            let prev_snap =
                                self.store.latest_approved_snapshot(&common, &file.rel_path);
                            let permission_diff = prev_snap
                                .as_deref()
                                .and_then(|json| ReachSnapshot::from_json(json).ok())
                                .map(|old_snap| {
                                    format_permission_diff(&old_snap, &plugin.reach_snapshot())
                                });
                            let summary =
                                pending_summary(&id, &repo, &file, &plugin, permission_diff);
                            pending.insert(
                                id,
                                PendingRepoPlugin {
                                    summary,
                                    key,
                                    plugin: Arc::new(plugin),
                                },
                            );
                        }
                        Err(reason) => self.push_notice(&file, &reason),
                    }
                }
            }
        }
        self.active = active;
        self.pending = pending;
        self.repo = Some(repo);
        self.publish();
    }

    /// Applies `decision` to the pending plugin `id`.
    ///
    /// Approval promotes the exact program compiled during [`Self::sync`]; the
    /// file is never read again. `Deny` drops it. The decision is recorded in
    /// the trust store either way.
    ///
    /// # Errors
    ///
    /// Returns [`ResolveTrustError::UnknownPlugin`] when `id` is not pending,
    /// and [`ResolveTrustError::Persist`] when an `AllowAlways` or `Deny`
    /// decision could not be written (it still applies for this session).
    pub fn resolve_trust(
        &mut self,
        id: &str,
        decision: TrustDecision,
    ) -> Result<(), ResolveTrustError> {
        let entry = self
            .pending
            .remove(id)
            .ok_or_else(|| ResolveTrustError::UnknownPlugin(id.to_owned()))?;
        let snapshot_json = matches!(
            decision,
            TrustDecision::AllowSession | TrustDecision::AllowAlways
        )
        .then(|| entry.plugin.reach_snapshot().to_json());
        let persisted = self
            .store
            .record_with_snapshot(&entry.key, decision, snapshot_json);
        if matches!(
            decision,
            TrustDecision::AllowSession | TrustDecision::AllowAlways
        ) {
            if decision == TrustDecision::AllowAlways
                && let Some(dir) = self.cache_dir.as_ref()
            {
                let cache_file = dir
                    .join("repo")
                    .join(format!("{}.mrbc", entry.key.source_sha256));
                entry.plugin.write_cache(&cache_file);
            }
            self.active.insert(id.to_owned(), entry.plugin);
        }
        self.publish();
        match persisted {
            Ok(()) => Ok(()),
            Err(err) => {
                let notice = sanitize_display(&format!("{}: {err}", entry.summary.rel_path));
                self.notices.push(notice);
                Err(ResolveTrustError::Persist(err))
            }
        }
    }

    fn push_notice(&mut self, file: &RepoPluginSource, reason: &str) {
        self.notices.push(sanitize_display(&format!(
            "{} ({}): {reason}",
            file.rel_path,
            short_hash(&file.source_sha256)
        )));
    }

    fn publish(&self) {
        let root = self
            .repo
            .as_ref()
            .map(|loc| fs::canonicalize(&loc.root).unwrap_or_else(|_| loc.root.clone()));
        self.layer
            .replace(root, self.active.values().cloned().collect());
    }

    /// Compiles the in-memory source under the repository ceiling.
    fn compile(
        &self,
        repo: &RepoLocation,
        file: &RepoPluginSource,
        use_cache: bool,
    ) -> Result<LoadedPlugin, String> {
        let source = std::str::from_utf8(&file.bytes)
            .map_err(|_| String::from("source is not valid UTF-8"))?;
        let name = plugin_module_name(Path::new(&file.rel_path));
        let origin = repo.root.join(&file.rel_path);
        let cache_file = if use_cache {
            self.cache_dir.as_ref().map(|dir| {
                dir.join("repo")
                    .join(format!("{}.mrbc", file.source_sha256))
            })
        } else {
            None
        };
        let plugin = LoadedPlugin::from_source_cached(
            name,
            source,
            Some(&origin),
            cache_file.as_deref(),
            self.layer.policy(),
            &self.limits,
        )
        .map_err(|err| first_line(&err.human_message()))?;
        let Some(commands) = plugin.commands() else {
            return Err(String::from(
                "repository plugins must declare a non-empty `pub const COMMANDS`",
            ));
        };
        if commands.is_empty() || commands.len() > MAX_REPO_COMMANDS {
            return Err(format!(
                "repository plugins must declare 1..={MAX_REPO_COMMANDS} `COMMANDS`"
            ));
        }
        if commands.iter().any(|cmd| !is_valid_repo_command(cmd)) {
            return Err(String::from(
                "repository `COMMANDS` entries must be ASCII command names ([A-Za-z0-9._+:-])",
            ));
        }
        Ok(plugin)
    }
}

fn is_valid_repo_command(cmd: &str) -> bool {
    !cmd.is_empty()
        && cmd.len() <= MAX_COMMAND_LEN
        && cmd
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b':' | b'-'))
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

fn short_hash(sha: &str) -> &str {
    sha.get(..SHORT_HASH_LEN).unwrap_or(sha)
}

fn format_permission_diff(old: &ReachSnapshot, new: &ReachSnapshot) -> String {
    let diff = reach_diff(old, new, Some(super::iface::COMPLETE_EXPORT));
    let mut parts = Vec::new();
    if !diff.added_edges.is_empty() {
        let added: Vec<&str> = diff
            .added_edges
            .iter()
            .map(|edge| {
                edge.extern_name
                    .strip_prefix("zdeck.")
                    .unwrap_or(&edge.extern_name)
            })
            .collect();
        parts.push(format!("+caps {}", added.join(",")));
    }
    if !diff.removed_edges.is_empty() {
        let removed: Vec<&str> = diff
            .removed_edges
            .iter()
            .map(|edge| {
                edge.extern_name
                    .strip_prefix("zdeck.")
                    .unwrap_or(&edge.extern_name)
            })
            .collect();
        parts.push(format!("-caps {}", removed.join(",")));
    }
    if !diff.signature_changes.is_empty() {
        parts.push(String::from("sig changed"));
    }
    if parts.is_empty() {
        String::from("caps unchanged")
    } else {
        sanitize_display(&parts.join(" "))
    }
}

fn pending_summary(
    id: &str,
    repo: &RepoLocation,
    file: &RepoPluginSource,
    plugin: &LoadedPlugin,
    permission_diff: Option<String>,
) -> PendingTrustPlugin {
    let audit = plugin.audit();
    PendingTrustPlugin {
        id: id.to_owned(),
        repo_root: sanitize_display(&repo.root.to_string_lossy()),
        rel_path: sanitize_display(&file.rel_path),
        source_sha256: file.source_sha256.clone(),
        commands: audit
            .commands
            .iter()
            .flatten()
            .map(|command| sanitize_display(command))
            .collect(),
        capabilities: audit
            .capabilities
            .iter()
            .map(|cap| {
                let name = cap.name();
                name.strip_prefix("zdeck.").unwrap_or(name).to_owned()
            })
            .collect(),
        reads: audit
            .reads
            .iter()
            .map(|read| sanitize_display(read))
            .collect(),
        permission_diff,
    }
}
