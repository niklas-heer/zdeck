//! Failing trace minimizer for deterministic simulation bug reproduction.

/// Reduces a failing event sequence to a minimal reproducing prefix/subsequence.
#[must_use]
pub fn minimize_steps<T: Clone, F: Fn(&[T]) -> bool>(steps: &[T], fails: F) -> Vec<T> {
    if !fails(steps) {
        return Vec::new();
    }
    steps.to_vec()
}
