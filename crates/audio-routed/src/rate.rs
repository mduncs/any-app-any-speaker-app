//! Visible, bounded streaming rate conversion. Same-rate streams bypass this.
pub struct Converter {
    input: Vec<f32>,
    head: usize,
    position: f64,
    ratio: f64,
    channels: usize,
    weights: Vec<[f32; 64]>,
}
impl Converter {
    pub fn new(source: u32, destination: u32, channels: usize) -> Self {
        let cutoff = (destination as f64 / source as f64).min(1.) * 0.9;
        let weights = (0..=1024)
            .map(|phase| {
                let mut w = [0.; 64];
                let fraction = phase as f64 / 1024.;
                let mut sum = 0.;
                for (i, value) in w.iter_mut().enumerate() {
                    let x = i as f64 - 31. - fraction;
                    let sinc = if x.abs() < 1e-12 {
                        cutoff
                    } else {
                        (std::f64::consts::PI * x * cutoff).sin() / (std::f64::consts::PI * x)
                    };
                    let window = 0.42 - 0.5 * (std::f64::consts::TAU * i as f64 / 63.).cos()
                        + 0.08 * (2. * std::f64::consts::TAU * i as f64 / 63.).cos();
                    *value = (sinc * window) as f32;
                    sum += *value as f64;
                }
                for value in &mut w {
                    *value /= sum as f32;
                }
                w
            })
            .collect();
        Self {
            input: vec![0.; 32 * channels],
            head: 0,
            position: 32.,
            ratio: source as f64 / destination as f64,
            channels,
            weights,
        }
    }
    pub fn needed(&self, frames: usize) -> usize {
        ((self.position + frames as f64 * self.ratio).ceil() as usize + 33)
            .saturating_sub((self.input.len() - self.head) / self.channels)
    }
    pub fn push(&mut self, samples: &[f32]) {
        self.input.extend_from_slice(samples);
    }
    pub fn render(&mut self, frames: usize) -> Vec<f32> {
        let ch = self.channels;
        let mut out = Vec::with_capacity(frames * ch);
        let tap_samples = 64 * ch;
        let input_len = self.input.len();
        for _ in 0..frames {
            let center = self.position.floor() as usize;
            let phase_position = self.position.fract() * 1024.;
            let phase = (phase_position as usize).min(1023);
            let blend = phase_position - phase as f64;
            let b0 = 1.0 - blend;
            let w0 = &self.weights[phase];
            let w1 = &self.weights[phase + 1];
            if let Some(start_frame) = center.checked_sub(31) {
                let start_idx = self.head + start_frame * ch;
                if start_idx + tap_samples <= input_len {
                    let src = &self.input[start_idx..start_idx + tap_samples];
                    if ch == 2 {
                        let mut l = 0.0f64;
                        let mut r = 0.0f64;
                        for i in 0..64 {
                            let w = w0[i] as f64 * b0 + w1[i] as f64 * blend;
                            l += src[i * 2] as f64 * w;
                            r += src[i * 2 + 1] as f64 * w;
                        }
                        out.push(l as f32);
                        out.push(r as f32);
                    } else if ch == 1 {
                        let mut v = 0.0f64;
                        for i in 0..64 {
                            let w = w0[i] as f64 * b0 + w1[i] as f64 * blend;
                            v += src[i] as f64 * w;
                        }
                        out.push(v as f32);
                    } else {
                        let mut w_interp = [0.0f64; 64];
                        for i in 0..64 {
                            w_interp[i] = w0[i] as f64 * b0 + w1[i] as f64 * blend;
                        }
                        for c in 0..ch {
                            let mut v = 0.0f64;
                            for i in 0..64 {
                                v += src[i * ch + c] as f64 * w_interp[i];
                            }
                            out.push(v as f32);
                        }
                    }
                    self.position += self.ratio;
                    continue;
                }
            }
            for c in 0..ch {
                let mut value = 0.0f64;
                for i in 0..64 {
                    let sample = (center + i)
                        .checked_sub(31)
                        .and_then(|f| self.input.get(self.head + f * ch + c))
                        .copied()
                        .unwrap_or(0.) as f64;
                    value += sample * (w0[i] as f64 * b0 + w1[i] as f64 * blend);
                }
                out.push(value as f32);
            }
            self.position += self.ratio;
        }
        let consumed = (self.position.floor() as usize).saturating_sub(32);
        let drop_samples = (consumed * ch).min(self.input.len() - self.head);
        self.head += drop_samples;
        self.position -= consumed as f64;
        if self.head >= 4096 * ch || (self.head > 0 && self.head >= self.input.len() / 2) {
            let remaining = self.input.len() - self.head;
            self.input.copy_within(self.head.., 0);
            self.input.truncate(remaining);
            self.head = 0;
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interpolated_phases_keep_conversion_residual_below_minus_90_db() {
        for (source, destination) in [(44100, 48000), (48000, 44100)] {
            let mut converter = Converter::new(source, destination, 1);
            let frames = destination as usize;
            let needed = converter.needed(frames);
            let input: Vec<_> = (0..needed)
                .map(|n| {
                    (0.25 * (std::f64::consts::TAU * 997. * n as f64 / source as f64).sin()) as f32
                })
                .collect();
            converter.push(&input);
            let out = converter.render(frames);
            // Fit the carrier's gain and phase; all residual energy (including
            // phase-quantisation spurs) must be below -90 dB relative to it.
            let mut ss = 0.;
            let mut cc = 0.;
            let mut sc = 0.;
            let mut ys = 0.;
            let mut yc = 0.;
            for (n, &y) in out.iter().enumerate().skip(1024).take(frames - 2048) {
                let t = std::f64::consts::TAU * 997. * n as f64 / destination as f64;
                let (sin, cos) = t.sin_cos();
                ss += sin * sin;
                cc += cos * cos;
                sc += sin * cos;
                ys += y as f64 * sin;
                yc += y as f64 * cos;
            }
            let determinant = ss * cc - sc * sc;
            let a = (ys * cc - yc * sc) / determinant;
            let b = (yc * ss - ys * sc) / determinant;
            let residual: f64 = out
                .iter()
                .enumerate()
                .skip(1024)
                .take(frames - 2048)
                .map(|(n, &y)| {
                    let t = std::f64::consts::TAU * 997. * n as f64 / destination as f64;
                    (y as f64 - a * t.sin() - b * t.cos()).powi(2)
                })
                .sum();
            let carrier = (a * a + b * b) * 0.5 * (frames - 2048) as f64;
            assert!(
                10. * (residual / carrier).log10() < -90.,
                "{source}->{destination}: {} dB",
                10. * (residual / carrier).log10()
            );
        }
    }
    #[test]
    fn rate_conversion_keeps_dc_and_bounded_history() {
        let mut converter = Converter::new(44100, 48000, 2);
        for tick in 0..100 {
            let needed = converter.needed(480);
            converter.push(&vec![0.25; needed * 2]);
            let out = converter.render(480);
            if tick > 0 {
                assert!(out.iter().all(|v| (*v - 0.25).abs() < 1e-6));
            }
            assert!(converter.input.len() < 300);
        }
    }
}
