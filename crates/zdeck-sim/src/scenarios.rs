//! Randomized workload and fault-injection scenario generators.

use zdeck_core::Size;

use crate::world::SimWorld;

/// Runs a basic seeded smoke simulation.
#[must_use]
pub fn run_seed_smoke(seed: u64) -> SimWorld {
    SimWorld::new(seed, Size::default())
}
