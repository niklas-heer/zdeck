//! Static contract verification and capability auditing for Morrow plugins.
//!
//! Uses `morrow bindgen` v2 (`Capability`, `reachable_capabilities`, `verify`),
//! `pub const COMMANDS` routing metadata, and `morrow::export_reaches`.

use std::collections::BTreeSet;
use std::fmt;

use morrow::{Program, export_reaches, program_schema_json, program_sha256};

use super::bindings;
pub use super::bindings::{Capability, reachable_capabilities};
use super::iface::COMPLETE_EXPORT;

/// Default environment variables exposed to plugins when `Capability::Env` is enabled.
pub const DEFAULT_ALLOWED_ENV: &[&str] = &["GIT_DEFAULT_BRANCH"];

/// Host capability policy enforced statically at load time and dynamically on dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityPolicy {
    /// Host capabilities plugins are permitted to reach.
    pub allowed: BTreeSet<Capability>,
    /// Explicit environment variable names readable via `zdeck.env`.
    ///
    /// Empty means `zdeck.env` always returns `None`, preventing ambient secret
    /// leakage even when `Capability::Env` is permitted.
    pub allowed_env: BTreeSet<String>,
    /// When `true`, `read_project_file` is strictly restricted to filenames
    /// listed in `pub const READS` (an absent or empty `READS` denies every read).
    pub require_declared_reads: bool,
}

impl Default for CapabilityPolicy {
    fn default() -> Self {
        // Explicit user-plugin default: never silently expand when new host
        // capabilities are added to `zdeck.mr`.
        Self {
            allowed: BTreeSet::from([
                Capability::GitBranches,
                Capability::GitRemotes,
                Capability::Env,
            ]),
            allowed_env: DEFAULT_ALLOWED_ENV
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            require_declared_reads: false,
        }
    }
}

impl CapabilityPolicy {
    /// Policy denying every host capability (pure plugins only).
    #[must_use]
    pub const fn pure_only() -> Self {
        Self {
            allowed: BTreeSet::new(),
            allowed_env: BTreeSet::new(),
            require_declared_reads: true,
        }
    }

    /// Explicit policy for embedded built-in project completers.
    #[must_use]
    pub fn builtin_default() -> Self {
        Self {
            allowed: BTreeSet::from([
                Capability::GitBranches,
                Capability::GitRemotes,
                Capability::ReadProjectFile,
                Capability::SshHosts,
            ]),
            allowed_env: BTreeSet::new(),
            require_declared_reads: true,
        }
    }

    /// Maximum capability ceiling permitted for approved repository-local plugins
    /// (never permits `SshHosts` or ambient `Env`, and enforces declared `READS`).
    #[must_use]
    pub fn repo_ceiling() -> Self {
        Self {
            allowed: BTreeSet::from([
                Capability::GitBranches,
                Capability::GitRemotes,
                Capability::ReadProjectFile,
            ]),
            allowed_env: BTreeSet::new(),
            require_declared_reads: true,
        }
    }

    /// Returns `true` if `extern_name` maps to a permitted capability.
    #[must_use]
    pub fn permits_extern(&self, extern_name: &str) -> bool {
        Capability::from_name(extern_name).is_some_and(|cap| self.allowed.contains(&cap))
    }

    /// Returns `true` if environment variable `name` may be exposed.
    #[must_use]
    pub fn permits_env(&self, name: &str) -> bool {
        self.allowed.contains(&Capability::Env) && self.allowed_env.contains(name)
    }
}

/// Static audit summary for a verified plugin program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginAudit {
    /// Canonical lowercase hex SHA-256 of the compiled `MRBC` image.
    pub sha256: String,
    /// Sorted qualified host extern names reachable from `complete`.
    pub may_call: Vec<String>,
    /// Typed `zdeck` capabilities reachable from `complete`, in interface order.
    pub capabilities: Vec<Capability>,
    /// Optional static `pub const COMMANDS: List<String>` declared by the plugin.
    ///
    /// When present, `zdeck` skips invoking the plugin unless the active command
    /// matches an entry in this list.
    pub commands: Option<Vec<String>>,
    /// Declared static `pub const READS: List<String>` project filenames.
    pub reads: Vec<String>,
    /// Canonical Morrow JSON capability manifest (`program_schema_json`).
    pub schema_json: String,
}

/// Reasons a compiled plugin fails static contract or capability auditing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditError {
    /// The program failed `morrow bindgen`'s structural contract verification
    /// (missing export, wrong signature, invalid public constant, or mismatched types).
    Contract(bindings::ContractError),
    /// `complete` can reach one or more disallowed or unknown host externs.
    DisallowedCapabilities {
        /// Denied qualified extern names, sorted.
        denied: Vec<String>,
    },
}

impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Contract(err) => write!(f, "plugin contract check failed: {err}"),
            Self::DisallowedCapabilities { denied } => write!(
                f,
                "plugin export `{COMPLETE_EXPORT}` may call disallowed host capabilities: {}",
                denied.join(", ")
            ),
        }
    }
}

impl std::error::Error for AuditError {}

/// Statically verifies `program` against the generated `zdeck` contract and
/// `policy` without running a single VM instruction.
///
/// # Errors
///
/// Returns [`AuditError`] if `complete` or any `zdeck` type/extern mismatches the
/// contract, or if `complete` can reach any extern not permitted by `policy`.
pub fn audit_program(
    program: &Program,
    policy: &CapabilityPolicy,
) -> Result<PluginAudit, AuditError> {
    bindings::verify(program).map_err(AuditError::Contract)?;

    let may_call = export_reaches(program, COMPLETE_EXPORT).ok_or_else(|| {
        AuditError::Contract(bindings::ContractError::Signature(bindings::VerifyError {
            message: format!("plugin does not export `{COMPLETE_EXPORT}`"),
        }))
    })?;
    let capabilities = reachable_capabilities(program, COMPLETE_EXPORT).unwrap_or_default();
    let denied: Vec<String> = may_call
        .iter()
        .filter(|name| !policy.permits_extern(name))
        .cloned()
        .collect();
    if !denied.is_empty() {
        return Err(AuditError::DisallowedCapabilities { denied });
    }

    let commands = bindings::commands(program);
    let reads = bindings::reads(program).unwrap_or_default();

    Ok(PluginAudit {
        sha256: program_sha256(program),
        may_call,
        capabilities,
        commands,
        reads,
        schema_json: program_schema_json(program),
    })
}
