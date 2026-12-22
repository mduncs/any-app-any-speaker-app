use std::time::Duration;

/// A full/frozen render queue can be normal briefly, but cannot stay healthy
/// forever just because HAL keeps issuing timestamped callbacks.
#[derive(Default)]
pub(crate) struct OutputHealth {
    blocked_since: Option<Duration>,
}
impl OutputHealth {
    pub fn stalled(&mut self, now: Duration, blocked: bool) -> bool {
        if !blocked {
            self.blocked_since = None;
            return false;
        }
        now.saturating_sub(*self.blocked_since.get_or_insert(now)) >= Duration::from_secs(3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sustained_blockage_fails_and_recovery_restarts_the_grace() {
        let mut health = OutputHealth::default();
        for ms in [0, 500, 2999] {
            assert!(!health.stalled(Duration::from_millis(ms), true));
        }
        assert!(health.stalled(Duration::from_secs(3), true));
        assert!(health.stalled(Duration::from_secs(60), true));
        assert!(!health.stalled(Duration::from_secs(61), false));
        assert!(!health.stalled(Duration::from_secs(62), true));
        assert!(health.stalled(Duration::from_secs(65), true));
    }
    #[test]
    fn temporary_full_queue_does_not_accumulate_stall_time() {
        let mut health = OutputHealth::default();
        for seconds in 0..100 {
            assert!(!health.stalled(Duration::from_secs(seconds), seconds % 3 != 0));
        }
    }
}
