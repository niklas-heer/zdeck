//! Failing trace minimizer for deterministic simulation bug reproduction.
//!
//! [`minimize_steps`] implements Zeller's delta-debugging algorithm (`ddmin`).
//! Given a sequence of workload steps that makes a predicate fail, it returns a
//! *1-minimal* subsequence: removing any single remaining step makes the
//! failure disappear. Because the simulator is fully deterministic, the
//! predicate is simply "replay these steps with the same seed and report
//! whether an invariant broke".

/// Reduces a failing step sequence to a 1-minimal reproducing subsequence.
///
/// Returns an empty vector when `steps` does not fail in the first place.
/// Relative step order is always preserved.
///
/// ```
/// use zdeck_sim::minimize::minimize_steps;
///
/// // Fails whenever both 3 and 7 are present, in order.
/// let steps: Vec<u32> = (0..20).collect();
/// let fails = |s: &[u32]| {
///     let a = s.iter().position(|&x| x == 3);
///     let b = s.iter().position(|&x| x == 7);
///     matches!((a, b), (Some(a), Some(b)) if a < b)
/// };
/// assert_eq!(minimize_steps(&steps, fails), vec![3, 7]);
/// ```
#[must_use]
pub fn minimize_steps<T: Clone, F: Fn(&[T]) -> bool>(steps: &[T], fails: F) -> Vec<T> {
    minimize_with_stats(steps, fails).steps
}

/// Result of a minimization run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Minimized<T> {
    /// The 1-minimal failing subsequence (empty if the input did not fail).
    pub steps: Vec<T>,
    /// Number of times the predicate was evaluated.
    pub tests_run: usize,
}

/// Same as [`minimize_steps`], additionally reporting how many predicate
/// evaluations the reduction needed.
#[must_use]
pub fn minimize_with_stats<T: Clone, F: Fn(&[T]) -> bool>(steps: &[T], fails: F) -> Minimized<T> {
    let mut tests_run = 1_usize;
    if !fails(steps) {
        return Minimized {
            steps: Vec::new(),
            tests_run,
        };
    }
    if fails(&[]) {
        return Minimized {
            steps: Vec::new(),
            tests_run: tests_run.saturating_add(1),
        };
    }
    tests_run = tests_run.saturating_add(1);

    let mut current: Vec<T> = steps.to_vec();
    let mut granularity = 2_usize;
    while current.len() >= 2 {
        let chunk_len = current.len().div_ceil(granularity).max(1);
        let chunks: Vec<Vec<T>> = current.chunks(chunk_len).map(<[T]>::to_vec).collect();
        let count = chunks.len();
        let mut reduced = false;

        // 1. Try each subset on its own.
        for chunk in &chunks {
            tests_run = tests_run.saturating_add(1);
            if fails(chunk) {
                current.clone_from(chunk);
                granularity = 2;
                reduced = true;
                break;
            }
        }

        // 2. Try each complement (everything except one chunk).
        if !reduced && count > 2 {
            for skip in 0..count {
                let complement: Vec<T> = chunks
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != skip)
                    .flat_map(|(_, chunk)| chunk.iter().cloned())
                    .collect();
                tests_run = tests_run.saturating_add(1);
                if fails(&complement) {
                    current = complement;
                    granularity = granularity.saturating_sub(1).max(2);
                    reduced = true;
                    break;
                }
            }
        }

        if !reduced {
            if granularity >= current.len() {
                break;
            }
            granularity = granularity.saturating_mul(2).min(current.len());
        }
    }

    // Final 1-minimality sweep: drop single steps while the failure persists.
    let mut index = 0_usize;
    while index < current.len() && current.len() > 1 {
        let candidate: Vec<T> = current
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, step)| step.clone())
            .collect();
        tests_run = tests_run.saturating_add(1);
        if fails(&candidate) {
            current = candidate;
        } else {
            index = index.saturating_add(1);
        }
    }

    Minimized {
        steps: current,
        tests_run,
    }
}

#[cfg(test)]
mod tests {
    use super::{minimize_steps, minimize_with_stats};

    #[test]
    fn passing_input_minimizes_to_empty() {
        let steps = [1, 2, 3];
        assert_eq!(minimize_steps(&steps, |_| false), Vec::<i32>::new());
    }

    #[test]
    fn single_culprit_is_isolated() {
        let steps: Vec<u32> = (0..100).collect();
        assert_eq!(minimize_steps(&steps, |s| s.contains(&42)), vec![42]);
    }

    #[test]
    fn result_is_one_minimal_for_triples() {
        let steps: Vec<u32> = (0..64).collect();
        let fails = |s: &[u32]| s.contains(&5) && s.contains(&40) && s.contains(&63);
        let out = minimize_with_stats(&steps, fails);
        assert_eq!(out.steps, vec![5, 40, 63]);
        assert!(out.tests_run < 200, "{}", out.tests_run);
    }
}
