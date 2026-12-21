//! Cube-to-shard placement.
//!
//! Whole cubes are placed, never split.

/// Shard for a newly created cube: the least loaded one (ties: lowest id).
/// When every shard is over its share, the least loaded one is still the
/// answer (it is overcommitted).
pub fn least_loaded(loads: &[u64]) -> u32 {
    (0..loads.len()).min_by_key(|s| (loads[*s], *s)).unwrap_or(0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overcommits_the_least_loaded_shard_when_nothing_fits() {
        assert_eq!(least_loaded(&[500, 10]), 1);
        assert_eq!(least_loaded(&[500, 500, 600]), 0);
        assert_eq!(least_loaded(&[]), 0);
    }
}
