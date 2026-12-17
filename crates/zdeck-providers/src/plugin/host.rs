//! Host capability backend for Morrow plugins (`git_branches`, `git_remotes`,
//! `env`, `read_project_file`, `ssh_hosts`).
//!
//! Real OS/Git queries use [`SystemPluginHost`], which runs bounded, hardened
//! `git` subprocesses honoring [`CancelToken`], reads only allowlisted
//! environment variables, reads project files through the confined
//! [`super::fs_safe`] reader, and parses SSH aliases with [`super::ssh_hosts`].
//! Tests inject deterministic [`PluginHost`] doubles.

use std::path::PathBuf;
use std::time::Duration;

use morrow::{HostError, HostValue, IntoValue};

use crate::CancelToken;
use crate::knowledge::shared_path::SharedPath;
use crate::pool::BoundedCommand;
use crate::tool_path::ToolLocator;

use super::bindings::ExternCall;
use super::capabilities::CapabilityPolicy;
use super::fs_safe::{
    ProjectFileCache, locate_project_file, project_root_depth, read_project_file,
};
use super::ssh_hosts::read_ssh_hosts;

/// Wall-clock budget for one host `git` helper call.
pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_millis(300);

/// Maximum stdout accepted from a host `git` helper call.
const MAX_GIT_STDOUT_BYTES: usize = 256 * 1024;

/// Maximum branches or remotes returned to a plugin per call.
const MAX_GIT_REFS: usize = 256;

/// Fuel charged when a plugin calls `zdeck.git_branches`.
pub const GIT_BRANCHES_FUEL: u64 = 500;

/// Fuel charged when a plugin calls `zdeck.git_remotes`.
pub const GIT_REMOTES_FUEL: u64 = 250;

/// Fuel charged when a plugin calls `zdeck.env`.
pub const ENV_FUEL: u64 = 20;

/// Base fuel charged when a plugin calls `zdeck.read_project_file`.
pub const READ_PROJECT_FILE_FUEL: u64 = 300;

/// Fuel charged when a plugin calls `zdeck.ssh_hosts`.
pub const SSH_HOSTS_FUEL: u64 = 200;

/// Host-owned execution scope passed to [`dispatch_host_call`].
///
/// Prevents a plugin from escaping the active query's working directory or
/// reading undeclared project files.
#[derive(Debug, Clone, Copy)]
pub struct HostScope<'a> {
    /// Trusted working directory of the active completion query.
    pub cwd: &'a str,
    /// Optional allowlist of declared `pub const READS` filenames enforced on
    /// `read_project_file` calls (when `Some`, undeclared names are denied).
    pub allowed_reads: Option<&'a [String]>,
}

/// Hardened git config overrides matching `GitProvider` so untrusted repos
/// cannot execute `core.fsmonitor` or custom hooks during completion.
const SAFE_GIT_CONFIG: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "diff.external=",
    "-c",
    "safe.bareRepository=explicit",
];

/// Outcome of answering a single deferred host extern call.
#[derive(Debug, Clone)]
pub struct HostCallReply {
    /// Value returned to the VM, or a [`HostError`] trap.
    pub value: Result<HostValue, HostError>,
    /// Fuel charged to the plugin for this host call.
    pub fuel: u64,
}

/// Abstract host capability provider for Morrow plugins.
pub trait PluginHost: Send + Sync {
    /// Returns local Git branch names for `cwd`, most recently committed first.
    ///
    /// # Errors
    ///
    /// Returns [`HostError`] if the host rejects or fails the lookup.
    fn git_branches(&self, cwd: &str, cancel: &CancelToken) -> Result<Vec<String>, HostError>;

    /// Returns configured Git remote names for `cwd`.
    ///
    /// # Errors
    ///
    /// Returns [`HostError`] if the host rejects or fails the lookup.
    fn git_remotes(&self, cwd: &str, cancel: &CancelToken) -> Result<Vec<String>, HostError>;

    /// Returns an allowlisted environment variable, or `None` if unset or denied.
    fn env(&self, name: &str) -> Option<String>;

    /// Reads a confined UTF-8 project file relative to `host_cwd` (up to repo root).
    fn read_project_file(
        &self,
        _host_cwd: &str,
        _name: &str,
        _cancel: &CancelToken,
    ) -> Option<String> {
        None
    }

    /// Reads a task manifest from this directory only, without ancestor fallback.
    fn read_local_manifest(&self, dir: &str, name: &str, cancel: &CancelToken) -> Option<String> {
        if self.project_file_depth(dir, name, cancel)? != 0 {
            return None;
        }
        self.read_project_file(dir, name, cancel)
    }

    /// Returns how many directory levels above `host_cwd` the confined project
    /// file `name` lives (`0` is `host_cwd` itself), or `None` when
    /// [`Self::read_project_file`] would not find it.
    ///
    /// The default treats any readable file as living in `host_cwd`.
    fn project_file_depth(
        &self,
        host_cwd: &str,
        name: &str,
        cancel: &CancelToken,
    ) -> Option<usize> {
        self.read_project_file(host_cwd, name, cancel).map(|_| 0)
    }

    /// Anchor workspace traversal at a trusted ancestor. Virtual plugin
    /// hosts never fall through to the real filesystem.
    fn workspace_dir(&self, _dir: &str) -> Option<std::os::fd::OwnedFd> {
        None
    }

    /// Detect a package manager from local lockfile names only. This is
    /// host-side routing metadata, never a new Morrow read capability.
    fn lockfile_runner(&self, _dir: &str) -> Option<&'static str> {
        None
    }

    /// Number of ancestor directories above `host_cwd` that project file
    /// lookups may reach (`0` when only `host_cwd` is searched, for example
    /// outside a repository).
    fn project_root_depth(&self, _host_cwd: &str) -> usize {
        0
    }

    /// Returns literal `Host` aliases safely parsed from `~/.ssh/config`.
    fn ssh_hosts(&self, _cancel: &CancelToken) -> Vec<String> {
        Vec::new()
    }
}

/// Dispatches a typed [`ExternCall`] decoded by `bindings::decode_pending_call`
/// against `host`, `policy`, and the host-owned `scope`.
pub fn dispatch_host_call(
    host: &dyn PluginHost,
    policy: &CapabilityPolicy,
    scope: HostScope<'_>,
    call: ExternCall,
    cancel: &CancelToken,
) -> HostCallReply {
    let extern_name = call.name();
    if !policy.permits_extern(extern_name) {
        return HostCallReply {
            value: Err(HostError::new(format!(
                "capability `{extern_name}` is denied by policy"
            ))),
            fuel: 0,
        };
    }

    match call {
        ExternCall::GitBranches { .. } => {
            // Bind directory authority to the host query's `cwd`.
            let value = host.git_branches(scope.cwd, cancel).and_then(|branches| {
                branches
                    .into_value()
                    .map_err(|err| HostError::new(err.message))
            });
            HostCallReply {
                value,
                fuel: GIT_BRANCHES_FUEL,
            }
        }
        ExternCall::GitRemotes { .. } => {
            let value = host.git_remotes(scope.cwd, cancel).and_then(|remotes| {
                remotes
                    .into_value()
                    .map_err(|err| HostError::new(err.message))
            });
            HostCallReply {
                value,
                fuel: GIT_REMOTES_FUEL,
            }
        }
        ExternCall::Env { name } => {
            let exposed = if policy.permits_env(&name) {
                host.env(&name)
            } else {
                None
            };
            let value = exposed
                .into_value()
                .map_err(|err| HostError::new(err.message));
            HostCallReply {
                value,
                fuel: ENV_FUEL,
            }
        }
        ExternCall::ReadProjectFile { name } => {
            if let Some(allowed) = scope.allowed_reads
                && !allowed.iter().any(|entry| entry == &name)
            {
                return HostCallReply {
                    value: Option::<String>::None
                        .into_value()
                        .map_err(|err| HostError::new(err.message)),
                    fuel: READ_PROJECT_FILE_FUEL,
                };
            }
            let content = host.read_project_file(scope.cwd, &name, cancel);
            let extra_fuel = content
                .as_deref()
                .map_or(0, |text| u64::try_from(text.len() / 64).unwrap_or(u64::MAX));
            let value = content
                .into_value()
                .map_err(|err| HostError::new(err.message));
            HostCallReply {
                value,
                fuel: READ_PROJECT_FILE_FUEL.saturating_add(extra_fuel),
            }
        }
        ExternCall::SshHosts => {
            let hosts = host.ssh_hosts(cancel);
            let value = hosts
                .into_value()
                .map_err(|err| HostError::new(err.message));
            HostCallReply {
                value,
                fuel: SSH_HOSTS_FUEL,
            }
        }
    }
}

/// Production [`PluginHost`] backed by bounded `git` subprocesses, `std::env`,
/// the confined project-file reader, and the safe SSH config parser.
#[derive(Debug)]
pub struct SystemPluginHost {
    git: ToolLocator,
    git_timeout: Duration,
    /// Overrides the SSH directory (default `$HOME/.ssh`), mainly for tests.
    ssh_dir: Option<PathBuf>,
    /// LRU cache of decoded project files keyed by file identity.
    project_files: ProjectFileCache,
}

impl Clone for SystemPluginHost {
    /// Clones the configuration; the clone starts with an empty file cache.
    fn clone(&self) -> Self {
        Self {
            git: self.git.clone(),
            git_timeout: self.git_timeout,
            ssh_dir: self.ssh_dir.clone(),
            project_files: ProjectFileCache::new(),
        }
    }
}

impl Default for SystemPluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemPluginHost {
    /// Creates a system host with the default 300 ms Git timeout.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            git: ToolLocator::new("git"),
            git_timeout: DEFAULT_GIT_TIMEOUT,
            ssh_dir: None,
            project_files: ProjectFileCache::new(),
        }
    }

    /// Sets the wall-clock timeout for Git helper calls.
    #[must_use]
    pub const fn with_git_timeout(mut self, timeout: Duration) -> Self {
        self.git_timeout = timeout;
        self
    }

    /// Runs the first trusted `git` on the live `shared_path`, never one from
    /// the queried repository, instead of the one on `zdeck`'s own `PATH`.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        self.git.attach(shared_path);
        self
    }

    /// Reads SSH host aliases from `dir/config` instead of `$HOME/.ssh/config`.
    #[must_use]
    pub fn with_ssh_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.ssh_dir = Some(dir.into());
        self
    }

    /// Number of project file versions currently held in the in-memory cache.
    #[must_use]
    pub fn cached_project_files(&self) -> usize {
        self.project_files.len()
    }

    fn run_git_lines(&self, cwd: &str, subcommand: &[&str], cancel: &CancelToken) -> Vec<String> {
        if cwd.is_empty() {
            return Vec::new();
        }
        let Some(git) = self.git.locate(Some(cwd)) else {
            return Vec::new();
        };
        let mut args = Vec::with_capacity(
            2_usize
                .saturating_add(SAFE_GIT_CONFIG.len())
                .saturating_add(1)
                .saturating_add(subcommand.len()),
        );
        args.push("-C");
        args.push(cwd);
        args.extend_from_slice(SAFE_GIT_CONFIG);
        args.push("--no-optional-locks");
        args.extend_from_slice(subcommand);

        let output = BoundedCommand::new(
            git.program.as_os_str(),
            &args,
            self.git_timeout,
            MAX_GIT_STDOUT_BYTES,
        )
        .path(git.child_path())
        .env(&[("LC_ALL", "C"), ("GIT_TERMINAL_PROMPT", "0")])
        .output(cancel);
        match output {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .take(MAX_GIT_REFS)
                    .map(str::to_owned)
                    .collect()
            }
            // Outside a git repo, git unavailable, or timed out: return empty list
            // so plugins degrade gracefully without trapping the completion menu.
            Ok(_) | Err(_) => Vec::new(),
        }
    }
}

impl PluginHost for SystemPluginHost {
    fn git_branches(&self, cwd: &str, cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Ok(self.run_git_lines(
            cwd,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--format=%(refname:short)",
                "refs/heads",
            ],
            cancel,
        ))
    }

    fn git_remotes(&self, cwd: &str, cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Ok(self.run_git_lines(cwd, &["remote"], cancel))
    }

    fn env(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn read_project_file(
        &self,
        host_cwd: &str,
        name: &str,
        cancel: &CancelToken,
    ) -> Option<String> {
        read_project_file(&self.project_files, host_cwd, name, cancel)
    }

    fn project_file_depth(
        &self,
        host_cwd: &str,
        name: &str,
        cancel: &CancelToken,
    ) -> Option<usize> {
        locate_project_file(host_cwd, name, cancel)
    }

    fn read_local_manifest(&self, dir: &str, name: &str, cancel: &CancelToken) -> Option<String> {
        super::fs_safe::read_local_manifest(&self.project_files, dir, name, cancel)
    }

    fn workspace_dir(&self, dir: &str) -> Option<std::os::fd::OwnedFd> {
        super::fs_safe::open_dir(std::path::Path::new(dir))
    }

    fn lockfile_runner(&self, dir: &str) -> Option<&'static str> {
        use super::fs_safe::{Probe, open_confined_regular, open_dir};
        let base = open_dir(std::path::Path::new(dir))?;
        let mut found = None;
        for (file, runner) in [
            ("package-lock.json", "npm"),
            ("npm-shrinkwrap.json", "npm"),
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
        ] {
            if matches!(open_confined_regular(&base, &[file]), Probe::Found(_)) {
                if found.is_some_and(|prior| prior != runner) {
                    return Some("npm");
                }
                found = Some(runner);
            }
        }
        found
    }

    fn project_root_depth(&self, host_cwd: &str) -> usize {
        project_root_depth(host_cwd)
    }

    fn ssh_hosts(&self, cancel: &CancelToken) -> Vec<String> {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let ssh_dir = match (&self.ssh_dir, &home) {
            (Some(dir), _) => dir.clone(),
            (None, Some(home)) => home.join(".ssh"),
            (None, None) => return Vec::new(),
        };
        read_ssh_hosts(&ssh_dir, home.as_deref(), cancel)
    }
}
