//! Windowed-sinc interpolation: 64 taps, Blackman window, 90% Nyquist cutoff.
//! Fixed cutoff covers Live's bounded +/-1000 ppm ratio; no dependency or build script.
use std::sync::OnceLock;
pub const HALF: usize = 32;
/// The same source window as the mixer: floor(position) - 31 through
/// floor(position) + 32, inclusive. Missing runs are sorted by the source
/// reader. Overlapping runs may affect the same output frame only once.
pub(super) fn affected(
    start: u64,
    fraction: f64,
    step: f64,
    frames: usize,
    mut gaps: &[(u64, usize)],
) -> u64 {
    let mut count = 0;
    for i in 0..frames {
        let center = start.saturating_add((fraction + i as f64 * step) as u64);
        let first = center.saturating_sub((HALF - 1) as u64);
        while let Some(&(pos, len)) = gaps.first() {
            if pos.saturating_add(len as u64) <= first {
                gaps = &gaps[1..];
                continue;
            }
            if pos <= center.saturating_add(HALF as u64) {
                count += 1;
            }
            break;
        }
        if gaps.is_empty() {
            break;
        }
    }
    count
}
pub fn weights(fraction: f64) -> &'static [f32; 64] {
    static TABLE: OnceLock<Vec<[f32; 64]>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        (0..2048)
            .map(|phase| {
                let f = phase as f64 / 2048.0;
                let mut w = [0.0f32; 64];
                let mut sum = 0.0;
                for (k, v) in w.iter_mut().enumerate() {
                    let x = k as f64 - 31.0 - f;
                    let z = std::f64::consts::PI * x * 0.9;
                    let sinc = if z.abs() < 1e-12 {
                        0.9
                    } else {
                        0.9 * z.sin() / z
                    };
                    let window = 0.42
                        + 0.5 * (std::f64::consts::PI * x / 32.0).cos()
                        + 0.08 * (std::f64::consts::TAU * x / 32.0).cos();
                    *v = (sinc * window) as f32;
                    sum += *v as f64;
                }
                for v in &mut w {
                    *v /= sum as f32;
                }
                w
            })
            .collect()
    });
    &table[((fraction * 2048.0).round() as usize).min(2047)]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_output_gaps_count_each_rendered_frame_at_most_once() {
        assert_eq!(affected(0, 0., 1., 100, &[(32, 1)]), 64);
        assert_eq!(affected(0, 0., 1., 100, &[(31, 1), (32, 1)]), 64);
        assert_eq!(affected(60, 0., 1., 100, &[(32, 1)]), 4);
        assert_eq!(affected(40, 0.9999, 1.001, 2, &[(74, 1)]), 1);
        assert_eq!(affected(300, 0., 1., 96, &[(269, 64), (333, 128)]), 96);
    }
    #[test]
    fn measured_passband_and_nyquist_rejection() {
        let gain = |hz: f64| {
            let mut energy = 0.0;
            for i in 0..4096 {
                let x = i as f64 + 0.47;
                let w = weights(0.47);
                let y = (0..64)
                    .map(|k| {
                        w[k] as f64
                            * (std::f64::consts::TAU * hz * (x.floor() + k as f64 - 31.0) / 48000.0)
                                .sin()
                    })
                    .sum::<f64>();
                energy += y * y;
            }
            (energy / 2048.0).sqrt()
        };
        assert!((gain(1000.0) - 1.0).abs() < 0.001);
        assert!(gain(23900.0) < 0.02, "gain {}", gain(23900.0));
    }
}
