use bevy::platform::time::Instant;
use std::time::Duration;

pub(super) const MAX_PRELOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const FALLBACK: u64 = 128 * 1024 * 1024;
const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct PreloadBudget {
    // Cache the allowance before applying the host ceiling, so changing that
    // ceiling takes effect at the next admission even if the sample is fresh.
    sample: Option<(Instant, u64)>,
}

impl PreloadBudget {
    pub(super) fn limit(
        &mut self,
        ceiling: u64,
        now: Instant,
        available: impl FnOnce() -> Option<u64>,
    ) -> u64 {
        if ceiling == 0 {
            return 0;
        }
        if let Some((when, allowance)) = self.sample
            && now.duration_since(when) < SAMPLE_INTERVAL
        {
            return allowance.min(ceiling);
        }
        // A real low/zero reading must not select the unavailable fallback.
        let allowance = available().map_or(FALLBACK, |bytes| (bytes / 2).min(MAX_PRELOAD_BYTES));
        self.sample = Some((now, allowance));
        allowance.min(ceiling)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headroom_is_bounded_without_a_low_memory_floor() {
        let now = Instant::now();
        for (available, ceiling, limit) in [
            (None, MAX_PRELOAD_BYTES, FALLBACK),
            (None, 16, 16),
            (Some(0), MAX_PRELOAD_BYTES, 0),
            (Some(1), MAX_PRELOAD_BYTES, 0),
            (Some(7), MAX_PRELOAD_BYTES, 3),
            (Some(4 * 1024 * 1024 * 1024), MAX_PRELOAD_BYTES, 2 * 1024 * 1024 * 1024),
            (Some(u64::MAX), u64::MAX, MAX_PRELOAD_BYTES),
        ] {
            assert_eq!(PreloadBudget::default().limit(ceiling, now, || available), limit);
        }
    }

    #[test]
    fn fast_windows_share_a_sample_but_apply_the_current_ceiling() {
        let mut budget = PreloadBudget::default();
        let now = Instant::now();
        assert_eq!(budget.limit(0, now, || panic!("preload disabled")), 0);
        assert_eq!(budget.limit(16, now, || Some(200)), 16);
        assert_eq!(budget.limit(200, now, || panic!("redundant sample")), 100);
        assert_eq!(budget.limit(8, now, || panic!("redundant sample")), 8);
        assert_eq!(budget.limit(200, now + SAMPLE_INTERVAL, || Some(2)), 1);
        assert_eq!(budget.limit(200, now + SAMPLE_INTERVAL * 2, || Some(400)), 200);
    }
}
