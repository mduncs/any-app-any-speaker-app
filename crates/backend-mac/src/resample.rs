//! Windowed-sinc streaming converter used only when device rates differ.
//! Equal rates bypass it, and the caller exposes `not_bit_exact` while active.
const TAPS: usize = 48;
const PHASES: usize = 1024;
pub(crate) struct Resampler {
    channels: usize,
    step: f64,
    position: f64,
    history: Vec<f32>,
    coefficients: Vec<f32>,
}
impl Resampler {
    pub fn new(input: u32, output: u32, channels: u16) -> Self {
        let cutoff = (output as f64 / input as f64).min(1.0) * 0.94;
        let mut coefficients = Vec::with_capacity(TAPS * PHASES);
        for phase in 0..PHASES {
            let mut row = [0.0; TAPS];
            for (tap, value) in row.iter_mut().enumerate() {
                let x = tap as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / PHASES as f64;
                let a = std::f64::consts::PI * x * cutoff;
                let sinc = if a.abs() < 1e-12 { 1.0 } else { a.sin() / a };
                // Blackman window suppresses aliases at a rate transition.
                let w = 2.0 * std::f64::consts::PI * tap as f64 / (TAPS - 1) as f64;
                *value = (cutoff * sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())) as f32;
            }
            let sum: f32 = row.iter().sum();
            coefficients.extend(row.iter().map(|v| v / sum));
        }
        Self {
            channels: channels as usize,
            step: input as f64 / output as f64,
            position: (TAPS / 2 - 1) as f64,
            history: vec![0.0; TAPS / 2 * channels as usize],
            coefficients,
        }
    }
    pub fn convert(&mut self, input: &[f32], output: &mut Vec<f32>) {
        output.clear();
        self.history.extend_from_slice(input);
        let frames = self.history.len() / self.channels;
        while self.position.floor() as usize + TAPS / 2 < frames {
            let center = self.position.floor() as usize;
            let phase = ((self.position - center as f64) * PHASES as f64) as usize;
            let row = &self.coefficients[phase * TAPS..(phase + 1) * TAPS];
            let start = center - (TAPS / 2 - 1);
            for c in 0..self.channels {
                let sample = row
                    .iter()
                    .enumerate()
                    .map(|(t, w)| self.history[(start + t) * self.channels + c] * w)
                    .sum();
                output.push(sample);
            }
            self.position += self.step;
        }
        let discard = (self.position.floor() as usize)
            .saturating_sub(TAPS / 2 - 1)
            .min(frames);
        self.history.drain(..discard * self.channels);
        self.position -= discard as f64;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streaming_matches_whole_and_preserves_channels() {
        let input: Vec<_> = (0..960).flat_map(|n| [n as f32, -(n as f32)]).collect();
        let mut whole = Vec::new();
        Resampler::new(48000, 44100, 2).convert(&input, &mut whole);
        let mut r = Resampler::new(48000, 44100, 2);
        let mut result = Vec::new();
        let mut part = Vec::new();
        for chunk in input.chunks(128) {
            r.convert(chunk, &mut part);
            result.extend_from_slice(&part);
        }
        assert_eq!(whole.len(), result.len());
        assert!(whole
            .iter()
            .zip(&result)
            .all(|(a, b)| (*a - *b).abs() < 0.001));
        assert!((whole.len() as isize - 1764).abs() <= 52);
        assert!(whole.chunks_exact(2).all(|s| s[0] == -s[1]));
        // DC gain stays one after startup; this also covers downsampling.
        r.convert(&vec![0.25; 4096], &mut part);
        assert!(part[100..].iter().all(|s| (*s - 0.25).abs() < 0.0001));
    }
}
