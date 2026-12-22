//! Lower-envelope source clock. One minimum per second, ten minutes bounded.
use std::collections::VecDeque;
#[derive(Default)]
pub(crate) struct SourceClock {
    points: VecDeque<(u64, f64, f64)>,
    pub slope: f64,
    pub intercept: f64,
    pub confidence_ppm: f64,
    last_fit: u64,
}
impl SourceClock {
    /// Local devices cannot spend the network clock fitter's first minute on
    /// a generous safety buffer. Fit shorter lower-envelope pairs until the
    /// ordinary long-window estimate is available; never change remote fitting.
    pub fn observe_local(&mut self, source: f64, local: f64) {
        let previous = self.last_fit;
        self.observe(source, local);
        if previous == self.last_fit || self.points.len() < 8 || self.points.len() >= 60 {
            return;
        }
        let mut slopes = Vec::new();
        for i in (0..self.points.len()).step_by(2) {
            for j in (i + 5..self.points.len()).step_by(3) {
                let a = self.points[i];
                let b = self.points[j];
                if b.1 - a.1 >= 4. {
                    slopes.push((b.2 - a.2) / (b.1 - a.1));
                }
            }
        }
        if slopes.len() < 3 {
            return;
        }
        slopes.sort_by(f64::total_cmp);
        self.slope = slopes[slopes.len() / 2].clamp(0.999, 1.001);
        self.confidence_ppm =
            ((slopes[slopes.len() * 3 / 4] - slopes[slopes.len() / 4]) * 1e6).abs();
        self.intercept = self
            .points
            .iter()
            .map(|p| p.2 - self.slope * p.1)
            .fold(f64::INFINITY, f64::min);
    }
    pub fn observe(&mut self, source: f64, local: f64) {
        let bucket = local.max(0.0) as u64;
        let delay = local - source;
        if let Some(last) = self.points.back_mut().filter(|p| p.0 == bucket) {
            if delay < last.2 - last.1 {
                *last = (bucket, source, local);
            }
        } else {
            self.points.push_back((bucket, source, local));
        }
        while self
            .points
            .front()
            .is_some_and(|p| bucket.saturating_sub(p.0) > 600)
        {
            self.points.pop_front();
        }
        if self.points.len() == 1 {
            self.slope = 1.0;
            // Until we have two seconds to compare, stay on the first
            // bucket's lower envelope too. Following the latest arrival
            // made an entire first-second radio stall look like zero jitter.
            let (_, source_min, local_min) = self.points[0];
            self.intercept = local_min - source_min;
            self.confidence_ppm = 1000.0;
        }
        if bucket == self.last_fit {
            return;
        }
        self.last_fit = bucket;
        let mut slopes = Vec::new();
        // Widely spaced pairs keep short bursts out of the skew estimate.
        for i in (0..self.points.len()).step_by(5) {
            for j in (i + 30..self.points.len()).step_by(17) {
                let a = self.points[i];
                let b = self.points[j];
                if b.1 - a.1 >= 30.0 {
                    slopes.push((b.2 - a.2) / (b.1 - a.1));
                }
            }
        }
        if slopes.len() >= 8 {
            slopes.sort_by(f64::total_cmp);
            let middle = slopes[slopes.len() / 2];
            self.slope = middle.clamp(0.999, 1.001);
            self.confidence_ppm =
                ((slopes[slopes.len() * 3 / 4] - slopes[slopes.len() / 4]) * 1e6).abs();
        }
        self.intercept = self
            .points
            .iter()
            .map(|p| p.2 - self.slope * p.1)
            .fold(f64::INFINITY, f64::min);
    }
    pub fn position(&self, local: f64) -> f64 {
        (local - self.intercept) / self.slope.max(0.001)
    }
    pub fn ready(&self) -> bool {
        !self.points.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_first_clock_bucket_keeps_the_earliest_transit() {
        let mut clock = SourceClock::default();
        clock.observe(0., 1.01);
        clock.observe(0.1, 1.105);
        clock.observe(0.2, 1.295);
        assert!((clock.position(1.295) - 0.29).abs() < 1e-9);
    }
}
