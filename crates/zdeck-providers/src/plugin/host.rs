//! Host capability backend for Morrow plugins (`git_branches`, `git_remotes`, `env`).
//!
//! Real OS/Git queries use [`SystemPluginHost`], which runs bounded, hardened
//! `git` subprocesses honoring [`CancelToken`] and reads only allowlisted
//! environment variables. Tests inject deterministic [`PluginHost`] doubles.

use std::time::Duration;

use morrow::{HostError, HostValue, IntoValue};

use crate::CancelToken;
use crate::pool::run_subprocess_bounded_with_status;

use super::bindings::ExternCall;
use super::capabilities::CapabilityPolicy;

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
}

/// Dispatches a typed [`ExternCall`] decoded by `bindings::decode_pending_call`
/// against `host` and `policy`.
pub fn dispatch_host_call(
    host: &dyn PluginHost,
    policy: &CapabilityPolicy,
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
        ExternCall::GitBranches { cwd } => {
            let value = host.git_branches(&cwd, cancel).and_then(|branches| {
                branches
                    .into_value()
                    .map_err(|err| HostError::new(err.message))
            });
            HostCallReply {
                value,
                fuel: GIT_BRANCHES_FUEL,
            }
        }
        ExternCall::GitRemotes { cwd } => {
            let value = host.git_remotes(&cwd, cancel).and_then(|remotes| {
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
    }
}

/// Production [`PluginHost`] backed by bounded `git` subprocesses and `std::env`.
#[derive(Debug, Clone)]
pub struct SystemPluginHost {
    git_timeout: Duration,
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
            git_timeout: DEFAULT_GIT_TIMEOUT,
        }
    }

    /// Sets the wall-clock timeout for Git helper calls.
    #[must_use]
    pub const fn with_git_timeout(mut self, timeout: Duration) -> Self {
        self.git_timeout = timeout;
        self
    }

    fn run_git_lines(&self, cwd: &str, subcommand: &[&str], cancel: &CancelToken) -> Vec<String> {
        if cwd.is_empty() {
            return Vec::new();
        }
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

        let output = run_subprocess_bounded_with_status(
            "git",
            &args,
            None,
            &[("LC_ALL", "C"), ("GIT_TERMINAL_PROMPT", "0")],
            self.git_timeout,
            MAX_GIT_STDOUT_BYTES,
            cancel,
        );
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
}
