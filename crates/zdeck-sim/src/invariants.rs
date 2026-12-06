//! Simulation invariant checkers (I1 through I13).

/// Describes a violated simulation invariant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvariantViolation {
    /// Short invariant identifier (for example, `"I1"`).
    pub id: &'static str,
    /// Human-readable explanation of the failure.
    pub detail: String,
}
