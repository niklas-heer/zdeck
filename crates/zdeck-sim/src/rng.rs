//! Seeded `SplitMix64` PRNG for reproducible deterministic simulations.
//!
//! Every random decision in the simulator (byte chunking, latency jitter,
//! workload generation) flows through [`SimRng`] so a single `u64` seed fully
//! determines a run.

/// Fast, deterministic `SplitMix64` pseudo-random number generator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimRng {
    state: u64,
}

impl SimRng {
    /// Creates a new generator seeded with `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Produces the next deterministic `u64`.
    pub const fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Derives an independent child generator (for example, one per actor).
    #[must_use]
    pub const fn fork(&mut self) -> Self {
        Self::new(self.next_u64())
    }

    /// Returns a uniformly distributed value in `0..upper`.
    ///
    /// Returns `0` when `upper == 0`. Uses Lemire's multiply-shift reduction,
    /// which is deterministic and free of modulo bias for practical ranges.
    pub fn gen_range_u64(&mut self, upper: u64) -> u64 {
        if upper == 0 {
            return 0;
        }
        let wide = u128::from(self.next_u64()).wrapping_mul(u128::from(upper));
        u64::try_from(wide.checked_shr(64).unwrap_or(0)).unwrap_or(0)
    }

    /// Returns a uniformly distributed value in `0..upper`.
    ///
    /// Returns `0` when `upper == 0`.
    pub fn gen_range_usize(&mut self, upper: usize) -> usize {
        let upper64 = u64::try_from(upper).unwrap_or(u64::MAX);
        usize::try_from(self.gen_range_u64(upper64)).unwrap_or(0)
    }

    /// Returns a value in the inclusive range `low..=high` (swapping bounds if reversed).
    pub fn gen_between_u64(&mut self, low: u64, high: u64) -> u64 {
        let (lo, hi) = if low <= high {
            (low, high)
        } else {
            (high, low)
        };
        let span = hi.saturating_sub(lo);
        match span.checked_add(1) {
            Some(width) => lo.saturating_add(self.gen_range_u64(width)),
            None => self.next_u64(),
        }
    }

    /// Returns `true` with probability `numerator / denominator`.
    ///
    /// Returns `false` when `denominator == 0`; returns `true` whenever
    /// `numerator >= denominator`.
    pub fn gen_bool(&mut self, numerator: u64, denominator: u64) -> bool {
        if denominator == 0 {
            return false;
        }
        self.gen_range_u64(denominator) < numerator
    }

    /// Picks a uniformly random element of `items`, or `None` if empty.
    pub fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        let index = self.gen_range_usize(items.len());
        items.get(index)
    }

    /// Splits `bytes` into deterministic, randomly sized, non-empty chunks.
    ///
    /// Concatenating the result always reproduces `bytes` exactly. The
    /// distribution deliberately over-samples adversarial shapes: some calls
    /// split every byte individually, some deliver the whole buffer at once,
    /// and the rest mix tiny (often 1-byte) and larger chunks so escape
    /// sequences, UTF-8 code points, and OSC terminators land on chunk
    /// boundaries.
    pub fn split_chunks<'a>(&mut self, bytes: &'a [u8]) -> Vec<&'a [u8]> {
        if bytes.is_empty() {
            return Vec::new();
        }
        let mode = self.gen_range_u64(8);
        let mut chunks = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let take = match mode {
                0 => 1,
                1 => rest.len(),
                _ => self.chunk_len(rest.len()),
            };
            let Some((head, tail)) = rest.split_at_checked(take.clamp(1, rest.len())) else {
                chunks.push(rest);
                break;
            };
            chunks.push(head);
            rest = tail;
        }
        chunks
    }

    fn chunk_len(&mut self, remaining: usize) -> usize {
        match self.gen_range_u64(4) {
            0 => 1,
            1 => self.gen_range_usize(4).saturating_add(1),
            2 => self.gen_range_usize(16).saturating_add(1),
            _ => self.gen_range_usize(remaining).saturating_add(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SimRng;

    #[test]
    fn split_chunks_round_trips_and_never_yields_empty_chunks() {
        let data: Vec<u8> = (0..=255).collect();
        let mut rng = SimRng::new(7);
        for _ in 0..200 {
            let chunks = rng.split_chunks(&data);
            assert!(chunks.iter().all(|c| !c.is_empty()));
            assert_eq!(chunks.concat(), data);
        }
    }

    #[test]
    fn split_chunks_sometimes_uses_single_bytes() {
        let data = b"\x1b]7734;abc;ready;1\x07";
        let mut rng = SimRng::new(1);
        let saw_all_single = (0..200).any(|_| {
            let chunks = rng.split_chunks(data);
            chunks.len() == data.len()
        });
        assert!(saw_all_single);
    }

    #[test]
    fn ranges_respect_bounds() {
        let mut rng = SimRng::new(42);
        for _ in 0..1_000 {
            assert!(rng.gen_range_usize(5) < 5);
            assert!(rng.gen_range_u64(3) < 3);
            let v = rng.gen_between_u64(10, 12);
            assert!((10..=12).contains(&v));
        }
        assert_eq!(rng.gen_range_u64(0), 0);
        assert!(!rng.gen_bool(1, 0));
        assert!(rng.gen_bool(5, 5));
        assert!(!rng.gen_bool(0, 5));
    }
}
