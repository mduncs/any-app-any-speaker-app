//! Silent signal generator, independent output verifier, and shared reports.
pub mod priority;
pub mod sim;
pub mod udp;
use audio_engine::{Correction, CorrectionKind, DriftConfig, Profile, RenderBlock, Stats};
use audio_types::Format;
use serde::Serialize;

#[derive(Clone, Copy, Debug)]
pub enum SignalMode {
    Music,
    /// L24-grid music below -90 dBFS, for explicitly virtual capture proofs.
    LowMusic,
    Gaps,
    Quiet,
    Tone,
    Sweep,
}
impl std::str::FromStr for SignalMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "music" => Ok(Self::Music),
            "gaps" => Ok(Self::Gaps),
            "quiet" => Ok(Self::Quiet),
            "tone" => Ok(Self::Tone),
            "sweep" => Ok(Self::Sweep),
            _ => Err("signal must be music, gaps or quiet".into()),
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Signal {
    pub mode: SignalMode,
    pub seed: u64,
    pub format: Format,
}
impl Default for Signal {
    fn default() -> Self {
        Self {
            mode: SignalMode::Music,
            seed: 0x41415331,
            format: Format::DEFAULT,
        }
    }
}
/// Random access SplitMix64 finalizer: frame identity never depends on previous frames.
pub fn random(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}
impl Signal {
    pub fn sample_i24(&self, frame: u64, channel: u16) -> i32 {
        let second = frame / self.format.sample_rate as u64;
        if matches!(self.mode, SignalMode::Gaps) && second.is_multiple_of(10) {
            return 0;
        }
        // A random-access, periodic tone/sweep bed plus low-pass shaped noise.
        static BED: std::sync::OnceLock<Vec<f64>> = std::sync::OnceLock::new();
        let bed = BED.get_or_init(|| {
            (0..65536)
                .map(|i| {
                    let t = i as f64 / 65536.0;
                    0.26 * (std::f64::consts::TAU * 601.0 * t).sin()
                        + 0.17 * (std::f64::consts::TAU * (123.0 * t + 721.0 * t * t)).sin()
                })
                .collect()
        });
        let hash = |f: u64| {
            ((random(f ^ self.seed ^ ((channel as u64) << 48)) >> 40) as f64 / 8_388_608.0 - 1.0)
                * 0.04
        };
        let noise =
            (hash(frame) + 2.0 * hash(frame.wrapping_sub(1)) + hash(frame.wrapping_sub(2))) * 0.25;
        if matches!(self.mode, SignalMode::Tone | SignalMode::Sweep) {
            let t = (frame % 65536) as f64 / 65536.0;
            let phase = if matches!(self.mode, SignalMode::Tone) {
                601.0 * t
            } else {
                123.0 * t + 721.0 * t * t
            };
            return (0.4 * (std::f64::consts::TAU * phase).sin() * 8_388_608.0).round() as i32;
        }
        let mut value = bed[(frame as usize + channel as usize * 16384) % 65536] + noise;
        if matches!(self.mode, SignalMode::Quiet) && second % 180 >= 175 {
            value *= 0.001;
        }
        let value = (value * 8_388_608.0).round() as i32;
        if matches!(self.mode, SignalMode::LowMusic) {
            value >> 14
        } else {
            value
        }
    }
    pub fn sample(&self, frame: u64, channel: u16) -> f32 {
        self.sample_i24(frame, channel) as f32 / 8_388_608.0
    }
    pub fn frames(&self, start: u64, count: usize) -> Vec<f32> {
        (0..count)
            .flat_map(|i| (0..self.format.channels).map(move |c| self.sample(start + i as u64, c)))
            .collect()
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct VerificationError {
    pub output_frame: u64,
    pub expected_source_frame: u64,
    pub observed_source_frame: Option<u64>,
    pub channel: u16,
    pub classification: String,
    pub expected: f32,
    pub actual: f32,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Verification {
    pub checked_frames: u64,
    pub bit_exact_frames: u64,
    pub corrected_frames: u64,
    pub concealed_frames: u64,
    pub errors: u64,
    pub examples: Vec<VerificationError>,
    pub corrections: Vec<Correction>,
    pub concealments: Vec<(u64, usize)>,
    pub splice_highpass_residual_ratio: f64,
    pub splice_quality_failures: u64,
    pub target_change_frames: f64,
    pub source_frames_consumed: f64,
}
pub struct Verifier {
    signal: Signal,
    profile: Profile,
    drift: DriftConfig,
    expected_cursor: f64,
    first_available: Option<u64>,
    source_end: Option<u64>,
    splice_energy: (f64, f64),
    pub clock_error_ppm: Option<f64>,
    highest_received: u64,
    initial_target: Option<f64>,
    playout_target: Option<f64>,
    current_target: f64,
    forced_run: bool,
    sample_history: Vec<[f32; 2]>,
    splice_tail: Option<(u64, usize, usize)>,
    pub result: Verification,
}
impl Verifier {
    pub fn new(signal: Signal, profile: Profile) -> Self {
        Self::with_drift(signal, profile, DriftConfig::default())
    }
    pub fn with_drift(signal: Signal, profile: Profile, drift: DriftConfig) -> Self {
        Self {
            signal,
            profile,
            drift,
            expected_cursor: 0.0,
            first_available: None,
            source_end: None,
            splice_energy: (0.0, 0.0),
            clock_error_ppm: None,
            highest_received: 0,
            initial_target: None,
            playout_target: None,
            current_target: profile.start_ms(),
            forced_run: false,
            sample_history: vec![[0.0; 2]; signal.format.channels as usize],
            splice_tail: None,
            result: Verification::default(),
        }
    }
    pub fn observe_target(&mut self, target_ms: f64) {
        if self.initial_target.is_none() {
            self.initial_target = Some(target_ms);
        } else {
            self.result.target_change_frames += (target_ms - self.current_target).abs()
                * self.signal.format.sample_rate as f64
                / 1000.0;
        }
        self.current_target = target_ms;
    }
    pub fn observe_source_end(&mut self, end: u64) {
        self.highest_received = self.highest_received.max(end);
    }
    /// Independently observe the network packet positions before Live starts,
    /// not the engine's choice of cursor. Any skip beyond the earliest actual
    /// arrival is still an unlogged drop.
    pub fn observe_live_opening(&mut self, position: u64) {
        if self.profile == Profile::Live && self.result.checked_frames == 0 {
            let start = self.first_available.get_or_insert(position);
            *start = (*start).min(position);
            self.expected_cursor = *start as f64;
        }
    }
    pub fn set_end(&mut self, total: u64) {
        self.source_end = Some(total);
    }
    pub fn finish(&mut self, source_position: u64) {
        if self.expected_cursor as u64 != source_position {
            self.error(
                source_position,
                0,
                source_position as f32,
                self.expected_cursor as f32,
                "unverified_final_frames",
            );
        }
    }
    fn expected_sample(&self, frame: u64, channel: u16) -> f32 {
        if self.source_end.is_some_and(|end| frame >= end) {
            0.0
        } else {
            self.signal.sample(frame, channel)
        }
    }
    fn error(
        &mut self,
        frame: u64,
        channel: u16,
        expected: f32,
        actual: f32,
        classification: &str,
    ) {
        self.result.errors += 1;
        if self.result.examples.len() < 16 {
            self.result.examples.push(VerificationError {
                output_frame: self.result.checked_frames,
                expected_source_frame: frame,
                observed_source_frame: None,
                channel,
                classification: classification.into(),
                expected,
                actual,
            });
        }
    }
    fn measure_splices(&mut self, b: &RenderBlock) {
        let ch = self.signal.format.channels as usize;
        for (i, frame) in b.samples.chunks_exact(ch).enumerate() {
            let point = b
                .crossfade
                .as_ref()
                .filter(|f| i >= f.offset && f.progress + i - f.offset < f.total)
                .map(|f| (f.original_start, f.total, f.progress + i - f.offset))
                .or_else(|| self.splice_tail.take());
            if let Some((original, total, j)) = point {
                if j == 0 {
                    self.splice_energy = (0.0, 0.0);
                }
                for (channel, &actual) in frame.iter().enumerate() {
                    let [previous, older] = self.sample_history[channel];
                    let high = actual as f64 - 2.0 * previous as f64 + older as f64;
                    let old = (0..3)
                        .map(|k| {
                            let source = original as i128 + j as i128 - k as i128;
                            if source < 0 {
                                0.0
                            } else {
                                self.expected_sample(source as u64, channel as u16) as f64
                                    * if k == 1 { -2.0 } else { 1.0 }
                            }
                        })
                        .sum::<f64>();
                    self.splice_energy.0 += (high - old).powi(2);
                    self.splice_energy.1 += old * old;
                }
                if j + 1 >= total + 2 {
                    let ratio = self.splice_energy.0 / self.splice_energy.1.max(1e-15);
                    self.result.splice_highpass_residual_ratio =
                        self.result.splice_highpass_residual_ratio.max(ratio);
                    if ratio > 16.0 {
                        self.result.splice_quality_failures += 1;
                    }
                    self.splice_tail = None;
                } else {
                    self.splice_tail = Some((original, total, j + 1));
                }
            }
            for (channel, &actual) in frame.iter().enumerate() {
                self.sample_history[channel] = [actual, self.sample_history[channel][0]];
            }
        }
    }
    pub fn check(&mut self, b: &RenderBlock) {
        if b.priming {
            return;
        }
        let ch = self.signal.format.channels as usize;
        if !b.samples.len().is_multiple_of(ch) {
            self.error(b.source_start, 0, 0.0, 0.0, "partial_frame");
            return;
        }
        let frames = b.samples.len() / ch;
        if frames == 0 {
            return;
        }
        // Priming target changes still enter the gross budget. Drift is measured
        // from the first played frame, whose held delay is the startup baseline.
        self.playout_target.get_or_insert(self.current_target);
        self.measure_splices(b);
        for &(start, count) in &b.concealed {
            if let Some((previous, n)) = self.result.concealments.last_mut() {
                if start >= *previous && start <= *previous + *n as u64 {
                    *n = (*previous + *n as u64)
                        .max(start + count as u64)
                        .saturating_sub(*previous) as usize;
                    continue;
                }
            }
            self.result.concealments.push((start, count));
        }
        if (b.source_start as f64 + b.source_fraction - self.expected_cursor).abs() > 1e-6 {
            self.error(
                self.expected_cursor as u64,
                0,
                0.0,
                0.0,
                "unlogged_drop_duplicate_or_reorder",
            );
        }
        if let Some(c) = &b.correction {
            if let Some(ppm) = self.clock_error_ppm {
                let rate = self.signal.format.sample_rate as f64;
                let output = self.result.checked_frames as f64;
                let predicted = output / (1.0 + ppm / 1e6);
                let baseline = if self.profile == Profile::Listen {
                    self.playout_target
                } else {
                    self.initial_target
                };
                let target_change =
                    (self.current_target - baseline.unwrap_or(self.current_target)) * rate / 1000.0;
                let independent_error = predicted - self.expected_cursor - target_change;
                if independent_error.abs() > rate * 0.012
                    && independent_error.signum() != c.delta_frames.signum() as f64
                {
                    self.error(
                        c.source_frame,
                        0,
                        independent_error as f32,
                        c.delta_frames as f32,
                        "correction_wrong_direction",
                    );
                }
                let (soft, hard) = self.drift.limits(self.profile);
                if independent_error.abs() / rate * 1000.0 + 12.0 >= hard {
                    self.forced_run = true;
                }
                if independent_error.abs() / rate * 1000.0 + 12.0 < soft {
                    self.forced_run = false;
                }
                let threshold = match c.kind {
                    CorrectionKind::DigitalSilence => 0.0,
                    CorrectionKind::QuietPassage => soft,
                    CorrectionKind::Forced => {
                        if self.forced_run {
                            soft
                        } else {
                            hard
                        }
                    }
                };
                if !c.dropout_avoidance
                    && independent_error.abs() / rate * 1000.0 + 12.0 < threshold
                {
                    self.error(
                        c.source_frame,
                        0,
                        threshold as f32,
                        (independent_error / rate * 1000.0) as f32,
                        "correction_below_independent_limit",
                    );
                }
            }
            let valid = c.offset < frames
                && c.source_frame == b.source_start + c.offset as u64
                && c.output_frame == self.result.checked_frames + c.offset as u64
                && c.delta_frames != 0
                && c.delta_frames.unsigned_abs() as f64
                    <= self.signal.format.sample_rate as f64
                        * if self.profile == Profile::Listen {
                            0.010
                        } else {
                            0.003
                        }
                && c.affected_frames == c.crossfade_frames;
            if c.kind != CorrectionKind::DigitalSilence
                && !(c.dropout_avoidance
                    && self.highest_received.saturating_sub(b.source_start)
                        < (c.crossfade_frames + frames * 2) as u64)
                && self
                    .result
                    .corrections
                    .iter()
                    .rev()
                    .find(|c| c.kind != CorrectionKind::DigitalSilence)
                    .is_some_and(|last| {
                        (c.output_frame - last.output_frame) as f64 + 1.0
                            < self.signal.format.sample_rate as f64
                                * 10.0
                                * (1.0 + self.clock_error_ppm.unwrap_or(-500.0) / 1e6)
                    })
            {
                self.error(c.source_frame, 0, 0.0, 0.0, "correction_rate_exceeded");
            }
            if !valid {
                self.error(c.source_frame, 0, 0.0, 0.0, "invalid_correction_log");
            }

            let checked_start = c
                .source_frame
                .saturating_add_signed(c.delta_frames.min(0) as i64);
            let checked_frames = c.crossfade_frames + c.delta_frames.unsigned_abs() as usize;
            match c.kind {
                CorrectionKind::DigitalSilence => {
                    for i in 0..checked_frames as u64 {
                        for channel in 0..ch {
                            if self.signal.sample(checked_start + i, channel as u16) != 0.0 {
                                self.error(
                                    c.source_frame + i,
                                    channel as u16,
                                    0.0,
                                    1.0,
                                    "non_silent_digital_correction",
                                );
                            }
                        }
                    }
                }
                CorrectionKind::QuietPassage => {
                    for i in 0..checked_frames {
                        for channel in 0..ch {
                            if self
                                .signal
                                .sample(checked_start + i as u64, channel as u16)
                                .abs()
                                >= self.drift.quiet_peak
                            {
                                self.error(
                                    c.source_frame + i as u64,
                                    channel as u16,
                                    0.0,
                                    1.0,
                                    "non_quiet_correction",
                                );
                            }
                        }
                    }
                }
                CorrectionKind::Forced => {}
            }
            self.result.corrections.push(c.clone());
        }
        let cache_start = b.source_start.saturating_sub(31);
        let live_cache = if self.profile == Profile::Live {
            let end = b.source_start
                + (b.source_fraction + frames as f64 * b.source_step).ceil() as u64
                + 33;
            let mut cache = self
                .signal
                .frames(cache_start, (end - cache_start) as usize);
            for i in 0..cache.len() / ch {
                let frame = cache_start + i as u64;
                if self.first_available.is_some_and(|f| frame < f)
                    || self.source_end.is_some_and(|e| frame >= e)
                    || b.concealed
                        .iter()
                        .any(|(s, n)| frame >= *s && frame < *s + *n as u64)
                {
                    cache[i * ch..(i + 1) * ch].fill(0.0);
                }
            }
            cache
        } else {
            Vec::new()
        };
        for i in 0..frames {
            // Keep the large integer frame position separate from the fractional
            // callback coordinate. Adding them first can round across an integer
            // after a long run and make the verifier read the next source frame.
            let local = b.source_fraction + i as f64 * b.source_step;
            let delta = b
                .correction
                .as_ref()
                .filter(|c| i >= c.offset)
                .map_or(0, |c| c.delta_frames as i64);
            let source_frame = b
                .source_start
                .checked_add_signed(local.floor() as i64 + delta)
                .unwrap_or(0);
            if let Some(f) = b
                .crossfade
                .as_ref()
                .filter(|f| i >= f.offset && f.progress + i - f.offset < f.total)
            {
                let j = f.progress + i - f.offset;
                let w = 0.5
                    - 0.5 * (std::f32::consts::PI * (j + 1) as f32 / (f.total + 1) as f32).cos();
                for channel in 0..ch {
                    let a = self.expected_sample(f.original_start + j as u64, channel as u16);
                    let other = self.expected_sample(f.mapped_start + j as u64, channel as u16);
                    let expected = a * (1.0 - w) + other * w;
                    if b.samples[i * ch + channel].to_bits() != expected.to_bits() {
                        self.error(
                            f.original_start + j as u64,
                            channel as u16,
                            expected,
                            b.samples[i * ch + channel],
                            "altered_crossfade",
                        );
                    }
                }
                self.result.corrected_frames += 1;
                self.result.checked_frames += 1;
                continue;
            }
            let missing = |frame: u64| {
                b.concealed
                    .iter()
                    .any(|(s, n)| frame >= *s && frame < *s + *n as u64)
            };
            let missing_a = missing(source_frame);
            let missing_b = missing(source_frame + 1);
            let frac = local.fract() as f32;
            let concealed = missing_a || (frac > 0.0 && missing_b);
            if concealed {
                self.result.concealed_frames += 1;
            }
            for channel in 0..ch {
                let a = if missing_a {
                    0.0
                } else {
                    self.expected_sample(source_frame, channel as u16)
                };
                let expected = if self.profile != Profile::Live {
                    a
                } else {
                    let weights = audio_engine::resample::weights(
                        (b.source_fraction + i as f64 * b.source_step).fract(),
                    );
                    let mut value = 0.0f32;
                    for (k, w) in weights.iter().enumerate() {
                        if let Some(f) = source_frame.checked_add_signed(k as i64 - 31) {
                            if !missing(f) {
                                value += live_cache[(f - cache_start) as usize * ch + channel] * w;
                            }
                        }
                    }
                    value
                };
                let actual = b.samples[i * ch + channel];
                if actual.to_bits() != expected.to_bits() {
                    let mut kind = "altered";
                    if b.source_step != 1.0 || b.source_fraction != 0.0 {
                        // f64 mapping differs at block boundaries by a few ulps. Compare at 24-bit precision.
                        if (actual - expected).abs() <= 2.0 / 8_388_608.0 {
                            continue;
                        }
                    }
                    let mut observed = None;
                    for delta in [-1i64, 1, -192, 192] {
                        if let Some(candidate) = source_frame.checked_add_signed(delta) {
                            if (0..ch).all(|c| {
                                self.signal.sample(candidate, c as u16).to_bits()
                                    == b.samples[i * ch + c].to_bits()
                            }) {
                                observed = Some(candidate);
                                kind = if delta < 0 {
                                    "duplicated_or_reordered"
                                } else {
                                    "dropped_or_reordered"
                                };
                                break;
                            }
                        }
                    }
                    if observed.is_none() && self.result.examples.len() < 16 && b.source_step == 1.0
                    {
                        let window = self.signal.format.sample_rate as u64;
                        observed = (source_frame.saturating_sub(window)
                            ..=source_frame.saturating_add(window))
                            .find(|&candidate| {
                                candidate != source_frame
                                    && (0..ch).all(|c| {
                                        self.signal.sample(candidate, c as u16).to_bits()
                                            == b.samples[i * ch + c].to_bits()
                                    })
                            });
                        if observed.is_some() {
                            kind = "reordered_or_displaced";
                        }
                    }
                    let saved = self.result.examples.len();
                    self.error(source_frame, channel as u16, expected, actual, kind);
                    if self.result.examples.len() > saved {
                        self.result
                            .examples
                            .last_mut()
                            .unwrap()
                            .observed_source_frame = observed;
                    }
                }
            }
            if self.profile != Profile::Live
                && !concealed
                && b.source_step == 1.0
                && b.source_fraction == 0.0
            {
                self.result.bit_exact_frames += 1;
            }
            self.result.checked_frames += 1;
        }
        self.expected_cursor = b.source_start as f64
            + b.source_fraction
            + frames as f64 * b.source_step
            + b.correction.as_ref().map_or(0.0, |c| c.delta_frames as f64);
        self.result.source_frames_consumed = self.expected_cursor;
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub mode: String,
    pub profile: Profile,
    pub seconds: f64,
    pub clock_error_ppm: f64,
    pub passed: bool,
    pub reasons: Vec<String>,
    pub stats: Stats,
    pub verification: Verification,
    pub clock_offset_ns: Option<i64>,
    pub clock_round_trip_ms: Option<f64>,
    pub estimated_latency_ms: Option<f64>,
    pub maximum_estimated_latency_ms: Option<f64>,
    pub render_underruns: u64,
    pub injected_lost_packets: u64,
    pub injected_reorders: u64,
    pub ceiling_met: bool,
    pub realtime_thread: bool,
    pub sender_wakeup_ms: Option<[f64; 4]>,
    pub rtt_percentiles_ms: Option<[f64; 4]>,
    pub timing_attribution: String,
}
impl Report {
    pub fn evaluate(&mut self) {
        self.reasons.clear();
        if self.profile == Profile::Listen {
            // Listen's verdict concerns the network requirement. Actual delay
            // can include a held safe start and remains reported separately.
            self.stats.ceiling_exceeded = self.stats.required_ms > self.profile.ceiling_ms();
            if self.stats.concealment_floor_ms <= self.profile.ceiling_ms()
                || self.stats.ceiling_reason.is_none()
            {
                self.stats.ceiling_reason = self.stats.ceiling_exceeded.then(|| format!(
                "Measured packet lateness requires {:.1} ms of safety buffer; {:.1} ms held. Listen's ceiling is {:.0} ms.",
                self.stats.required_ms, self.stats.target_ms, self.profile.ceiling_ms()
                ));
            }
        } else if let Some(latency) = self.maximum_estimated_latency_ms {
            if latency > self.profile.ceiling_ms() && self.stats.ceiling_reason.is_none() {
                self.stats.ceiling_exceeded = true;
                self.stats.ceiling_reason=Some(format!("Measured playout needs {:.1} ms: {:.1} ms safety target plus up to {:.1} ms for capture, scheduling and device delay; {:?}'s ceiling is {:.0} ms.",latency,self.stats.target_ms,(latency-self.stats.target_ms).max(0.0),self.profile,self.profile.ceiling_ms()));
            }
        }
        if self.verification.checked_frames == 0 {
            self.reasons.push("No output frames were verified.".into());
        }
        if self.verification.splice_quality_failures > 0 {
            self.reasons
                .push("Splice high-pass residual exceeds 12 dB above the local floor.".into());
        }
        if self.verification.errors > 0 {
            self.reasons.push(format!(
                "Verifier found {} sample or policy errors.",
                self.verification.errors
            ));
        }
        let independent_concealed = self
            .verification
            .concealments
            .iter()
            .flat_map(|(start, n)| (*start / 192)..=((*start + *n as u64 - 1) / 192))
            .collect::<std::collections::BTreeSet<_>>()
            .len() as u64;
        let budget = match self.profile {
            Profile::Listen => 0,
            Profile::Watch => 0,
            Profile::Live => (self.seconds / 60.0).floor() as u64,
        };
        if independent_concealed.max(self.stats.concealed_packets) > budget {
            self.reasons.push(format!(
                "Concealment budget exceeded: {} packets (dropouts).",
                self.stats.concealed_packets
            ));
        }
        if self.render_underruns > 0 {
            self.reasons.push(format!(
                "Render device reported {} underruns.",
                self.render_underruns
            ));
        }
        self.ceiling_met = !self.stats.ceiling_exceeded;
        // L2: 25 ms is Live's reference, not a hard pass/fail limit. Keep
        // ceiling_met as the honest numeric comparison and report actual delay.
        if !self.ceiling_met && self.profile != Profile::Live {
            self.reasons.push(
                self.stats
                    .ceiling_reason
                    .clone()
                    .unwrap_or_else(|| "Measured delay exceeded the profile ceiling.".into()),
            );
        }
        if self.mode == "sim" && self.profile != Profile::Live {
            let rate = 48_000.0;
            let needed = -self.clock_error_ppm / 1e6 * self.seconds * rate;
            let net = self
                .verification
                .corrections
                .iter()
                .map(|c| c.delta_frames as i64)
                .sum::<i64>() as f64;
            let gross = self
                .verification
                .corrections
                .iter()
                .map(|c| c.delta_frames.unsigned_abs() as u64)
                .sum::<u64>() as f64;
            let target_allowance = self.verification.target_change_frames;
            let residual =
                audio_engine::DriftConfig::default().limits(self.profile).1 * rate / 1000.0;
            if gross > 1.5 * needed.abs() + target_allowance + rate * 0.012 {
                self.reasons
                    .push("Gross corrections exceed the known clock/target budget.".into());
            }
            if (net - needed).abs() > residual + target_allowance + rate * 0.012 {
                self.reasons.push("Net correction does not track the known clock difference; drift may be uncorrected.".into());
            }
            if (gross - net.abs()) * 0.5 > rate * 0.012 + target_allowance {
                self.reasons.push(
                    "Corrections reverse direction beyond the target-change allowance.".into(),
                );
            }
        }
        if self.mode == "receive" && self.clock_offset_ns.is_none() {
            self.reasons
                .push("No clock exchange completed; latency is unknown.".into());
        }
        self.passed = self.reasons.is_empty();
    }
    pub fn summary(&self) -> String {
        format!("{} {:?}: {} — {} verified frames, {} dropouts, {} corrections; lateness p99.9 {:.1} ms, required {:.1} ms, held {:.1} ms. {}",self.mode,self.profile,if self.passed{"PASS"}else{"FAIL"},self.verification.checked_frames,self.stats.concealed_packets,self.verification.corrections.len(),self.stats.lateness_p999_ms,self.stats.required_ms,self.stats.target_ms,self.stats.ceiling_reason.clone().unwrap_or_else(||self.reasons.join(" ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn block(samples: Vec<f32>, start: u64) -> RenderBlock {
        RenderBlock {
            crossfade: None,
            samples,
            source_start: start,
            source_fraction: 0.0,
            source_step: 1.0,
            correction: None,
            concealed: vec![],
            priming: false,
        }
    }
    #[test]
    fn verifier_catches_flipped_sample_and_dropped_frame() {
        let signal = Signal::default();
        let start = 96000;
        let mut v = Verifier::new(signal, Profile::Listen);
        v.expected_cursor = start as f64;
        let mut samples = signal.frames(start, 192);
        samples[43] = f32::from_bits(samples[43].to_bits() ^ 1);
        v.check(&block(samples, start));
        assert_eq!(v.result.errors, 1);
        assert_eq!(v.result.examples[0].classification, "altered");
        let mut v = Verifier::new(signal, Profile::Listen);
        v.expected_cursor = start as f64;
        let mut samples = signal.frames(start, 193);
        samples.drain(20..22);
        v.check(&block(samples, start));
        assert!(v.result.errors > 0);
        assert!(v
            .result
            .examples
            .iter()
            .any(|e| e.classification == "dropped_or_reordered"));
        assert_eq!(v.result.examples[0].observed_source_frame, Some(start + 11));
        let mut clean = Verifier::new(signal, Profile::Listen);
        clean.expected_cursor = start as f64;
        clean.check(&block(signal.frames(start, 192), start));
        assert_eq!(clean.result.errors, 0);
    }
}

#[cfg(test)]
mod policy_regressions {
    use super::*;
    fn baseline() -> Report {
        crate::sim::run(crate::sim::SimConfig {
            seconds: 1.0,
            loss: 0.0,
            reorder: 0.0,
            spike_ms: 0.0,
            ppm: 0.0,
            ..Default::default()
        })
        .unwrap()
    }
    fn correction(delta: i32) -> Correction {
        Correction {
            output_frame: 0,
            source_frame: 0,
            offset: 0,
            delta_frames: delta,
            affected_frames: 480,
            crossfade_frames: 480,
            kind: CorrectionKind::Forced,
            depth_error_ms: 0.0,
            dropout_avoidance: false,
        }
    }
    #[test]
    fn startup_adoption_counts_target_changes_without_creating_drift() {
        let signal = Signal::default();
        let mut v = Verifier::new(signal, Profile::Listen);
        v.observe_target(700.0);
        v.observe_target(830.0);
        v.check(&RenderBlock {
            crossfade: None,
            samples: signal.frames(0, 192),
            source_start: 0,
            source_fraction: 0.0,
            source_step: 1.0,
            correction: None,
            concealed: vec![],
            priming: false,
        });
        assert_eq!(v.result.target_change_frames, 130.0 * 48.0);
        assert_eq!(v.playout_target, Some(830.0));
        v.observe_target(829.0);
        assert_eq!(v.result.target_change_frames, 131.0 * 48.0);
        assert_eq!(v.playout_target, Some(830.0));
    }

    #[test]
    fn real_soak_forced_splices_are_below_the_new_listen_limit() {
        let runs: serde_json::Value =
            serde_json::from_str(include_str!("../validation/engine-5-real-before.json")).unwrap();
        let music = &runs[0];
        let quiet = &runs[1];
        let hard = DriftConfig::default().limits(Profile::Listen).1;
        let forced = music["forced"].as_array().unwrap();
        assert_eq!(forced.len(), 5);
        assert!(
            (forced[0]["output_frame"].as_f64().unwrap() / 48_000.0 - 2987.2731667).abs() < 1e-6
        );
        assert!((forced[0]["depth_error_ms"].as_f64().unwrap() - 58.29363377330204).abs() < 1e-9);
        let forced = quiet["forced"].as_array().unwrap();
        assert_eq!(forced.len(), 13);
        assert_eq!(quiet["quiet"].as_array().unwrap().len(), 9);
        assert!((forced[0]["depth_error_ms"].as_f64().unwrap() - 127.5323).abs() < 1e-6);
        assert!((forced[12]["depth_error_ms"].as_f64().unwrap() - 25.50880597168968).abs() < 1e-9);
        assert!(forced[12]["output_frame"].as_f64().unwrap() / 48_000.0 < 121.0);
        for run in runs.as_array().unwrap() {
            assert!(run["forced"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["depth_error_ms"].as_f64().unwrap().abs() < hard));
        }
    }
    #[test]
    fn real_run_excess_corrections_and_ceiling_cannot_pass() {
        let mut r = baseline();
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../validation/real-mac-to-pc-120s.json")).unwrap();
        r.seconds = fixture["seconds"].as_f64().unwrap();
        r.verification.checked_frames = fixture["verified_frames"].as_u64().unwrap();
        r.stats.digital_corrections = fixture["corrections"]["digital"].as_u64().unwrap();
        r.stats.quiet_corrections = fixture["corrections"]["quiet"].as_u64().unwrap();
        r.stats.forced_corrections = fixture["corrections"]["forced"].as_u64().unwrap();
        r.clock_error_ppm = 20.0;
        r.verification.corrections = vec![
            correction(-(fixture["corrections"]["inserted_frames"].as_i64().unwrap() as i32)),
            correction(fixture["corrections"]["removed_frames"].as_i64().unwrap() as i32),
        ];
        r.verification.target_change_frames = 206.0 * 48.0;
        r.stats.target_ms = 606.0;
        r.stats.required_ms = 606.0;
        r.stats.ceiling_exceeded = true;
        r.stats.ceiling_reason = Some("Wi-Fi is busy; Listen needs 606 ms.".into());
        r.evaluate();
        assert!(!r.passed && !r.ceiling_met);
        assert!(r.reasons.iter().any(|s| s.contains("Gross corrections")));
        assert!(r.reasons.iter().any(|s| s.contains("reverse direction")));
        // A clock-sized correction log passes the same independent budget audit.
        r.verification.corrections.clear();
        r.evaluate();
        assert!(!r
            .reasons
            .iter()
            .any(|s| s.contains("Gross corrections") || s.contains("Net correction")));
    }
    #[test]
    fn deleted_corrections_fail_even_when_samples_are_bit_exact() {
        let mut r = baseline();
        r.seconds = 3600.0;
        r.clock_error_ppm = -200.0;
        r.evaluate();
        assert!(!r.passed);
        assert!(r.reasons.iter().any(|s| s.contains("Net correction")));
    }
    #[test]
    fn listen_held_start_passes_but_network_requirement_fails() {
        let mut r = baseline();
        r.stats.target_ms = 700.0;
        r.stats.required_ms = 310.0;
        r.maximum_estimated_latency_ms = Some(744.0);
        r.evaluate();
        assert!(r.passed && r.ceiling_met, "{:?}", r.reasons);
        assert!(r.summary().contains("required 310.0 ms"));
        assert!(r.summary().contains("held 700.0 ms"));
        // Measured total delay stays visible without becoming a claim about
        // the safety buffer that the network requires.
        r.maximum_estimated_latency_ms = Some(900.0);
        r.evaluate();
        assert!(r.passed && r.ceiling_met);
        assert_eq!(r.maximum_estimated_latency_ms, Some(900.0));
        r.stats.required_ms = 510.0;
        r.maximum_estimated_latency_ms = Some(700.0);
        r.evaluate();
        assert!(!r.passed && !r.ceiling_met);
        assert!(r
            .stats
            .ceiling_reason
            .as_ref()
            .unwrap()
            .contains("510.0 ms"));
        // Reevaluation must not preserve a stale failure after requirements fall.
        r.stats.required_ms = 310.0;
        r.evaluate();
        assert!(r.passed && r.ceiling_met);
    }
    #[test]
    fn every_profile_fails_over_budget_concealment_and_missed_ceiling() {
        for profile in [Profile::Listen, Profile::Watch, Profile::Live] {
            let mut r = baseline();
            r.profile = profile;
            r.seconds = 300.0;
            r.verification.concealments = vec![(0, 192 * 10)];
            r.evaluate();
            assert!(!r.passed);
            r.verification.concealments.clear();
            r.stats.ceiling_exceeded = true;
            r.stats.required_ms = profile.ceiling_ms() + 1.0;
            r.stats.ceiling_reason = Some("The network needs more delay.".into());
            r.evaluate();
            if profile == Profile::Live {
                assert!(r.passed && !r.ceiling_met);
            } else {
                assert!(!r.passed && !r.ceiling_met);
            }
        }
    }
    #[test]
    fn quiet_forced_tone_and_sweep_crossfades_go_through_verifier() {
        use audio_engine::{Config, Engine};
        use audio_transport::Packet;
        for (mode, kind) in [
            (SignalMode::Gaps, CorrectionKind::DigitalSilence),
            (SignalMode::Quiet, CorrectionKind::QuietPassage),
            (SignalMode::Tone, CorrectionKind::Forced),
            (SignalMode::Sweep, CorrectionKind::Forced),
        ] {
            let signal = Signal {
                mode,
                ..Signal::default()
            };
            let base = if matches!(mode, SignalMode::Gaps) {
                180
            } else {
                175
            } * 48000u64;
            let mut config = Config::new(Profile::Listen, 1, signal.format);
            config.initial_target_ms = Some(500.0);
            let mut e = Engine::new(config).unwrap();
            let mut v = Verifier::new(signal, Profile::Listen);
            v.expected_cursor = base as f64;
            for i in 0..150 {
                let pos = base + i * 192;
                e.receive(
                    Packet {
                        stream_id: 1,
                        sequence: pos / 192,
                        sample_position: pos,
                        format: signal.format,
                        capture_ns: 0,
                        retransmitted: false,
                        samples: signal.frames(pos, 192),
                    },
                    i * 4_000_000,
                    0.0,
                );
            }
            v.check(&e.render(192, 500_000_000));
            // A later render stall supplies genuine >200 ms depth error after
            // startup adoption, for the forced tone/sweep quality checks.
            for i in 0..50 {
                let b = e.render(192, 900_000_000 + i * 4_000_000);
                v.observe_source_end(base + 150 * 192);
                v.check(&b);
            }
            assert_eq!(v.result.errors, 0, "{mode:?}: {:?}", v.result.examples);
            assert_eq!(v.result.corrections[0].kind, kind);
            assert!(v.result.corrected_frames >= 480);
            assert_eq!(
                v.result.splice_quality_failures, 0,
                "ratio {}",
                v.result.splice_highpass_residual_ratio
            );
        }
    }
}

#[cfg(test)]
mod splice_meter_tests {
    use super::*;
    #[test]
    fn click_meter_includes_entry_exit_and_callback_boundaries() {
        for click in [0usize, 48] {
            let signal = Signal {
                mode: SignalMode::Tone,
                ..Signal::default()
            };
            let mut v = Verifier::new(signal, Profile::Listen);
            v.expected_cursor = 10000.0;
            let mut b = RenderBlock {
                crossfade: None,
                samples: signal.frames(10000, 192),
                source_start: 10000,
                source_fraction: 0.0,
                source_step: 1.0,
                correction: None,
                concealed: vec![],
                priming: false,
            };
            v.check(&b);
            b.source_start = 10192;
            b.samples = signal.frames(10192, 192);
            b.crossfade = Some(audio_engine::Crossfade {
                original_start: 10192,
                mapped_start: 10192,
                progress: 0,
                total: 48,
                offset: 0,
            });
            b.samples[click * 2] += 0.3;
            v.check(&b);
            assert_eq!(
                v.result.splice_quality_failures, 1,
                "boundary {click}, ratio {}",
                v.result.splice_highpass_residual_ratio
            );
        }
    }
}

#[cfg(test)]
mod long_position_test {
    use super::*;
    #[test]
    fn fractional_position_just_below_integer_does_not_round_to_next_frame() {
        let signal = Signal::default();
        let start = 100_000_000u64;
        let fraction = (start as f64 + 0.000001).fract();
        let step = 1.0 - fraction - 1e-12;
        assert!((start as f64 + fraction + step).fract() == 0.0);
        assert!((fraction + step).fract() > 0.99);
        let mut samples = vec![];
        for i in 0..3 {
            let local = fraction + i as f64 * step;
            let frame = start + local.floor() as u64;
            for channel in 0..2 {
                let mut value = 0.0f32;
                for (k, w) in audio_engine::resample::weights(local.fract())
                    .iter()
                    .enumerate()
                {
                    value += signal.sample(frame + k as u64 - 31, channel) * w;
                }
                samples.push(value);
            }
        }
        let b = RenderBlock {
            crossfade: None,
            samples,
            source_start: start,
            source_fraction: fraction,
            source_step: step,
            correction: None,
            concealed: vec![],
            priming: false,
        };
        let mut v = Verifier::new(signal, Profile::Live);
        v.expected_cursor = start as f64 + fraction;
        v.check(&b);
        assert_eq!(v.result.errors, 0, "{:?}", v.result.examples);
    }
}

#[cfg(test)]
mod correction_range_test {
    use super::*;
    #[test]
    fn negative_corrections_validate_the_retained_history_range() {
        for (mode, kind, start, valid) in [
            (
                SignalMode::Quiet,
                CorrectionKind::QuietPassage,
                180 * 48000 - 480,
                true,
            ),
            (
                SignalMode::Gaps,
                CorrectionKind::DigitalSilence,
                10 * 48000,
                false,
            ),
        ] {
            let signal = Signal {
                mode,
                ..Signal::default()
            };
            let mut samples = vec![];
            for i in 0..482 {
                for channel in 0..2 {
                    let mapped = signal.sample(start + i as u64 - 480, channel);
                    let value = if i < 480 {
                        let w = 0.5 - 0.5 * (std::f32::consts::PI * (i + 1) as f32 / 481.0).cos();
                        signal.sample(start + i as u64, channel) * (1.0 - w) + mapped * w
                    } else {
                        mapped
                    };
                    samples.push(value);
                }
            }
            let c = Correction {
                output_frame: 0,
                source_frame: start,
                offset: 0,
                delta_frames: -480,
                affected_frames: 480,
                crossfade_frames: 480,
                kind,
                depth_error_ms: -30.0,
                dropout_avoidance: false,
            };
            let b = RenderBlock {
                crossfade: Some(audio_engine::Crossfade {
                    original_start: start,
                    mapped_start: start - 480,
                    progress: 0,
                    total: 480,
                    offset: 0,
                }),
                samples,
                source_start: start,
                source_fraction: 0.0,
                source_step: 1.0,
                correction: Some(c),
                concealed: vec![],
                priming: false,
            };
            let mut v = Verifier::new(signal, Profile::Listen);
            v.expected_cursor = start as f64;
            for channel in 0..2 {
                v.sample_history[channel] = [
                    signal.sample(start - 1, channel as u16),
                    signal.sample(start - 2, channel as u16),
                ];
            }
            v.check(&b);
            if valid {
                assert_eq!(v.result.errors, 0, "{:?}", v.result.examples);
            } else {
                assert!(v
                    .result
                    .examples
                    .iter()
                    .any(|e| e.classification == "non_silent_digital_correction"));
            }
        }
    }
}
