//! Static capability auditing for Morrow plugins using `morrow::export_reaches`.
//!
//! Every plugin is audited against [`CapabilityPolicy`] before executing a single
//! instruction: `complete` must exist with the expected signature, and every
//! host extern reachable from `complete` must be explicitly permitted.

use std::collections::BTreeSet;
use std::fmt;

use morrow::{Program, export_reaches, program_schema_json, program_sha256};

use super::iface::{COMPLETE_EXPORT, EXPECTED_PARAM_TYPE, EXPECTED_RETURN_TYPE};

/// Default environment variables exposed to plugins when `Capability::Env` is enabled.
pub const DEFAULT_ALLOWED_ENV: &[&str] = &["GIT_DEFAULT_BRANCH"];

/// Discrete host capabilities a `zdeck` Morrow plugin may request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Read local Git branch names via `zdeck.git_branches`.
    GitBranches,
    /// Read configured Git remotes via `zdeck.git_remotes`.
    GitRemotes,
    /// Read allowlisted environment variables via `zdeck.env`.
    Env,
}

impl Capability {
    /// Qualified Morrow extern name for this capability.
    #[must_use]
    pub const fn extern_name(self) -> &'static str {
        match self {
            Self::GitBranches => "zdeck.git_branches",
            Self::GitRemotes => "zdeck.git_remotes",
            Self::Env => "zdeck.env",
        }
    }

    /// Short config spelling used in `config.toml` and CLI output.
    #[must_use]
    pub const fn config_name(self) -> &'static str {
        match self {
            Self::GitBranches => "git_branches",
            Self::GitRemotes => "git_remotes",
            Self::Env => "env",
        }
    }

    /// Resolves either a short config name (`git_branches`) or qualified extern
    /// name (`zdeck.git_branches`).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "git_branches" | "zdeck.git_branches" => Some(Self::GitBranches),
            "git_remotes" | "zdeck.git_remotes" => Some(Self::GitRemotes),
            "env" | "zdeck.env" => Some(Self::Env),
            _ => None,
        }
    }

    /// All known host capabilities.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::GitBranches, Self::GitRemotes, Self::Env]
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.extern_name())
    }
}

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
}

impl Default for CapabilityPolicy {
    fn default() -> Self {
        Self {
            allowed: Capability::all().iter().copied().collect(),
            allowed_env: DEFAULT_ALLOWED_ENV
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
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
        }
    }

    /// Returns `true` if `extern_name` maps to a permitted capability.
    #[must_use]
    pub fn permits_extern(&self, extern_name: &str) -> bool {
        Capability::parse(extern_name).is_some_and(|cap| self.allowed.contains(&cap))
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
    /// Canonical Morrow JSON capability manifest (`program_schema_json`).
    pub schema_json: String,
}

/// Reasons a compiled plugin fails static interface or capability auditing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditError {
    /// The program does not export `pub fn complete`.
    MissingExport {
        /// Expected export name.
        export: &'static str,
    },
    /// The `complete` export does not match `(zdeck.Context) -> List<zdeck.Candidate>`.
    InvalidSignature {
        /// Actual rendered parameter types.
        params: Vec<String>,
        /// Actual rendered return type.
        ret: String,
    },
    /// `complete` can reach one or more disallowed or unknown host externs.
    DisallowedCapabilities {
        /// Denied qualified extern names, sorted.
        denied: Vec<String>,
    },
}

impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingExport { export } => {
                write!(f, "plugin does not export `pub fn {export}`")
            }
            Self::InvalidSignature { params, ret } => write!(
                f,
                "export `{COMPLETE_EXPORT}` has signature ({}) -> {ret}, expected ({EXPECTED_PARAM_TYPE}) -> {EXPECTED_RETURN_TYPE}",
                params.join(", ")
            ),
            Self::DisallowedCapabilities { denied } => write!(
                f,
                "plugin export `{COMPLETE_EXPORT}` may call disallowed host capabilities: {}",
                denied.join(", ")
            ),
        }
    }
}

impl std::error::Error for AuditError {}

/// Statically audits `program` against the `zdeck` contract and `policy` without
/// running a single VM instruction.
///
/// # Errors
///
/// Returns [`AuditError`] if `complete` is missing, has the wrong type signature,
/// or can reach any extern not permitted by `policy`.
pub fn audit_program(
    program: &Program,
    policy: &CapabilityPolicy,
) -> Result<PluginAudit, AuditError> {
    let Some((_, func)) = program.find_export(COMPLETE_EXPORT) else {
        return Err(AuditError::MissingExport {
            export: COMPLETE_EXPORT,
        });
    };

    let params: Vec<String> = func
        .sig
        .params
        .iter()
        .map(|ty| ty.display_with(&program.types))
        .collect();
    let ret = func.sig.ret.display_with(&program.types);
    if params.as_slice() != [EXPECTED_PARAM_TYPE] || ret != EXPECTED_RETURN_TYPE {
        return Err(AuditError::InvalidSignature { params, ret });
    }

    let may_call = export_reaches(program, COMPLETE_EXPORT).ok_or(AuditError::MissingExport {
        export: COMPLETE_EXPORT,
    })?;
    let denied: Vec<String> = may_call
        .iter()
        .filter(|name| !policy.permits_extern(name))
        .cloned()
        .collect();
    if !denied.is_empty() {
        return Err(AuditError::DisallowedCapabilities { denied });
    }

    Ok(PluginAudit {
        sha256: program_sha256(program),
        may_call,
        schema_json: program_schema_json(program),
    })
}
