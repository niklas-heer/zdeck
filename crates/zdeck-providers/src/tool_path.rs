//! Safe lookup of external tools on the hosted shell's live `$PATH`.
//!
//! `zdeck` runs tools such as `git`, `carapace`, and `zoxide` while the user
//! types, so the lookup must not follow a live `$PATH` entry into code a
//! cloned repository controls. [`resolve_trusted_tool`] walks the absolute
//! entries in order and skips every executable that fails a check:
//!
//! - the `$PATH` directory, the canonical executable, and that executable's
//!   directory must belong to root or the current user and not be
//!   world-writable (the same file checks as the Cobra probe);
//! - neither the `$PATH` directory nor the canonical executable may lie inside
//!   the working directory or a Git repository around it.
//!
//! `/`, the home directory, and its ancestors are never treated as such a
//! workspace: they are where the user's own tools live, so `cd ~` must not
//! hide `~/.local/bin`.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::cobra::trust::{check_binary, check_directory};
use crate::knowledge::shared_path::{PathSnapshot, SharedPath};

/// Child `PATH` used when no live entry is acceptable. An empty `PATH` would
/// make the child search its working directory.
const FALLBACK_CHILD_PATH: &str = "/usr/bin:/bin";

/// Finds the first safe executable called `name` on the live `$PATH`.
///
/// Returns the path as found on `$PATH`, not its symlink target, so tools that
/// dispatch on their own name and unversioned Homebrew links keep working. The
/// target itself passed every check. Unsafe matches are skipped in favour of
/// later entries.
///
/// `cwd` is the directory the query is about; without one, the snapshot's
/// [`PathSnapshot::cwd`] applies.
#[must_use]
pub fn resolve_trusted_tool(
    name: &str,
    snapshot: &PathSnapshot,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let workspace = Workspace::around(cwd.or_else(|| snapshot.cwd()), home_dir().as_deref());
    resolve_in(name, snapshot.dirs(), &workspace)
}

/// Builds the `PATH` for a tool `zdeck` runs on its own initiative.
///
/// This keeps only absolute `$PATH` directories that pass the directory trust
/// checks (owned by root or the current user, not world-writable) and lie
/// outside the workspace around `cwd` (or [`PathSnapshot::cwd`]), because the
/// tool may look up helpers such as `git` by name.
#[must_use]
pub fn trusted_child_path(snapshot: &PathSnapshot, cwd: Option<&Path>) -> OsString {
    let workspace = Workspace::around(cwd.or_else(|| snapshot.cwd()), home_dir().as_deref());
    let uid = rustix::process::geteuid().as_raw();
    child_path_in(snapshot.dirs(), &workspace, uid)
}

/// Whether `candidate`, found in the `$PATH` entry `dir`, passes every check
/// [`resolve_trusted_tool`] applies, for a query about `cwd`.
///
/// Unlike [`resolve_trusted_tool`] this judges one given match, so a caller
/// can refuse the executable the shell would really run instead of falling
/// through to a later, different one.
pub(crate) fn is_trusted_candidate(dir: &Path, candidate: &Path, cwd: Option<&Path>) -> bool {
    let workspace = Workspace::around(cwd, home_dir().as_deref());
    let uid = rustix::process::geteuid().as_raw();
    is_trusted(dir, candidate, &workspace, uid)
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

fn resolve_in(name: &str, dirs: &[PathBuf], workspace: &Workspace) -> Option<PathBuf> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
        return None;
    }
    let uid = rustix::process::geteuid().as_raw();
    dirs.iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| (dir, dir.join(name)))
        .find(|(dir, candidate)| {
            is_executable_file(candidate) && is_trusted(dir, candidate, workspace, uid)
        })
        .map(|(_, candidate)| candidate)
}

fn child_path_in(dirs: &[PathBuf], workspace: &Workspace, uid: u32) -> OsString {
    let kept = dirs
        .iter()
        .filter(|dir| is_trusted_dir(dir, workspace, uid));
    env::join_paths(kept)
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| OsString::from(FALLBACK_CHILD_PATH))
}

/// Whether a `$PATH` directory is safe for child helper lookups.
fn is_trusted_dir(dir: &Path, workspace: &Workspace, uid: u32) -> bool {
    if !dir.is_absolute() || workspace.contains(dir) {
        return false;
    }
    let Ok(canonical_dir) = fs::canonicalize(dir) else {
        return false;
    };
    !workspace.contains(&canonical_dir) && check_directory(&canonical_dir, uid).is_ok()
}

/// Whether `candidate` in the `$PATH` entry `dir` passes every check.
fn is_trusted(dir: &Path, candidate: &Path, workspace: &Workspace, uid: u32) -> bool {
    let (Ok(canonical_dir), Ok(target)) = (fs::canonicalize(dir), fs::canonicalize(candidate))
    else {
        return false;
    };
    let (Some(target_dir), Ok(metadata)) = (target.parent(), fs::metadata(&target)) else {
        return false;
    };
    check_directory(&canonical_dir, uid).is_ok()
        && check_directory(target_dir, uid).is_ok()
        && check_binary(&target, &metadata, uid).is_ok()
        && !workspace.contains(dir)
        && !workspace.contains(&target)
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Directories whose contents may come from a repository: the working
/// directory and every ancestor holding a `.git` entry, both as given and with
/// symlinks resolved.
#[derive(Debug, Default)]
struct Workspace {
    roots: Vec<PathBuf>,
}

impl Workspace {
    fn around(cwd: Option<&Path>, home: Option<&Path>) -> Self {
        let Some(cwd) = cwd.filter(|dir| !dir.as_os_str().is_empty()) else {
            return Self::default();
        };
        let canonical_home = home.and_then(|dir| fs::canonicalize(dir).ok());
        let is_broad = |root: &Path| {
            root.parent().is_none()
                || home.is_some_and(|dir| dir.starts_with(root))
                || canonical_home
                    .as_deref()
                    .is_some_and(|dir| dir.starts_with(root))
        };
        // A deleted working directory still has a repository around it.
        let resolved = cwd
            .ancestors()
            .filter(|dir| !dir.as_os_str().is_empty())
            .find_map(|dir| Some((dir == cwd, fs::canonicalize(dir).ok()?)));
        let as_given = Some((true, cwd.to_path_buf())).filter(|(_, dir)| dir.is_absolute());
        let mut roots: Vec<PathBuf> = Vec::new();
        for (is_cwd, start) in as_given.into_iter().chain(resolved) {
            for dir in start.ancestors() {
                let is_root = (is_cwd && dir == start) || dir.join(".git").exists();
                if is_root && !is_broad(dir) && !roots.iter().any(|root| root == dir) {
                    roots.push(dir.to_path_buf());
                }
            }
        }
        Self { roots }
    }

    /// Whether `path` lies inside the workspace, as given or once resolved.
    fn contains(&self, path: &Path) -> bool {
        if self.roots.is_empty() {
            return false;
        }
        let inside = |path: &Path| self.roots.iter().any(|root| path.starts_with(root));
        inside(path) || fs::canonicalize(path).is_ok_and(|resolved| inside(&resolved))
    }
}

/// How a provider finds its external tool.
///
/// An injected executable always wins. Otherwise the tool is resolved safely
/// from the live [`SharedPath`], or by plain name when none was attached.
#[derive(Debug, Clone)]
pub(crate) struct ToolLocator {
    name: &'static str,
    injected: Option<PathBuf>,
    shared_path: Option<SharedPath>,
}

/// A tool ready to run, with the environment it was resolved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocatedTool {
    /// Executable path, or the bare name without a [`SharedPath`].
    pub program: PathBuf,
    /// `PATH` for the child; `None` inherits `zdeck`'s own.
    pub child_path: Option<OsString>,
    /// [`SharedPath`] generation the tool was resolved from.
    pub generation: Option<u64>,
}

impl LocatedTool {
    /// The child `PATH`, if it must be set.
    pub(crate) fn child_path(&self) -> Option<&OsStr> {
        self.child_path.as_deref()
    }
}

impl ToolLocator {
    pub(crate) const fn new(name: &'static str) -> Self {
        Self {
            name,
            injected: None,
            shared_path: None,
        }
    }

    /// Runs `program` without any lookup.
    pub(crate) fn inject(&mut self, program: impl Into<PathBuf>) {
        self.injected = Some(program.into());
    }

    pub(crate) fn attach(&mut self, shared_path: SharedPath) {
        self.shared_path = Some(shared_path);
    }

    /// Current [`SharedPath`] generation, if one is attached.
    pub(crate) fn generation(&self) -> Option<u64> {
        self.shared_path.as_ref().map(SharedPath::generation)
    }

    /// Locates the tool for a query about `cwd`; an empty `cwd` is unknown.
    ///
    /// Returns `None` when the live `$PATH` has no safe match.
    pub(crate) fn locate(&self, cwd: Option<&str>) -> Option<LocatedTool> {
        let Some(shared_path) = &self.shared_path else {
            return Some(LocatedTool {
                program: self
                    .injected
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(self.name)),
                child_path: None,
                generation: None,
            });
        };
        let snapshot = shared_path.snapshot();
        let cwd = cwd.filter(|dir| !dir.is_empty()).map(Path::new);
        let workspace = Workspace::around(cwd.or_else(|| snapshot.cwd()), home_dir().as_deref());
        let program = match &self.injected {
            Some(program) => program.clone(),
            None => resolve_in(self.name, snapshot.dirs(), &workspace)?,
        };
        let uid = rustix::process::geteuid().as_raw();
        Some(LocatedTool {
            program,
            child_path: Some(child_path_in(snapshot.dirs(), &workspace, uid)),
            generation: Some(snapshot.generation()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home directory with `.local/bin/tool` and a project next to it.
    fn home_with_tool() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(tmp.path()).unwrap();
        let bin = home.join(".local/bin");
        fs::create_dir_all(&bin).unwrap();
        let tool = bin.join("tool");
        fs::write(&tool, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        (tmp, home, bin)
    }

    #[test]
    fn home_and_root_are_not_workspaces() {
        let (_tmp, home, bin) = home_with_tool();
        // Even a home directory kept in Git keeps its tools.
        fs::create_dir(home.join(".git")).unwrap();
        let project = home.join("project");
        fs::create_dir(&project).unwrap();
        let dirs = [bin.clone()];
        let uid = rustix::process::geteuid().as_raw();
        for cwd in [home.as_path(), Path::new("/"), project.as_path()] {
            let workspace = Workspace::around(Some(cwd), Some(&home));
            assert_eq!(
                resolve_in("tool", &dirs, &workspace),
                Some(bin.join("tool")),
                "{cwd:?}"
            );
            assert_eq!(
                child_path_in(&dirs, &workspace, uid),
                bin.as_os_str(),
                "{cwd:?}"
            );
        }
    }

    #[test]
    fn same_directory_is_a_workspace_for_someone_elses_home() {
        let (_tmp, dir, bin) = home_with_tool();
        let workspace = Workspace::around(Some(&dir), Some(Path::new("/nonexistent/home")));
        let uid = rustix::process::geteuid().as_raw();
        assert_eq!(
            resolve_in("tool", std::slice::from_ref(&bin), &workspace),
            None
        );
        assert_eq!(child_path_in(&[bin], &workspace, uid), FALLBACK_CHILD_PATH);
    }

    #[test]
    fn deleted_working_directory_still_belongs_to_its_repository() {
        let (_tmp, dir, bin) = home_with_tool();
        fs::create_dir(dir.join(".git")).unwrap();
        let gone = dir.join("gone/deeper");
        let workspace = Workspace::around(Some(&gone), Some(Path::new("/nonexistent/home")));
        assert_eq!(resolve_in("tool", &[bin], &workspace), None);
    }

    #[test]
    fn foreign_owner_is_rejected() {
        let (_tmp, _home, bin) = home_with_tool();
        let stranger = rustix::process::geteuid().as_raw().wrapping_add(1);
        let workspace = Workspace::default();
        let tool = bin.join("tool");
        if rustix::process::geteuid().is_root() {
            return;
        }
        assert!(!is_trusted(&bin, &tool, &workspace, stranger));
        assert_eq!(
            child_path_in(&[bin], &workspace, stranger),
            FALLBACK_CHILD_PATH
        );
    }

    #[test]
    fn child_path_rejects_world_writable_and_unsafe_symlink_dirs() {
        let (_tmp, home, safe_bin) = home_with_tool();
        let world_writable = home.join("world-bin");
        fs::create_dir_all(&world_writable).unwrap();
        fs::set_permissions(&world_writable, fs::Permissions::from_mode(0o777)).unwrap();
        let link_to_unsafe = home.join("link-unsafe");
        std::os::unix::fs::symlink(&world_writable, &link_to_unsafe).unwrap();

        let uid = rustix::process::geteuid().as_raw();
        let workspace = Workspace::default();
        let result = child_path_in(
            &[world_writable, link_to_unsafe, safe_bin.clone()],
            &workspace,
            uid,
        );
        assert_eq!(result, safe_bin.as_os_str());
    }
}
