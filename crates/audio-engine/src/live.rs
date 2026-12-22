//! Fast reaction to *repeated* arrival gaps on a Live path. A whole
//! flight of delayed packets counts as one event, not many independent
//! reasons to trade latency for continuity.
use std::collections::VecDeque;

pub(super) const LIMIT_MS: f64 = 128.;
// A drained queue can refill almost instantly, but draining the extra
// depth again costs at least one second per ms at the Live rate limit.
// Require a cluster of separate incidents before accepting that cost.
const RECENT_NS: u64 = 2_000_000_000;
const QUIET_NS: u64 = 150_000_000;

#[derive(Default)]
pub(super) struct Bursts {
    peaks: VecDeque<(u64, f64)>,
    pub floor: f64,
    pub holding: bool,
    pub last_hold: Option<u64>,
}
impl Bursts {
    pub fn observe(&mut self, now: u64, late: f64, margin: f64) {
        let mut changed = false;
        while self
            .peaks
            .front()
            .is_some_and(|(at, _)| now.saturating_sub(*at) > RECENT_NS)
        {
            self.peaks.pop_front();
            changed = true;
        }
        if late >= 12. {
            if let Some((at, peak)) = self
                .peaks
                .back_mut()
                .filter(|(at, _)| now.saturating_sub(*at) < QUIET_NS)
            {
                // Count quiet time from the *last* late packet. A single
                // blocked worker can take several callbacks to catch up.
                *at = now;
                if late > *peak {
                    *peak = late;
                    changed = true;
                }
            } else {
                self.peaks.push_back((now, late));
                changed = true;
            }
        }
        if !changed {
            return;
        }
        // Protect against the part that actually recurs, not the largest
        // two outliers. Even a pair of long CPU stalls isn't a pattern.
        // Short scheduler hiccups require four hits in this window.
        let mut top = [0.; 4];
        for &(_, mut value) in &self.peaks {
            for slot in &mut top {
                if value > *slot {
                    std::mem::swap(slot, &mut value);
                }
            }
        }
        let recurring = if top[2] >= 25. { top[2] } else { top[3] };
        self.floor = if recurring == 0. {
            0.
        } else {
            (recurring.ceil() + margin).min(LIMIT_MS)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_brief_scheduling_spikes_need_a_pattern() {
        let mut b = Bursts::default();
        b.observe(0, 14., 8.);
        b.observe(2_100_000_000, 19., 8.);
        assert_eq!(b.floor, 0.);
        b.observe(2_110_000_000, 20., 8.);
        assert_eq!(b.floor, 0.);
        b.observe(2_900_000_000, 17., 8.);
        assert_eq!(b.floor, 0.);
        b.observe(3_300_000_000, 15., 8.);
        assert_eq!(b.floor, 0.);
        b.observe(3_750_000_000, 40., 8.);
        assert_eq!(b.floor, 23.);
        b.observe(8_000_000_000, 1., 8.);
        assert_eq!(b.floor, 0.);
    }

    #[test]
    fn live_a_backlog_is_one_event_and_outliers_do_not_set_the_floor() {
        let mut b = Bursts::default();
        for i in 0..7 {
            b.observe(i * 100_000_000, 230. - 30. * i as f64, 8.);
            assert_eq!(b.floor, 0.);
        }
        b.observe(1_100_000_000, 43., 8.);
        assert_eq!(b.floor, 0.);
        b.observe(1_625_000_000, 35., 8.);
        assert_eq!(b.floor, 43.);
        b.observe(2_650_000_000, 1., 8.);
        assert_eq!(b.floor, 0.);
    }
}
